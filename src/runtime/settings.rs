//! The project's input settings (`project.input`): how the devices are read,
//! and the mapping a level that names none gives its player. A running
//! session takes a change on its next tick.
//!
//! What an action does with its keys (dead zones, hold times, modifiers) is
//! authored on the input assets.

use crate::ffb::ForceConfig;
use crate::wheel::{AxisChoice, WheelConfig};

use super::wheel::WheelSettings;
use engine_state::settings::{
    ConfigManager, ConfigValue, FieldType, NamespaceSchema, SchemaEntry, Validator, NS_PROJECT,
};

/// The project settings owner.
pub const OWNER: &str = "input";

/// How a session reads its devices.
#[derive(Clone, Debug, PartialEq)]
pub struct InputSettings {
    /// How far a stick must be pushed for its direction buttons to read as
    /// down.
    pub stick_direction_threshold: f32,
    /// Whether game controllers are read.
    pub gamepad: bool,
    /// The `.inputmap` (project-relative) the player gets in a level that
    /// names none; empty: no mapping.
    pub default_player_mapping: String,
    /// Whether steering wheels are read.
    pub wheel_enabled: bool,
    /// Calibration, ranges, dead zones and axis assignments.
    pub wheel: WheelSettings,
    /// Force feedback: on, and how strong.
    pub force: ForceConfig,
}

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            stick_direction_threshold: super::raw::DEFAULT_STICK_DIRECTION,
            gamepad: true,
            default_player_mapping: String::new(),
            wheel_enabled: true,
            wheel: WheelSettings::default(),
            force: ForceConfig::default(),
        }
    }
}

impl InputSettings {
    /// The `project.input` values in `config`, the default for any that is
    /// missing or of another type.
    pub fn from_config(config: &ConfigManager) -> Self {
        let defaults = Self::default();
        let get = |key: &str| config.get(NS_PROJECT, OWNER, key).ok();
        let number = |key: &str, default: f32, min: f32, max: f32| {
            get(key)
                .and_then(|v| v.as_float().ok())
                .map_or(default, |v| (v as f32).clamp(min, max))
        };
        let flag =
            |key: &str, default: bool| get(key).and_then(|v| v.as_bool().ok()).unwrap_or(default);
        let text = |key: &str| {
            get(key)
                .and_then(|v| v.as_str().ok().map(|s| s.trim().to_owned()))
                .unwrap_or_default()
        };
        let base = WheelConfig::default();
        let axis = |key: &str| AxisChoice::parse(&text(key));
        let wheel = WheelSettings {
            config: WheelConfig {
                range_degrees: number("wheel_range_degrees", base.range_degrees, 40.0, 2880.0),
                lock_degrees: number("wheel_lock_degrees", base.lock_degrees, 0.0, 2880.0),
                steering_dead_zone: number(
                    "wheel_steering_dead_zone",
                    base.steering_dead_zone,
                    0.0,
                    0.5,
                ),
                steering_center: number("wheel_steering_center", base.steering_center, -0.25, 0.25),
                pedal_dead_zone: number("wheel_pedal_dead_zone", base.pedal_dead_zone, 0.0, 0.4),
                pedal_saturation: number("wheel_pedal_saturation", base.pedal_saturation, 0.3, 1.0),
                brake_saturation: number("wheel_brake_saturation", base.brake_saturation, 0.1, 1.0),
                combined_pedals: flag("wheel_combined_pedals", base.combined_pedals),
                steering_axis: axis("wheel_steering_axis"),
                throttle_axis: axis("wheel_throttle_axis"),
                brake_axis: axis("wheel_brake_axis"),
                clutch_axis: axis("wheel_clutch_axis"),
            },
            device: text("wheel_device"),
        };
        Self {
            stick_direction_threshold: get("stick_direction_threshold")
                .and_then(|v| v.as_float().ok())
                .map_or(defaults.stick_direction_threshold, |v| {
                    v.clamp(0.05, 0.95) as f32
                }),
            gamepad: get("gamepad_enabled")
                .and_then(|v| v.as_bool().ok())
                .unwrap_or(defaults.gamepad),
            default_player_mapping: get("default_player_mapping")
                .and_then(|v| v.as_str().ok().map(str::to_owned))
                .map(|path| path.trim().replace('\\', "/"))
                .unwrap_or(defaults.default_player_mapping),
            wheel_enabled: flag("wheel_enabled", defaults.wheel_enabled),
            wheel,
            force: ForceConfig {
                enabled: flag("ffb_enabled", defaults.force.enabled),
                wheel_strength: number("ffb_strength", defaults.force.wheel_strength, 0.0, 1.0),
                rumble_strength: number(
                    "ffb_rumble_strength",
                    defaults.force.rumble_strength,
                    0.0,
                    1.0,
                ),
                invert_constant: flag("ffb_invert_constant", defaults.force.invert_constant),
                crash_strength: number(
                    "ffb_crash_strength",
                    defaults.force.crash_strength,
                    0.0,
                    1.0,
                ),
            },
        }
    }
}

