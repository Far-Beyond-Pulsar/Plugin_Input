//! A wheel's motor on Windows, through DirectInput 8.
//!
//! Force feedback needs the device in exclusive mode, so this opens the wheel a
//! second time, apart from the non-exclusive reader, and only while a game is
//! asking for a force. Background mode: what happens out of focus is decided by
//! [`super::Worker`], which stops and releases.
//!
//! Each effect has a finite duration and is sent again while it is wanted, so
//! it ends by itself if this program stops running.
//!
//! The wheel's own settings (gain, centering) are left as they are.

use std::ffi::c_void;
use std::mem::size_of;
use std::time::Instant;

use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Foundation::HINSTANCE;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, GetForegroundWindow, GetWindowThreadProcessId, PeekMessageW,
    MSG, PM_REMOVE, WINDOW_EX_STYLE, WS_POPUP,
};

use super::{ForceDevice, Sent, Supports, WheelOutput, EFFECT_LIFETIME};
use crate::wheel::directinput::{
    direct_input, enumerate, identity, object_formats, text, Window, FORMAT_GUIDS, STATE_SIZE,
};

/// Whether a window of this program is in front.
pub fn focused() -> bool {
    // SAFETY: both calls take any window handle, a null one included.
    unsafe {
        let window = GetForegroundWindow();
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        process != 0 && process == GetCurrentProcessId()
    }
}

/// A hidden top-level window: exclusive access is refused to a message-only
/// one.
fn hidden_window() -> Option<Window> {
    // SAFETY: a window of the built-in `STATIC` class, never shown, with no
    // pointers of ours kept by it.
    let window = unsafe {
        let module = GetModuleHandleW(PCWSTR::null()).ok()?;
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("Pulsar force feedback"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(HINSTANCE(module.0)),
            None,
        )
    };
    window.ok().map(Window)
}

const NOMINAL: f32 = DI_FFNOMINALMAX as f32;

fn scaled(value: f32) -> i32 {
    (value.clamp(-1.0, 1.0) * NOMINAL) as i32
}

fn condition(limit: f32, stiffness: f32, center: f32) -> DICONDITION {
    DICONDITION {
        lOffset: scaled(center),
        lPositiveCoefficient: scaled(stiffness),
        lNegativeCoefficient: scaled(stiffness),
        dwPositiveSaturation: scaled(limit) as u32,
        dwNegativeSaturation: scaled(limit) as u32,
        lDeadBand: 0,
    }
}

/// Send one effect's parameters and (re)start it. `false` when refused.
///
/// # Safety
/// `specific` must be the structure `effect`'s type takes.
unsafe fn send<T>(effect: &IDirectInputEffect, specific: &mut T) -> bool {
    // The one axis of a wheel, by its offset in the data format (X is first).
    let mut axes = [0u32];
    let mut direction = [1i32];
    let mut parameters = DIEFFECT {
        dwSize: size_of::<DIEFFECT>() as u32,
        dwFlags: DIEFF_CARTESIAN | DIEFF_OBJECTOFFSETS,
        dwDuration: EFFECT_LIFETIME.as_micros() as u32,
        dwGain: DI_FFNOMINALMAX,
        dwTriggerButton: DIEB_NOTRIGGER,
        cAxes: 1,
        rgdwAxes: axes.as_mut_ptr(),
        rglDirection: direction.as_mut_ptr(),
        cbTypeSpecificParams: size_of::<T>() as u32,
        lpvTypeSpecificParams: (specific as *mut T).cast::<c_void>(),
        ..Default::default()
    };
    // SAFETY: the structure and what it points to live for the call.
    unsafe {
        effect
            .SetParameters(
                &mut parameters,
                DIEP_DURATION | DIEP_TYPESPECIFICPARAMS | DIEP_START,
            )
            .is_ok()
    }
}

