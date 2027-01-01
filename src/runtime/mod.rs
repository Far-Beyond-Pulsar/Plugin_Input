//! The input runtime: devices in, mappings evaluated, actions out on the
//! Gamma event bus.
//!
//! | Module | What |
//! |---|---|
//! | [`raw`] | what every key reads right now |
//! | [`modify`], [`trigger`] | modifiers and trigger state machines |
//! | [`system`] | the active mappings and the per-frame evaluation |
//! | [`events`] | the `input` event namespace, and listening to the devices' events |
//! | [`gamepad`] | controllers, read on their own thread |
//! | [`wheel`] | the steering wheel, read on its own thread |
//! | [`wheel_natives`] | the `wheel::` script functions |
//! | [`force`] | force feedback, played on its own thread |
//! | [`force_natives`] | the `force_feedback::` script functions |
//! | [`assets`] | finding the project's mappings and noticing edits |
//! | [`driver`] | one session: the above, wired to an event hub |
//! | [`bindings`] | the keys the player chose, and the file they are kept in |
//! | [`listen`] | which key was just pressed, for a controls menu |
//! | [`input_natives`] | the `input::` script functions |
//! | [`component`] | `PlayerInputComponent` |
//! | [`session`] | the plugin's part in a game session and a possession |
//!
//! Only `run` here knows about the world (`crate::registrations` registers
//! it as the Player Input class's system); everything else is testable without one.

pub mod assets;
pub mod bindings;
pub mod component;
pub mod driver;
pub mod events;
pub mod force;
pub mod force_natives;
pub mod gamepad;
pub mod input_natives;
pub mod listen;
pub mod modify;
pub mod raw;
pub mod session;
pub mod settings;
pub mod system;
pub mod trigger;
pub mod wheel;
pub mod wheel_natives;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use pulsar_class::replication;
use pulsar_scenedb::World;
use pulsar_settings::project::Watch;
use pulsar_world_registry::pulsar_scene_model::presentation;
use pulsar_world_registry::pulsar_scene_model::ComponentOwner;
use pulsar_world_registry::SystemContext;

use component::PlayerInputComponent;
use driver::{Driver, Wanted};

/// A session nobody ticked for this long is shut down.
const IDLE_SESSION: Duration = Duration::from_secs(10);

/// One driver per `World`, keyed by the world's address: tick registrations
/// are plain function pointers and carry no session state.
static SESSIONS: LazyLock<Mutex<HashMap<usize, Session>>> = LazyLock::new(Mutex::default);

struct Session {
    driver: Driver,
    /// Reports a change of the project's input settings.
    settings: Watch,
    last_tick: Instant,
}

/// The project each world belongs to, by the world's address like `SESSIONS`.
static ROOTS: LazyLock<Mutex<HashMap<usize, PathBuf>>> = LazyLock::new(Mutex::default);

/// Tell the runtime which project `world` belongs to, for a host that knows:
/// its mappings are then found there, whatever the environment or working
/// directory say, and two worlds in one process may be in two projects.
/// `None` goes back to finding the project. Takes effect at the next frame.
pub fn set_world_project_root(world: &World, root: Option<PathBuf>) {
    let key = world as *const World as usize;
    let mut roots = ROOTS.lock().unwrap_or_else(|p| p.into_inner());
    match root {
        Some(root) => roots.insert(key, root),
        None => roots.remove(&key),
    };
}

/// End the input session of `world`: its devices, its mappings and its
/// listeners on the event hub are released. A host calls it when the game
/// over `world` ends, so a stopped session leaves nothing on its hub (the
/// next frame of a world that plays again starts a fresh session).
pub fn end_session(world: &World) {
    let key = world as *const World as usize;
    let session = SESSIONS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&key);
    // What the game asked of a motor ends with it.
    force::stop_all();
    // Stopping the controller thread waits for it: not under the lock.
    drop(session);
    ROOTS.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
}

/// What the pawn's player input action `action` reads for `motion` of the pointer
/// alone, in `world`'s session, when that is known ahead of the tick that
/// evaluates it (`Driver::pointer_value`). The frame's late look
/// (`crate::registrations`' `LookSourceRegistration`).
pub fn pointer_action_value(
    world: &World,
    pawn: pulsar_scenedb::Entity,
    action: &str,
    motion: [f32; 2],
) -> Option<[f32; 2]> {
    let key = world as *const World as usize;
    let sessions = SESSIONS.lock().unwrap_or_else(|p| p.into_inner());
    let value =
        sessions
            .get(&key)?
            .driver
            .pointer_value(pawn.bits(), action, [motion[0], -motion[1]])?;
    Some([value[0], value[1]])
}

/// Use the input session of `world`; `None` before its first frame.
pub(crate) fn with_driver<R>(world: &World, use_it: impl FnOnce(&mut Driver) -> R) -> Option<R> {
    let key = world as *const World as usize;
    let mut sessions = SESSIONS.lock().unwrap_or_else(|p| p.into_inner());
    sessions
        .get_mut(&key)
        .map(|session| use_it(&mut session.driver))
}

/// Bind the action `action` (its event name, `Jump`) to `key` (a key id like
/// `Keyboard.KeyJ`) from the next frame on, where a mapping attached to `owner`
/// (the pawn's entity, 0 for a global mapping) binds it. It takes the slot on
/// the key's device and leaves the action's other keys alone; where several
/// slots do different things (the four keys of a walk) this is an error, and
/// [`Driver::bind`] names the slot.
///
/// The choice is the player's: it is kept for the next run.
///
/// The key is bound even where other actions use it. Their names come back,
/// so a controls menu can warn or ask for another key;
/// empty means no conflict.
pub fn rebind_action(
    world: &World,
    owner: u64,
    action: &str,
    key: &str,
) -> Result<Vec<String>, String> {
    let owner = (owner != 0).then_some(owner);
    with_driver(world, |driver| driver.rebind(owner, action, key))
        .unwrap_or_else(|| Err("the input session is not running".to_string()))
}

