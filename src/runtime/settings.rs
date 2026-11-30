//! The project's input settings (`project.input`): how the devices are read,
//! and the mapping a level that names none gives its player. A running
//! session takes a change on its next tick.
//!
//! What an action does with its keys (dead zones, hold times, modifiers) is
//! authored on the input assets.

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
}

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            stick_direction_threshold: super::raw::DEFAULT_STICK_DIRECTION,
            gamepad: true,
            default_player_mapping: String::new(),
        }
    }
}

impl InputSettings {
    /// The `project.input` values in `config`, the default for any that is
    /// missing or of another type.
    pub fn from_config(config: &ConfigManager) -> Self {
        let defaults = Self::default();
        let get = |key: &str| config.get(NS_PROJECT, OWNER, key).ok();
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
    let _ = cfg.register(NS_PROJECT, OWNER, schema);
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
