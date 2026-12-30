//! Force feedback: steering wheel motors and gamepad rumble.
//!
//! A wheel's motor can hurt, so everything here is built around stopping:
//!
//! * Strength is limited twice: the project's (`project.input`, low by
//!   default) and the player's (`force_feedback::set_player_strength`, which
//!   can only lower it). The forces of all effects together never ask for more
//!   than the product of the two ([`wheel_output`]).
//! * A game that stops ticking for [`STALL_AFTER`] gets silence, and so does a
//!   window that is not in front.
//! * Every effect sent to a device ends by itself after [`EFFECT_LIFETIME`]
//!   unless it is sent again, so a frozen or killed process cannot leave a
//!   force on.
//! * A force that starts, or comes back, fades in over [`RAMP`].
//! * The one exception is a crash [`Jolt`]: it has its own project strength,
//!   does not fade in, never lasts longer than [`JOLT_MAX`], dies away while
//!   it plays, and the next one waits [`JOLT_REST`], so it cannot be held on.
//!
//! This module decides what a device should play; [`Worker`] drives a
//! [`ForceDevice`] with it. Both are tested with mock devices. It depends on
//! nothing of the engine.

#[cfg(windows)]
pub mod directinput;
#[cfg(target_os = "linux")]
pub mod evdev;
mod worker;
#[cfg(windows)]
pub mod xinput;

use std::time::{Duration, Instant};

pub use worker::{Devices, Gate, Worker};

/// A game that has not ticked for this long plays nothing.
pub const STALL_AFTER: Duration = Duration::from_millis(250);
/// How long an effect lives on the device without being sent again.
pub const EFFECT_LIFETIME: Duration = Duration::from_millis(500);
/// How often an unchanged effect is sent again, well inside its lifetime.
pub const REFRESH_EVERY: Duration = Duration::from_millis(150);
/// How long forces take to reach full strength after silence.
pub const RAMP: Duration = Duration::from_millis(300);

/// The wheel strength of a project that sets none.
pub const DEFAULT_WHEEL_STRENGTH: f32 = 0.3;
/// The rumble strength of a project that sets none.
pub const DEFAULT_RUMBLE_STRENGTH: f32 = 0.6;

/// The crash strength of a project that sets none.
pub const DEFAULT_CRASH_STRENGTH: f32 = 0.6;
/// The longest a jolt lasts.
pub const JOLT_MAX: Duration = Duration::from_millis(400);
/// How long after a jolt ends before another may start.
pub const JOLT_REST: Duration = Duration::from_millis(300);
/// How fast a jolt shakes, Hz.
const JOLT_FREQUENCY: f32 = 30.0;

/// The vibration frequencies a wheel is asked for, in Hz.
pub const FREQUENCY: std::ops::RangeInclusive<f32> = 1.0..=200.0;

/// `value` in `min..=max`; 0 for what is not a number.
pub fn clean(value: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        0.0
    }
}

/// How strong a project lets forces be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ForceConfig {
    pub enabled: bool,
    /// 0 to 1 of what the wheel's motor can do.
    pub wheel_strength: f32,
    /// 0 to 1 of what a gamepad's motors can do.
    pub rumble_strength: f32,
    /// Flip the constant force, for a wheel whose driver pushes the other way.
    pub invert_constant: bool,
    /// 0 to 1 of what the wheel's motor can do, for a crash [`Jolt`] alone.
    pub crash_strength: f32,
}

impl Default for ForceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            wheel_strength: DEFAULT_WHEEL_STRENGTH,
            rumble_strength: DEFAULT_RUMBLE_STRENGTH,
            invert_constant: false,
            crash_strength: DEFAULT_CRASH_STRENGTH,
        }
    }
}

/// A vibration a game asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vibration {
    pub strength: f32,
    pub frequency: f32,
    pub until: Option<Instant>,
}

/// What a gamepad's two motors were asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rumble {
    /// The heavy, slow motor.
    pub low: f32,
    /// The light, fast one.
    pub high: f32,
    pub until: Option<Instant>,
}