/// Create a silent effect of `guid`, or `None` when the device cannot play it.
///
/// # Safety
/// `specific` must be the structure `guid`'s type takes.
unsafe fn create<T>(
    device: &IDirectInputDevice8W,
    guid: &GUID,
    specific: &mut T,
) -> Option<IDirectInputEffect> {
    let mut axes = [0u32];
    let mut direction = [1i32];
    let mut parameters = DIEFFECT {
        dwSize: size_of::<DIEFFECT>() as u32,
        dwFlags: DIEFF_CARTESIAN | DIEFF_OBJECTOFFSETS,
        dwDuration: EFFECT_LIFETIME.as_micros() as u32,
        dwGain: DI_FFNOMINALMAX,
        dwTriggerButton: DIEB_NOTRIGGER,
        cAxes: 1,
        rgdwAxes: axes.as_mut_ptr(),
        rglDirection: direction.as_mut_ptr(),
        cbTypeSpecificParams: size_of::<T>() as u32,
        lpvTypeSpecificParams: (specific as *mut T).cast::<c_void>(),
        ..Default::default()
    };
    let mut effect: Option<IDirectInputEffect> = None;
    // SAFETY: the structure and what it points to live for the call.
    unsafe {
        device
            .CreateEffect(guid, &mut parameters, &mut effect, None)
            .ok()?;
    }
    effect
}

struct Wheel {
    device: IDirectInputDevice8W,
    name: String,
    constant: Option<IDirectInputEffect>,
    spring: Option<IDirectInputEffect>,
    damper: Option<IDirectInputEffect>,
    vibration: Option<IDirectInputEffect>,
    sent_constant: Sent<f32>,
    sent_spring: Sent<(f32, f32, f32)>,
    sent_damper: Sent<(f32, f32)>,
    sent_vibration: Sent<(f32, f32)>,
    began: Instant,
    failures: u32,
    _window: Window,
}

fn halt<T: PartialEq + Copy>(effect: &Option<IDirectInputEffect>, sent: &mut Sent<T>) {
    if sent.is_on() {
        if let Some(effect) = effect {
            // SAFETY: a live effect.
            let _ = unsafe { effect.Stop() };
        }
        sent.forget();
    }
}

impl ForceDevice for Wheel {
    fn name(&self) -> &str {
        &self.name
    }

    fn supports(&self) -> Supports {
        Supports {
            constant: self.constant.is_some(),
            spring: self.spring.is_some(),
            damper: self.damper.is_some(),
            vibration: self.vibration.is_some(),
        }
    }

    fn play(&mut self, output: &WheelOutput, now: Instant) -> bool {
        let mut ok = true;
        if output.constant == 0.0 {
            halt(&self.constant, &mut self.sent_constant);
        } else if let Some(effect) = &self.constant {
            if self.sent_constant.due(output.constant, now) {
                // DirectInput's direction is where a force comes from, so a
                // push to the right is negative.
                let mut force = DICONSTANTFORCE {
                    lMagnitude: -scaled(output.constant),
                };
                // SAFETY: `constant` was made with the constant-force GUID, which takes this
                // structure.
                ok &= unsafe { send(effect, &mut force) };
                self.sent_constant.record(output.constant, now);
            }
        }
        if output.spring == 0.0 {
            halt(&self.spring, &mut self.sent_spring);
        } else if let Some(effect) = &self.spring {
            let value = (output.spring, output.spring_stiffness, output.center);
            if self.sent_spring.due(value, now) {
                let mut spring = condition(value.0, value.1, value.2);
                // SAFETY: `spring` was made with the spring GUID, which takes a condition.
                ok &= unsafe { send(effect, &mut spring) };
                self.sent_spring.record(value, now);
            }
        }
        if output.damper == 0.0 {
            halt(&self.damper, &mut self.sent_damper);
        } else if let Some(effect) = &self.damper {
            let value = (output.damper, output.damper_stiffness);
            if self.sent_damper.due(value, now) {
                let mut damper = condition(value.0, value.1, 0.0);
                // SAFETY: `damper` was made with the damper GUID, which takes a condition.
                ok &= unsafe { send(effect, &mut damper) };
                self.sent_damper.record(value, now);
            }
        }
        if output.vibration == 0.0 {
            halt(&self.vibration, &mut self.sent_vibration);
        } else if let Some(effect) = &self.vibration {
            let value = (output.vibration, output.frequency);
            if self.sent_vibration.due(value, now) {
                let period = (1_000_000.0 / output.frequency) as u32;
                // Restarting keeps the wave where it was.
                let into = now.saturating_duration_since(self.began).as_micros() as u64;
                let phase = (into % u64::from(period)) * 36_000 / u64::from(period);
                let mut wave = DIPERIODIC {
                    dwMagnitude: scaled(output.vibration) as u32,
                    lOffset: 0,
                    dwPhase: phase as u32,
                    dwPeriod: period,
                };
                // SAFETY: `vibration` was made with a periodic GUID, which takes this structure.
                ok &= unsafe { send(effect, &mut wave) };
                self.sent_vibration.record(value, now);
            }
        }
        if ok {
            self.failures = 0;
            return true;
        }
        // Lost (unplugged, or another program took it): one more try.
        self.sent_constant.forget();
        self.sent_spring.forget();
        self.sent_damper.forget();
        self.sent_vibration.forget();
        self.failures += 1;
        // SAFETY: a live device.
        let again = unsafe { self.device.Acquire() }.is_ok();
        again && self.failures < 100
    }