/// The actions (event names) that use the key `key` (a key id) in the active
/// mappings, or with none active in the project's; empty when the key is free
/// or the session is not running. An entry with a chord or gesture of its own
/// does not count, as in the mapping editor's conflict warning.
pub fn key_users(world: &World, key: &str) -> Vec<String> {
    with_driver(world, |driver| driver.key_users(key)).unwrap_or_default()
}

/// The keys the action `action` (its event name) is bound to in the mapping
/// attached to `owner` (0 for a global mapping), in binding order; empty
/// when the session is not running or nothing is bound. A settings screen
/// reads them back to show what the player's keys are now.
pub fn action_keys(world: &World, owner: u64, action: &str) -> Vec<String> {
    let owner = (owner != 0).then_some(owner);
    let world_key = world as *const World as usize;
    let sessions = SESSIONS.lock().unwrap_or_else(|p| p.into_inner());
    sessions
        .get(&world_key)
        .map(|session| session.driver.keys(owner, action))
        .unwrap_or_default()
}

/// The mappings that are evaluated here.
fn wanted(world: &World) -> Vec<Wanted> {
    // In a multiplayer game the other players' characters are here too, and
    // the devices here are not theirs.
    let me = replication::local_player(world);
    let mine = |owner| replication::owner_of(world, owner).is_none_or(|player| player == me);
    world
        .query::<(&PlayerInputComponent, &ComponentOwner)>()
        .filter(|(_, (component, link))| {
            component.enabled
                && link.is_enabled()
                && !component.mapping.trim().is_empty()
                && mine(link.entity())
        })
        .map(|(instance, (component, link))| Wanted {
            holder: instance.bits(),
            owner: link.entity().bits(),
            mapping: component.mapping.trim().to_string(),
            priority: component.priority,
        })
        .collect()
}

/// One frame of input over the whole `World`: every enabled
/// `PlayerInputComponent`'s mapping evaluated and its actions published. The
/// `pulsar.input.devices` system of the Player Input class.
pub(crate) fn run(ctx: &mut SystemContext<'_>) {
    profiling::profile_scope!("Input::Tick");
    let (events, delta_seconds) = (ctx.events, ctx.delta_seconds);
    let wanted = wanted(ctx.world);
    let key = &*ctx.world as *const World as usize;
    let root = ROOTS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
        .cloned();
    let mut sessions = SESSIONS.lock().unwrap_or_else(|p| p.into_inner());
    let now = Instant::now();
    let idle: Vec<_> = sessions
        .extract_if(|&other, session| other != key && now - session.last_tick >= IDLE_SESSION)
        .collect();
    let session = sessions.entry(key).or_insert_with(|| {
        profiling::profile_scope!("Input::open_session");
        let mut driver = Driver::new(None, cfg!(feature = "gamepad"));
        // The tick runs with the world locked: the project is read on a thread of
        // its own, and a mapping is attached the frame after it is in.
        driver.scan_in_background();
        Session {
            driver,
            last_tick: now,
            settings: Watch::new(engine_state::settings::global_config(), settings::OWNER),
        }
    });
    session.last_tick = now;
    if session.settings.take() {
        session
            .driver
            .configure(&settings::InputSettings::from_config(
                engine_state::settings::global_config(),
            ));
    }
    if let Some(root) = root {
        session.driver.use_project_root(root);
    }
    if let Some(folder) = ctx
        .runtime
        .scope()
        .resource::<pulsar_world_registry::PlayerFolder>()
    {
        session.driver.keep_bindings_in(&folder.0);
    }
    let suppressed = ctx
        .runtime
        .scope()
        .resource::<pulsar_world_registry::GameplayInputSuppressed>();
    session.driver.set_suppressed(suppressed.is_some());
    session.driver.set_keyboard_taken(
        ctx.runtime
            .scope()
            .resource::<pulsar_world_registry::GameplayKeyboardTaken>()
            .is_some(),
    );
    session
        .driver
        .set_passthrough(suppressed.map_or(&[][..], |s| &s.passthrough[..]));
    session.driver.set_paused(
        presentation::get(ctx.world).is_some_and(|presentation| presentation.game_paused()),
    );
    session.driver.frame(events, delta_seconds, &wanted);
    // Stopping a controller thread waits for it: not under the lock.
    drop(sessions);
    drop(idle);
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_world_registry::pulsar_scene_model::{SceneWorldExt, SpawnObject};

    #[test]
    fn the_devices_here_steer_nobody_elses_character() {
        let mut world = World::new();
        let mut pawn = |id: &str, owner| {
            let object = SpawnObject::new(id).with_id(id.to_owned());
            let object = world.spawn_object(object).expect("a new object");
            let input = PlayerInputComponent {
                mapping: format!("{id}.inputmap").into(),
                ..Default::default()
            };
            pulsar_world_registry::attach_value(&mut world, object, input).expect("attached");
            replication::set_owner(&mut world, object, owner);
        };
        pawn("mine", Some(2));
        pawn("theirs", Some(1));
        pawn("nobodys", None);
        replication::mirror_server(&mut world, 2);
        let mut mappings: Vec<String> = wanted(&world).into_iter().map(|w| w.mapping).collect();
        mappings.sort();
        assert_eq!(mappings, ["mine.inputmap", "nobodys.inputmap"]);
    }
}