/// A crash felt at the wheel: a kick to one side and a shake, both dying away.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Jolt {
    /// -1 (kick left) to 1 (kick right).
    pub force: f32,
    pub shake: f32,
    pub from: Instant,
    pub until: Instant,
}

/// What the game asks for. One of each effect at a time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Request {
    /// -1 (push left) to 1 (push right).
    pub constant: f32,
    /// A spring toward `center` (-1 to 1 of the wheel's travel), 0 to 1.
    pub spring: f32,
    pub center: f32,
    /// Resistance to turning, 0 to 1.
    pub damper: f32,
    pub vibration: Option<Vibration>,
    pub rumble: Option<Rumble>,
    pub jolt: Option<Jolt>,
    /// No jolt starts before this.
    pub jolt_rest: Option<Instant>,
}

impl Request {
    /// Forget vibrations and rumbles whose time is over.
    pub fn expire(&mut self, now: Instant) {
        let over = |until: Option<Instant>| until.is_some_and(|at| now >= at);
        if self.vibration.is_some_and(|v| over(v.until)) {
            self.vibration = None;
        }
        if self.rumble.is_some_and(|r| over(r.until)) {
            self.rumble = None;
        }
        if self.jolt.is_some_and(|j| now >= j.until) {
            self.jolt = None;
        }
    }

    /// Start a jolt of `seconds` (at most [`JOLT_MAX`]), unless one is playing
    /// or has only just ended.
    pub fn start_jolt(&mut self, force: f32, shake: f32, seconds: f64, now: Instant) -> bool {
        let force = clean(force, -1.0, 1.0);
        let shake = clean(shake, 0.0, 1.0);
        let asked = seconds.is_finite() && seconds > 0.0;
        if !asked || (force == 0.0 && shake == 0.0) || self.jolt_rest.is_some_and(|at| now < at) {
            return false;
        }
        let length = Duration::from_secs_f64(seconds.min(JOLT_MAX.as_secs_f64()));
        self.jolt = Some(Jolt {
            force,
            shake,
            from: now,
            until: now + length,
        });
        self.jolt_rest = Some(now + length + JOLT_REST);
        true
    }

    /// Whether anything is asked of a wheel.
    pub fn wants_wheel(&self) -> bool {
        self.constant != 0.0
            || self.spring > 0.0
            || self.damper > 0.0
            || self.vibration.is_some_and(|v| v.strength > 0.0)
            || self.jolt.is_some()
    }

    /// Forget every effect. The rest between jolts stays, so stopping is no
    /// way around it.
    pub fn clear(&mut self) {
        *self = Request {
            jolt_rest: self.jolt_rest,
            ..Request::default()
        };
    }

    pub fn clear_wheel(&mut self) {
        *self = Request {
            rumble: self.rumble,
            jolt_rest: self.jolt_rest,
            ..Request::default()
        };
    }
}

/// What a wheel should play now, within the limits.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelOutput {
    /// -1 to 1, right positive.
    pub constant: f32,
    /// The most force the spring may use.
    pub spring: f32,
    /// How stiff the spring is (the same whatever the strength limit).
    pub spring_stiffness: f32,
    pub center: f32,
    /// The most force the damper may use.
    pub damper: f32,
    pub damper_stiffness: f32,
    pub vibration: f32,
    pub frequency: f32,
}

impl WheelOutput {
    pub fn is_silent(&self) -> bool {
        self.constant == 0.0 && self.spring == 0.0 && self.damper == 0.0 && self.vibration == 0.0
    }
}

/// What gamepad motors should do now.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RumbleOutput {
    pub low: f32,
    pub high: f32,
}

