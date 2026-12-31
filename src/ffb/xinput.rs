//! Gamepad rumble on Windows, through XInput: every XInput controller. Others
//! (a PlayStation pad without a translation layer) do not rumble.

use std::time::Instant;

use windows::Win32::UI::Input::XboxController::{XInputSetState, XINPUT_VIBRATION};

use super::{RumbleDevice, RumbleOutput, Sent};

#[derive(Default)]
pub struct XInputRumble {
    sent: Sent<(u16, u16)>,
    on: bool,
}

fn set(low: u16, high: u16) -> bool {
    let vibration = XINPUT_VIBRATION {
        wLeftMotorSpeed: low,
        wRightMotorSpeed: high,
    };
    let mut any = false;
    for user in 0..4 {
        // SAFETY: a valid structure for the length of the call.
        any |= unsafe { XInputSetState(user, &vibration) } == 0;
    }
    any
}

impl XInputRumble {
    /// [`RumbleDevice::play`], with `set` sending the motor speeds to the pads
    /// and saying whether any took them.
    fn play_with(
        &mut self,
        output: RumbleOutput,
        now: Instant,
        set: impl FnOnce(u16, u16) -> bool,
    ) -> bool {
        let value = (
            (output.low * f32::from(u16::MAX)) as u16,
            (output.high * f32::from(u16::MAX)) as u16,
        );
        if !self.sent.due(value, now) {
            return true;
        }
        self.sent.record(value, now);
        // A slot without a controller refuses. With none so far that is no
        // error: a pad plugged in later is picked up by the next refresh. Once
        // every pad that was shaking is gone, the rumble is over.
        let had = self.on;
        self.on = set(value.0, value.1);
        self.on || !had
    }
}

impl RumbleDevice for XInputRumble {
    fn play(&mut self, output: RumbleOutput, now: Instant) -> bool {
        self.play_with(output, now, set)
    }

    fn stop(&mut self) {
        if std::mem::take(&mut self.on) {
            set(0, 0);
        }
        self.sent.forget();
    }
}

impl Drop for XInputRumble {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffb::REFRESH_EVERY;

    #[test]
    fn a_rumble_ends_when_the_pads_that_took_it_are_gone() {
        let output = RumbleOutput {
            low: 0.5,
            high: 0.5,
        };
        let mut rumble = XInputRumble::default();
        let mut now = Instant::now();
        assert!(rumble.play_with(output, now, |_, _| false), "no pad yet");
        now += REFRESH_EVERY;
        assert!(rumble.play_with(output, now, |_, _| true));
        now += REFRESH_EVERY;
        assert!(!rumble.play_with(output, now, |_, _| false), "unplugged");
    }
}
