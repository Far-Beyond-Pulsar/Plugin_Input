//! What a tool needs to read and write the two input file types as text: a
//! description of each format and a check of new contents.
//!
//! The editors load files leniently and repair what they can. A file written
//! by a tool is held to more: nothing may be dropped, repaired or left broken,
//! and an error names the field.

use std::collections::BTreeSet;
use std::path::Path;

use plugin_editor_api::asset_contents::{AssetCheck, AssetChecked, AssetContentRegistration};
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};

use crate::library::Library;
use crate::model::mapping::{Category, Entry};
use crate::model::validate::ActionSource;
use crate::model::{
    peek_id, ActionAsset, Asset, AssetId, MappingAsset, Modifier, Severity, Trigger,
};

/// Register both types. `origin` is the plugin's.
pub(crate) fn registrations(origin: &'static str) -> [AssetContentRegistration; 2] {
    [
        AssetContentRegistration {
            origin,
            file_type: crate::file_types::ACTION_ID,
            describe: describe_action,
            check: check_action,
            saved: announce,
        },
        AssetContentRegistration {
            origin,
            file_type: crate::file_types::MAPPING_ID,
            describe: describe_mapping,
            check: check_mapping,
            saved: announce,
        },
    ]
}

/// Tell the open input editors that a file changed, so they read the project's
/// actions again.
fn announce(cx: &mut gpui::App) {
    crate::editor::common::document::SaveBus::announce(cx);
}

const VALUE_RULES: &str = r#"
"triggers": a list; each is one of
  {"type":"down"} {"type":"pressed"} {"type":"released"}
  {"type":"hold","seconds":0.5,"once":false}
  {"type":"hold_and_release","seconds":0.5}
  {"type":"tap","max_seconds":0.2}
  {"type":"pulse","interval":0.25,"limit":0,"on_start":true}
  {"type":"double_tap","window":0.3}
  {"type":"chorded","action":{"id":"<id of another action>","hint":"input/Aim.inputaction"}}
"modifiers": a list, applied in order; each is one of
  {"type":"dead_zone","lower":0.2,"upper":1.0,"radial":true}
  {"type":"scale","x":1,"y":1,"z":1}
  {"type":"negate","x":true,"y":false,"z":false}
  {"type":"swizzle","order":"yxz"}            order: yxz, xzy, zyx, yzx, zxy
  {"type":"smooth","speed":10}
  {"type":"response_curve","curve":"exponential","exponent":2}
                                              curve: exponential, quadratic, cubic, smooth_step
  {"type":"clamp","min":-1,"max":1}"#;

fn describe_action() -> String {
    format!(
        r#"An input action (.inputaction): something the player can do. JSON object:
"id": the action's stable id. Keep the one the file has; other files refer to the action by it.
"identifier": the name scripts use (input::Jump). Letters, digits and _. Empty or left out: the file's name.
"description": text.
"value_type": "bool", "axis1d", "axis2d" or "axis3d".
"consume_input": true hides the action's keys from mappings of lower priority.
"trigger_when_paused": true keeps it firing while the game is paused.
"actuation_threshold": 0 to 1, how far from rest counts as pressed.
{VALUE_RULES}
Which keys drive the action is set in a mapping (.inputmap)."#
    )
}

fn describe_mapping() -> String {
    format!(
        r#"An input mapping (.inputmap): which keys drive which actions. JSON object:
"id": the mapping's stable id. Keep the one the file has.
"description": text.
"priority": a whole number; higher sees input first.
"categories": at least one of {{"id":1,"name":"Movement","entries":[...]}}; ids are whole numbers above 0, each used once.
Each entry: {{"id":1,"key":"Keyboard.Space","action":{{"id":"<id in the .inputaction file>","hint":"input/Jump.inputaction"}},"enabled":true,"triggers":[],"modifiers":[],"note":""}}
Entry ids are whole numbers above 0, each used once in the whole file.
"key": Device.Name, one of the keys listed at the end, written exactly so. An unknown key is refused.
"action": null when none is chosen yet.
An entry's triggers and modifiers run before the action's own.
{VALUE_RULES}
Keys: {keys}"#,
        keys = crate::keys::catalog()
            .all()
            .iter()
            .map(|key| key.id.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    )
}

// ── Checking ────────────────────────────────────────────────────────────────

/// The object `text` holds.
fn object(text: &str) -> Result<Map<String, Value>, String> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(object)) => Ok(object),
        Ok(_) => Err("contents: must be a JSON object".to_string()),
        Err(error) => Err(format!("contents: not valid JSON: {error}")),
    }
}