/// `request` within `strength`. When the effects together ask for more than a
/// whole motor, all are scaled down alike, so their sum never exceeds
/// `strength`.
pub fn wheel_output(request: &Request, strength: f32) -> WheelOutput {
    let strength = clean(strength, 0.0, 1.0);
    let constant = clean(request.constant, -1.0, 1.0);
    let spring = clean(request.spring, 0.0, 1.0);
    let damper = clean(request.damper, 0.0, 1.0);
    let (vibration, frequency) = request.vibration.map_or((0.0, 0.0), |v| {
        (
            clean(v.strength, 0.0, 1.0),
            clean(v.frequency, *FREQUENCY.start(), *FREQUENCY.end()),
        )
    });
    let total = constant.abs() + spring + damper + vibration;
    let scale = strength / total.max(1.0);
    WheelOutput {
        constant: constant * scale,
        spring: spring * scale,
        spring_stiffness: if scale > 0.0 { spring } else { 0.0 },
        center: clean(request.center, -1.0, 1.0),
        damper: damper * scale,
        damper_stiffness: if scale > 0.0 { damper } else { 0.0 },
        vibration: vibration * scale,
        frequency,
    }
}

/// What a wheel plays during `jolt` at `now`, in place of everything else.
pub fn jolt_output(jolt: &Jolt, strength: f32, now: Instant) -> WheelOutput {
    let length = jolt
        .until
        .saturating_duration_since(jolt.from)
        .as_secs_f32();
    let done = now.saturating_duration_since(jolt.from).as_secs_f32() / length.max(1e-3);
    if done >= 1.0 {
        return WheelOutput::default();
    }
    let total = jolt.force.abs() + jolt.shake;
    // Full at the hit, a third of it left at the end.
    let scale = clean(strength, 0.0, 1.0) * (1.0 - 0.67 * done) / total.max(1.0);
    WheelOutput {
        constant: jolt.force * scale,
        vibration: jolt.shake * scale,
        frequency: JOLT_FREQUENCY,
        ..WheelOutput::default()
    }
}

pub fn rumble_output(request: &Request, strength: f32) -> RumbleOutput {
    let strength = clean(strength, 0.0, 1.0);
    request
        .rumble
        .map_or_else(RumbleOutput::default, |r| RumbleOutput {
            low: clean(r.low, 0.0, 1.0) * strength,
            high: clean(r.high, 0.0, 1.0) * strength,
        })
}

/// Which effects a device can play.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Supports {
    pub constant: bool,
    pub spring: bool,
    pub damper: bool,
    pub vibration: bool,
}

/// A wheel's motor.
pub trait ForceDevice {
    fn name(&self) -> &str;
    fn supports(&self) -> Supports;
    /// Make the device play `output`. Called every few milliseconds; the
    /// device sends only what changed, and each effect again every
    /// [`REFRESH_EVERY`]. `false` once the device is gone.
    fn play(&mut self, output: &WheelOutput, now: Instant) -> bool;
    /// Stop every effect now.
    fn stop(&mut self);
    /// Whatever the platform needs done regularly (window messages).
    fn pump(&mut self) {}
}

/// Gamepads' motors.
pub trait RumbleDevice {
    /// `false` when there is no gamepad to rumble, which ends the request: a
    /// pad plugged back in does not start shaking by itself.
    fn play(&mut self, output: RumbleOutput, now: Instant) -> bool;
    fn stop(&mut self);
}

/// Whether to send `value` again: it changed, or it is about to run out.
#[derive(Clone, Copy, Debug)]
pub struct Sent<T>(Option<(T, Instant)>);

impl<T> Default for Sent<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: PartialEq + Copy> Sent<T> {
    pub fn due(&self, value: T, now: Instant) -> bool {
        self.0.is_none_or(|(last, at)| {
            last != value || now.saturating_duration_since(at) >= REFRESH_EVERY
        })
    }

    pub fn record(&mut self, value: T, now: Instant) {
        self.0 = Some((value, now));
    }

    pub fn forget(&mut self) {
        self.0 = None;
    }

