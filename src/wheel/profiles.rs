//! How known wheels lay out their axes and buttons.
//!
//! Only the Logitech wheels have a layout of their own; everything else is
//! read with [`GENERIC`] and can be adjusted with the project's axis
//! settings. Raw buttons and axes are always readable by number.
//!
//! Which entries were checked against hardware: see the plugin's
//! `README.md`.

use super::{AxisId, DeviceInfo, WheelControl};

const LOGITECH: u16 = 0x046D;

/// An axis and the end it rests at: `Some(true)` high, `Some(false)` low,
/// `None` found out from the first readings.
pub type AxisLayout = Option<(AxisId, Option<bool>)>;

/// Where a device puts each control.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub name: &'static str,
    pub steering: AxisLayout,
    pub throttle: AxisLayout,
    pub brake: AxisLayout,
    pub clutch: AxisLayout,
    /// Button index (0 based) and what it is.
    pub buttons: &'static [(u16, WheelControl)],
}

use WheelControl::*;

/// PlayStation models (G29, G923 PS): the PlayStation buttons, the Driving
/// Force shifter on buttons 13 to 19.
const PLAYSTATION: &[(u16, WheelControl)] = &[
    (0, South),
    (1, West),
    (2, East),
    (3, North),
    (4, PaddleRight),
    (5, PaddleLeft),
    (6, R2),
    (7, L2),
    (8, Select),
    (9, Start),
    (10, R3),
    (11, L3),
    (12, GearSlot(1)),
    (13, GearSlot(2)),
    (14, GearSlot(3)),
    (15, GearSlot(4)),
    (16, GearSlot(5)),
    (17, GearSlot(6)),
    (18, GearReverse),
    (19, Plus),
    (20, Minus),
    (21, DialClockwise),
    (22, DialCounterClockwise),
    (23, Enter),
    (24, Guide),
];

/// Xbox models (G920, G923 Xbox).
const XBOX: &[(u16, WheelControl)] = &[
    (0, South),
    (1, East),
    (2, West),
    (3, North),
    (4, PaddleRight),
    (5, PaddleLeft),
    (6, Start),
    (7, Select),
    (8, R3),
    (9, L3),
    (10, Guide),
    (12, GearSlot(1)),
    (13, GearSlot(2)),
    (14, GearSlot(3)),
    (15, GearSlot(4)),
    (16, GearSlot(5)),
    (17, GearSlot(6)),
    (18, GearReverse),
];

/// Unknown wheels: the two paddles most have on the first buttons after the
/// face buttons, everything else by number.
const UNKNOWN: &[(u16, WheelControl)] = &[
    (0, South),
    (1, East),
    (2, West),
    (3, North),
    (4, PaddleRight),
    (5, PaddleLeft),
];

/// A wheel known by its USB ids: its name and buttons. Where its pedals are
/// depends on the driver, see [`logitech`].
#[derive(Clone, Copy, Debug)]
pub struct Known {
    pub name: &'static str,
    pub buttons: &'static [(u16, WheelControl)],
}

/// Logitech's pedals rest high and sit on one of two sets of axes:
///
/// * the device's own report (Linux, and Windows without Logitech's
///   software): throttle Z, brake Rz, clutch Y;
/// * Logitech's Windows driver, which has a slider: throttle Y, brake Rz,
///   clutch the slider.
fn logitech(wheel: &Known, info: &DeviceInfo) -> Layout {
    let (throttle, clutch) = if info.axes.contains(&AxisId::Slider0) {
        (AxisId::Y, AxisId::Slider0)
    } else {
        (AxisId::Z, AxisId::Y)
    };
    Layout {
        name: wheel.name,
        steering: Some((AxisId::X, Some(false))),
        throttle: Some((throttle, Some(true))),
        brake: Some((AxisId::Rz, Some(true))),
        clutch: Some((clutch, Some(true))),
        buttons: wheel.buttons,
    }
}