/// Read each field of `object` as a field of `T` on its own, so a wrong one is
/// named. `skip` is a nested field checked by itself.
fn fields<T: DeserializeOwned>(
    object: &Map<String, Value>,
    at: &str,
    skip: &str,
) -> Result<(), String> {
    for (name, value) in object.iter().filter(|(name, _)| *name != skip) {
        serde_json::from_value::<T>(json!({ name: value }))
            .map_err(|error| format!("{at}{name}: {error}"))?;
    }
    Ok(())
}

/// The list of objects `object[name]`, empty when the field is left out.
fn objects<'a>(
    object: &'a Map<String, Value>,
    at: &str,
    name: &str,
) -> Result<Vec<&'a Map<String, Value>>, String> {
    let Some(value) = object.get(name) else {
        return Ok(Vec::new());
    };
    let list = value
        .as_array()
        .ok_or_else(|| format!("{at}{name}: must be a list"))?;
    list.iter()
        .enumerate()
        .map(|(index, item)| {
            item.as_object()
                .ok_or_else(|| format!("{at}{name}[{index}]: must be an object"))
        })
        .collect()
}

/// The triggers or modifiers of `object[name]` that don't read as a `T`. One
/// the file already has (a newer version's) is kept; a new one is refused.
fn behaviours<T: DeserializeOwned>(
    object: &Map<String, Value>,
    at: &str,
    name: &str,
    kept: &[Value],
) -> Result<(), String> {
    let Some(list) = object.get(name).and_then(Value::as_array) else {
        return Ok(());
    };
    for (index, item) in list.iter().enumerate() {
        if kept.contains(item) {
            continue;
        }
        serde_json::from_value::<T>(item.clone())
            .map_err(|error| format!("{at}{name}[{index}]: {error}"))?;
    }
    Ok(())
}

/// Every trigger and modifier anywhere in `value`.
fn behaviour_values(value: &Value, found: &mut Vec<Value>) {
    match value {
        Value::Object(object) => {
            for (name, value) in object {
                match value.as_array() {
                    Some(list) if name == "triggers" || name == "modifiers" => {
                        found.extend(list.iter().cloned());
                    }
                    _ => behaviour_values(value, found),
                }
            }
        }
        Value::Array(list) => list.iter().for_each(|item| behaviour_values(item, found)),
        _ => {}
    }
}

/// Refuse what reading and writing the asset again would lose.
fn nothing_lost(given: &Value, written: &Value, at: &str) -> Result<(), String> {
    match (given, written) {
        (Value::Object(given), Value::Object(written)) => {
            for (name, value) in given {
                let path = if at.is_empty() {
                    name.clone()
                } else {
                    format!("{at}.{name}")
                };
                match written.get(name) {
                    Some(written) => nothing_lost(value, written, &path)?,
                    // Empty text is left out of the file.
                    None if value.as_str() == Some("") => {}
                    None => return Err(format!("{path}: there is no such field here")),
                }
            }
            Ok(())
        }
        (Value::Array(given), Value::Array(written)) => given
            .iter()
            .zip(written)
            .enumerate()
            .try_for_each(|(index, (given, written))| {
                nothing_lost(given, written, &format!("{at}[{index}]"))
            }),
        (Value::Number(_), Value::Null) => Err(format!("{at}: the number is out of range")),
        _ => Ok(()),
    }
}

/// Keep the fields of `known` (the file's) that this version doesn't have,
/// also when the new contents leave them out, and refuse a new one.
fn keep_unknown(
    extra: &mut Map<String, Value>,
    known: Option<&Map<String, Value>>,
    at: &str,
) -> Result<(), String> {
    if let Some(name) = extra
        .keys()
        .find(|name| !known.is_some_and(|known| known.contains_key(*name)))
    {
        return Err(format!("{at}{name}: there is no such field"));
    }
    for (name, value) in known.into_iter().flatten() {
        if !extra.contains_key(name) {
            extra.insert(name.clone(), value.clone());
        }
    }
    Ok(())
}

/// The id the new contents keep: the file's, once it has one.
fn keep_id(new: &mut AssetId, current: Option<&AssetId>) -> Result<(), String> {
    match current.filter(|id| id.is_assigned()) {
        Some(current) if !new.is_assigned() => *new = current.clone(),
        Some(current) if new != current => {
            return Err(format!(
                "id: must stay \"{current}\", other files refer to the asset by it"
            ));
        }
        None if new.is_assigned() && AssetId::parse(new.as_str()).as_ref() != Some(new) => {
            return Err("id: must be a lower-case UUID, or left out".to_string());
        }
        _ => {}
    }
    Ok(())
}

