//! The `wheel::` functions of scripts and Blueprints: what the steering wheel
//! reads now. They answer while a session reads input (a Player Input
//! component with a mapping is in the world); without a wheel they answer
//! "not connected", zero and empty.
//!
//! For events (a paddle pressed, a gear chosen) bind the `Wheel.` keys in an
//! input mapping and use On Input Action.

use pulsar_world_registry::pulsar_script_vm::{NativeBuilder, NativeFn};

use super::wheel::{calibrate_center, snapshot};
use crate::wheel::WheelControl;

/// What the plugin's root registers.
pub fn all() -> Vec<NativeFn> {
    vec![
        is_connected(),
        device_name(),
        layout_name(),
        number(
            "wheel::steering",
            "Get Wheel Steering",
            "Steering, -1 full left to 1 full right.",
            |s| s.steering,
        ),
        number(
            "wheel::angle",
            "Get Wheel Angle",
            "The wheel's angle from straight ahead, in degrees, right positive.",
            |s| s.angle,
        ),
        number(
            "wheel::throttle",
            "Get Wheel Throttle",
            "The throttle pedal, 0 released to 1 pressed.",
            |s| s.throttle,
        ),
        number(
            "wheel::brake",
            "Get Wheel Brake",
            "The brake pedal, 0 released to 1 pressed.",
            |s| s.brake,
        ),
        number(
            "wheel::clutch",
            "Get Wheel Clutch",
            "The clutch pedal, 0 released to 1 pressed.",
            |s| s.clutch,
        ),
        gear(),
        gear_label(),
        hat_x(),
        hat_y(),
        is_button_down(),
        control_value(),
        raw_axis(),
        pressed_text(),
        calibrate(),
    ]
}

fn node(name: &str, title: &str, doc: &str) -> NativeBuilder {
    NativeFn::builder(name)
        .doc(doc)
        .attr("category", "Steering Wheel")
        .attr("display_name", title)
}

fn number(
    name: &str,
    title: &str,
    doc: &str,
    of: fn(&crate::wheel::WheelState) -> f32,
) -> NativeFn {
    node(name, title, doc)
        .pure()
        .build(move || f64::from(of(&snapshot().state)))
}

fn is_connected() -> NativeFn {
    node(
        "wheel::is_connected",
        "Is Wheel Connected",
        "Whether a steering wheel is being read.",
    )
    .pure()
    .build(|| snapshot().connected())
}

fn device_name() -> NativeFn {
    node(
        "wheel::device_name",
        "Get Wheel Name",
        "The wheel's name, empty without one.",
    )
    .pure()
    .build(|| snapshot().name)
}

fn layout_name() -> NativeFn {
    node(
        "wheel::layout_name",
        "Get Wheel Layout",
        "The layout its axes and buttons are read with: a known wheel's, or `Generic wheel`.",
    )
    .pure()
    .build(|| snapshot().layout)
}

fn gear() -> NativeFn {
    node(
        "wheel::gear",
        "Get Wheel Gear",
        "The shifter: -1 reverse, 0 neutral, 1 and up the gears.",
    )
    .pure()
    .build(|| i64::from(snapshot().state.gear))
}

fn gear_label() -> NativeFn {
    node(
        "wheel::gear_label",
        "Get Wheel Gear Label",
        "The shifter as `R`, `N` or a number.",
    )
    .pure()
    .build(|| label_of(snapshot().state.gear))
}

fn label_of(gear: i8) -> String {
    match gear {
        0 => "N".to_owned(),
        g if g < 0 => "R".to_owned(),
        g => g.to_string(),
    }
}

fn hat_x() -> NativeFn {
    node(
        "wheel::hat_x",
        "Get Wheel Hat X",
        "The hat (D-pad): -1 left, 0, 1 right.",
    )
    .pure()
    .build(|| i64::from(snapshot().state.hat.0))
}

fn hat_y() -> NativeFn {
    node(
        "wheel::hat_y",
        "Get Wheel Hat Y",
        "The hat (D-pad): -1 down, 0, 1 up.",
    )
    .pure()
    .build(|| i64::from(snapshot().state.hat.1))
}

fn is_button_down() -> NativeFn {
    node(
        "wheel::is_button_down",
        "Is Wheel Button Down",
        "Whether the device's button `number` (1 is the first) is held.",
    )
    .pure()
    .params(["number"])
    .build(|number: i64| {
        let held = snapshot().state.raw_buttons;
        (1..=128).contains(&number) && held & (1 << (number - 1)) != 0
    })
}

fn control_value() -> NativeFn {
    node(
        "wheel::control",
        "Get Wheel Control",
        "What a control reads, by the name of its key without `Wheel.`: `Throttle`, \
         `PaddleLeft`, `Gear2`, `Button12`, `Axis3`. An unknown name reads 0.",
    )
    .pure()
    .params(["control"])
    .build(|control: String| {
        WheelControl::from_name(control.trim())
            .map_or(0.0, |c| f64::from(snapshot().state.value(c)))
    })
}

fn raw_axis() -> NativeFn {
    node(
        "wheel::raw_axis",
        "Get Wheel Raw Axis",
        "The device's axis `number` (1 is the first) as it reports it, 0 to 1, before any \
         calibration or dead zone.",
    )
    .pure()
    .params(["number"])
    .build(|number: i64| {
        let axes = snapshot().state.raw_axes;
        usize::try_from(number - 1)
            .ok()
            .and_then(|i| axes.get(i).copied())
            .map_or(0.0, f64::from)
    })
}

fn pressed_text() -> NativeFn {
    node(
        "wheel::pressed_text",
        "Get Wheel Pressed Buttons",
        "Every button and hat direction held, by name, then the device's button numbers.",
    )
    .pure()
    .build(|| describe(&snapshot().state))
}

fn describe(state: &crate::wheel::WheelState) -> String {
    let names: Vec<String> = state.held.iter().map(|c| c.name()).collect();
    let numbers: Vec<String> = (0..128)
        .filter(|i| state.raw_buttons & (1 << i) != 0)
        .map(|i| format!("B{}", i + 1))
        .collect();
    match (names.is_empty(), numbers.is_empty()) {
        (true, true) => "-".to_owned(),
        (true, false) => numbers.join(" "),
        (false, true) => names.join(" "),
        (false, false) => format!("{} [{}]", names.join(" "), numbers.join(" ")),
    }
}

fn calibrate() -> NativeFn {
    node(
        "wheel::calibrate_center",
        "Calibrate Wheel Center",
        "Take where the wheel is now as straight ahead, until the game stops. For a lasting \
         correction set the Steering Center project setting.",
    )
    .build(calibrate_center)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wheel::WheelState;

    #[test]
    fn the_gear_reads_as_it_is_written_on_the_knob() {
        assert_eq!(
            [label_of(-1), label_of(0), label_of(3)],
            ["R", "N", "3"].map(str::to_owned)
        );
    }

    #[test]
    fn held_buttons_are_named_and_numbered() {
        let mut state = WheelState::default();
        assert_eq!(describe(&state), "-");
        state.held = vec![WheelControl::PaddleLeft];
        state.raw_buttons = 1 << 5;
        assert_eq!(describe(&state), "PaddleLeft [B6]");
    }

    #[test]
    fn every_function_is_in_the_wheel_namespace() {
        let all = all();
        assert!(all.len() > 10);
    }
}
