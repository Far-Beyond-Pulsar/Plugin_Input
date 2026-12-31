//! What an assistant and other tools need to read and write input files
//! ([`AssetFormat`]): how each is laid out, and what is wrong with one.

use std::path::Path;

use plugin_editor_api::{
    AssetEditor, AssetFile, AssetFormat, AssetProblem, CheckedAsset, ProblemLevel,
};
use serde::Serialize;
use serde_json::{json, Value};

use super::common::document::Document;
use crate::keys::{self, Device, KeyKind};
use crate::library::{same_file, Library};
use crate::model::action::ACTION_EXTENSION;
use crate::model::behavior::{ModifierKind, TriggerKind};
use crate::model::mapping::MAPPING_EXTENSION;
use crate::model::{
    peek_id, ActionAsset, ActionRef, Asset, AssetId, Issue, MappingAsset, Modifier, Severity,
    Tolerant, Trigger, ValueType,
};

/// The two formats, for the plugin's registrations.
pub(crate) fn formats(origin: &'static str) -> [AssetFormat; 2] {
    [
        AssetFormat {
            origin,
            extension: ACTION_EXTENSION,
            title: "Input action",
            summary: "Something a player can do, such as Jump, and when it counts as done.",
            describe: describe_action,
            check: check_action,
            editor: Some(AssetEditor::of::<Document<ActionAsset>>()),
        },
        AssetFormat {
            origin,
            extension: MAPPING_EXTENSION,
            title: "Input mapping",
            summary: "Which keys, buttons and sticks drive which input actions.",
            describe: describe_mapping,
            check: check_mapping,
            editor: Some(AssetEditor::of::<Document<MappingAsset>>()),
        },
    ]
}

// ── How they are laid out ───────────────────────────────────────────────────

/// Each trigger with its defaults and what it does.
fn triggers() -> Vec<Value> {
    let kinds = TriggerKind::ALL.iter();
    kinds
        .map(|kind| json!({ "write": kind.default_trigger(), "does": kind.description() }))
        .collect()
}

fn modifiers() -> Vec<Value> {
    let kinds = ModifierKind::ALL.iter();
    kinds
        .map(|kind| json!({ "write": kind.default_modifier(), "does": kind.description() }))
        .collect()
}

const ID: &str = "A UUID that mappings, chords and components refer to the file by. Never change \
                  or copy it. Left out, the file keeps the one it has or gets a new one.";

fn describe_action() -> String {
    let value_types = ValueType::ALL.iter();
    let value_types: Vec<_> = value_types
        .map(|value| json!({ "write": value, "is": value.description() }))
        .collect();
    json!({
        "file": {
            "id": ID,
            "identifier": "The name scripts and events use: `Jump` gives `input::Jump.triggered`. \
                           Letters, digits and _. Left out: the file's name.",
            "description": "For people.",
            "value_type": value_types,
            "consume_input": "true hides its keys from mappings of lower priority. Default: true.",
            "trigger_when_paused": "true also fires while the game is paused. Default: false.",
            "actuation_threshold": "0 to 1: how far from rest counts as pressed. Default: 0.5.",
            "triggers": "A list: when the action fires. Empty: while it is pressed.",
            "modifiers": "A list, applied in order: what is done to the value before the triggers.",
        },
        "triggers": triggers(),
        "modifiers": modifiers(),
        "notes": "Times are in seconds. A field of a trigger or modifier that is left out has the \
                  value shown. An action fires only when a mapping (.inputmap) binds a key to it.",
        "example": {
            "identifier": "Vault",
            "description": "Climb over a low wall, once for each press.",
            "value_type": "bool",
            "triggers": [{ "type": "pressed" }]
        }
    })
    .to_string()
}

/// The modifiers of each of four keys that drive a 2D action, as the editor's
/// own preset sets them.
fn direction_keys() -> serde_json::Map<String, Value> {
    let mut mapping = MappingAsset::new();
    let category = mapping.categories[0].id;
    let any = ActionRef::default();
    mapping.add_direction_keys(category, &any, "up", "down", "left", "right");
    let entries = mapping.entries();
    entries
        .map(|(_, entry)| (entry.key.clone(), json!(entry.modifiers)))
        .collect()
}

