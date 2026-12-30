//! What the force feedback thread does each pass, apart from the thread.

use std::time::{Duration, Instant};

use super::{
    rumble_output, wheel_output, ForceConfig, ForceDevice, Request, RumbleDevice, RumbleOutput,
    WheelOutput, RAMP, STALL_AFTER,
};

/// How often a wheel that could not be opened is tried again.
const RETRY: Duration = Duration::from_secs(2);
/// A wheel nothing is asked of for this long is let go, so another program can
/// use its motor.
const RELEASE_AFTER: Duration = Duration::from_secs(2);

/// Where the worker gets its devices; a test's gives mocks.
pub trait Devices {
    /// The wheel with a motor, if one is attached.
    fn wheel(&mut self) -> Option<Box<dyn ForceDevice>>;
    fn rumble(&mut self) -> Option<Box<dyn RumbleDevice>>;
}

/// What the game and the machine say right now.
#[derive(Clone, Copy, Debug)]
pub struct Gate {
    /// When the game last ticked; `None` while it is paused or in a menu.
    pub beat: Option<Instant>,
    /// A window of this program is in front.
    pub focused: bool,
    pub config: ForceConfig,
    /// The player's own strength, 0 to 1.
    pub player: f32,
}

impl Gate {
    pub fn open(&self, now: Instant) -> bool {
        self.config.enabled
            && self.focused
            && self
                .beat
                .is_some_and(|at| now.saturating_duration_since(at) < STALL_AFTER)
    }
}

/// How far a force that began at `since` has faded in.
fn ramp(since: Instant, now: Instant) -> f32 {
    (now.saturating_duration_since(since).as_secs_f32() / RAMP.as_secs_f32()).min(1.0)
}

#[derive(Default)]
pub struct Worker {
    wheel: Option<Box<dyn ForceDevice>>,
    rumble: Option<Box<dyn RumbleDevice>>,
    tried: Option<Instant>,
    idle_since: Option<Instant>,
    playing_since: Option<Instant>,
}

impl Worker {
    /// One pass. A wheel is opened only once something is asked of it.
    pub fn pass(
        &mut self,
        devices: &mut dyn Devices,
        request: &mut Request,
        gate: Gate,
        now: Instant,
    ) {
        request.expire(now);
        let open = gate.open(now);
        self.pass_wheel(devices, request, &gate, open, now);
        self.pass_rumble(devices, request, &gate, open, now);
    }

    fn pass_wheel(
        &mut self,
        devices: &mut dyn Devices,
        request: &mut Request,
        gate: &Gate,
        open: bool,
        now: Instant,
    ) {
        let strength = gate.config.wheel_strength * gate.player;
        let crash = gate.config.crash_strength * gate.player;
        let jolting = crash > 0.0 && request.jolt.is_some();
        let wanted = open && (jolting || !wheel_output(request, strength).is_silent());
        if !wanted {
            self.playing_since = None;
            let Some(wheel) = self.wheel.as_mut() else {
                return;
            };
            wheel.pump();
            wheel.stop();
            let since = *self.idle_since.get_or_insert(now);
            // Out of front, give the motor back at once.
            if !gate.focused || now.saturating_duration_since(since) >= RELEASE_AFTER {
                self.wheel = None;
                self.idle_since = None;
                self.tried = None;
            }
            return;
        }
        self.idle_since = None;
        if self.wheel.is_none() {
            if self
                .tried
                .is_some_and(|at| now.saturating_duration_since(at) < RETRY)
            {
                return;
            }
            self.tried = Some(now);
            self.wheel = devices.wheel();
            self.playing_since = None;
        }
        let Some(wheel) = self.wheel.as_mut() else {
            return;
        };
        let since = *self.playing_since.get_or_insert(now);
        let mut output = match request.jolt.filter(|_| jolting) {
            // A hit does not fade in.
            Some(jolt) => super::jolt_output(&jolt, crash, now),
            None => wheel_output(request, strength * ramp(since, now)),
        };
        if gate.config.invert_constant {
            output.constant = -output.constant;
        }
        wheel.pump();
        let alive = if output.is_silent() {
            // The first instant of the fade in.
            true
        } else {
            wheel.play(&output, now)
        };
        if !alive {
            tracing::info!("input: the force feedback wheel is gone");
            self.wheel = None;
            self.playing_since = None;
            // A wheel plugged back in must not start pushing by itself.
            request.clear_wheel();
        }
    }