fn read_current<A: Asset>(text: &str) -> Option<A> {
    A::parse(text).ok().map(|(asset, _)| asset)
}

/// The id the file has now. A file that cannot be read as an asset may still
/// say it; when it is not even JSON, the caller has to give it.
fn current_id<A>(
    current: Option<&A>,
    text: &str,
    id: fn(&A) -> &AssetId,
    new: &Map<String, Value>,
) -> Result<Option<AssetId>, String> {
    if let Some(current) = current {
        return Ok(Some(id(current).clone()));
    }
    let given = new.get("id").and_then(Value::as_str);
    if serde_json::from_str::<Value>(text).is_err() && given.is_none_or(str::is_empty) {
        return Err(
            "id: the file cannot be read, so give the id it had; other files refer to the asset by it"
                .to_string(),
        );
    }
    Ok(peek_id(text))
}

/// `new` as a `T`, after each field and behaviour was looked at.
fn typed<T: DeserializeOwned>(new: &Map<String, Value>) -> Result<T, String> {
    serde_json::from_value(Value::Object(new.clone())).map_err(|error| format!("contents: {error}"))
}

fn kept_behaviours(current: &str) -> Vec<Value> {
    let mut kept = Vec::new();
    if let Ok(value) = serde_json::from_str::<Value>(current) {
        behaviour_values(&value, &mut kept);
    }
    kept
}

fn check_action(check: &AssetCheck<'_>) -> Result<AssetChecked, String> {
    let new = object(check.contents)?;
    let kept = kept_behaviours(check.current);
    behaviours::<Trigger>(&new, "", "triggers", &kept)?;
    behaviours::<Modifier>(&new, "", "modifiers", &kept)?;
    fields::<ActionAsset>(&new, "", "")?;
    let mut action: ActionAsset = typed(&new)?;

    let current: Option<ActionAsset> = read_current(check.current);
    let id = current_id(current.as_ref(), check.current, |a| &a.id, &new)?;
    nothing_lost(
        &Value::Object(new),
        &serde_json::to_value(&action).map_err(|error| error.to_string())?,
        "",
    )?;
    keep_unknown(&mut action.extra, current.as_ref().map(|a| &a.extra), "")?;
    keep_id(&mut action.id, id.as_ref())?;
    action.stamp();
    if !(0.0..=1.0).contains(&action.actuation_threshold) {
        return Err("actuation_threshold: must be from 0 to 1".to_string());
    }

    let stem = stem(check.path);
    let library = Library::scan(check.project_root);
    let errors = |action: &ActionAsset, others: &dyn ActionSource| {
        action
            .validate(&stem, others)
            .into_iter()
            .filter(|issue| issue.severity == Severity::Error)
            .map(|issue| (issue.subject, issue.message))
            .collect::<BTreeSet<_>>()
    };
    // What the file already got wrong doesn't stop an edit of something else.
    let before = current
        .as_ref()
        .map_or_else(BTreeSet::new, |current| errors(current, &library));
    let library = library.with_current_action(check.path, &action);
    if let Some((subject, message)) = errors(&action, &library).difference(&before).next() {
        let without = |change: fn(&mut ActionAsset)| {
            let mut copy = action.clone();
            change(&mut copy);
            !errors(&copy, &library).contains(&(subject.clone(), message.clone()))
        };
        let field = if without(|a| a.triggers.clear()) {
            "triggers"
        } else if without(|a| a.modifiers.clear()) {
            "modifiers"
        } else {
            "identifier"
        };
        return Err(format!("{field}: {message}"));
    }

    let warnings = action
        .validate(&stem, &library)
        .into_iter()
        .filter(|issue| issue.severity == Severity::Warning)
        .map(|issue| format!("{}: {}", issue.subject, issue.message))
        .collect();
    Ok(AssetChecked {
        text: action.to_text(),
        warnings,
    })
}