fn describe_mapping() -> String {
    let mut buttons = serde_json::Map::new();
    let mut axes = Vec::new();
    for device in Device::ALL {
        let of_device = keys::catalog().all().iter().filter(|k| k.device == device);
        let (pressed, moved): (Vec<_>, Vec<_>) =
            of_device.partition(|key| key.kind == KeyKind::Button);
        let ids: Vec<_> = pressed.iter().map(|key| key.id.as_str()).collect();
        buttons.insert(device.label().to_owned(), json!(ids));
        axes.extend(
            moved
                .iter()
                .map(|key| json!({ "key": key.id, "gives": key.kind.label(), "is": key.label })),
        );
    }
    json!({
        "file": {
            "id": ID,
            "description": "For people.",
            "priority": "A whole number. With several mappings active, the highest sees a key first. \
                         Default: 0.",
            "categories": "A list of groups, for people: { id, name, entries }.",
            "categories/entries": {
                "id": "A whole number, unique in the file. Left out, it gets one.",
                "key": "A key from `buttons` or `axes`.",
                "action": "{ \"id\": the `id` field of the action's file, \"hint\": that file's path }.",
                "enabled": "Default: true.",
                "triggers": "A list, for this binding only, before those of the action.",
                "modifiers": "A list, for this binding only, before those of the action.",
                "note": "For people."
            }
        },
        "triggers": triggers(),
        "modifiers": modifiers(),
        "buttons": buttons,
        "axes": axes,
        "direction_keys": direction_keys(),
        "notes": "A button gives its value on X. To drive a 2D action with four keys, bind each to \
                  it with the modifiers that `direction_keys` lists for it. Read the action's file \
                  for its id first.",
        "example": {
            "description": "On foot.",
            "priority": 0,
            "categories": [{
                "id": 1,
                "name": "Movement",
                "entries": [{
                    "id": 1,
                    "key": "Keyboard.Space",
                    "action": {
                        "id": "1e57a000-0000-4000-8000-000000000001",
                        "hint": "plugins/Input/examples/actions/jump.inputaction"
                    }
                }]
            }]
        }
    })
    .to_string()
}

// ── What is wrong with one ──────────────────────────────────────────────────

fn problem(level: ProblemLevel, at: impl Into<String>, message: impl Into<String>) -> AssetProblem {
    AssetProblem {
        level,
        at: at.into(),
        message: message.into(),
    }
}

fn of_issue<F>(issue: Issue<F>, at: String) -> AssetProblem {
    let level = match issue.severity {
        Severity::Error => ProblemLevel::Error,
        Severity::Warning => ProblemLevel::Warning,
        Severity::Info => ProblemLevel::Note,
    };
    problem(level, at, format!("{}: {}", issue.subject, issue.message))
}

fn notes(notes: Vec<String>) -> Vec<AssetProblem> {
    let notes = notes.into_iter();
    notes
        .map(|note| problem(ProblemLevel::Note, "", note))
        .collect()
}

/// Everything refers to a file by its id: one that is left out stays the
/// file's, and another one is told of.
fn keep_id(id: &mut AssetId, file: &AssetFile, problems: &mut Vec<AssetProblem>) {
    let held = engine_fs::virtual_fs::read_to_string(&file.path)
        .ok()
        .and_then(|text| peek_id(&text));
    if id.is_assigned() && AssetId::parse(id.as_str()).is_none() {
        let why = "This is no UUID. Leave `id` out to get one.";
        problems.push(problem(ProblemLevel::Error, "/id", why));
        return;
    }
    let Some(held) = held else { return };
    if !id.is_assigned() {
        *id = held;
    } else if *id != held {
        let why = format!("The file's id is {held}: what refers to it by that would lose it.");
        problems.push(problem(ProblemLevel::Warning, "/id", why));
    }
}

