//! Reading the steering wheel.
//!
//! [`Wheels`] is the thread a session (or the key picker, while it listens)
//! reads the wheel on: it finds the first wheel ([`crate::wheel`]), polls it,
//! and keeps what it reads where the session takes it each frame and where
//! the `wheel::` script functions look ([`snapshot`]). Plugging the wheel in
//! later, or pulling it out, is noticed.
//!
//! Only one wheel is read. A controller library sees the same device as a
//! gamepad, so the gamepad thread leaves out what is read here
//! ([`is_claimed`]).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};

use editor_task_queue::{ServiceDescription, ServiceHandle, ThreadRole};

use super::raw::RawInput;
use crate::wheel::{self, Device, Mapper, WheelConfig, WheelControl, WheelState};

/// How often the wheel is read.
const POLL: Duration = Duration::from_millis(4);
/// How often one is looked for while there is none.
const SCAN: Duration = Duration::from_secs(2);

/// How the project wants wheels read (`project.input`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WheelSettings {
    pub config: WheelConfig,
    /// Read the game controller whose name contains this, when not empty.
    pub device: String,
}

/// What is read now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// The device's name; empty without a wheel.
    pub name: String,
    /// The layout used for it.
    pub layout: String,
    pub vendor: u16,
    pub product: u16,
    /// It has a motor the platform can drive.
    pub force_feedback: bool,
    pub state: WheelState,
}

impl Snapshot {
    pub fn connected(&self) -> bool {
        !self.name.is_empty()
    }
}

static SETTINGS: LazyLock<RwLock<WheelSettings>> = LazyLock::new(Default::default);
static SNAPSHOT: LazyLock<RwLock<Snapshot>> = LazyLock::new(Default::default);
static CALIBRATE: AtomicBool = AtomicBool::new(false);
/// The wheel being read, as (vendor, product).
static CLAIMED: LazyLock<RwLock<Option<(u16, u16)>>> = LazyLock::new(Default::default);
/// Threads running, so the last to stop clears the snapshot.
static READERS: AtomicUsize = AtomicUsize::new(0);

fn read<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|p| p.into_inner())
}

fn write<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(|p| p.into_inner())
}

/// Read wheels as `settings` say from the next poll.
pub fn configure(settings: WheelSettings) {
    *write(&SETTINGS) = settings;
}

/// What the wheel read last. Nothing while no session reads it.
pub fn snapshot() -> Snapshot {
    read(&SNAPSHOT).clone()
}

/// Take where the wheel is now as straight ahead, until the session ends.
pub fn calibrate_center() {
    CALIBRATE.store(true, Ordering::Release);
}

/// Whether the controller with these ids is read as a wheel.
pub fn is_claimed(vendor: u16, product: u16) -> bool {
    *read(&CLAIMED) == Some((vendor, product))
}

/// What has happened since the last [`Wheels::take`].
#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub state: WheelState,
    /// Buttons held at any time since the last take, so a quick tap is not
    /// lost between two frames.
    pub tapped: Vec<WheelControl>,
}

#[derive(Default)]
struct Shared {
    state: WheelState,
    tapped: Vec<WheelControl>,
    raw_tapped: u128,
    changed: bool,
}

impl Shared {
    fn publish(&mut self, state: WheelState) {
        for control in &state.held {
            if !self.tapped.contains(control) {
                self.tapped.push(*control);
            }
        }
        self.raw_tapped |= state.raw_buttons;
        self.changed |= state != self.state;
        self.state = state;
    }

    fn take(&mut self) -> Option<Frame> {
        if !std::mem::take(&mut self.changed) && self.tapped.is_empty() && self.raw_tapped == 0 {
            return None;
        }
        let mut tapped = std::mem::take(&mut self.tapped);
        let raw = std::mem::take(&mut self.raw_tapped);
        tapped.extend(
            (1..=wheel::RAW_BUTTONS)
                .filter(|n| raw & (1 << (n - 1)) != 0)
                .map(WheelControl::Button),
        );
        Some(Frame {
            state: self.state.clone(),
            tapped,
        })
    }
}

/// Feed `frame` to `raw`.
pub fn apply(raw: &mut RawInput, frame: &Frame) {
    for control in WheelControl::all() {
        let value = frame.state.value(control);
        if value == 0.0 && frame.tapped.contains(&control) {
            // Down and up again since the last frame.
            raw.wheel_control(control, 1.0);
        }
        raw.wheel_control(control, value);
    }
}

/// The wheel thread. Stops when dropped.
pub struct Wheels {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    thread: Option<ServiceHandle<()>>,
}

fn lock(shared: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|p| p.into_inner())
}

/// An open wheel.
struct Open {
    device: Box<dyn Device>,
    mapper: Mapper,
}

fn open() -> Option<Open> {
    let filter = read(&SETTINGS).device.clone();
    let device = wheel::open_devices(&filter).into_iter().next()?;
    let info = device.info();
    let mapper = Mapper::new(info);
    tracing::info!(
        name = %info.name,
        vendor = format_args!("{:04x}", info.vendor),
        product = format_args!("{:04x}", info.product),
        layout = mapper.layout().name,
        axes = ?info.axes,
        buttons = info.buttons,
        "input: reading a steering wheel"
    );
    *write(&CLAIMED) = Some((info.vendor, info.product));
    Some(Open { device, mapper })
}

