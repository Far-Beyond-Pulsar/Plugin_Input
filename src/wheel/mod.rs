//! Steering wheels, pedal sets and shifters.
//!
//! A wheel is not a gamepad: it has a steering axis with hundreds of degrees
//! of travel, separate pedals that may rest at either end of their axis, a
//! gear shifter that reports as buttons, and dozens of buttons. Gamepad
//! libraries lose most of that, so wheels are read by a backend of their own:
//!
//! * [`directinput`] on Windows (DirectInput 8, background and
//!   non-exclusive: it only reads; forces are `crate::ffb`),
//! * [`evdev`] on Linux (`/dev/input/event*`, read only),
//! * none elsewhere.
//!
//! A backend reports a device's *raw* axes, buttons and hats
//! ([`RawState`]). A [`Mapper`] turns that into what a driving game wants
//! ([`WheelState`]): steering, pedals, gear and named buttons, with the
//! project's calibration, dead zones and ranges ([`WheelConfig`]) and the
//! device's layout ([`profiles`]) applied. This module and the backends
//! depend on nothing of the engine.

pub mod profiles;

#[cfg(windows)]
pub mod directinput;
#[cfg(target_os = "linux")]
pub mod evdev;

pub use profiles::Layout;

/// A device's native axis, as the platform names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AxisId {
    X,
    Y,
    Z,
    Rx,
    Ry,
    Rz,
    Slider0,
    Slider1,
    /// Linux only (`ABS_THROTTLE`, `ABS_RUDDER`, `ABS_WHEEL`, `ABS_GAS`,
    /// `ABS_BRAKE`).
    Throttle,
    Rudder,
    Wheel,
    Gas,
    Brake,
}

impl AxisId {
    pub const ALL: [AxisId; 13] = [
        AxisId::X,
        AxisId::Y,
        AxisId::Z,
        AxisId::Rx,
        AxisId::Ry,
        AxisId::Rz,
        AxisId::Slider0,
        AxisId::Slider1,
        AxisId::Throttle,
        AxisId::Rudder,
        AxisId::Wheel,
        AxisId::Gas,
        AxisId::Brake,
    ];

    pub fn name(self) -> &'static str {
        match self {
            AxisId::X => "X",
            AxisId::Y => "Y",
            AxisId::Z => "Z",
            AxisId::Rx => "Rx",
            AxisId::Ry => "Ry",
            AxisId::Rz => "Rz",
            AxisId::Slider0 => "Slider0",
            AxisId::Slider1 => "Slider1",
            AxisId::Throttle => "Throttle",
            AxisId::Rudder => "Rudder",
            AxisId::Wheel => "Wheel",
            AxisId::Gas => "Gas",
            AxisId::Brake => "Brake",
        }
    }

    fn slot(self) -> usize {
        Self::ALL.iter().position(|a| *a == self).unwrap_or(0)
    }
}

/// What a device is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceInfo {
    pub name: String,
    pub vendor: u16,
    pub product: u16,
    /// The platform says it is a driving device.
    pub driving: bool,
    /// The axes it has, in [`AxisId::ALL`] order.
    pub axes: Vec<AxisId>,
    pub buttons: u16,
    pub hats: u8,
    /// It has a motor the platform can drive.
    pub force_feedback: bool,
}

/// One reading of a device.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RawState {
    /// Each axis from 0 (the low end of its logical range) to 1.
    axes: [f32; AxisId::ALL.len()],
    /// Bit `n` is button `n` (0 based, in the device's own order).
    pub buttons: u128,
    /// The first hat: x right, y up, each -1, 0 or 1.
    pub hat: (i8, i8),
}

impl Default for RawState {
    fn default() -> Self {
        Self {
            axes: [0.5; AxisId::ALL.len()],
            buttons: 0,
            hat: (0, 0),
        }
    }
}

impl RawState {
    pub fn axis(&self, axis: AxisId) -> f32 {
        self.axes[axis.slot()]
    }

