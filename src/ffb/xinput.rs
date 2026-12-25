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

impl RumbleDevice for XInputRumble {
    fn play(&mut self, output: RumbleOutput, now: Instant) -> bool {
        let value = (
            (output.low * f32::from(u16::MAX)) as u16,
            (output.high * f32::from(u16::MAX)) as u16,
        );
        if !self.sent.due(value, now) {
            return true;
        }
        self.sent.record(value, now);
        // A slot without a controller refuses, which is no error: a pad
        // plugged in later is picked up by the next refresh.
        set(value.0, value.1);
        self.on = true;
        true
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