fn closed(shared: &Mutex<Shared>) {
    *write(&CLAIMED) = None;
    *write(&SNAPSHOT) = Snapshot::default();
    lock(shared).publish(WheelState::default());
}

fn run(shared: &Mutex<Shared>, stop: &AtomicBool, beat: impl Fn()) {
    let mut wheel: Option<Open> = None;
    let mut scanned: Option<Instant> = None;
    let mut filter = String::new();
    while !stop.load(Ordering::Relaxed) {
        beat();
        let settings = read(&SETTINGS).clone();
        if settings.device != filter {
            filter.clone_from(&settings.device);
            if wheel.take().is_some() {
                closed(shared);
            }
            scanned = None;
        }
        let Some(open_wheel) = wheel.as_mut() else {
            if scanned.is_none_or(|at| at.elapsed() >= SCAN) {
                scanned = Some(Instant::now());
                wheel = open();
                if wheel.is_some() {
                    continue;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let Some(raw) = open_wheel.device.read() else {
            tracing::info!("input: the steering wheel is gone");
            wheel = None;
            closed(shared);
            scanned = Some(Instant::now());
            continue;
        };
        if CALIBRATE.swap(false, Ordering::AcqRel) {
            open_wheel.mapper.calibrate_center(&raw, &settings.config);
        }
        let state = open_wheel.mapper.map(&raw, &settings.config);
        {
            let info = open_wheel.device.info();
            let mut snapshot = write(&SNAPSHOT);
            if snapshot.name != info.name || snapshot.state != state {
                *snapshot = Snapshot {
                    name: info.name.clone(),
                    layout: open_wheel.mapper.layout().name.to_owned(),
                    vendor: info.vendor,
                    product: info.product,
                    force_feedback: info.force_feedback,
                    state: state.clone(),
                };
            }
        }
        lock(shared).publish(state);
        std::thread::sleep(POLL);
    }
}

impl Wheels {
    /// Start reading. Without a wheel, or on a platform without a backend,
    /// nothing is ever reported.
    pub fn spawn() -> Self {
        let shared: Arc<Mutex<Shared>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (theirs, stopped) = (shared.clone(), stop.clone());
        READERS.fetch_add(1, Ordering::AcqRel);
        let description = ServiceDescription::new(
            "Steering wheel input",
            "Input",
            "pulsar-wheel",
            ThreadRole::Io,
        )
        .owner("input_plugin")
        // Looking for devices can take a second on some drivers.
        .heartbeat(Duration::from_secs(10));
        let thread = editor_task_queue::spawn_service(description, move |task| {
            run(&theirs, &stopped, || task.heartbeat());
            if READERS.fetch_sub(1, Ordering::AcqRel) == 1 {
                closed(&theirs);
            }
        })
        .map_err(|error| {
            READERS.fetch_sub(1, Ordering::AcqRel);
            tracing::warn!(%error, "input: couldn't start the wheel thread");
        })
        .ok();
        Self {
            shared,
            stop,
            thread,
        }
    }

    /// What was read since the last call, if anything changed or was pressed.
    pub fn take(&self) -> Option<Frame> {
        lock(&self.shared).take()
    }
}

impl Drop for Wheels {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tap_between_two_takes_is_still_reported() {
        let mut shared = Shared::default();
        shared.publish(WheelState {
            held: vec![WheelControl::PaddleLeft],
            raw_buttons: 1 << 5,
            ..WheelState::default()
        });
        shared.publish(WheelState::default());
        let frame = shared.take().expect("something happened");
        assert!(frame.tapped.contains(&WheelControl::PaddleLeft));
        assert!(frame.tapped.contains(&WheelControl::Button(6)));
        assert!(frame.state.held.is_empty());
        assert!(shared.take().is_none(), "nothing since");
    }

    #[test]
    fn a_frame_drives_the_wheel_keys_and_a_tap_shows_for_one_update() {
        let key = |id: &str| crate::keys::catalog().index_of(id).expect("a key");
        let mut raw = RawInput::new();
        apply(
            &mut raw,
            &Frame {
                state: WheelState {
                    steering: -0.5,
                    brake: 0.75,
                    gear: 2,
                    ..WheelState::default()
                },
                tapped: vec![WheelControl::PaddleRight],
            },
        );
        raw.derive();
        assert_eq!(raw.value(key("Wheel.Steering"))[0], -0.5);
        assert_eq!(raw.value(key("Wheel.Brake"))[0], 0.75);
        assert_eq!(raw.value(key("Wheel.Gear"))[0], 2.0);
        assert!(raw.is_down(key("Wheel.PaddleRight")));
        raw.end_frame();
        raw.derive();
        assert!(!raw.is_down(key("Wheel.PaddleRight")));
    }

    #[test]
    fn no_wheel_reads_as_not_connected() {
        assert!(!Snapshot::default().connected());
    }
}