    pub fn set_axis(&mut self, axis: AxisId, value: f32) {
        self.axes[axis.slot()] = value.clamp(0.0, 1.0);
    }

    pub fn button(&self, index: u16) -> bool {
        index < 128 && self.buttons & (1 << index) != 0
    }
}

/// An opened device a backend reads.
pub trait Device {
    fn info(&self) -> &DeviceInfo;
    /// The current state, or `None` once the device is gone.
    fn read(&mut self) -> Option<RawState>;
}

/// The wheels that can be opened now, first the ones the platform or their
/// name says are wheels. `name_filter`, when not empty, takes any game
/// controller whose name contains it instead (for a wheel that does not say
/// it is one).
pub fn open_devices(name_filter: &str) -> Vec<Box<dyn Device>> {
    #[cfg(windows)]
    {
        directinput::open_wheels(name_filter)
    }
    #[cfg(target_os = "linux")]
    {
        evdev::open_wheels(name_filter)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = name_filter;
        Vec::new()
    }
}

/// Whether a device with this identity is read as a wheel.
pub fn wanted(info_name: &str, vendor: u16, product: u16, driving: bool, filter: &str) -> bool {
    let name = info_name.to_lowercase();
    let filter = filter.trim().to_lowercase();
    if !filter.is_empty() {
        return name.contains(&filter);
    }
    driving
        || profiles::known(vendor, product).is_some()
        || name.contains("wheel")
        || name.contains("racing")
}

// ── Controls ────────────────────────────────────────────────────────────────

/// Gears a shifter can report besides reverse and neutral.
pub const GEARS: u8 = 7;
/// Raw buttons that can be bound by number.
pub const RAW_BUTTONS: u8 = 32;
/// Raw axes that can be bound by number.
pub const RAW_AXES: u8 = 8;

/// A control of a wheel set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WheelControl {
    /// -1 (full left) to 1 (full right).
    Steering,
    /// 0 to 1.
    Throttle,
    Brake,
    Clutch,
    /// -1 reverse, 0 neutral, 1 to [`GEARS`].
    Gear,
    PaddleLeft,
    PaddleRight,
    South,
    East,
    West,
    North,
    L2,
    R2,
    L3,
    R3,
    Select,
    Start,
    Guide,
    Plus,
    Minus,
    DialClockwise,
    DialCounterClockwise,
    Enter,
    /// A shifter slot, 1 based.
    GearSlot(u8),
    GearReverse,
    HatUp,
    HatDown,
    HatLeft,
    HatRight,
    /// Button `n` of the device, 1 based.
    Button(u8),
    /// Axis `n` of the device (1 based, in [`DeviceInfo::axes`] order),
    /// 0 to 1 as the device reports it.
    Axis(u8),
}

impl WheelControl {
    /// Every control, in the order a picker lists them.
    pub fn all() -> Vec<WheelControl> {
        use WheelControl::*;
        let mut all = vec![
            Steering,
            Throttle,
            Brake,
            Clutch,
            Gear,
            PaddleLeft,
            PaddleRight,
            South,
            East,
            West,
            North,
            L2,
            R2,
            L3,
            R3,
            Select,
            Start,
            Guide,
            Plus,
            Minus,
            DialClockwise,
            DialCounterClockwise,
            Enter,
        ];
        all.extend((1..=GEARS).map(GearSlot));
        all.extend([GearReverse, HatUp, HatDown, HatLeft, HatRight]);
        all.extend((1..=RAW_BUTTONS).map(Button));
        all.extend((1..=RAW_AXES).map(Axis));
        all
    }