    fn stop(&mut self) {
        halt(&self.constant, &mut self.sent_constant);
        halt(&self.spring, &mut self.sent_spring);
        halt(&self.damper, &mut self.sent_damper);
        halt(&self.vibration, &mut self.sent_vibration);
    }

    fn pump(&mut self) {
        // SAFETY: the messages of this thread's own hidden window.
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
    }
}

impl Drop for Wheel {
    fn drop(&mut self) {
        self.stop();
        // SAFETY: a live device; stopping what is already stopped is allowed.
        unsafe {
            let _ = self.device.SendForceFeedbackCommand(DISFFC_STOPALL);
            let _ = self.device.Unacquire();
        }
    }
}

fn open_one(input: &IDirectInput8W, instance: &DIDEVICEINSTANCEW, filter: &str) -> Option<Wheel> {
    identity(instance, filter)?;
    let window = hidden_window()?;
    // SAFETY: calls on live COM objects with structures of the sizes they say.
    unsafe {
        let mut device: Option<IDirectInputDevice8W> = None;
        input
            .CreateDevice(&instance.guidInstance, &mut device, None)
            .ok()?;
        let device = device?;
        let mut caps = DIDEVCAPS {
            dwSize: size_of::<DIDEVCAPS>() as u32,
            ..Default::default()
        };
        device.GetCapabilities(&mut caps).ok()?;
        if caps.dwFlags & DIDC_FORCEFEEDBACK == 0 {
            return None;
        }
        let guids = FORMAT_GUIDS;
        let mut formats = object_formats(&guids);
        let mut format = DIDATAFORMAT {
            dwSize: size_of::<DIDATAFORMAT>() as u32,
            dwObjSize: size_of::<DIOBJECTDATAFORMAT>() as u32,
            dwFlags: DIDF_ABSAXIS,
            dwDataSize: STATE_SIZE,
            dwNumObjs: formats.len() as u32,
            rgodf: formats.as_mut_ptr(),
        };
        device.SetDataFormat(&mut format).ok()?;
        device
            .SetCooperativeLevel(window.0, DISCL_BACKGROUND | DISCL_EXCLUSIVE)
            .ok()?;
        device.Acquire().ok()?;
        let constant = create(
            &device,
            &GUID_ConstantForce,
            &mut DICONSTANTFORCE { lMagnitude: 0 },
        );
        let spring = create(&device, &GUID_Spring, &mut condition(0.0, 0.0, 0.0));
        let damper = create(&device, &GUID_Damper, &mut condition(0.0, 0.0, 0.0));
        let vibration = create(
            &device,
            &GUID_Sine,
            &mut DIPERIODIC {
                dwMagnitude: 0,
                lOffset: 0,
                dwPhase: 0,
                dwPeriod: 50_000,
            },
        );
        Some(Wheel {
            device,
            name: text(&instance.tszProductName),
            constant,
            spring,
            damper,
            vibration,
            sent_constant: Sent::default(),
            sent_spring: Sent::default(),
            sent_damper: Sent::default(),
            sent_vibration: Sent::default(),
            began: Instant::now(),
            failures: 0,
            _window: window,
        })
    }
}

/// The first wheel with a motor that can be had.
pub fn open_wheel(filter: &str) -> Option<Box<dyn ForceDevice>> {
    let input = direct_input()?;
    let wheel = enumerate(&input)
        .iter()
        .find_map(|instance| open_one(&input, instance, filter))?;
    Some(Box::new(wheel))
}

/// Tests that move a real wheel. They run only when asked for twice:
/// `PULSAR_FFB_HARDWARE=1 cargo test -p input_plugin hardware -- --ignored --nocapture --test-threads=1`
#[cfg(test)]
mod hardware {
    use std::time::Duration;

    use super::*;
    use crate::ffb::{Devices, ForceConfig, Gate, Request, RumbleDevice, Vibration, Worker};
    use crate::wheel::{AxisId, Device};

    struct Real;

