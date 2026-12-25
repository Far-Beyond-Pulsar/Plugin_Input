#![recursion_limit = "512"]

//! # Input plugin
//!
//! Two asset types and the runtime behind them.
//!
//! * An **input action** (`.inputaction`) is something the player can do:
//!   jump, move, look. It says what it reports (on/off, a number, a 2D or 3D
//!   direction), how that value is reshaped (dead zone, scale, curve...) and
//!   when it fires (on press, after a hold, on a double tap, while another
//!   action is held...).
//! * An **input mapping** (`.inputmap`) binds keys to actions. Each entry
//!   binds one key (keyboard, mouse, controller) to one action, and entries
//!   are sorted into categories for the person editing it. Mappings have a
//!   priority, so a menu's mapping can take input from the game's.
//!
//! Both refer to each other by a stable id kept inside the file, never by
//! name or path, so renaming or moving an action breaks no mapping.
//!
//! ## Reaching scripts and plugins
//!
//! The runtime reads the devices from the engine's event hub (key, mouse and
//! wheel events), from game controllers and steering wheels, evaluates the active mappings
//! every frame, and publishes what the actions do as Gamma events in the
//! `input` namespace: `input::Jump.triggered`, `input::Move.ongoing`, and so
//! on (see [`runtime::events`]). A `PlayerInputComponent` makes a mapping
//! active for an object and sends its events to that object's channel, so
//! the scripts attached to it hear their own player.
//!
//! ## Layers
//!
//! Everything but `editor` knows nothing about GPUI.
//!
//! | Module | What |
//! |--------|------|
//! | [`keys`] | every bindable key of every device |
//! | [`wheel`] | steering wheel backends, layouts, calibration |
//! | [`ffb`] | force feedback: wheel motors and gamepad rumble, limits and safety |
//! | [`model`] | ids, triggers and modifiers, the two files, editing operations, validation |
//! | [`library`] | the project's actions and mappings by id: scanning, conflicts, usage |
//! | [`runtime`] | devices, evaluation, the Gamma events, the component |
//! | [`preview`] | what an action does, simulated |
//! | `editor` | the docked editors |
//! | [`registrations`] | everything the plugin registers with the engine |
//!
//! ## The root crate
//!
//! This crate is the plugin's root crate (its only crate): [`registrations`]
//! is the one place it registers what it contributes (through the root's `build`), the runtime part always
//! and the editor part with the `editor` feature. A game links the crate
//! without `editor` (the default features are only `gamepad`), so it takes no
//! GPUI or editor dependency; the editor links it with `editor`. A DLL build
//! (`editor` without `builtin`) exports `InputPlugin` through
//! `export_plugin!`.

#[cfg(feature = "editor")]
use std::path::PathBuf;
#[cfg(feature = "editor")]
use std::sync::Arc;

#[cfg(feature = "editor")]
use gpui::*;
#[cfg(feature = "editor")]
use plugin_editor_api::*;
#[cfg(feature = "editor")]
use ui::dock::PanelView;

rust_i18n::i18n!("locales", fallback = "en");

#[cfg(feature = "editor")]
mod editor;
pub mod event_source;
mod examples;
pub mod ffb;
#[cfg(feature = "editor")]
mod file_types;
pub mod keys;
pub mod library;
pub mod model;
mod names;
pub mod preview;
pub mod registrations;
pub mod runtime;
pub mod wheel;

#[cfg(feature = "editor")]
pub use editor::{ACTION_EDITOR_ID, MAPPING_EDITOR_ID};
#[cfg(feature = "editor")]
pub use file_types::{ACTION_EXT, ACTION_ID, MAPPING_EXT, MAPPING_ID};
pub use runtime::component::{PlayerInputComponent, PLAYER_INPUT_CLASS_NAME};

/// The input plugin.
#[cfg(feature = "editor")]
#[derive(Default)]
pub struct InputPlugin;

#[cfg(feature = "editor")]
impl EditorPlugin for InputPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: PluginId::new("com.pulsar.input"),
            name: "Input".to_string(),
            version: "0.1.0".into(),
            author: "Pulsar Team".into(),
            description: "Input actions and mappings for keyboards, mice and controllers, and the editors for them".to_string(),
        }
    }

    fn file_types(&self) -> Vec<FileTypeDefinition> {
        file_types::file_types()
    }

    fn editors(&self) -> Vec<EditorMetadata> {
        vec![
            EditorMetadata {
                id: EditorId::new(editor::ACTION_EDITOR_ID),
                display_name: "Input Action Editor".to_string(),
                supported_file_types: vec![FileTypeId::new(file_types::ACTION_ID)],
            },
            EditorMetadata {
                id: EditorId::new(editor::MAPPING_EDITOR_ID),
                display_name: "Input Mapping Editor".to_string(),
                supported_file_types: vec![FileTypeId::new(file_types::MAPPING_ID)],
            },
        ]
    }

    fn on_load(&mut self) {
        tracing::info!("Input plugin loaded");
    }
}

#[cfg(feature = "editor")]
impl EditorPluginEditor for InputPlugin {
    fn register_editors(&'static self, registry: &mut EditorFactoryRegistry) {
        // A dynamically loaded plugin gets the host's undo service through
        // the settings snapshot, so every view of a file shares one history.
        registry.register_fn_with_settings(
            EditorId::new(editor::ACTION_EDITOR_ID),
            |path, settings, window, cx| {
                Self::create_action_editor(path, Some(&settings.services().undo), window, cx)
            },
        );
        registry.register_fn_with_settings(
            EditorId::new(editor::MAPPING_EDITOR_ID),
            |path, settings, window, cx| {
                Self::create_mapping_editor(path, Some(&settings.services().undo), window, cx)
            },
        );
    }
}