    /// The last part of its key id (`Wheel.<name>`).
    pub fn name(self) -> String {
        use WheelControl::*;
        match self {
            Steering => "Steering".into(),
            Throttle => "Throttle".into(),
            Brake => "Brake".into(),
            Clutch => "Clutch".into(),
            Gear => "Gear".into(),
            PaddleLeft => "PaddleLeft".into(),
            PaddleRight => "PaddleRight".into(),
            South => "FaceBottom".into(),
            East => "FaceRight".into(),
            West => "FaceLeft".into(),
            North => "FaceTop".into(),
            L2 => "L2".into(),
            R2 => "R2".into(),
            L3 => "L3".into(),
            R3 => "R3".into(),
            Select => "Select".into(),
            Start => "Start".into(),
            Guide => "Guide".into(),
            Plus => "Plus".into(),
            Minus => "Minus".into(),
            DialClockwise => "DialClockwise".into(),
            DialCounterClockwise => "DialCounterClockwise".into(),
            Enter => "Enter".into(),
            GearSlot(n) => format!("Gear{n}"),
            GearReverse => "GearReverse".into(),
            HatUp => "HatUp".into(),
            HatDown => "HatDown".into(),
            HatLeft => "HatLeft".into(),
            HatRight => "HatRight".into(),
            Button(n) => format!("Button{n}"),
            Axis(n) => format!("Axis{n}"),
        }
    }

    pub fn from_name(name: &str) -> Option<WheelControl> {
        Self::all()
            .into_iter()
            .find(|c| c.name().eq_ignore_ascii_case(name))
    }

    /// Whether it is a number rather than down or up.
    pub fn is_axis(self) -> bool {
        use WheelControl::*;
        matches!(self, Steering | Throttle | Brake | Clutch | Gear | Axis(_))
    }
}

// ── Configuration ───────────────────────────────────────────────────────────

/// Which axis drives a control, as a project may override it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AxisChoice {
    /// As the device's layout says.
    #[default]
    Auto,
    /// This axis; `inverted` flips it.
    Axis { axis: AxisId, inverted: bool },
    /// The device has no such control.
    None,
}

impl AxisChoice {
    /// `auto`, `none`, an axis name (`Rz`) or one with `-` in front or behind
    /// to flip it (`-Y`). Anything else is `Auto`.
    pub fn parse(text: &str) -> AxisChoice {
        let text = text.trim();
        if text.eq_ignore_ascii_case("none") {
            return AxisChoice::None;
        }
        let bare = text.trim_start_matches('-').trim_end_matches('-').trim();
        let inverted = bare.len() != text.len();
        AxisId::ALL
            .into_iter()
            .find(|a| a.name().eq_ignore_ascii_case(bare))
            .map_or(AxisChoice::Auto, |axis| AxisChoice::Axis { axis, inverted })
    }
}

/// Calibration, ranges and dead zones.
#[derive(Clone, Debug, PartialEq)]
pub struct WheelConfig {
    /// The wheel's travel, lock to lock, in degrees (900 for most).
    pub range_degrees: f32,
    /// The travel, lock to lock, at which steering reads full; 0 for the
    /// whole range.
    pub lock_degrees: f32,
    /// Around the centre, as a fraction of full steering, read as straight.
    pub steering_dead_zone: f32,
    /// Where straight ahead is, as a fraction of full travel from the middle
    /// of the axis.
    pub steering_center: f32,
    /// Pedal travel, from released, that reads as 0.
    pub pedal_dead_zone: f32,
    /// Pedal travel at which throttle and clutch read 1.
    pub pedal_saturation: f32,
    /// Pedal travel at which the brake reads 1 (a stiff pedal may not reach
    /// its end).
    pub brake_saturation: f32,
    /// Throttle and brake share the throttle axis: throttle below its middle,
    /// brake above.
    pub combined_pedals: bool,
    pub steering_axis: AxisChoice,
    pub throttle_axis: AxisChoice,
    pub brake_axis: AxisChoice,
    pub clutch_axis: AxisChoice,
}

impl Default for WheelConfig {
    fn default() -> Self {
        Self {
            range_degrees: 900.0,
            lock_degrees: 0.0,
            steering_dead_zone: 0.0,
            steering_center: 0.0,
            pedal_dead_zone: 0.02,
            pedal_saturation: 0.98,
            brake_saturation: 0.98,
            combined_pedals: false,
            steering_axis: AxisChoice::Auto,
            throttle_axis: AxisChoice::Auto,
            brake_axis: AxisChoice::Auto,
            clutch_axis: AxisChoice::Auto,
        }
    }
}

