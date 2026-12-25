//! Force feedback in a session: what the `force_feedback::` script functions
//! ask for, and the thread that plays it ([`crate::ffb`]).
//!
//! The game's input tick calls [`beat`]; when the ticks stop (a stall, a pause,
//! a menu, the end) the thread falls silent. The thread touches no device
//! until something is asked of it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use editor_task_queue::{ServiceDescription, ServiceHandle, ThreadRole};

use crate::ffb::{Devices, ForceConfig, ForceDevice, Gate, Request, RumbleDevice, Worker};

/// How often the thread looks at what is asked.
const PASS: Duration = Duration::from_millis(5);

/// How the project wants forces (`project.input`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ForceSettings {
    pub config: ForceConfig,
    /// Forces go to the wheel whose name contains this, when not empty.
    pub wheel_device: String,
    /// Whether the project reads wheels at all.
    pub wheels: bool,
    /// Whether the project reads game controllers at all.
    pub gamepads: bool,
}

struct State {
    request: Request,
    beat: Option<Instant>,
    settings: ForceSettings,
    player: f32,
    /// Sessions that are running.
    users: usize,
    /// A force is on a device now.
    active: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    request: Request {
        constant: 0.0,
        spring: 0.0,
        center: 0.0,
        damper: 0.0,
        vibration: None,
        rumble: None,
        jolt: None,
        jolt_rest: None,
    },
    beat: None,
    settings: ForceSettings {
        config: ForceConfig {
            enabled: true,
            wheel_strength: crate::ffb::DEFAULT_WHEEL_STRENGTH,
            rumble_strength: crate::ffb::DEFAULT_RUMBLE_STRENGTH,
            invert_constant: false,
            crash_strength: crate::ffb::DEFAULT_CRASH_STRENGTH,
        },
        wheel_device: String::new(),
        wheels: true,
        gamepads: true,
    },
    player: 1.0,
    users: 0,
    active: false,
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|p| p.into_inner())
}

/// Play as `settings` say from the next pass.
pub fn configure(settings: ForceSettings) {
    state().settings = settings;
}

/// The game ticked.
pub fn beat() {
    state().beat = Some(Instant::now());
}

/// The game stands still (paused, in a menu): silence until the next
/// [`beat`], keeping what was asked.
pub fn suspend() {
    state().beat = None;
}

/// Ask for something else.
pub fn request(change: impl FnOnce(&mut Request)) {
    change(&mut state().request);
}

/// What is asked for now.
pub fn requested() -> Request {
    state().request
}

/// Forget every effect (stop all, a level left, a session over).
pub fn stop_all() {
    state().request = Request::default();
}

/// The player's own strength, 0 to 1. It only lowers the project's.
pub fn set_player_strength(strength: f32) {
    state().player = crate::ffb::clean(strength, 0.0, 1.0);
}

pub fn player_strength() -> f32 {
    state().player
}

/// The wheel strength in effect: the project's times the player's.
pub fn wheel_strength() -> f32 {
    let state = state();
    state.settings.config.wheel_strength * state.player
}

/// Whether a force is on a device now.
pub fn is_active() -> bool {
    state().active
}

struct Machine;

impl Devices for Machine {
    fn wheel(&mut self) -> Option<Box<dyn ForceDevice>> {
        let filter = {
            let state = state();
            if !state.settings.wheels {
                return None;
            }
            state.settings.wheel_device.clone()
        };
        let wheel = open_wheel(&filter);
        match &wheel {
            Some(wheel) => tracing::info!(
                name = %wheel.name(),
                supports = ?wheel.supports(),
                strength = wheel_strength(),
                "input: force feedback on"
            ),
            None => tracing::warn!("input: no wheel with force feedback can be had"),
        }
        wheel
    }

    fn rumble(&mut self) -> Option<Box<dyn RumbleDevice>> {
        if !state().settings.gamepads {
            return None;
        }
        open_rumble()
    }
}

fn open_wheel(filter: &str) -> Option<Box<dyn ForceDevice>> {
    #[cfg(windows)]
    {
        crate::ffb::directinput::open_wheel(filter)
    }
    #[cfg(target_os = "linux")]
    {
        crate::ffb::evdev::open_wheel(filter)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = filter;
        None
    }
}

fn open_rumble() -> Option<Box<dyn RumbleDevice>> {
    #[cfg(windows)]
    {
        Some(Box::new(crate::ffb::xinput::XInputRumble::default()))
    }
    #[cfg(target_os = "linux")]
    {
        crate::ffb::evdev::open_rumble()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// Whether a window of this program is in front. Only Windows can say here;
/// elsewhere the ticks stopping is what stops the forces.
fn focused() -> bool {
    #[cfg(windows)]
    {
        crate::ffb::directinput::focused()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// One pass of the thread over the shared state.
fn pass(worker: &mut Worker, devices: &mut dyn Devices, focused: bool) {
    let now = Instant::now();
    // Not under the lock: a device can take a while, and scripts must not wait.
    let (mut request, gate) = {
        let state = state();
        let mut config = state.settings.config;
        if !state.settings.wheels {
            config.wheel_strength = 0.0;
            config.crash_strength = 0.0;
        }
        if !state.settings.gamepads {
            config.rumble_strength = 0.0;
        }
        let gate = Gate {
            beat: state.beat,
            focused,
            config,
            player: state.player,
        };
        (state.request, gate)
    };
    let before = request;
    worker.pass(devices, &mut request, gate, now);
    let mut state = state();
    state.active = worker.is_holding_a_wheel() && gate.open(now) && request.wants_wheel();
    // What the pass forgot, unless the game has asked for something new since.
    if request != before && state.request == before {
        state.request = request;
    }
}

struct Running {
    stop: Arc<AtomicBool>,
    thread: Option<ServiceHandle<()>>,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

fn spawn() -> Running {
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let description = ServiceDescription::new(
        "Force feedback",
        "Input",
        "pulsar-force-feedback",
        ThreadRole::Io,
    )
    .owner("input_plugin")
    // Opening a device can take a second on some drivers.
    .heartbeat(Duration::from_secs(10));
    let thread = editor_task_queue::spawn_service(description, move |task| {
        // Dropping the worker stops every effect, on a panic too.
        let mut worker = Worker::default();
        while !stopped.load(Ordering::Relaxed) {
            task.heartbeat();
            pass(&mut worker, &mut Machine, focused());
            std::thread::sleep(PASS);
        }
        worker.shutdown();
    })
    .map_err(|error| tracing::warn!(%error, "input: couldn't start the force feedback thread"))
    .ok();
    Running { stop, thread }
}

/// A session's hold on force feedback. The thread runs while any is alive;
/// the last one dropped stops every motor and forgets what was asked.
pub struct Forces(());

impl Forces {
    pub fn start() -> Self {
        let mut running = RUNNING.lock().unwrap_or_else(|p| p.into_inner());
        state().users += 1;
        if running.is_none() {
            *running = Some(spawn());
        }
        Forces(())
    }
}

impl Drop for Forces {
    fn drop(&mut self) {
        let mut running = RUNNING.lock().unwrap_or_else(|p| p.into_inner());
        {
            let mut state = state();
            state.users = state.users.saturating_sub(1);
            if state.users > 0 {
                return;
            }
            state.request = Request::default();
            state.beat = None;
            state.player = 1.0;
            state.active = false;
        }
        if let Some(mut running) = running.take() {
            running.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = running.thread.take() {
                let _ = thread.join();
            }
        }
    }
}
