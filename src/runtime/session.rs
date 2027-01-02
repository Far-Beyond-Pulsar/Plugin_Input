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
//!
//! A pawn whose class already carries a `PlayerInputComponent` keeps it:
//! possession reuses the first enabled one (filling its mapping only when it
//! is empty) instead of attaching a second, because two components naming the
//! same mapping would evaluate it twice and publish every action twice in the
//! same tick. A reused component belongs to the pawn's class, so possession
//! does not detach it when it ends.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

use std::path::Path;

use engine_backend::scene::game_hooks::PossessionContext;
use pulsar_events::EventHub;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_world_registry::{attach_component, ComponentPayload};

use super::component::{InputMapPath, PlayerInputComponent, PLAYER_INPUT_CLASS_NAME};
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

/// The `PlayerInputComponent` instances already on `pawn`, in attachment
/// order: the ones the pawn's own class or prefab placed.
fn own_player_input(world: &World, pawn: Entity) -> Vec<Entity> {
    attachments::instances(world, pawn)
        .into_iter()
        .filter(|instance| world.get::<PlayerInputComponent>(*instance).is_some())
        .collect()
}

/// Whether the pawn's own class already steers it: an enabled
/// `PlayerInputComponent` that names a mapping.
fn brings_own_mapping(world: &World, pawn: Entity) -> bool {
    own_player_input(world, pawn).into_iter().any(|instance| {
        attachments::is_enabled(world, instance)
            && world
                .get::<PlayerInputComponent>(instance)
                .is_some_and(|c| c.enabled && !c.mapping.trim().is_empty())
    })
}