    pub fn is_on(&self) -> bool {
        self.0.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn everything() -> Request {
        Request {
            constant: -1.0,
            spring: 1.0,
            damper: 1.0,
            vibration: Some(Vibration {
                strength: 1.0,
                frequency: 1e9,
                until: None,
            }),
            ..Request::default()
        }
    }

    #[test]
    fn the_effects_together_never_exceed_the_strength() {
        let out = wheel_output(&everything(), 0.3);
        let total = out.constant.abs() + out.spring + out.damper + out.vibration;
        assert!(total <= 0.3 + 1e-6, "{total}");
        assert_eq!(out.frequency, *FREQUENCY.end());
    }

    #[test]
    fn a_small_request_is_only_scaled_by_the_strength() {
        let request = Request {
            constant: 0.5,
            ..Request::default()
        };
        assert_eq!(wheel_output(&request, 0.5).constant, 0.25);
    }

    #[test]
    fn nonsense_is_silence_and_too_much_is_clamped() {
        let request = Request {
            constant: f32::NAN,
            spring: f32::INFINITY,
            damper: -3.0,
            ..Request::default()
        };
        assert!(wheel_output(&request, 1.0).is_silent());
        let big = Request {
            constant: 50.0,
            ..Request::default()
        };
        assert_eq!(wheel_output(&big, 7.0).constant, 1.0);
        assert!(wheel_output(&big, f32::NAN).is_silent());
    }

    #[test]
    fn the_default_strength_is_gentle() {
        let config = ForceConfig::default();
        assert!(config.wheel_strength <= 0.35);
        let big = Request {
            constant: 1.0,
            ..Request::default()
        };
        assert_eq!(
            wheel_output(&big, config.wheel_strength).constant,
            DEFAULT_WHEEL_STRENGTH
        );
    }

    #[test]
    fn a_jolt_is_strong_short_and_cannot_be_held_on() {
        let now = Instant::now();
        let ms = Duration::from_millis;
        let mut request = Request::default();
        assert!(request.start_jolt(-1.0, 1.0, 60.0, now));
        let jolt = request.jolt.unwrap();
        assert_eq!(jolt.until - jolt.from, JOLT_MAX);
        let first = jolt_output(&jolt, 0.95, now);
        assert!(first.constant < -0.4);
        assert!((first.constant.abs() + first.vibration - 0.95).abs() < 1e-5);
        assert!(jolt_output(&jolt, 0.95, now + ms(300)).constant.abs() < first.constant.abs());
        assert!(jolt_output(&jolt, 0.95, now + JOLT_MAX).is_silent());
        // Asking again all the while changes nothing.
        assert!(!request.start_jolt(1.0, 1.0, 0.3, now + ms(100)));
        request.expire(now + JOLT_MAX);
        assert!(!request.wants_wheel());
        assert!(!request.start_jolt(1.0, 1.0, 0.3, now + JOLT_MAX));
        assert!(request.start_jolt(1.0, 0.0, 0.3, now + JOLT_MAX + JOLT_REST));
        // Stopping everything does not open the way to another at once.
        request.clear();
        assert!(!request.wants_wheel());
        assert!(!request.start_jolt(1.0, 0.0, 0.3, now + JOLT_MAX + JOLT_REST));
    }

    #[test]
    fn a_timed_vibration_ends() {
        let now = Instant::now();
        let mut request = Request {
            vibration: Some(Vibration {
                strength: 1.0,
                frequency: 30.0,
                until: Some(now + Duration::from_secs(1)),
            }),
            ..Request::default()
        };
        request.expire(now);
        assert!(request.wants_wheel());
        request.expire(now + Duration::from_secs(1));
        assert!(!request.wants_wheel());
    }

    #[test]
    fn an_effect_is_sent_again_before_it_runs_out() {
        assert!(REFRESH_EVERY * 2 < EFFECT_LIFETIME);
        let now = Instant::now();
        let mut sent = Sent::default();
        assert!(sent.due(1, now));
        sent.record(1, now);
        assert!(!sent.due(1, now + Duration::from_millis(10)));
        assert!(sent.due(2, now));
        assert!(sent.due(1, now + REFRESH_EVERY));
    }
}