fn check_mapping(check: &AssetCheck<'_>) -> Result<AssetChecked, String> {
    let new = object(check.contents)?;
    let kept = kept_behaviours(check.current);
    for (c, category) in objects(&new, "", "categories")?.into_iter().enumerate() {
        let at = format!("categories[{c}].");
        for (e, entry) in objects(category, &at, "entries")?.into_iter().enumerate() {
            let at = format!("{at}entries[{e}].");
            behaviours::<Trigger>(entry, &at, "triggers", &kept)?;
            behaviours::<Modifier>(entry, &at, "modifiers", &kept)?;
            fields::<Entry>(entry, &at, "")?;
        }
        fields::<Category>(category, &at, "entries")?;
    }
    fields::<MappingAsset>(&new, "", "categories")?;
    let mut mapping: MappingAsset = typed(&new)?;

    let current: Option<MappingAsset> = read_current(check.current);
    let id = current_id(current.as_ref(), check.current, |a| &a.id, &new)?;
    if !new.contains_key("categories") {
        return Err("categories: a mapping needs at least one".to_string());
    }
    nothing_lost(
        &Value::Object(new),
        &serde_json::to_value(&mapping).map_err(|error| error.to_string())?,
        "",
    )?;
    keep_unknown(&mut mapping.extra, current.as_ref().map(|m| &m.extra), "")?;
    keep_id(&mut mapping.id, id.as_ref())?;
    mapping.stamp();
    check_ids(&mut mapping, current.as_ref())?;

    let library = Library::scan(check.project_root);
    let errors = |mapping: &MappingAsset| {
        mapping
            .validate(&library)
            .into_iter()
            .filter(|issue| issue.severity == Severity::Error)
            .collect::<Vec<_>>()
    };
    let before: BTreeSet<_> = current
        .as_ref()
        .map_or_else(Vec::new, errors)
        .into_iter()
        .map(|issue| (issue.entry, issue.message))
        .collect();
    if let Some(issue) = errors(&mapping)
        .into_iter()
        .find(|issue| !before.contains(&(issue.entry, issue.message.clone())))
    {
        let at = issue
            .entry
            .and_then(|id| mapping.find(id))
            .map_or_else(String::new, |at| {
                format!("categories[{}].entries[{}]", at.category, at.index)
            });
        return Err(format!("{at} ({}): {}", issue.subject, issue.message));
    }

    let warnings = mapping
        .validate(&library)
        .into_iter()
        .filter(|issue| issue.severity == Severity::Warning)
        .map(|issue| format!("{}: {}", issue.subject, issue.message))
        .collect();
    Ok(AssetChecked {
        text: mapping.to_text(),
        warnings,
    })
}