    fn pass_rumble(
        &mut self,
        devices: &mut dyn Devices,
        request: &mut Request,
        gate: &Gate,
        open: bool,
        now: Instant,
    ) {
        let output = if open {
            rumble_output(request, gate.config.rumble_strength * gate.player)
        } else {
            RumbleOutput::default()
        };
        if output == RumbleOutput::default() {
            if let Some(mut rumble) = self.rumble.take() {
                rumble.stop();
            }
            return;
        }
        if self.rumble.is_none() {
            self.rumble = devices.rumble();
        }
        if let Some(rumble) = self.rumble.as_mut() {
            if !rumble.play(output, now) {
                self.rumble = None;
                request.rumble = None;
            }
        }
    }

    /// What the wheel was last given, for diagnostics: its name.
    pub fn wheel_name(&self) -> Option<&str> {
        self.wheel.as_ref().map(|w| w.name())
    }

    /// Stop everything and let the devices go.
    pub fn shutdown(&mut self) {
        if let Some(mut wheel) = self.wheel.take() {
            wheel.stop();
        }
        if let Some(mut rumble) = self.rumble.take() {
            rumble.stop();
        }
        self.playing_since = None;
    }

    /// Whether it has a wheel open.
    pub fn is_holding_a_wheel(&self) -> bool {
        self.wheel.is_some()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::ffb::{Rumble, Supports, DEFAULT_WHEEL_STRENGTH};

    /// The silence a mock compares with.
    const SILENCE: WheelOutput = WheelOutput {
        constant: 0.0,
        spring: 0.0,
        spring_stiffness: 0.0,
        center: 0.0,
        damper: 0.0,
        damper_stiffness: 0.0,
        vibration: 0.0,
        frequency: 0.0,
    };

    #[derive(Default)]
    struct Log {
        /// What the motor is doing now.
        wheel: WheelOutput,
        rumble: RumbleOutput,
        opened: usize,
        gone: bool,
        rumble_gone: bool,
        dropped: usize,
    }

    struct Mock(Arc<Mutex<Log>>);

    impl ForceDevice for Mock {
        fn name(&self) -> &str {
            "Mock wheel"
        }
        fn supports(&self) -> Supports {
            Supports {
                constant: true,
                spring: true,
                damper: true,
                vibration: true,
            }
        }
        fn play(&mut self, output: &WheelOutput, _: Instant) -> bool {
            let mut log = self.0.lock().unwrap();
            if log.gone {
                return false;
            }
            log.wheel = *output;
            true
        }
        fn stop(&mut self) {
            self.0.lock().unwrap().wheel = SILENCE;
        }
    }

    impl Drop for Mock {
        fn drop(&mut self) {
            self.0.lock().unwrap().dropped += 1;
        }
    }

    impl RumbleDevice for Mock {
        fn play(&mut self, output: RumbleOutput, _: Instant) -> bool {
            let mut log = self.0.lock().unwrap();
            if log.rumble_gone {
                // An unplugged pad's motors are off.
                log.rumble = RumbleOutput::default();
                return false;
            }
            log.rumble = output;
            true
        }
        fn stop(&mut self) {
            self.0.lock().unwrap().rumble = RumbleOutput::default();
        }
    }

    struct Mocks(Arc<Mutex<Log>>);

    impl Devices for Mocks {
        fn wheel(&mut self) -> Option<Box<dyn ForceDevice>> {
            self.0.lock().unwrap().opened += 1;
            Some(Box::new(Mock(self.0.clone())))
        }
        fn rumble(&mut self) -> Option<Box<dyn RumbleDevice>> {
            Some(Box::new(Mock(self.0.clone())))
        }
    }

    struct Rig {
        worker: Worker,
        devices: Mocks,
        log: Arc<Mutex<Log>>,
        request: Request,
        now: Instant,
        focused: bool,
    }

    impl Rig {
        fn new() -> Self {
            let log: Arc<Mutex<Log>> = Arc::default();
            Self {
                worker: Worker::default(),
                devices: Mocks(log.clone()),
                log,
                request: Request::default(),
                now: Instant::now(),
                focused: true,
            }
        }

        /// Passes over `time`, the game ticking when `ticking`.
        fn run(&mut self, time: Duration, ticking: Option<Instant>) {
            let end = self.now + time;
            while self.now < end {
                self.now += Duration::from_millis(5);
                let gate = Gate {
                    beat: ticking.map(|_| self.now),
                    focused: self.focused,
                    config: ForceConfig::default(),
                    player: 1.0,
                };
                self.worker
                    .pass(&mut self.devices, &mut self.request, gate, self.now);
            }
        }

        fn play(&mut self, time: Duration) {
            let now = self.now;
            self.run(time, Some(now));
        }

        fn force(&self) -> f32 {
            self.log.lock().unwrap().wheel.constant
        }
    }

    const SECOND: Duration = Duration::from_secs(1);

    fn pushing() -> Rig {
        let mut rig = Rig::new();
        rig.request.constant = 1.0;
        rig.play(SECOND);
        assert_eq!(rig.force(), DEFAULT_WHEEL_STRENGTH);
        rig
    }

    #[test]
    fn the_wheel_is_not_touched_until_something_is_asked() {
        let mut rig = Rig::new();
        rig.play(SECOND);
        assert_eq!(rig.log.lock().unwrap().opened, 0);
    }

    #[test]
    fn a_force_fades_in() {
        let mut rig = Rig::new();
        rig.request.constant = 1.0;
        rig.play(Duration::from_millis(50));
        assert!(rig.force() > 0.0 && rig.force() < DEFAULT_WHEEL_STRENGTH / 3.0);
    }

    #[test]
    fn a_crash_jolt_goes_past_the_wheel_strength_at_once_and_ends() {
        let mut rig = Rig::new();
        rig.request.start_jolt(1.0, 0.0, 0.3, rig.now);
        rig.play(Duration::from_millis(10));
        assert!(rig.force() > 0.5, "{}", rig.force());
        rig.play(SECOND);
        assert!(!rig.request.wants_wheel());
    }

    #[test]
    fn a_stalled_game_stops_a_jolt_too() {
        let mut rig = Rig::new();
        rig.request.start_jolt(1.0, 1.0, 0.4, rig.now);
        rig.play(Duration::from_millis(10));
        rig.run(Duration::from_millis(20), None);
        assert_eq!(rig.force(), 0.0);
    }

    #[test]
    fn a_stalled_game_leaves_no_force_on() {
        let mut rig = pushing();
        let last = rig.now;
        // No more ticks: the last beat stays where it was.
        while rig.now < last + STALL_AFTER + Duration::from_millis(10) {
            rig.now += Duration::from_millis(5);
            let gate = Gate {
                beat: Some(last),
                focused: true,
                config: ForceConfig::default(),
                player: 1.0,
            };
            rig.worker
                .pass(&mut rig.devices, &mut rig.request, gate, rig.now);
        }
        assert_eq!(rig.force(), 0.0);
    }

    #[test]
    fn pause_stops_at_once_and_play_fades_back_in() {
        let mut rig = pushing();
        rig.run(Duration::from_millis(10), None);
        assert_eq!(rig.force(), 0.0);
        rig.play(Duration::from_millis(20));
        assert!(rig.force() < DEFAULT_WHEEL_STRENGTH / 2.0);
    }

    #[test]
    fn losing_focus_stops_and_gives_the_motor_back() {
        let mut rig = pushing();
        rig.focused = false;
        rig.play(Duration::from_millis(10));
        assert_eq!(rig.force(), 0.0);
        assert!(!rig.worker.is_holding_a_wheel());
    }

    #[test]
    fn a_lost_wheel_does_not_start_again_by_itself() {
        let mut rig = pushing();
        rig.log.lock().unwrap().gone = true;
        rig.play(Duration::from_millis(10));
        assert!(!rig.request.wants_wheel());
        rig.log.lock().unwrap().gone = false;
        rig.play(SECOND * 3);
        assert_eq!(rig.log.lock().unwrap().opened, 1);
    }

    #[test]
    fn a_disconnected_pad_stops_rumbling_and_does_not_start_again() {
        let mut rig = Rig::new();
        rig.request.rumble = Some(Rumble {
            low: 1.0,
            high: 1.0,
            until: None,
        });
        rig.play(Duration::from_millis(10));
        assert!(rig.log.lock().unwrap().rumble.low > 0.0);
        rig.log.lock().unwrap().rumble_gone = true;
        rig.play(Duration::from_millis(10));
        assert!(rig.request.rumble.is_none());
        rig.log.lock().unwrap().rumble_gone = false;
        rig.play(SECOND);
        assert_eq!(rig.log.lock().unwrap().rumble, RumbleOutput::default());
    }

    #[test]
    fn stop_all_stops_and_an_idle_wheel_is_let_go() {
        let mut rig = pushing();
        rig.request = Request::default();
        rig.play(Duration::from_millis(10));
        assert_eq!(rig.force(), 0.0);
        rig.play(RELEASE_AFTER);
        assert!(!rig.worker.is_holding_a_wheel());
    }

    #[test]
    fn ending_stops_every_motor() {
        let mut rig = pushing();
        rig.request.rumble = Some(Rumble {
            low: 1.0,
            high: 1.0,
            until: None,
        });
        rig.play(Duration::from_millis(10));
        assert!(rig.log.lock().unwrap().rumble.low > 0.0);
        rig.worker.shutdown();
        let log = rig.log.lock().unwrap();
        assert_eq!(log.wheel, SILENCE);
        assert_eq!(log.rumble, RumbleOutput::default());
    }
}