/// Put the level's input mapping (or the project's default) to work on the
/// possessed `pawn`. A pawn that already carries its own `PlayerInputComponent`
/// keeps it (its mapping is filled in only when empty), so the mapping is
/// evaluated once and every action is published once per input. Otherwise a
/// `PlayerInputComponent` is attached. `None` when neither the level nor the
/// project names a mapping: not a failure, a pawn may bring its own, and a
/// level may possess a pawn nothing steers.
pub fn possess(
    world: &mut World,
    pawn: Entity,
    context: &PossessionContext<'_>,
) -> Result<Option<Entity>, String> {
    // The runtime otherwise finds the project from the environment, the open
    // project or the working directory; this session knows better, and it is
    // per world. Set before anything returns: a pawn's own component needs it
    // even when neither the level nor the project names a mapping.
    super::set_world_project_root(world, Some(context.project_root.to_path_buf()));

    let project = InputSettings::from_config(engine_state::settings::global_config());
    let Some(mapping) = mapping_or_default(player_input_mapping(context), &project) else {
        if !brings_own_mapping(world, pawn) {
            tracing::warn!(
                "No Player Input Mapping is set for this level, as the project's default or on \
                 the player character: it receives no input (World Settings, Input; Project \
                 Settings, Input)"
            );
        }
        return Ok(None);
    };
    let existing = own_player_input(world, pawn);
    if let Some(&instance) = existing
        .iter()
        .find(|instance| attachments::is_enabled(world, **instance))
        .or_else(|| existing.first())
    {
        if existing.len() > 1 {
            tracing::warn!(
                count = existing.len(),
                "The possessed pawn carries {} PlayerInputComponents: every mapping is evaluated \
                 and each action is published once per component",
                existing.len()
            );
        }
        reuse_player_input(world, instance, &mapping);
        // The component is the pawn's own: the possession did not attach it,
        // so the game loop must not detach it when the possession ends.
        return Ok(None);
    }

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

/// Point the pawn's own `PlayerInputComponent` at the level's `mapping` when
/// its own is empty; a mapping the class named is kept as authored. A
/// disabled component is left disabled, with a warning: possession routes no
/// input through it.
fn reuse_player_input(world: &mut World, instance: Entity, mapping: &str) {
    let own = world
        .get::<PlayerInputComponent>(instance)
        .map(|component| component.mapping.trim().to_owned())
        .unwrap_or_default();
    if own.is_empty() {
        if let Some(mut component) = world.get_mut::<PlayerInputComponent>(instance) {
            component.mapping = InputMapPath::new(mapping);
            tracing::info!(
                %mapping,
                "Player input mapping applied to the pawn's own PlayerInputComponent"
            );
        }
    } else {
        tracing::info!(
            mapping = %own,
            level = %mapping,
            "Player input reuses the pawn's own PlayerInputComponent; its mapping is kept"
        );
    }
    if !attachments::is_enabled(world, instance) {
        tracing::warn!(
            "The possessed pawn's own PlayerInputComponent is disabled: the player receives no \
             input"
        );
    }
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

#[cfg(test)]
mod possession_tests {
    use std::sync::{Arc, Mutex};

    use pulsar_events::gamma::{Channel, DynValue, SubscribeOptions};
    use pulsar_events::FlushPoint;
    use pulsar_world_registry::pulsar_scene_model::ComponentOwner;

    use super::*;
    use crate::model::{ActionAsset, ActionRef, Asset, MappingAsset};
    use crate::runtime::driver::{Driver, Wanted};

    const SPACE: i64 = 62;

    /// A world with one pawn carrying a `PlayerInputComponent` of its own,
    /// and the level mapping `level` names.
    fn possessed_pawn(mapping: &str, level: &str) -> (World, Entity) {
        let mut world = World::new();
        let pawn = world.spawn();
        attach_component(
            &mut world,
            pawn,
            NewInstance::new(PLAYER_INPUT_CLASS_NAME),
            ComponentPayload::Json(serde_json::json!({
                "enabled": true,
                "mapping": mapping,
                "priority": 0,
            })),
        )
        .expect("the Player Input class is registered");
        let roles = pulsar_traits::WorldRoles::default()
            .with_settings(serde_json::json!({ PLAYER_INPUT_MAPPING_KEY: level }));
        let context = PossessionContext {
            project_root: Path::new("C:/pulsar-test-project"),
            roles: &roles,
        };
        let attached = possess(&mut world, pawn, &context).expect("possession succeeds");
        assert!(
            attached.is_none(),
            "possession attached a second component instead of reusing the pawn's own"
        );
        crate::runtime::set_world_project_root(&world, None);
        (world, pawn)
    }

    #[test]
    fn a_pawns_own_component_is_reused_not_duplicated() {
        let (world, pawn) = possessed_pawn("input/Own.inputmap", "input/Level.inputmap");
        let components = own_player_input(&world, pawn);
        assert_eq!(components.len(), 1, "possession added a second component");
        let component = world
            .get::<PlayerInputComponent>(components[0])
            .expect("the component is live");
        assert_eq!(component.mapping.trim(), "input/Own.inputmap");
        assert!(component.enabled);
        assert!(attachments::is_enabled(&world, components[0]));
    }

    #[test]
    fn an_empty_mapping_takes_the_levels() {
        let (world, pawn) = possessed_pawn("", "input/Level.inputmap");
        let components = own_player_input(&world, pawn);
        assert_eq!(components.len(), 1);
        let component = world
            .get::<PlayerInputComponent>(components[0])
            .expect("the component is live");
        assert_eq!(component.mapping.trim(), "input/Level.inputmap");
    }

    #[test]
    fn only_an_enabled_component_with_a_mapping_counts_as_the_pawns_own() {
        for (mapping, enabled, counts) in [
            ("input/Own.inputmap", true, true),
            ("", true, false),
            ("input/Own.inputmap", false, false),
        ] {
            let mut world = World::new();
            let pawn = world.spawn();
            attach_component(
                &mut world,
                pawn,
                NewInstance::new(PLAYER_INPUT_CLASS_NAME),
                ComponentPayload::Json(serde_json::json!({
                    "enabled": enabled,
                    "mapping": mapping,
                    "priority": 0,
                })),
            )
            .expect("the Player Input class is registered");
            assert_eq!(
                brings_own_mapping(&world, pawn),
                counts,
                "{mapping:?}, enabled {enabled}"
            );
        }
    }

    /// The regression for #2395: a pawn whose class already names the level's
    /// mapping hears each action once after possession. Before the fix
    /// possession attached a second component, and the runtime evaluated the
    /// same mapping twice, so every phase was published twice.
    #[test]
    fn a_tap_after_possession_publishes_one_action_to_a_pawn_with_its_own_component() {
        let project = TempProject::new("possession_once");
        let (world, pawn) = possessed_pawn("input/Game.inputmap", "input/Game.inputmap");

        let wanted: Vec<Wanted> = world
            .query::<(&PlayerInputComponent, &ComponentOwner)>()
            .filter(|(_, (component, link))| {
                component.enabled && link.is_enabled() && !component.mapping.trim().is_empty()
            })
            .map(|(instance, (component, link))| Wanted {
                holder: instance.bits(),
                owner: link.entity().bits(),
                mapping: component.mapping.trim().to_string(),
                priority: component.priority,
            })
            .collect();
        assert_eq!(wanted.len(), 1, "the pawn has two input components");

        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        frame(&mut driver, &hub, &wanted);
        assert_eq!(driver.active_mappings(), 1);

        let started = listen(&hub, "input::Jump.started", Channel::Entity(pawn.bits()));
        let triggered = listen(&hub, "input::Jump.triggered", Channel::Entity(pawn.bits()));
        let completed = listen(&hub, "input::Jump.completed", Channel::Entity(pawn.bits()));

        hub.publish(
            Channel::Global,
            pulsar_events::builtin::KeyDown { key: SPACE },
        );
        frame(&mut driver, &hub, &wanted);
        frame(&mut driver, &hub, &wanted);
        hub.publish(
            Channel::Global,
            pulsar_events::builtin::KeyUp { key: SPACE },
        );
        frame(&mut driver, &hub, &wanted);

        assert_eq!(started.lock().unwrap().len(), 1);
        assert_eq!(triggered.lock().unwrap().len(), 2);
        assert_eq!(completed.lock().unwrap().len(), 1);
        assert_eq!(triggered.lock().unwrap()[0][0], DynValue::U64(pawn.bits()));
    }

    /// A project with one `Jump` action bound to Space, as the driver's own
    /// tests make it.
    struct TempProject {
        root: std::path::PathBuf,
    }

    impl TempProject {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "input_plugin_possession_{}_{name}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("input")).unwrap();
            let jump = ActionAsset::new();
            std::fs::write(root.join("input/Jump.inputaction"), jump.to_text()).unwrap();
            let mut map = MappingAsset::new();
            let category = map.categories[0].id;
            map.add_entry(
                category,
                "Keyboard.Space",
                Some(ActionRef::new(jump.id.clone(), "input/Jump.inputaction")),
            );
            std::fs::write(root.join("input/Game.inputmap"), map.to_text()).unwrap();
            Self { root }
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.root).ok();
        }
    }

    /// One frame the way the tick loop runs it: input flush, the driver,
    /// then the flush after it.
    fn frame(driver: &mut Driver, hub: &EventHub, wanted: &[Wanted]) {
        hub.flush(FlushPoint::AfterInput);
        driver.frame(hub, 0.016, wanted);
        hub.flush(FlushPoint::AfterSystems);
    }

    fn listen(hub: &EventHub, name: &str, channel: Channel) -> Arc<Mutex<Vec<Vec<DynValue>>>> {
        let id = hub
            .descriptor_by_name(name)
            .unwrap_or_else(|| panic!("`{name}` isn't registered"))
            .id;
        let seen: Arc<Mutex<Vec<Vec<DynValue>>>> = Arc::default();
        let sink = seen.clone();
        std::mem::forget(hub.bus().subscribe_dyn(
            id,
            SubscribeOptions::channel(channel),
            move |event| sink.lock().unwrap().push(event.fields.clone()),
        ));
        seen
    }
}