/// Ids are whole numbers above 0, each used once: the editor would renumber
/// them. Also keeps the unknown fields of each category and entry, found by id.
fn check_ids(mapping: &mut MappingAsset, current: Option<&MappingAsset>) -> Result<(), String> {
    if mapping.categories.is_empty() {
        return Err("categories: a mapping needs at least one".to_string());
    }
    let mut categories = BTreeSet::new();
    let mut entries = BTreeSet::new();
    for (c, category) in mapping.categories.iter_mut().enumerate() {
        let at = format!("categories[{c}].");
        if category.id == 0 || !categories.insert(category.id) {
            return Err(format!("{at}id: must be above 0 and used once"));
        }
        let known = current.and_then(|m| m.category(category.id));
        keep_unknown(&mut category.extra, known.map(|c| &c.extra), &at)?;
        for (e, entry) in category.entries.iter_mut().enumerate() {
            let at = format!("{at}entries[{e}].");
            if entry.id == 0 || !entries.insert(entry.id) {
                return Err(format!("{at}id: must be above 0 and used once"));
            }
            let known = current.and_then(|m| m.entry(entry.id));
            keep_unknown(&mut entry.extra, known.map(|e| &e.extra), &at)?;
        }
    }
    Ok(())
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ActionRef;

    fn run(
        check: fn(&AssetCheck<'_>) -> Result<AssetChecked, String>,
        current: &str,
        contents: &str,
    ) -> Result<AssetChecked, String> {
        let root = tempfile::tempdir().unwrap();
        check(&AssetCheck {
            project_root: root.path(),
            // A name that no example the plugin ships has.
            path: &root.path().join("CheckedHere.inputaction"),
            current,
            contents,
        })
    }

    #[test]
    fn good_contents_keep_the_files_id() {
        let current = ActionAsset::new();
        let checked = run(
            check_action,
            &current.to_text(),
            r#"{"value_type":"axis1d","triggers":[{"type":"hold","seconds":1.0}]}"#,
        )
        .unwrap();
        let written = ActionAsset::parse(&checked.text).unwrap().0;
        assert_eq!(written.id, current.id);
        assert_eq!(written.triggers.len(), 1);
        assert!(checked.warnings.is_empty());
    }

    #[test]
    fn wrong_contents_are_refused_and_name_the_field() {
        let current = ActionAsset::new().to_text();
        for (contents, field) in [
            ("[]", "contents"),
            ("{ nope", "contents"),
            (r#"{"value_type":"axis9"}"#, "value_type"),
            (r#"{"priorty":1}"#, "priorty"),
            (r#"{"actuation_threshold":4}"#, "actuation_threshold"),
            (r#"{"triggers":[{"type":"mystery"}]}"#, "triggers[0]"),
            (
                r#"{"triggers":[{"type":"hold","secnds":1}]}"#,
                "triggers[0].secnds",
            ),
            (
                r#"{"modifiers":[{"type":"clamp","min":2,"max":1}]}"#,
                "modifiers",
            ),
            (r#"{"identifier":"my action"}"#, "identifier"),
            (
                r#"{"id":"00000000-0000-0000-0000-000000000001"}"#,
                "id: must stay",
            ),
        ] {
            let error = run(check_action, &current, contents).unwrap_err();
            assert!(error.contains(field), "{contents}: {error}");
        }
    }

    #[test]
    fn a_newer_versions_trigger_that_the_file_has_is_kept() {
        let current = r#"{"triggers":[{"type":"mystery"}],"future":1}"#;
        let checked = run(
            check_action,
            current,
            r#"{"triggers":[{"type":"mystery"},{"type":"pressed"}],"future":2}"#,
        )
        .unwrap();
        assert!(checked.text.contains("mystery") && checked.text.contains("future"));
    }

    #[test]
    fn unknown_fields_the_contents_leave_out_are_kept() {
        let json = |checked: AssetChecked| serde_json::from_str::<Value>(&checked.text).unwrap();

        let current = r#"{"future":{"a":{"b":1}}}"#;
        let written = json(run(check_action, current, "{}").unwrap());
        assert_eq!(written["future"], json!({"a": {"b": 1}}));

        let current = r#"{"future":1,"categories":[
            {"id":1,"name":"A","colour":"red","entries":[{"id":7,"added":{"c":2}}]},
            {"id":2,"name":"B"}]}"#;
        // The entry moves to the other category: it is still found by its id.
        let contents = r#"{"categories":[
            {"id":1,"name":"A"},
            {"id":2,"name":"B","entries":[{"id":7}]}]}"#;
        let written = json(run(check_mapping, current, contents).unwrap());
        assert_eq!(written["future"], 1);
        assert_eq!(written["categories"][0]["colour"], "red");
        assert_eq!(
            written["categories"][1]["entries"][0]["added"],
            json!({"c": 2})
        );
        assert!(written["categories"][1].get("colour").is_none());
    }

    #[test]
    fn a_file_that_cannot_be_read_keeps_its_id() {
        let id = "00000000-0000-0000-0000-000000000001";
        let broken = format!(r#"{{"id":"{id}","value_type":"axis9"}}"#);
        let checked = run(check_action, &broken, "{}").unwrap();
        assert!(checked.text.contains(id));
        let other = r#"{"id":"00000000-0000-0000-0000-000000000002"}"#;
        assert!(run(check_action, &broken, other).is_err());
        let error = run(check_action, "{ nope", "{}").unwrap_err();
        assert!(error.starts_with("id:"), "{error}");
        assert!(run(check_action, "{ nope", other).is_ok());
    }

    #[test]
    fn the_description_names_every_key() {
        let text = describe_mapping();
        for key in crate::keys::catalog().all() {
            assert!(text.contains(key.id.as_str()), "{}", key.id);
        }
    }

    #[test]
    fn a_mapping_is_checked_entry_by_entry() {
        let current = MappingAsset::new().to_text();
        let mapping = |entries: &str| {
            format!(r#"{{"categories":[{{"id":1,"name":"A","entries":[{entries}]}}]}}"#)
        };
        let checked = run(
            check_mapping,
            &current,
            &mapping(r#"{"id":1,"key":"Keyboard.Space","action":null}"#),
        )
        .unwrap();
        assert!(!checked.warnings.is_empty(), "no action chosen yet");

        let missing = serde_json::to_string(&ActionRef::new(AssetId::new(), "")).unwrap();
        for (entries, field) in [
            (
                r#"{"id":1,"enabled":"yes"}"#.to_string(),
                "entries[0].enabled",
            ),
            (r#"{"id":1,"kye":"x"}"#.to_string(), "entries[0].kye"),
            (r#"{"id":0}"#.to_string(), "entries[0].id"),
            (r#"{"id":1},{"id":1}"#.to_string(), "entries[1].id"),
            (
                r#"{"id":1,"key":"Keyboard.Banana","action":null}"#.to_string(),
                "entries[0]",
            ),
            (
                format!(r#"{{"id":1,"key":"Keyboard.Space","action":{missing}}}"#),
                "entries[0]",
            ),
        ] {
            let error = run(check_mapping, &current, &mapping(&entries)).unwrap_err();
            assert!(error.contains(field), "{entries}: {error}");
        }
        assert!(run(check_mapping, &current, "{}").is_err());
    }
}
