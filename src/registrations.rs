//! What the input plugin registers: the one place it registers its
//! contributions (`build`, called by the root's `build`), grouped by the
//! engine seam each plugs into. The runtime part is what a game links; the
//! editor part comes with the `editor` feature.

use engine_backend::scene::{ClassSpec, ComponentsBuilder};
use pulsar_world_registry::{systems::COMPONENTS, System};

use crate::runtime::component::PlayerInputComponent;

/// The input runtime: one world-wide system a frame, after the component
/// lifecycles.
const DEVICES: System =
    System::new("pulsar.input.devices", crate::runtime::run).after(&[COMPONENTS]);

/// Everything the runtime part registers: the Player Input class with its
/// device system, and the game session.
pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // ── Component classes ───────────────────────────────────────────────────

    // One world-wide system a frame reads the devices, evaluates the active
    // mappings and publishes the `input::` events (`crate::runtime`).
    p.components().class::<PlayerInputComponent>(ClassSpec {
        systems: &[DEVICES],
        ..ClassSpec::default()
    });

    // ── Game session ────────────────────────────────────────────────────────

    // The session declares the project's action events, a possession puts the
    // level's mapping to work on the pawn, and the end releases the devices
    // (`crate::runtime::session`).
    p.add(engine_backend::scene::game_hooks::GameSessionRegistration {
        origin: p.origin(),
        name: "input.player",
        begin: Some(crate::runtime::session::begin),
        possess: Some(crate::runtime::session::possess),
        end: Some(crate::runtime::end_session),
    });
    p.add(engine_backend::scene::game_hooks::GameSessionPrepare {
        origin: p.origin(),
        name: "input.player",
        prepare: crate::library::scan_ahead,
    });

    // ── The frame's late look ───────────────────────────────────────────────

    // What the player's look action reads for the mouse motion no tick has
    // consumed yet, so the frame can turn the view by it
    // (`crate::runtime::pointer_action_value`).
    p.add(engine_backend::scene::game_hooks::LookSourceRegistration {
        origin: p.origin(),
        name: "input.pointer",
        look_value: crate::runtime::pointer_action_value,
    });

    // ── Script functions ────────────────────────────────────────────────────

    // The `input::` functions: what a controls menu shows and changes.
    p.add(pulsar_world_registry::ScriptFunctionsRegistration {
        origin: p.origin(),
        namespace: "input",
        functions: crate::runtime::input_natives::all,
    });

    // The `wheel::` functions: what the steering wheel reads now.
    p.add(pulsar_world_registry::ScriptFunctionsRegistration {
        origin: p.origin(),
        namespace: "wheel",
        functions: crate::runtime::wheel_natives::all,
    });

    // The `force_feedback::` functions, and what stops the forces: a pause
    // silences them until the game goes on, leaving a level ends them.
    p.add(pulsar_world_registry::ScriptFunctionsRegistration {
        origin: p.origin(),
        namespace: "force_feedback",
        functions: crate::runtime::force_natives::all,
    });
    p.add(engine_backend::scene::game_hooks::PauseRegistration {
        origin: p.origin(),
        name: "input.force_feedback",
        paused: |_| crate::runtime::force::suspend(),
    });
    p.add(engine_backend::scene::game_hooks::LevelEndRegistration {
        origin: p.origin(),
        name: "input.force_feedback",
        level_ended: |_, _| crate::runtime::force::stop_all(),
    });

    // ── Events for scripts ──────────────────────────────────────────────────

    // A component that names a mapping offers its actions as one
    // `On Input Action` node (`crate::event_source`).
    p.add(crate::event_source::source(p.origin()));
    p.add(crate::event_source::mapping_slot(p.origin()));

    // ── Settings ────────────────────────────────────────────────────────────

    // The project's `input` settings (devices, the default player mapping).
    p.add(pulsar_settings::project::ProjectSettingsRegistration {
        origin: p.origin(),
        name: "input.devices",
        register: crate::runtime::settings::register,
    });

    // ── Files ───────────────────────────────────────────────────────────────

    // The plugin's `examples/` folder: example actions and mappings, read-only
    // (`crate::examples`).
    p.add(crate::examples::provider(p.origin()));

    // ── Editor ──────────────────────────────────────────────────────────────

    #[cfg(feature = "editor")]
    editor::build(p);
}

/// What the editor adds: the action and mapping editors and file types, and
/// the Player Input component's "Add component" entry, as a linked editor
/// provider; and the level's player input mapping in World Settings.
#[cfg(feature = "editor")]
mod editor {
    use std::sync::Arc;

    use crate::builtin_provider::InputBuiltinProvider;

    pub(super) fn build(p: &mut pulsar_plugins::PluginBuilder) {
        p.add(plugin_manager::PluginEditorProvider {
            origin: p.origin(),
            id: InputBuiltinProvider::ID,
            create: || Arc::new(InputBuiltinProvider),
        });

        // How tools read and write `.inputaction` and `.inputmap` files.
        for contents in crate::asset_contents::registrations(p.origin()) {
            p.add(contents);
        }

        // The `.inputmap` the player controller brings to its pawn when it
        // possesses it (`runtime::session::possess` reads it from the level).
        p.add(plugin_editor_api::world_settings::WorldSettingField {
            origin: p.origin(),
            id: "input.player_mapping",
            section: "Input",
            section_title: || rust_i18n::t!("Input.World.Section").into_owned(),
            label: || rust_i18n::t!("Input.World.PlayerMapping").into_owned(),
            order: 0,
            key: crate::runtime::session::PLAYER_INPUT_MAPPING_KEY,
            kind: plugin_editor_api::world_settings::WorldSettingKind::AssetPath {
                extensions: &["inputmap"],
                help: || rust_i18n::t!("Input.World.PlayerMappingHelp").into_owned(),
            },
        });
    }
}

#[cfg(test)]
mod tests {
    use crate::runtime::component::PLAYER_INPUT_CLASS_NAME;

    #[test]
    fn the_component_class_is_registered() {
        assert!(pulsar_world_registry::component_id_for_class(PLAYER_INPUT_CLASS_NAME).is_some());
    }

    /// Every registration of the plugin names this crate, so it resolves to
    /// the plugin's id.
    #[test]
    fn every_registration_resolves_to_the_plugin() {
        let ours: Vec<_> = pulsar_plugins::contributions()
            .into_iter()
            .filter(|summary| summary.origin == pulsar_plugins::origin!())
            .collect();
        assert!(ours
            .iter()
            .any(|summary| summary.category == "component.class"));
        for summary in &ours {
            assert_eq!(
                pulsar_plugins::plugin_of(summary.origin).map(|plugin| plugin.id.as_str()),
                Some("pulsar.input"),
                "{summary:?}"
            );
        }
    }
}