    impl Devices for Real {
        fn wheel(&mut self) -> Option<Box<dyn ForceDevice>> {
            let wheel = open_wheel("")?;
            println!("forces on {} {:?}", wheel.name(), wheel.supports());
            Some(wheel)
        }
        fn rumble(&mut self) -> Option<Box<dyn RumbleDevice>> {
            None
        }
    }

    fn steering(reader: &mut Box<dyn Device>) -> f32 {
        reader.read().expect("the wheel reads").axis(AxisId::X)
    }

    /// Play `request` for `time` through the worker, as a ticking game would;
    /// returns the steering at the end and the range it covered. The worker
    /// stops the motor when dropped, a panic included.
    fn play(
        worker: &mut Worker,
        reader: &mut Box<dyn Device>,
        mut request: Request,
        time: Duration,
    ) -> (f32, f32, f32) {
        let start = Instant::now();
        let (mut low, mut high) = (1.0f32, 0.0f32);
        let mut at = steering(reader);
        while start.elapsed() < time {
            let now = Instant::now();
            let gate = Gate {
                beat: Some(now),
                // A test has no window to be in front.
                focused: true,
                config: ForceConfig::default(),
                player: 1.0,
            };
            worker.pass(&mut Real, &mut request, gate, now);
            at = steering(reader);
            low = low.min(at);
            high = high.max(at);
            std::thread::sleep(Duration::from_millis(5));
        }
        (at, low, high)
    }

    #[test]
    #[ignore = "moves a real steering wheel"]
    fn hardware_wheel_plays_each_effect_gently() {
        if std::env::var_os("PULSAR_FFB_HARDWARE").is_none() {
            return;
        }
        let mut reader = crate::wheel::open_devices("")
            .into_iter()
            .next()
            .expect("a wheel");
        let mut worker = Worker::default();
        let still = Request::default();
        let ms = Duration::from_millis;
        let report = |what: &str, (end, low, high): (f32, f32, f32)| {
            println!("{what}: steering ends {end:.4}, range {low:.4}..{high:.4}");
        };
        let start = steering(&mut reader);
        println!("start: {start:.4} (0.5 is centred)");

        let right = Request {
            constant: 1.0,
            ..still
        };
        report(
            "constant right",
            play(&mut worker, &mut reader, right, ms(700)),
        );
        report("stopped", play(&mut worker, &mut reader, still, ms(400)));
        let left = Request {
            constant: -1.0,
            ..still
        };
        report(
            "constant left",
            play(&mut worker, &mut reader, left, ms(900)),
        );
        report("stopped", play(&mut worker, &mut reader, still, ms(400)));
        let spring = Request {
            spring: 1.0,
            ..still
        };
        report(
            "spring to centre",
            play(&mut worker, &mut reader, spring, ms(1500)),
        );
        let damper = Request {
            damper: 1.0,
            constant: 0.6,
            ..still
        };
        report(
            "damper with a push",
            play(&mut worker, &mut reader, damper, ms(500)),
        );
        report(
            "spring to centre",
            play(&mut worker, &mut reader, spring, ms(1200)),
        );
        let vibration = Request {
            vibration: Some(Vibration {
                strength: 1.0,
                frequency: 15.0,
                until: None,
            }),
            ..still
        };
        report(
            "vibration 15 Hz",
            play(&mut worker, &mut reader, vibration, ms(800)),
        );
        report("stopped", play(&mut worker, &mut reader, still, ms(500)));
    }

    #[test]
    #[ignore = "moves a real steering wheel"]
    fn hardware_effect_ends_by_itself_when_not_sent_again() {
        if std::env::var_os("PULSAR_FFB_HARDWARE").is_none() {
            return;
        }
        let input = direct_input().expect("DirectInput");
        let mut wheel = enumerate(&input)
            .iter()
            .find_map(|instance| open_one(&input, instance, ""))
            .expect("a wheel with a motor");
        let output = WheelOutput {
            constant: 0.2,
            ..WheelOutput::default()
        };
        assert!(wheel.play(&output, Instant::now()));
        let effect = wheel.constant.clone().expect("constant force");
        let playing = || {
            let mut status = 0;
            // SAFETY: a live effect and a place for its status.
            unsafe { effect.GetEffectStatus(&mut status) }.expect("status");
            status & DIEGES_PLAYING != 0
        };
        let before = playing();
        // Nothing sends it again, as after a freeze.
        std::thread::sleep(EFFECT_LIFETIME + Duration::from_millis(300));
        let after = playing();
        wheel.stop();
        println!("playing at first: {before}, after its lifetime: {after}");
        assert!(before && !after);
    }
}