// ── Mapping ─────────────────────────────────────────────────────────────────

/// What a driving game reads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WheelState {
    /// -1 (full left) to 1.
    pub steering: f32,
    /// The wheel's angle from straight ahead in degrees, right positive.
    pub angle: f32,
    pub throttle: f32,
    pub brake: f32,
    pub clutch: f32,
    /// -1 reverse, 0 neutral, 1 and up.
    pub gear: i8,
    /// The buttons and hat directions held.
    pub held: Vec<WheelControl>,
    pub hat: (i8, i8),
    /// The device's axes as it reports them, 0 to 1.
    pub raw_axes: Vec<f32>,
    /// The device's buttons, bit `n` is button `n + 1`.
    pub raw_buttons: u128,
}

impl WheelState {
    /// What `control` reads: a number for an axis, 1 or 0 for a button.
    pub fn value(&self, control: WheelControl) -> f32 {
        use WheelControl::*;
        match control {
            Steering => self.steering,
            Throttle => self.throttle,
            Brake => self.brake,
            Clutch => self.clutch,
            Gear => f32::from(self.gear),
            Axis(n) => n
                .checked_sub(1)
                .and_then(|i| self.raw_axes.get(usize::from(i)))
                .copied()
                .unwrap_or(0.0),
            Button(n) => {
                let held = (1..=128).contains(&n) && self.raw_buttons & (1 << (n - 1)) != 0;
                f32::from(u8::from(held))
            }
            other => f32::from(u8::from(self.held.contains(&other))),
        }
    }
}

/// Which end of its axis a pedal rests at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rest {
    Low,
    High,
}

/// One pedal, with its rest end once that is known.
#[derive(Clone, Copy, Debug, Default)]
struct Pedal {
    rest: Option<Rest>,
    /// The first reading, to see that the pedal has reported at all.
    first: Option<f32>,
    moved: bool,
}

impl Pedal {
    /// The pedal's travel from released. `inverted` is the layout's word on
    /// the rest end; without it the first end the axis is seen near decides.
    fn travel(&mut self, raw: f32, inverted: Option<bool>) -> f32 {
        // Some drivers report the middle of an axis until the device sends its
        // first report: a pedal that has only ever read that is released.
        let first = *self.first.get_or_insert(raw);
        self.moved |= (raw - first).abs() > 0.02 || (raw - 0.5).abs() > 0.02;
        if !self.moved {
            return 0.0;
        }
        let rest = match inverted {
            Some(true) => Rest::High,
            Some(false) => Rest::Low,
            None => {
                if self.rest.is_none() {
                    if raw > 0.8 {
                        self.rest = Some(Rest::High);
                    } else if raw < 0.2 {
                        self.rest = Some(Rest::Low);
                    }
                }
                match self.rest {
                    Some(rest) => rest,
                    None => return 0.0,
                }
            }
        };
        match rest {
            Rest::Low => raw,
            Rest::High => 1.0 - raw,
        }
    }
}

/// Turns one device's raw readings into a [`WheelState`].
pub struct Mapper {
    layout: Layout,
    axes: Vec<AxisId>,
    pedals: [Pedal; 3],
    /// Set by [`Mapper::calibrate_center`], over the configured centre.
    center: Option<f32>,
}

fn pedal_output(travel: f32, dead_zone: f32, saturation: f32) -> f32 {
    let span = (saturation - dead_zone).max(0.01);
    ((travel - dead_zone) / span).clamp(0.0, 1.0)
}