const G29: Known = Known {
    name: "Logitech G29",
    buttons: PLAYSTATION,
};
const G923_PS: Known = Known {
    name: "Logitech G923 (PlayStation)",
    buttons: PLAYSTATION,
};
const G920: Known = Known {
    name: "Logitech G920",
    buttons: XBOX,
};
const G923_XBOX: Known = Known {
    name: "Logitech G923 (Xbox)",
    buttons: XBOX,
};
const LOGITECH_OLDER: Known = Known {
    name: "Logitech (older)",
    buttons: UNKNOWN,
};

/// The layout of a wheel known by its USB ids.
pub fn known(vendor: u16, product: u16) -> Option<&'static Known> {
    match (vendor, product) {
        (LOGITECH, 0xC24F | 0xC260) => Some(&G29),
        (LOGITECH, 0xC266 | 0xC267) => Some(&G923_PS),
        (LOGITECH, 0xC262) => Some(&G920),
        (LOGITECH, 0xC26D | 0xC26E) => Some(&G923_XBOX),
        // G25, G27, Driving Force GT, Driving Force Pro.
        (LOGITECH, 0xC298..=0xC29B) => Some(&LOGITECH_OLDER),
        _ => None,
    }
}

/// The layout of a wheel nothing is known about: steering on X (or Linux's
/// wheel axis), pedals on whichever of the usual axes it has, their rest ends
/// found out as they are read.
pub fn generic(info: &DeviceInfo) -> Layout {
    let has = |axis: &AxisId| info.axes.contains(axis);
    let steering = [AxisId::Wheel, AxisId::X].into_iter().find(has);
    let mut taken: Vec<AxisId> = steering.into_iter().collect();
    let mut pick = |order: &[AxisId]| -> AxisLayout {
        let axis = order
            .iter()
            .copied()
            .find(|a| has(a) && !taken.contains(a))?;
        taken.push(axis);
        Some((axis, None))
    };
    use AxisId::*;
    Layout {
        name: "Generic wheel",
        steering: steering.map(|axis| (axis, Some(false))),
        throttle: pick(&[Gas, Throttle, Y, Rz, Z, Ry, Slider0]),
        brake: pick(&[Brake, Rz, Z, Ry, Slider0, Rx]),
        clutch: pick(&[Slider0, Ry, Rx, Slider1, Z]),
        buttons: UNKNOWN,
    }
}

/// The layout used for `info`.
pub fn layout_for(info: &DeviceInfo) -> Layout {
    match known(info.vendor, info.product) {
        Some(wheel) => logitech(wheel, info),
        None => generic(info),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generic_wheel_uses_each_axis_once() {
        let info = DeviceInfo {
            axes: vec![AxisId::X, AxisId::Y, AxisId::Z],
            ..DeviceInfo::default()
        };
        let layout = generic(&info);
        assert_eq!(layout.steering.map(|a| a.0), Some(AxisId::X));
        assert_eq!(layout.throttle.map(|a| a.0), Some(AxisId::Y));
        assert_eq!(layout.brake.map(|a| a.0), Some(AxisId::Z));
        assert_eq!(layout.clutch, None);
    }

    #[test]
    fn a_logitech_pedal_set_follows_the_driver() {
        let mut info = DeviceInfo {
            vendor: 0x046D,
            product: 0xC24F,
            axes: vec![AxisId::X, AxisId::Y, AxisId::Z, AxisId::Rz],
            ..DeviceInfo::default()
        };
        let pedals = |l: Layout| (l.throttle.map(|a| a.0), l.clutch.map(|a| a.0));
        assert_eq!(
            pedals(layout_for(&info)),
            (Some(AxisId::Z), Some(AxisId::Y))
        );
        info.axes = vec![AxisId::X, AxisId::Y, AxisId::Rz, AxisId::Slider0];
        assert_eq!(
            pedals(layout_for(&info)),
            (Some(AxisId::Y), Some(AxisId::Slider0))
        );
    }

    #[test]
    fn known_wheels_are_found_by_their_ids() {
        assert_eq!(known(0x046D, 0xC24F).map(|l| l.name), Some("Logitech G29"));
        assert!(known(0x1234, 0xC24F).is_none());
    }
}
