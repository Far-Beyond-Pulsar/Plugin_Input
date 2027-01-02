//! Game controllers.
//!
//! Controllers are read on a thread of their own, because polling a device
//! can block and must not cost the game a frame. The thread turns what the
//! controllers report into [`Pad`] changes and leaves them in a queue; the
//! game thread takes them each frame and feeds them to the key state.
//!
//! Every connected controller drives the same keys (the last to change
//! wins), which is what a single-player game wants. What each one holds is
//! kept apart: when one lets go of a control, or is unplugged, a control
//! another still holds stays held, at that controller's value. There is no
//! player index, so local multiplayer with a device per player is not
//! supported.
//!
//! Without the `gamepad` feature this is an empty stand-in.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

use crate::keys::Pad;
use crate::runtime::raw::RawInput;

/// One change of one control.
pub type PadChange = (Pad, f32);

/// Feed `changes` to `raw`.
pub fn apply(raw: &mut RawInput, changes: impl IntoIterator<Item = PadChange>) {
    for (pad, value) in changes {
        raw.pad(pad, value);
    }
}

#[cfg(feature = "gamepad")]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use gilrs::{Axis, Button, EventType, Gilrs, GilrsBuilder};

    use super::{Pad, PadChange};

    /// How long the thread waits for a report before checking whether to stop.
    const WAIT: Duration = Duration::from_millis(10);
    /// Changes kept for a frame the game has not collected yet.
    const MAX_QUEUED: usize = 4096;

    /// The system's controllers, or `None` when it cannot report them.
    ///
    /// Without gilrs's force feedback: we play no effect, and its thread goes
    /// on for the rest of the process once started, for every `Gilrs` made.
    fn open() -> Option<Gilrs> {
        match GilrsBuilder::new().with_force_feedback(false).build() {
            Ok(gilrs) | Err(gilrs::Error::NotImplemented(gilrs)) => Some(gilrs),
            Err(error) => {
                tracing::warn!(%error, "input: controllers are unavailable");
                None
            }
        }
    }

    /// Controllers no session reads at the moment. Except on Windows, gilrs
    /// looks for controllers being plugged in on a thread it never ends, one
    /// for every `Gilrs` made, so an ended session leaves its own to the next.
    #[cfg(not(windows))]
    mod idle {
        use super::{open, Gilrs, Mutex};

        static IDLE: Mutex<Vec<Gilrs>> = Mutex::new(Vec::new());

        pub fn take() -> Option<Gilrs> {
            let idle = IDLE.lock().unwrap_or_else(|p| p.into_inner()).pop();
            let Some(mut gilrs) = idle else {
                return open();
            };
            // What happened while nobody read is no input of this session.
            while gilrs.next_event().is_some() {}
            Some(gilrs)
        }

        pub fn put(gilrs: Gilrs) {
            IDLE.lock().unwrap_or_else(|p| p.into_inner()).push(gilrs);
        }
    }

    /// On Windows gilrs ends its thread with the `Gilrs`.
    #[cfg(windows)]
    mod idle {
        pub(super) use super::open as take;

        pub fn put(gilrs: super::Gilrs) {
            drop(gilrs);
        }
    }

    /// The controller thread and its queue.
    pub struct Gamepads {
        queue: Arc<Mutex<Vec<PadChange>>>,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    /// The control a gilrs button is, if it is one we expose. Analog
    /// triggers are reported separately as values.
    pub fn button(button: Button) -> Option<Pad> {
        Some(match button {
            Button::South => Pad::FaceBottom,
            Button::East => Pad::FaceRight,
            Button::West => Pad::FaceLeft,
            Button::North => Pad::FaceTop,
            Button::LeftTrigger => Pad::LeftShoulder,
            Button::RightTrigger => Pad::RightShoulder,
            Button::LeftTrigger2 => Pad::LeftTrigger,
            Button::RightTrigger2 => Pad::RightTrigger,
            Button::Select => Pad::Select,
            Button::Start => Pad::Start,
            Button::Mode => Pad::Mode,
            Button::LeftThumb => Pad::LeftThumb,
            Button::RightThumb => Pad::RightThumb,
            Button::DPadUp => Pad::DpadUp,
            Button::DPadDown => Pad::DpadDown,
            Button::DPadLeft => Pad::DpadLeft,
            Button::DPadRight => Pad::DpadRight,
            _ => return None,
        })
    }

    pub fn axis(axis: Axis) -> Option<Pad> {
        Some(match axis {
            Axis::LeftStickX => Pad::LeftStickX,
            Axis::LeftStickY => Pad::LeftStickY,
            Axis::RightStickX => Pad::RightStickX,
            Axis::RightStickY => Pad::RightStickY,
            _ => return None,
        })
    }

    fn is_analog_trigger(pad: Pad) -> bool {
        matches!(pad, Pad::LeftTrigger | Pad::RightTrigger)
    }

    /// What a controller reported, without gilrs's bookkeeping.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Report {
        Pressed(Button),
        Released(Button),
        Changed(Button, f32),
        Axis(Axis, f32),
        Disconnected,
    }

    fn report_of(event: &EventType) -> Option<Report> {
        Some(match *event {
            EventType::ButtonPressed(b, _) => Report::Pressed(b),
            EventType::ButtonReleased(b, _) => Report::Released(b),
            EventType::ButtonChanged(b, v, _) => Report::Changed(b, v),
            EventType::AxisChanged(a, v, _) => Report::Axis(a, v),
            EventType::Disconnected => Report::Disconnected,
            _ => return None,
        })
    }

    /// What one report changes.
    pub fn changes_of(report: Report) -> Vec<PadChange> {
        match report {
            Report::Pressed(b) => button(b)
                .filter(|p| !is_analog_trigger(*p))
                .map(|p| vec![(p, 1.0)])
                .unwrap_or_default(),
            Report::Released(b) => button(b)
                .filter(|p| !is_analog_trigger(*p))
                .map(|p| vec![(p, 0.0)])
                .unwrap_or_default(),
            // Triggers report how far they are pulled as a button's value.
            Report::Changed(b, value) => button(b)
                .filter(|p| is_analog_trigger(*p))
                .map(|p| vec![(p, value)])
                .unwrap_or_default(),
            Report::Axis(a, value) => axis(a).map(|p| vec![(p, value)]).unwrap_or_default(),
            // What it lets go of depends on what it held: see [`Held`].
            Report::Disconnected => Vec::new(),
        }
    }

    /// What each connected controller holds, so that one cannot let go of
    /// another's controls. `K` names a controller. Entries are the controls
    /// that are off rest, the last to change at the end.
    pub struct Held<K>(Vec<(K, Pad, f32)>);

    impl<K> Default for Held<K> {
        fn default() -> Self {
            Self(Vec::new())
        }
    }

    impl<K: Copy + PartialEq> Held<K> {
        /// What the controllers together make of one report of controller `id`:
        /// only the controls that read differently for it.
        pub fn apply(&mut self, id: K, report: Report) -> Vec<PadChange> {
            let changes: Vec<PadChange> = if report == Report::Disconnected {
                self.0
                    .iter()
                    .filter(|(k, _, _)| *k == id)
                    .map(|(_, control, _)| (*control, 0.0))
                    .collect()
            } else {
                changes_of(report)
            };
            changes
                .into_iter()
                .filter_map(|(control, value)| self.set(id, control, value))
                .collect()
        }

        /// The value of the controller that changed `control` last, of those
        /// still holding it.
        fn reading(&self, control: Pad) -> f32 {
            self.0
                .iter()
                .rev()
                .find(|(_, c, _)| *c == control)
                .map_or(0.0, |(_, _, value)| *value)
        }

        fn set(&mut self, id: K, control: Pad, value: f32) -> Option<PadChange> {
            let before = self.reading(control);
            self.0.retain(|(k, c, _)| !(*k == id && *c == control));
            if value != 0.0 {
                self.0.push((id, control, value));
            }
            let after = self.reading(control);
            (after != before).then_some((control, after))
        }
    }

    impl Gamepads {
        /// Start reading controllers. If the system has no controller
        /// support the result simply never reports anything.
        pub fn spawn() -> Self {
            let queue: Arc<Mutex<Vec<PadChange>>> = Arc::default();
            let stop = Arc::new(AtomicBool::new(false));
            let (q, s) = (queue.clone(), stop.clone());
            let thread = std::thread::Builder::new()
                .name("Pulsar-Gamepad".into())
                .spawn(move || {
                    let Some(mut gilrs) = idle::take() else {
                        return;
                    };
                    let mut held = Held::default();
                    while !s.load(Ordering::Relaxed) {
                        let Some(event) = gilrs.next_event_blocking(Some(WAIT)) else {
                            continue;
                        };
                        // A steering wheel is read on its own thread, not as a pad.
                        let wheel = gilrs.connected_gamepad(event.id).is_some_and(|pad| {
                            pad.vendor_id()
                                .zip(pad.product_id())
                                .is_some_and(|(v, p)| super::super::wheel::is_claimed(v, p))
                        });
                        if wheel {
                            continue;
                        }
                        let changes = report_of(&event.event)
                            .map(|report| held.apply(event.id, report))
                            .unwrap_or_default();
                        if changes.is_empty() {
                            continue;
                        }
                        let mut queue = q.lock().unwrap_or_else(|p| p.into_inner());
                        queue.extend(changes);
                        let excess = queue.len().saturating_sub(MAX_QUEUED);
                        queue.drain(..excess);
                    }
                    idle::put(gilrs);
                })
                .map_err(
                    |error| tracing::warn!(%error, "input: couldn't start the controller thread"),
                )
                .ok();
            Self {
                queue,
                stop,
                thread,
            }
        }

        /// Take the changes since the last call.
        pub fn take(&self) -> Vec<PadChange> {
            std::mem::take(&mut *self.queue.lock().unwrap_or_else(|p| p.into_inner()))
        }
    }

    impl Drop for Gamepads {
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
        fn buttons_map_to_the_same_controls_whatever_the_pad_is_called() {
            assert_eq!(button(Button::South), Some(Pad::FaceBottom));
            assert_eq!(button(Button::LeftTrigger2), Some(Pad::LeftTrigger));
            assert_eq!(button(Button::C), None);
            assert_eq!(axis(Axis::RightStickY), Some(Pad::RightStickY));
            assert_eq!(axis(Axis::LeftZ), None);
        }

        #[test]
        fn digital_buttons_press_and_release_and_triggers_report_how_far() {
            assert_eq!(
                changes_of(Report::Pressed(Button::South)),
                [(Pad::FaceBottom, 1.0)]
            );
            assert_eq!(
                changes_of(Report::Released(Button::South)),
                [(Pad::FaceBottom, 0.0)]
            );
            assert!(
                changes_of(Report::Pressed(Button::RightTrigger2)).is_empty(),
                "the value carries it"
            );
            assert_eq!(
                changes_of(Report::Changed(Button::RightTrigger2, 0.6)),
                [(Pad::RightTrigger, 0.6)]
            );
            assert!(
                changes_of(Report::Changed(Button::South, 1.0)).is_empty(),
                "a pressed event already said so"
            );
            assert_eq!(
                changes_of(Report::Axis(Axis::LeftStickX, -0.5)),
                [(Pad::LeftStickX, -0.5)]
            );
        }

        /// The threads of this process that gilrs started.
        #[cfg(target_os = "linux")]
        fn gilrs_threads() -> usize {
            std::fs::read_dir("/proc/self/task")
                .unwrap()
                .flatten()
                .filter(|task| {
                    std::fs::read_to_string(task.path().join("comm"))
                        .is_ok_and(|name| name.trim() == "gilrs")
                })
                .count()
        }

        #[test]
        #[cfg(target_os = "linux")]
        fn sessions_one_after_the_other_share_one_gilrs() {
            for _ in 0..6 {
                drop(Gamepads::spawn());
            }
            // Not exactly one: it may still be starting.
            let threads = gilrs_threads();
            assert!(threads <= 1, "{threads} threads");
        }

        #[test]
        fn unplugging_lets_go_of_only_what_that_pad_held() {
            let mut held = Held::default();
            held.apply(1, Report::Pressed(Button::South));
            held.apply(1, Report::Axis(Axis::LeftStickX, 0.5));
            held.apply(2, Report::Pressed(Button::East));
            assert_eq!(
                held.apply(1, Report::Disconnected),
                [(Pad::FaceBottom, 0.0), (Pad::LeftStickX, 0.0)]
            );
            assert!(held.apply(1, Report::Disconnected).is_empty());
            assert_eq!(
                held.apply(2, Report::Released(Button::East)),
                [(Pad::FaceRight, 0.0)]
            );
        }

        #[test]
        fn one_pad_cannot_let_go_of_what_another_holds() {
            let mut held = Held::default();
            held.apply(1, Report::Pressed(Button::South));
            assert!(
                held.apply(2, Report::Pressed(Button::South)).is_empty(),
                "already down"
            );
            assert!(held.apply(2, Report::Released(Button::South)).is_empty());
            assert!(held.apply(2, Report::Disconnected).is_empty());
            assert_eq!(
                held.apply(1, Report::Released(Button::South)),
                [(Pad::FaceBottom, 0.0)]
            );
        }

        #[test]
        fn the_last_pad_to_move_wins_and_the_other_returns_when_it_goes() {
            let mut held = Held::default();
            held.apply(1, Report::Axis(Axis::LeftStickX, 0.5));
            assert_eq!(
                held.apply(2, Report::Axis(Axis::LeftStickX, -1.0)),
                [(Pad::LeftStickX, -1.0)]
            );
            assert_eq!(
                held.apply(2, Report::Disconnected),
                [(Pad::LeftStickX, 0.5)]
            );
        }
    }
}

#[cfg(not(feature = "gamepad"))]
mod imp {
    use super::PadChange;

    pub struct Gamepads;

    impl Gamepads {
        pub fn spawn() -> Self {
            Gamepads
        }

        pub fn take(&self) -> Vec<PadChange> {
            Vec::new()
        }
    }
}

pub use imp::Gamepads;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::catalog;

    #[test]
    fn changes_are_fed_to_the_key_state() {
        let mut raw = RawInput::new();
        apply(&mut raw, [(Pad::FaceBottom, 1.0), (Pad::LeftStickX, 0.5)]);
        raw.derive();
        assert!(raw.is_down(catalog().index_of("Gamepad.FaceBottom").unwrap()));
        assert_eq!(
            raw.value(catalog().index_of("Gamepad.LeftStick").unwrap())[0],
            0.5
        );
    }
}