/// Register the `project.input` settings.
pub fn register(cfg: &'static ConfigManager) {
    let defaults = InputSettings::default();
    let schema = NamespaceSchema::new("Input", "How the game reads its devices")
        .setting(
            "default_player_mapping",
            SchemaEntry::new(
                "The input mapping (.inputmap, a project path) the player gets in a level whose \
                 World Settings name none. Empty: such a level gives the player no input",
                defaults.default_player_mapping.as_str(),
            )
            .label("Default Player Input Mapping")
            .page("Player")
            .field_type(FieldType::TextInput {
                placeholder: Some("assets/input/player.inputmap".to_owned()),
                multiline: false,
            }),
        )
        .setting(
            "gamepad_enabled",
            SchemaEntry::new(
                "Game controllers are read. Off, only the keyboard and mouse count",
                defaults.gamepad,
            )
            .label("Game Controllers")
            .page("Devices")
            .field_type(FieldType::Checkbox),
        )
        .setting(
            "stick_direction_threshold",
            SchemaEntry::new(
                "How far a stick must be pushed for its Up, Down, Left and Right buttons to \
                 read as pressed",
                ConfigValue::Float(f64::from(defaults.stick_direction_threshold)),
            )
            .label("Stick Direction Threshold")
            .page("Devices")
            .field_type(FieldType::Slider {
                min: 0.05,
                max: 0.95,
                step: 0.05,
            })
            .validator(Validator::float_range(0.05, 0.95)),
        );
    let _ = cfg.register(NS_PROJECT, OWNER, force_settings(wheel_settings(schema)));
}

/// The "Force Feedback" page.
fn force_settings(schema: NamespaceSchema) -> NamespaceSchema {
    let base = ForceConfig::default();
    let strength = |label: &str, help: &str, default: f32| {
        SchemaEntry::new(help, ConfigValue::Float(f64::from(default)))
            .label(label)
            .page("Force Feedback")
            .field_type(FieldType::Slider {
                min: 0.0,
                max: 1.0,
                step: 0.05,
            })
            .validator(Validator::float_range(0.0, 1.0))
    };
    let toggle = |label: &str, help: &str, default: bool| {
        SchemaEntry::new(help, default)
            .label(label)
            .page("Force Feedback")
            .field_type(FieldType::Checkbox)
    };
    schema
        .setting(
            "ffb_enabled",
            toggle(
                "Force Feedback",
                "Scripts may drive a wheel's motor and rumble gamepads",
                base.enabled,
            ),
        )
        .setting(
            "ffb_strength",
            strength(
                "Wheel Strength",
                "The most of the wheel motor's power all forces together may use. A direct drive                  wheel can hurt: raise it with care",
                base.wheel_strength,
            ),
        )
        .setting(
            "ffb_crash_strength",
            strength(
                "Crash Strength",
                "The most of the wheel motor's power a crash jolt may use, apart from Wheel Strength. Jolts are short, but a direct drive wheel can hurt",
                base.crash_strength,
            ),
        )
        .setting(
            "ffb_rumble_strength",
            strength(
                "Rumble Strength",
                "The most of a gamepad's motors the game may use",
                base.rumble_strength,
            ),
        )
        .setting(
            "ffb_invert_constant",
            toggle(
                "Invert Constant Force",
                "For a wheel whose driver pushes the other way: a positive force should turn it \
                 right",
                base.invert_constant,
            ),
        )
}