#[cfg(feature = "editor")]
impl EditorPluginStatusbar for InputPlugin {}
#[cfg(feature = "editor")]
impl EditorPluginAi for InputPlugin {}
#[cfg(feature = "editor")]
impl EditorPluginComponents for InputPlugin {
    fn component_definitions(&self) -> Vec<ComponentDefinition> {
        vec![ComponentDefinition {
            id: PLAYER_INPUT_CLASS_NAME.into(),
            display_name: "Player Input".into(),
            category: "Input".into(),
            description: "Makes an input mapping active for this object; its actions arrive as events on the object".into(),
            icon: None,
        }]
    }

    fn component_factories(&self) -> Vec<(String, ComponentFactory)> {
        vec![(
            PLAYER_INPUT_CLASS_NAME.into(),
            Box::new(|| {
                Box::new(PlayerInputComponent::default()) as Box<dyn pulsar_reflection::EngineClass>
            }),
        )]
    }
}
#[cfg(feature = "editor")]
#[cfg(feature = "editor")]
impl InputPlugin {
    /// The editor that opens `path`, by its extension.
    pub fn editor_for_path(path: &std::path::Path) -> Option<EditorId> {
        let extension = path.extension()?.to_str()?;
        if extension.eq_ignore_ascii_case(file_types::ACTION_EXT) {
            Some(EditorId::new(editor::ACTION_EDITOR_ID))
        } else if extension.eq_ignore_ascii_case(file_types::MAPPING_EXT) {
            Some(EditorId::new(editor::MAPPING_EDITOR_ID))
        } else {
            None
        }
    }

    /// Open the action at `path` (for hosts that link this crate). `undo` is
    /// the host's undo service; with it, every view of a file shares one
    /// history.
    pub fn create_action_editor(
        path: PathBuf,
        undo: Option<&UndoService>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, PluginError> {
        let panel = cx.new(|cx| editor::action::ActionEditor::new(path, undo, window, cx));
        Ok(Arc::new(panel))
    }

    /// Open the mapping at `path`.
    pub fn create_mapping_editor(
        path: PathBuf,
        undo: Option<&UndoService>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, PluginError> {
        let panel = cx.new(|cx| editor::mapping::MappingEditor::new(path, undo, window, cx));
        Ok(Arc::new(panel))
    }

    /// Open `path` in the editor `editor_id`.
    pub fn create_editor(
        editor_id: &EditorId,
        path: PathBuf,
        undo: Option<&UndoService>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, PluginError> {
        if editor_id.as_str() == editor::MAPPING_EDITOR_ID {
            Self::create_mapping_editor(path, undo, window, cx)
        } else {
            Self::create_action_editor(path, undo, window, cx)
        }
    }
}

// Static built-ins are instantiated through the Rust API and must not emit the
// process-global dynamic loader symbols shared by every plugin.
#[cfg(all(feature = "editor", not(feature = "builtin")))]
export_plugin!(InputPlugin);

#[cfg(all(test, feature = "editor"))]
mod tests {
    // Explicit imports: `super::*` would pull in gpui's own `test` macro.
    use super::InputPlugin;
    use plugin_editor_api::{EditorPlugin, EditorPluginComponents};
    use std::path::Path;

    #[test]
    fn each_asset_type_opens_in_its_own_editor() {
        let plugin = InputPlugin;
        let editors = plugin.editors();
        assert_eq!(editors.len(), 2);
        let types = plugin.file_types();
        for (editor, file_type) in editors.iter().zip(&types) {
            assert!(editor.supported_file_types.contains(&file_type.id));
        }
        assert_eq!(
            InputPlugin::editor_for_path(Path::new("input/Jump.inputaction"))
                .unwrap()
                .as_str(),
            super::ACTION_EDITOR_ID
        );
        assert_eq!(
            InputPlugin::editor_for_path(Path::new("Game.INPUTMAP"))
                .unwrap()
                .as_str(),
            super::MAPPING_EDITOR_ID
        );
        assert!(InputPlugin::editor_for_path(Path::new("notes.txt")).is_none());
    }

    #[test]
    fn the_component_is_a_registered_world_component_with_a_factory() {
        let plugin = InputPlugin;
        let defs = plugin.component_definitions();
        assert_eq!(defs.len(), 1);
        assert!(
            pulsar_world_registry::component_id_for_class(&defs[0].id).is_some(),
            "not registered with the world"
        );
        let factories = plugin.component_factories();
        let (_, make) = factories
            .iter()
            .find(|(name, _)| *name == defs[0].id)
            .unwrap();
        assert!(!make().get_properties().is_empty());
    }
}

#[cfg(all(test, feature = "editor"))]
mod render_tests;

// This plugin's descriptor (`pulsar-plugin.toml`): linking the crate installs
// it; a project enables it or not (`pulsar_plugins`).
pulsar_plugins::installed!("pulsar-plugin.toml", build);

/// Everything the plugin registers (runtime always, editor with the `editor`
/// feature).
pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // The property categories, translated where shown (`locales/`).
    #[cfg(feature = "editor")]
    pulsar_plugins::translations!(p);
    // The icon the editor shows beside this plugin (Extensions window).
    #[cfg(feature = "editor")]
    p.add(pulsar_plugins::PluginIcon {
        origin: p.origin(),
        format: pulsar_plugins::IconFormat::Png,
        bytes: include_bytes!("../icon.png"),
    });
    registrations::build(p);
}

/// The plugin's editor provider (`crate::registrations` registers it).
#[cfg(feature = "editor")]
mod builtin_provider;

// The plugin as a library of its own, loaded by the editor from `plugins/editor`
// (`cargo build -p <this package> --release --features dll`).
#[cfg(feature = "dll")]
plugin_editor_api::export_plugin_build!();
