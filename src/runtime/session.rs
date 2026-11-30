//! The input plugin's part in a game session (the game loop calls these
//! through `engine_backend::scene::game_hooks::GameSessionRegistration`,
//! which `crate::registrations` submits).
//!
//! Possession is what routes the local player's keys, mouse and pad to their
//! character: once the controller possesses the pawn, a
//! `PlayerInputComponent` carrying the level's mapping (the World Settings
//! field this plugin registers, [`PLAYER_INPUT_MAPPING_KEY`]) is attached to
//! the pawn, and the runtime publishes
//! `input::<Action>.triggered` (and its other phases) on the pawn's own
//! event channel, where a `Self`-scoped handler in the character's Blueprint
//! hears its player. The game loop detaches it when the possession ends.

use std::path::Path;

use engine_backend::scene::game_hooks::PossessionContext;
use pulsar_events::EventHub;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{attach_component, ComponentPayload};

use super::component::PLAYER_INPUT_CLASS_NAME;
use super::settings::InputSettings;

/// Key in the level's `world_settings` holding the project-relative path of
/// the `.inputmap` the local player's controller brings to its pawn. A level
/// saved before it existed has none.
pub const PLAYER_INPUT_MAPPING_KEY: &str = "player_input_mapping";

/// The level's player input mapping, from its settings: a project-relative
/// path, trimmed, with forward slashes. Passed on as written: the input
/// runtime finds the asset (or reports it missing).
pub fn player_input_mapping(context: &PossessionContext<'_>) -> Option<String> {
    context
        .roles
        .setting(PLAYER_INPUT_MAPPING_KEY)
        .and_then(serde_json::Value::as_str)
        .map(|path| path.trim().replace('\\', "/"))
        .filter(|path| !path.is_empty())
}

/// Declare the events of every input action of the project on `hub`.
///
/// A mapping registers its actions' events only once it is active, which is
/// after a Blueprint that handles `input::Jump.triggered` has linked and
/// started; declaring them up front lets any class subscribe whichever loads
/// first.
pub fn begin(hub: &EventHub, project_root: &Path) {
    let actions = super::events::declare_project_events(hub, project_root);
    tracing::debug!(actions, "Declared the project's input action events");
}

/// The mapping a player gets: the level's, else the project's default.
fn mapping_or_default(level: Option<String>, project: &InputSettings) -> Option<String> {
    level.or_else(|| Some(project.default_player_mapping.clone()).filter(|path| !path.is_empty()))
}

/// Put the level's input mapping (or the project's default) to work on the
/// possessed `pawn`: attach a `PlayerInputComponent` for it. `None` when
/// neither names one: not a failure, a level may possess a pawn nothing
/// steers.
pub fn possess(
    world: &mut World,
    pawn: Entity,
    context: &PossessionContext<'_>,
) -> Result<Option<Entity>, String> {
    let project = InputSettings::from_config(engine_state::settings::global_config());
    let Some(mapping) = mapping_or_default(player_input_mapping(context), &project) else {
        tracing::warn!(
            "No Player Input Mapping is set for this level or as the project's default: the \
             player character receives no input (World Settings, Input; Project Settings, Input)"
        );
        return Ok(None);
    };
    // The runtime otherwise finds the project from the environment or the
    // working directory; this session knows better, and it is per world.
    super::set_world_project_root(world, Some(context.project_root.to_path_buf()));
    let instance = attach_component(
        world,
        pawn,
        NewInstance::new(PLAYER_INPUT_CLASS_NAME),
        ComponentPayload::Json(serde_json::json!({
            "enabled": true,
            "mapping": mapping,
            "priority": 0,
        })),
    )
    .map_err(|error| {
        format!("Player input mapping '{mapping}' could not be put to work on the pawn: {error}")
    })?;
    tracing::info!(%mapping, "Player input routed to the possessed pawn");
    Ok(Some(instance))
}

#[cfg(test)]
mod default_mapping_tests {
    use super::*;

    #[test]
    fn a_level_naming_no_mapping_gets_the_projects() {
        let none = InputSettings::default();
        let project = InputSettings {
            default_player_mapping: "input/default.inputmap".into(),
            ..InputSettings::default()
        };
        let level = Some("input/level.inputmap".to_owned());
        assert_eq!(mapping_or_default(None, &none), None);
        assert_eq!(
            mapping_or_default(None, &project).as_deref(),
            Some("input/default.inputmap")
        );
        assert_eq!(mapping_or_default(level.clone(), &project), level);
    }
}