/// Two files with one id: what refers to it finds neither. `claimants` are the
/// files that have it on disk, each with its path as people read it, and
/// `is_held` says whether `file` is one of them.
fn one_owner<'a>(
    claimants: impl Iterator<Item = (&'a Path, &'a str)>,
    file: &AssetFile,
    is_held: bool,
    problems: &mut Vec<AssetProblem>,
) {
    // A copy that has it already can still be changed.
    let level = if is_held {
        ProblemLevel::Warning
    } else {
        ProblemLevel::Error
    };
    for (path, relative) in claimants {
        if !same_file(path, &file.path) {
            let why = format!(
                "{relative} has this id too, and what refers to it would find neither file. Give \
                 this one a UUID of its own."
            );
            problems.push(problem(level, "/id", why));
        }
    }
}

/// Whether a number in it is too large for this build, which would save it as
/// `null`.
fn overflows(part: &impl Serialize) -> bool {
    fn holds_null(value: &Value) -> bool {
        match value {
            Value::Null => true,
            Value::Array(items) => items.iter().any(holds_null),
            Value::Object(fields) => fields.values().any(holds_null),
            _ => false,
        }
    }
    serde_json::to_value(part).is_ok_and(|value| holds_null(&value))
}

/// Triggers and modifiers that are kept, and do nothing, because this build
/// cannot read them: a misspelled one too. And those with a number that is too
/// large.
fn unread(
    triggers: &[Tolerant<Trigger>],
    modifiers: &[Tolerant<Modifier>],
    at: &str,
    problems: &mut Vec<AssetProblem>,
) {
    let mut found = |list: &str, index: usize, is_known: bool| {
        let (level, why) = match is_known {
            true => (ProblemLevel::Error, "A number in it is too large."),
            false => (
                ProblemLevel::Warning,
                "This version cannot read it, so it does nothing. Check its `type` and its values.",
            ),
        };
        problems.push(problem(level, format!("{at}/{list}/{index}"), why));
    };
    for (index, trigger) in triggers.iter().enumerate() {
        if trigger.known().is_none_or(overflows) {
            found("triggers", index, trigger.known().is_some());
        }
    }
    for (index, modifier) in modifiers.iter().enumerate() {
        if modifier.known().is_none_or(overflows) {
            found("modifiers", index, modifier.known().is_some());
        }
    }
}

fn check_action(file: &AssetFile, text: &str) -> Result<CheckedAsset, String> {
    let (mut action, repaired) = ActionAsset::parse(text)?;
    let mut problems = notes(repaired);
    keep_id(&mut action.id, file, &mut problems);
    action.stamp();
    unread(&action.triggers, &action.modifiers, "", &mut problems);
    let library = Library::scan(&file.project);
    let claimants = library.action_claimants(&action.id).iter();
    let claimants = claimants.map(|entry| (&*entry.path, &*entry.relative));
    let is_held = claimants
        .clone()
        .any(|(path, _)| same_file(path, &file.path));
    one_owner(claimants, file, is_held, &mut problems);
    let library = library.with_current_action(&file.path, &action);
    let stem = file.path.file_stem().unwrap_or_default().to_string_lossy();
    let issues = action.validate(&stem, &library).into_iter();
    problems.extend(issues.map(|issue| of_issue(issue, String::new())));
    Ok(CheckedAsset {
        text: action.to_text(),
        problems,
    })
}