impl Mapper {
    pub fn new(info: &DeviceInfo) -> Self {
        Self {
            layout: profiles::layout_for(info),
            axes: info.axes.clone(),
            pedals: Default::default(),
            center: None,
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Where the steering axis reads now is straight ahead from now on.
    pub fn calibrate_center(&mut self, raw: &RawState, config: &WheelConfig) {
        let steering = self.resolve(config.steering_axis, self.layout.steering, Some(false));
        if let Some((axis, _)) = steering {
            self.center = Some(raw.axis(axis) - 0.5);
        }
    }

    /// The axis and whether it is inverted (`None`: find out from the rest
    /// position).
    fn resolve(
        &self,
        choice: AxisChoice,
        layout: Option<(AxisId, Option<bool>)>,
        chosen: Option<bool>,
    ) -> Option<(AxisId, Option<bool>)> {
        match choice {
            AxisChoice::Auto => layout.filter(|(axis, _)| self.axes.contains(axis)),
            AxisChoice::Axis { axis, inverted } => {
                Some((axis, if inverted { Some(true) } else { chosen }))
            }
            AxisChoice::None => None,
        }
    }

    pub fn map(&mut self, raw: &RawState, config: &WheelConfig) -> WheelState {
        let mut state = WheelState {
            hat: raw.hat,
            raw_axes: self.axes.iter().map(|a| raw.axis(*a)).collect(),
            raw_buttons: raw.buttons,
            ..WheelState::default()
        };

        if let Some((axis, inverted)) =
            self.resolve(config.steering_axis, self.layout.steering, Some(false))
        {
            let mut value = raw.axis(axis);
            let mut center = self.center.unwrap_or(config.steering_center);
            if inverted == Some(true) {
                value = 1.0 - value;
                center = -center;
            }
            // Each side of the centre is scaled on its own, so both locks
            // still read the full angle of their side.
            let offset = value - 0.5 - center;
            let side = if offset < 0.0 {
                0.5 + center
            } else {
                0.5 - center
            };
            let half_range = config.range_degrees.max(1.0) / 2.0;
            state.angle = (offset / side.max(0.05)).clamp(-1.0, 1.0) * half_range;
            let half_lock = if config.lock_degrees > 0.0 {
                (config.lock_degrees / 2.0).min(half_range)
            } else {
                half_range
            };
            let steering = (state.angle / half_lock).clamp(-1.0, 1.0);
            let dead = config.steering_dead_zone.clamp(0.0, 0.9);
            state.steering = if steering.abs() <= dead {
                0.0
            } else {
                steering.signum() * (steering.abs() - dead) / (1.0 - dead)
            };
        }

        let dead = config.pedal_dead_zone.clamp(0.0, 0.9);
        let throttle = self.resolve(config.throttle_axis, self.layout.throttle, None);
        if config.combined_pedals {
            if let Some((axis, _)) = throttle {
                // The layout's rest end is that of a pedal of its own; a
                // shared axis is only flipped when the project says so.
                let mut value = raw.axis(axis);
                if matches!(
                    config.throttle_axis,
                    AxisChoice::Axis { inverted: true, .. }
                ) {
                    value = 1.0 - value;
                }
                state.throttle = pedal_output((0.5 - value) * 2.0, dead, config.pedal_saturation);
                state.brake = pedal_output((value - 0.5) * 2.0, dead, config.brake_saturation);
            }
        } else {
            if let Some((axis, inverted)) = throttle {
                let travel = self.pedals[0].travel(raw.axis(axis), inverted);
                state.throttle = pedal_output(travel, dead, config.pedal_saturation);
            }
            if let Some((axis, inverted)) = self.resolve(config.brake_axis, self.layout.brake, None)
            {
                let travel = self.pedals[1].travel(raw.axis(axis), inverted);
                state.brake = pedal_output(travel, dead, config.brake_saturation);
            }
        }
        if let Some((axis, inverted)) = self.resolve(config.clutch_axis, self.layout.clutch, None) {
            let travel = self.pedals[2].travel(raw.axis(axis), inverted);
            state.clutch = pedal_output(travel, dead, config.pedal_saturation);
        }

        for (index, control) in self.layout.buttons {
            if raw.button(*index) {
                state.held.push(*control);
            }
        }
        if state.held.contains(&WheelControl::GearReverse) {
            state.gear = -1;
        }
        for control in &state.held {
            if let WheelControl::GearSlot(n) = control {
                state.gear = *n as i8;
            }
        }
        let (x, y) = raw.hat;
        for (on, control) in [
            (y > 0, WheelControl::HatUp),
            (y < 0, WheelControl::HatDown),
            (x < 0, WheelControl::HatLeft),
            (x > 0, WheelControl::HatRight),
        ] {
            if on {
                state.held.push(control);
            }
        }
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g29() -> DeviceInfo {
        DeviceInfo {
            name: "G29 Driving Force Racing Wheel".into(),
            vendor: 0x046D,
            product: 0xC24F,
            driving: true,
            // As the G29 lists them on Windows without Logitech's software.
            axes: vec![AxisId::X, AxisId::Y, AxisId::Z, AxisId::Rz],
            buttons: 25,
            hats: 1,
            force_feedback: true,
        }
    }

    /// Wheel centred, pedals released (the G29 rests its pedals high).
    fn rest() -> RawState {
        let mut raw = RawState::default();
        raw.set_axis(AxisId::X, 0.5);
        for axis in [AxisId::Y, AxisId::Z, AxisId::Rz] {
            raw.set_axis(axis, 1.0);
        }
        raw
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn at_rest_everything_reads_zero() {
        let state = Mapper::new(&g29()).map(&rest(), &WheelConfig::default());
        assert_eq!(state.steering, 0.0);
        assert_eq!(
            (state.throttle, state.brake, state.clutch, state.gear),
            (0.0, 0.0, 0.0, 0)
        );
        assert!(state.held.is_empty());
    }

    #[test]
    fn steering_reports_degrees_and_the_lock_saturates_it() {
        let mut mapper = Mapper::new(&g29());
        let mut raw = rest();
        raw.set_axis(AxisId::X, 0.75);
        let state = mapper.map(&raw, &WheelConfig::default());
        assert!(close(state.angle, 225.0) && close(state.steering, 0.5));
        let locked = WheelConfig {
            lock_degrees: 450.0,
            ..WheelConfig::default()
        };
        let state = mapper.map(&raw, &locked);
        assert!(close(state.angle, 225.0) && close(state.steering, 1.0));
    }

    #[test]
    fn a_calibrated_centre_reads_straight_and_both_locks_stay_full() {
        let mut mapper = Mapper::new(&g29());
        let config = WheelConfig::default();
        let mut raw = rest();
        raw.set_axis(AxisId::X, 0.55);
        mapper.calibrate_center(&raw, &config);
        assert!(close(mapper.map(&raw, &config).steering, 0.0));
        raw.set_axis(AxisId::X, 1.0);
        assert!(close(mapper.map(&raw, &config).steering, 1.0));
        raw.set_axis(AxisId::X, 0.0);
        assert!(close(mapper.map(&raw, &config).steering, -1.0));
    }

    #[test]
    fn a_steering_dead_zone_is_rescaled_out() {
        let config = WheelConfig {
            steering_dead_zone: 0.1,
            ..WheelConfig::default()
        };
        let mut mapper = Mapper::new(&g29());
        let mut raw = rest();
        raw.set_axis(AxisId::X, 0.54);
        assert_eq!(mapper.map(&raw, &config).steering, 0.0);
        raw.set_axis(AxisId::X, 1.0);
        assert!(close(mapper.map(&raw, &config).steering, 1.0));
    }

    #[test]
    fn inverted_pedals_read_their_travel_with_dead_zones() {
        let mut mapper = Mapper::new(&g29());
        let config = WheelConfig::default();
        let mut raw = rest();
        mapper.map(&raw, &config);
        raw.set_axis(AxisId::Z, 0.0);
        raw.set_axis(AxisId::Rz, 0.5);
        raw.set_axis(AxisId::Y, 0.99);
        let state = mapper.map(&raw, &config);
        assert_eq!(state.throttle, 1.0);
        assert!(close(state.brake, 0.5), "{}", state.brake);
        assert_eq!(state.clutch, 0.0, "inside the dead zone");
    }

    #[test]
    fn a_pedal_that_only_ever_read_the_middle_is_released() {
        let mut mapper = Mapper::new(&g29());
        let raw = RawState::default();
        let state = mapper.map(&raw, &WheelConfig::default());
        assert_eq!((state.throttle, state.brake, state.clutch), (0.0, 0.0, 0.0));
    }

    #[test]
    fn an_unknown_wheel_learns_which_end_its_pedals_rest_at() {
        let info = DeviceInfo {
            name: "Some Wheel".into(),
            axes: vec![AxisId::X, AxisId::Y, AxisId::Z],
            ..DeviceInfo::default()
        };
        for rest_at in [0.0, 1.0] {
            let mut mapper = Mapper::new(&info);
            let config = WheelConfig::default();
            let mut raw = RawState::default();
            raw.set_axis(AxisId::Y, rest_at);
            assert_eq!(mapper.map(&raw, &config).throttle, 0.0);
            raw.set_axis(AxisId::Y, 1.0 - rest_at);
            assert_eq!(mapper.map(&raw, &config).throttle, 1.0);
        }
    }

    #[test]
    fn combined_pedals_split_one_axis() {
        let config = WheelConfig {
            combined_pedals: true,
            ..WheelConfig::default()
        };
        let mut mapper = Mapper::new(&g29());
        let mut raw = rest();
        raw.set_axis(AxisId::Z, 0.0);
        let state = mapper.map(&raw, &config);
        assert_eq!((state.throttle, state.brake), (1.0, 0.0));
        raw.set_axis(AxisId::Z, 1.0);
        let state = mapper.map(&raw, &config);
        assert_eq!((state.throttle, state.brake), (0.0, 1.0));
    }

    #[test]
    fn an_axis_can_be_reassigned_flipped_or_dropped() {
        assert_eq!(AxisChoice::parse("auto"), AxisChoice::Auto);
        assert_eq!(AxisChoice::parse(""), AxisChoice::Auto);
        assert_eq!(AxisChoice::parse("none"), AxisChoice::None);
        assert_eq!(
            AxisChoice::parse("-rz"),
            AxisChoice::Axis {
                axis: AxisId::Rz,
                inverted: true
            }
        );
        let config = WheelConfig {
            throttle_axis: AxisChoice::None,
            brake_axis: AxisChoice::parse("-Z"),
            ..WheelConfig::default()
        };
        let mut raw = rest();
        raw.set_axis(AxisId::Z, 0.0);
        let state = Mapper::new(&g29()).map(&raw, &config);
        assert_eq!((state.throttle, state.brake), (0.0, 1.0));
    }

    #[test]
    fn buttons_gears_and_the_hat_are_named() {
        let mut raw = rest();
        // Right paddle (4), third gear (14).
        raw.buttons = (1 << 4) | (1 << 14);
        raw.hat = (-1, 1);
        let state = Mapper::new(&g29()).map(&raw, &WheelConfig::default());
        assert_eq!(state.gear, 3);
        for control in [
            WheelControl::PaddleRight,
            WheelControl::GearSlot(3),
            WheelControl::HatUp,
            WheelControl::HatLeft,
        ] {
            assert_eq!(state.value(control), 1.0, "{control:?}");
        }
        assert_eq!(state.value(WheelControl::Button(5)), 1.0);
        assert_eq!(state.value(WheelControl::PaddleLeft), 0.0);
        raw.buttons = 1 << 18;
        assert_eq!(
            Mapper::new(&g29()).map(&raw, &WheelConfig::default()).gear,
            -1
        );
    }

    #[test]
    fn every_control_has_a_name_that_finds_it() {
        for control in WheelControl::all() {
            assert_eq!(WheelControl::from_name(&control.name()), Some(control));
        }
    }
}