/// The "Steering Wheel" page.
fn wheel_settings(schema: NamespaceSchema) -> NamespaceSchema {
    let base = WheelConfig::default();
    let slider = |label: &str, help: &str, default: f32, min: f32, max: f32, step: f32| {
        SchemaEntry::new(help, ConfigValue::Float(f64::from(default)))
            .label(label)
            .page("Steering Wheel")
            .field_type(FieldType::Slider {
                min: f64::from(min),
                max: f64::from(max),
                step: f64::from(step),
            })
            .validator(Validator::float_range(f64::from(min), f64::from(max)))
    };
    let toggle = |label: &str, help: &str, default: bool| {
        SchemaEntry::new(help, default)
            .label(label)
            .page("Steering Wheel")
            .field_type(FieldType::Checkbox)
    };
    let text = |label: &str, help: &str, placeholder: &str| {
        SchemaEntry::new(help, "")
            .label(label)
            .page("Steering Wheel")
            .field_type(FieldType::TextInput {
                placeholder: Some(placeholder.to_owned()),
                multiline: false,
            })
    };
    let axis_help = "`auto` (the wheel's layout), `none`, or an axis name (X, Y, Z, Rx, Ry, Rz, \
                     Slider0, Slider1); `-` in front flips it";
    schema
        .setting(
            "wheel_enabled",
            toggle(
                "Steering Wheels",
                "Steering wheels, pedals and shifters are read",
                true,
            ),
        )
        .setting(
            "wheel_range_degrees",
            slider(
                "Wheel Range (degrees)",
                "The wheel's travel from lock to lock, as the wheel is set up",
                base.range_degrees,
                40.0,
                2880.0,
                10.0,
            ),
        )
        .setting(
            "wheel_lock_degrees",
            slider(
                "Steering Lock (degrees)",
                "The travel, lock to lock, at which steering reads full. 0: the whole range",
                base.lock_degrees,
                0.0,
                2880.0,
                10.0,
            ),
        )
        .setting(
            "wheel_steering_dead_zone",
            slider(
                "Steering Dead Zone",
                "How much around straight ahead reads as straight",
                base.steering_dead_zone,
                0.0,
                0.5,
                0.005,
            ),
        )
        .setting(
            "wheel_steering_center",
            slider(
                "Steering Center",
                "Calibration: where straight ahead is, off the middle of the axis",
                base.steering_center,
                -0.25,
                0.25,
                0.002,
            ),
        )
        .setting(
            "wheel_pedal_dead_zone",
            slider(
                "Pedal Dead Zone",
                "Pedal travel from released that reads as 0",
                base.pedal_dead_zone,
                0.0,
                0.4,
                0.005,
            ),
        )
        .setting(
            "wheel_pedal_saturation",
            slider(
                "Throttle and Clutch Full At",
                "Pedal travel at which throttle and clutch read 1",
                base.pedal_saturation,
                0.3,
                1.0,
                0.01,
            ),
        )
        .setting(
            "wheel_brake_saturation",
            slider(
                "Brake Full At",
                "Pedal travel at which the brake reads 1: lower it for a stiff pedal",
                base.brake_saturation,
                0.1,
                1.0,
                0.01,
            ),
        )
        .setting(
            "wheel_combined_pedals",
            toggle(
                "Combined Pedals",
                "Throttle and brake share the throttle axis, throttle one way and brake the other",
                false,
            ),
        )
        .setting(
            "wheel_steering_axis",
            text("Steering Axis", axis_help, "auto"),
        )
        .setting(
            "wheel_throttle_axis",
            text("Throttle Axis", axis_help, "auto"),
        )
        .setting("wheel_brake_axis", text("Brake Axis", axis_help, "auto"))
        .setting("wheel_clutch_axis", text("Clutch Axis", axis_help, "auto"))
        .setting(
            "wheel_device",
            text(
                "Wheel Device",
                "Read the game controller whose name contains this. Empty: the first wheel found",
                "",
            ),
        )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A settings database holding only the input schema.
    pub(crate) fn config() -> &'static ConfigManager {
        let config: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        register(config);
        config
    }

    #[test]
    fn the_schema_defaults_are_the_default_settings() {
        assert_eq!(
            InputSettings::from_config(config()),
            InputSettings::default()
        );
    }

    #[test]
    fn every_setting_reaches_the_configuration() {
        for (key, value) in [
            ("stick_direction_threshold", ConfigValue::Float(0.25)),
            ("gamepad_enabled", ConfigValue::Bool(false)),
            (
                "default_player_mapping",
                ConfigValue::String("input\\player.inputmap".into()),
            ),
            ("wheel_enabled", ConfigValue::Bool(false)),
            ("wheel_range_degrees", ConfigValue::Float(540.0)),
            ("wheel_lock_degrees", ConfigValue::Float(360.0)),
            ("wheel_steering_dead_zone", ConfigValue::Float(0.1)),
            ("wheel_steering_center", ConfigValue::Float(0.1)),
            ("wheel_pedal_dead_zone", ConfigValue::Float(0.1)),
            ("wheel_pedal_saturation", ConfigValue::Float(0.8)),
            ("wheel_brake_saturation", ConfigValue::Float(0.6)),
            ("wheel_combined_pedals", ConfigValue::Bool(true)),
            ("wheel_steering_axis", ConfigValue::String("-X".into())),
            ("wheel_throttle_axis", ConfigValue::String("Rz".into())),
            ("wheel_brake_axis", ConfigValue::String("none".into())),
            ("wheel_clutch_axis", ConfigValue::String("Y".into())),
            ("wheel_device", ConfigValue::String("G29".into())),
            ("ffb_enabled", ConfigValue::Bool(false)),
            ("ffb_strength", ConfigValue::Float(0.5)),
            ("ffb_rumble_strength", ConfigValue::Float(0.2)),
            ("ffb_crash_strength", ConfigValue::Float(0.3)),
            ("ffb_invert_constant", ConfigValue::Bool(true)),
        ] {
            let config = config();
            config
                .owner_handle(NS_PROJECT, OWNER)
                .unwrap()
                .set(key, value)
                .unwrap();
            assert_ne!(
                InputSettings::from_config(config),
                InputSettings::default(),
                "`{key}` reaches nothing"
            );
        }
    }
}