fn check_mapping(file: &AssetFile, text: &str) -> Result<CheckedAsset, String> {
    let (mut mapping, repaired) = MappingAsset::parse(text)?;
    let mut problems = notes(repaired);
    keep_id(&mut mapping.id, file, &mut problems);
    mapping.stamp();
    for (c, category) in mapping.categories.iter().enumerate() {
        for (e, entry) in category.entries.iter().enumerate() {
            let at = format!("/categories/{c}/entries/{e}");
            unread(&entry.triggers, &entry.modifiers, &at, &mut problems);
        }
    }
    let library = Library::scan(&file.project);
    let claimants = library.mapping_claimants(&mapping.id).iter();
    let claimants = claimants.map(|entry| (&*entry.path, &*entry.relative));
    let is_held = claimants
        .clone()
        .any(|(path, _)| same_file(path, &file.path));
    one_owner(claimants, file, is_held, &mut problems);
    for issue in mapping.validate(&library) {
        let entry = issue.entry.and_then(|id| mapping.find(id));
        let category = |id| mapping.categories.iter().position(|c| c.id == id);
        let at = match (entry, issue.category.and_then(category)) {
            (Some(at), _) => format!("/categories/{}/entries/{}", at.category, at.index),
            (None, Some(category)) => format!("/categories/{category}"),
            (None, None) => String::new(),
        };
        problems.push(of_issue(issue, at));
    }
    Ok(CheckedAsset {
        text: mapping.to_text(),
        problems,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use engine_fs::virtual_fs;
    use gpui::{AppContext as _, TestAppContext};
    use plugin_editor_api::OpenAssetState;

    use super::*;

    /// A project with `vault.inputaction`. The plugin's own examples, which have
    /// a Jump, are in every project too.
    struct Project(PathBuf);

    const VAULT: &str = "7a3c5b10-52f4-4c1e-9d0b-6f1e2a4c8d01";

    impl Project {
        fn new(name: &str) -> Self {
            let folder = format!("input_assistant_{name}_{}", std::process::id());
            let root = std::env::temp_dir().join(folder);
            virtual_fs::create_dir_all(&root.join("input")).unwrap();
            let project = Self(root);
            let vault = json!({ "id": VAULT, "identifier": "Vault" }).to_string();
            virtual_fs::write_file(
                &project.file("input/vault.inputaction").path,
                vault.as_bytes(),
            )
            .unwrap();
            project
        }

        fn file(&self, relative: &str) -> AssetFile {
            AssetFile {
                project: self.0.clone(),
                path: self.0.join(relative),
                relative: relative.to_owned(),
            }
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            virtual_fs::delete_path(&self.0).ok();
        }
    }

    fn json_of(checked: &CheckedAsset) -> Value {
        serde_json::from_str(&checked.text).unwrap()
    }

    #[test]
    fn the_example_of_each_format_works() {
        let project = Project::new("examples");
        for (format, name) in formats("test")
            .iter()
            .zip(["input/vault.inputaction", "input/on_foot.inputmap"])
        {
            let layout: Value = serde_json::from_str(&(format.describe)()).unwrap();
            let example = layout["example"].to_string();
            let checked = (format.check)(&project.file(name), &example).unwrap();
            assert!(
                checked.problems.is_empty(),
                "{name}: {:?}",
                checked.problems
            );
        }
    }

    #[test]
    fn every_trigger_and_modifier_is_described_as_it_is_written() {
        let layout: Value = serde_json::from_str(&describe_action()).unwrap();
        let written = |list: &str| -> Vec<Value> {
            let list = layout[list].as_array().unwrap().iter();
            list.map(|kind| kind["write"].clone()).collect()
        };
        let text = json!({
            "triggers": written("triggers"),
            "modifiers": written("modifiers"),
        })
        .to_string();
        let (action, _) = ActionAsset::parse(&text).unwrap();
        assert_eq!(action.triggers.len(), TriggerKind::ALL.len());
        assert_eq!(action.modifiers.len(), ModifierKind::ALL.len());
        assert!(action.triggers.iter().all(|t| t.known().is_some()));
        assert!(action.modifiers.iter().all(|m| m.known().is_some()));
    }

    #[test]
    fn a_file_keeps_its_id_and_the_fields_of_a_newer_version() {
        let project = Project::new("id");
        let vault = project.file("input/vault.inputaction");
        let checked =
            check_action(&vault, r#"{ "identifier": "Vault", "from_later": 1 }"#).unwrap();
        assert!(checked.works(), "{:?}", checked.problems);
        assert_eq!(json_of(&checked)["id"], VAULT);
        assert_eq!(json_of(&checked)["from_later"], 1);

        for empty in ["", "null", "{}"] {
            let checked = check_action(&vault, empty).unwrap();
            assert_eq!(json_of(&checked)["id"], VAULT);
        }

        let other = json!({ "id": AssetId::new() }).to_string();
        let checked = check_action(&vault, &other).unwrap();
        assert!(checked.works());
        assert!(checked.problems.iter().any(|p| p.at == "/id"));
        let checked = check_action(&vault, r#"{ "id": "vault" }"#).unwrap();
        assert!(!checked.works());

        // A file without one gets one, so that something can refer to it.
        let fresh = check_action(&project.file("input/run.inputaction"), "").unwrap();
        let id = json_of(&fresh)["id"].as_str().unwrap().to_owned();
        assert!(AssetId::parse(&id).is_some());
    }

    #[test]
    fn a_problem_says_where_it_is() {
        let project = Project::new("problems");
        let taken = project.file("input/other.inputaction");
        let checked = check_action(&taken, r#"{ "identifier": "Vault" }"#).unwrap();
        assert!(!checked.works(), "two actions called Vault");

        let text = json!({ "categories": [{ "id": 1, "name": "A", "entries": [
            { "id": 1, "key": "Keyboard.Space", "action": { "id": VAULT } },
            { "id": 2, "key": "Keyboard.NoSuchKey", "action": { "id": VAULT },
              "triggers": [{ "type": "presed" }] },
        ] }] });
        let checked = check_mapping(&project.file("a.inputmap"), &text.to_string()).unwrap();
        let at: Vec<_> = checked.problems.iter().map(|p| p.at.as_str()).collect();
        assert!(at.contains(&"/categories/0/entries/1"), "{at:?}");
        assert!(at.contains(&"/categories/0/entries/1/triggers/0"), "{at:?}");
        assert!(!at.contains(&"/categories/0/entries/0"), "{at:?}");
    }

    #[test]
    fn an_id_belongs_to_one_file() {
        let project = Project::new("one_owner");
        let map = AssetId::new();
        let on_disk = json!({ "id": map }).to_string();
        let first = project.file("input/on_foot.inputmap");
        virtual_fs::write_file(&first.path, on_disk.as_bytes()).unwrap();

        // Neither for a new file nor for one that is there and has no id yet.
        type Check = fn(&AssetFile, &str) -> Result<CheckedAsset, String>;
        for (check, name, id) in [
            (check_action as Check, "b.inputaction", VAULT),
            (check_mapping, "b.inputmap", map.as_str()),
        ] {
            let file = project.file(name);
            for there in [false, true] {
                if there {
                    virtual_fs::write_file(&file.path, b"{}").unwrap();
                }
                let text = json!({ "id": id.to_uppercase() }).to_string();
                let checked = check(&file, &text).unwrap();
                let error = |p: &AssetProblem| p.level == ProblemLevel::Error && p.at == "/id";
                assert!(checked.problems.iter().any(error), "{name}: {there}");
            }
        }
        // The file that has it goes on having it.
        let checked = check_mapping(&first, &on_disk).unwrap();
        assert!(checked.works(), "{:?}", checked.problems);
    }

    #[test]
    fn a_copied_file_can_still_be_changed() {
        let project = Project::new("copied");
        let vault = project.file("input/vault.inputaction");
        let copy = project.file("input/leap.inputaction");
        virtual_fs::write_file(&copy.path, &virtual_fs::read_file(&vault.path).unwrap()).unwrap();
        let text = json!({ "identifier": "Leap", "consume_input": false }).to_string();
        let checked = check_action(&copy, &text).unwrap();
        assert!(checked.works(), "{:?}", checked.problems);
        assert!(checked.problems.iter().any(|p| p.at == "/id"), "it is told");
        assert_eq!(json_of(&checked)["id"], VAULT);
        let own = json!({ "id": AssetId::new(), "identifier": "Leap" }).to_string();
        assert!(check_action(&copy, &own).unwrap().works());
    }

    #[test]
    fn an_id_in_another_spelling_is_written_as_the_library_looks_it_up() {
        let project = Project::new("spelling");
        let spelled = format!("{{{}}}", VAULT.to_uppercase());
        let vault = project.file("input/vault.inputaction");
        let checked = check_action(&vault, &json!({ "id": spelled }).to_string()).unwrap();
        assert!(checked.works(), "{:?}", checked.problems);
        assert!(!checked.problems.iter().any(|p| p.at == "/id"));
        assert_eq!(json_of(&checked)["id"], VAULT);

        let chord = json!({ "type": "chorded", "action": { "id": spelled } });
        let text = json!({ "categories": [{ "id": 1, "name": "A", "entries": [
            { "id": 1, "key": "Keyboard.Space", "action": { "id": spelled }, "triggers": [chord] },
        ] }] });
        let checked = check_mapping(&project.file("a.inputmap"), &text.to_string()).unwrap();
        let entry = &json_of(&checked)["categories"][0]["entries"][0];
        assert_eq!(entry["action"]["id"], VAULT);
        assert_eq!(entry["triggers"][0]["action"]["id"], VAULT);
    }

    #[test]
    fn a_number_that_is_too_large_is_refused() {
        let project = Project::new("too_large");
        let text = r#"{ "triggers": [{ "type": "hold", "seconds": 1e300 }],
                        "modifiers": [{ "type": "scale" }, { "type": "scale", "y": -1e300 }] }"#;
        let checked = check_action(&project.file("input/run.inputaction"), text).unwrap();
        let errors = checked.problems.iter();
        let errors = errors.filter(|p| p.level == ProblemLevel::Error);
        let at: Vec<_> = errors.map(|p| p.at.as_str()).collect();
        assert_eq!(at, ["/triggers/0", "/modifiers/1"]);
    }

    #[test]
    fn the_key_for_down_flips_what_the_swizzle_gives() {
        let layout: Value = serde_json::from_str(&describe_mapping()).unwrap();
        let down = json!([
            { "type": "swizzle", "order": "yxz" },
            { "type": "negate", "x": false, "y": true, "z": false },
        ]);
        assert_eq!(layout["direction_keys"]["down"], down);
        assert_eq!(layout["direction_keys"]["right"], json!([]));
    }

    #[gpui::test]
    fn an_open_action_is_replaced_as_one_step_and_saved(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let project = Project::new("open");
        let file = project.file("input/vault.inputaction");
        let editor = formats("test")[0].editor.unwrap();
        assert!(cx.update(|cx| (editor.look)(&file.path, cx)).is_none());

        let path = file.path.clone();
        let doc = cx.new(|cx| Document::<ActionAsset>::open(Some(path), cx));
        let look = |cx: &mut TestAppContext| cx.update(|cx| (editor.look)(&file.path, cx));
        assert_eq!(look(cx), Some(OpenAssetState::Reading));
        cx.run_until_parked();
        let Some(OpenAssetState::Ready { text, saved, .. }) = look(cx) else {
            panic!("it was not read")
        };
        assert!(saved && text.contains(VAULT));

        let shown = doc.read_with(cx, |doc, _| doc.link().revision);
        let next = check_action(&file, r#"{ "identifier": "Leap" }"#).unwrap();
        cx.update(|cx| (editor.replace)(&file.path, &next.text, cx))
            .unwrap();
        ui_common::document_io::wait_for_writes();
        cx.run_until_parked();
        assert_eq!(
            look(cx),
            Some(OpenAssetState::Ready {
                text: next.text.clone(),
                saved: true,
                save_failed: None,
            })
        );
        assert_eq!(virtual_fs::read_to_string(&file.path).unwrap(), next.text);
        doc.update(cx, |doc, cx| {
            assert_ne!(doc.link().revision, shown, "text boxes show it");
            doc.undo(cx);
            assert_eq!(doc.asset().identifier, "Vault");
            assert!(!doc.can_undo());
        });
    }
}
