//! The project's input actions and mappings, found by id.
//!
//! Mappings refer to actions by [`AssetId`] only. The library is what turns an
//! id back into a file: it scans the project for `.inputaction` and
//! `.inputmap` files, reads each one's id, and answers lookups. Because the id
//! lives inside the file, renaming or moving an action (in the editor, in the
//! file manager, or in git) never breaks a mapping; the next scan just finds
//! it at its new path.
//!
//! Two files can end up with the same id (a copied file). The library does not
//! guess which is "the" asset: it reports the id as ambiguous and every
//! reference to it as unresolved until one of the copies gets a new id.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;

use crate::model::action::ACTION_EXTENSION;
use crate::model::mapping::MAPPING_EXTENSION;
use crate::model::validate::{ActionInfo, ActionSource};
use crate::model::Asset;
use crate::model::{peek_id, ActionAsset, AssetId, MappingAsset};

/// Directories never scanned.
const SKIPPED_DIRS: [&str; 5] = ["target", "node_modules", ".git", ".pulsar", ".cargo"];

/// Stop scanning after this many files, so a huge directory can't stall the editor.
const MAX_FILES: usize = 200_000;

/// The scan a session start made, for the session's first frame to take instead
/// of reading the whole project again: the start declares the project's action
/// events from a scan, and the first frame, which runs inside the simulation's
/// tick, would otherwise repeat it (tens of milliseconds, holding the world).
static PRESCANNED: Mutex<Vec<(PathBuf, Arc<Library>)>> = Mutex::new(Vec::new());

/// Sessions of different projects that started and have not had their first frame
/// yet (a host with several worlds); the oldest is forgotten past this.
const PRESCANNED_KEPT: usize = 8;

/// A scan made before a session starts, off the thread that starts it, for its
/// [`prescan`].
static AHEAD: Mutex<Option<(PathBuf, Arc<Library>)>> = Mutex::new(None);

/// Scan `root` now for the next [`prescan`] of it.
pub fn scan_ahead(root: &Path) {
    let library = Arc::new(Library::scan(root));
    *AHEAD.lock().unwrap_or_else(|p| p.into_inner()) = Some((root.to_path_buf(), library));
}

fn take_ahead(root: &Path) -> Option<Arc<Library>> {
    let mut ahead = AHEAD.lock().unwrap_or_else(|p| p.into_inner());
    ahead
        .take_if(|(kept_root, _)| kept_root.as_path() == root)
        .map(|(_, library)| library)
}

/// Scan `root` (or take what [`scan_ahead`] read) and keep the result for
/// [`take_prescanned`].
pub fn prescan(root: &Path) -> Arc<Library> {
    let library = take_ahead(root).unwrap_or_else(|| Arc::new(Library::scan(root)));
    let mut kept = PRESCANNED.lock().unwrap_or_else(|p| p.into_inner());
    kept.retain(|(kept_root, _)| kept_root != root);
    kept.push((root.to_path_buf(), library.clone()));
    if kept.len() > PRESCANNED_KEPT {
        kept.remove(0);
    }
    library
}

/// The scan [`prescan`] kept for `root`, once: a later scan of the project reads it
/// again, as files may have changed.
pub fn take_prescanned(root: &Path) -> Option<Arc<Library>> {
    let mut kept = PRESCANNED.lock().unwrap_or_else(|p| p.into_inner());
    let at = kept.iter().position(|(kept_root, _)| kept_root == root)?;
    Some(kept.remove(at).1)
}

/// The project directory `file` belongs to: the nearest ancestor with a
/// `Pulsar.toml`, else one with a `.pulsar` directory, else the
/// file's own directory.
pub fn project_root(file: &Path) -> PathBuf {
    let start = file.parent().unwrap_or(file);
    let ancestors = || start.ancestors();
    ancestors()
        .find(|d| engine_fs::virtual_fs::is_file(&d.join("Pulsar.toml")))
        .or_else(|| ancestors().find(|d| engine_fs::virtual_fs::is_dir(&d.join(".pulsar"))))
        .unwrap_or(start)
        .to_path_buf()
}

/// [`project_root`] of the file an editor shows: the open project when the file
/// is in it. That needs no disk access, as an editor is made on the UI thread.
/// Only a file outside it is looked up on disk.
pub fn editor_project_root(file: &Path) -> PathBuf {
    let open = engine_state::get_project_path().map_or_else(PathBuf::new, PathBuf::from);
    root_in(file, &open)
}

fn root_in(file: &Path, open_project: &Path) -> PathBuf {
    let is_inside =
        !open_project.as_os_str().is_empty() && path_key(file).starts_with(path_key(open_project));
    if is_inside {
        open_project.to_path_buf()
    } else {
        project_root(file)
    }
}

/// `path` relative to `root`, with `/` separators; `path` itself if it isn't
/// inside `root`.
pub fn relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// One action file in the project.
#[derive(Clone, Debug)]
pub struct ActionEntry {
    pub id: AssetId,
    pub path: PathBuf,
    /// Project-relative, `/` separated.
    pub relative: String,
    /// The file name without its extension.
    pub stem: String,
    pub asset: Arc<ActionAsset>,
}

impl ActionEntry {
    /// The name its events go by.
    pub fn event_name(&self) -> String {
        self.asset.event_name(&self.stem)
    }
}

/// One mapping file in the project.
#[derive(Clone, Debug)]
pub struct MappingEntry {
    pub id: AssetId,
    pub path: PathBuf,
    pub relative: String,
    pub stem: String,
    pub asset: Arc<MappingAsset>,
}

/// A file the library could not index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub path: PathBuf,
    pub kind: ProblemKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProblemKind {
    /// The file has no id yet. Opening it in the editor assigns one.
    NoId,
    Unreadable(String),
}

/// What the scan learned from one file.
struct ReadFile {
    /// When it was written, taken before reading it.
    written: Option<u128>,
    found: Result<Found, ProblemKind>,
}

enum Found {
    Action(ActionEntry),
    Mapping(MappingEntry),
}

impl ReadFile {
    fn read(root: &Path, path: &Path, is_action: bool) -> Self {
        let written = engine_fs::virtual_fs::metadata(path)
            .ok()
            .and_then(|m| m.modified_nanos());
        let found = Found::read(root, path, is_action);
        Self { written, found }
    }
}

impl Found {
    fn read(root: &Path, path: &Path, is_action: bool) -> Result<Self, ProblemKind> {
        let text = engine_fs::virtual_fs::read_to_string(path)
            .map_err(|error| ProblemKind::Unreadable(error.to_string()))?;
        // A file with no id can't be referenced yet; it is not an error.
        if peek_id(&text).is_none() {
            return Err(match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(serde_json::Value::Object(_)) => ProblemKind::NoId,
                _ if text.trim().is_empty() => ProblemKind::NoId,
                _ => ProblemKind::Unreadable("not an input file".to_string()),
            });
        }
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (path, relative) = (path.to_path_buf(), relative_path(root, path));
        Ok(if is_action {
            let (asset, _) = ActionAsset::parse(&text).map_err(ProblemKind::Unreadable)?;
            Self::Action(ActionEntry {
                id: asset.id.clone(),
                path,
                relative,
                stem,
                asset: Arc::new(asset),
            })
        } else {
            let (asset, _) = MappingAsset::parse(&text).map_err(ProblemKind::Unreadable)?;
            Self::Mapping(MappingEntry {
                id: asset.id.clone(),
                path,
                relative,
                stem,
                asset: Arc::new(asset),
            })
        })
    }
}

/// An index of the project's input assets at one moment.
#[derive(Clone, Debug, Default)]
pub struct Library {
    root: PathBuf,
    actions: HashMap<AssetId, Vec<ActionEntry>>,
    mappings: HashMap<AssetId, Vec<MappingEntry>>,
    problems: Vec<Problem>,
    /// The modification time of each file the scan read, taken before reading
    /// it, so a write made meanwhile is noticed.
    stamps: HashMap<PathBuf, Option<u128>>,
}

impl Library {
    /// An empty library, for before the first scan finishes.
    pub fn empty(root: PathBuf) -> Self {
        Self {
            root,
            ..Default::default()
        }
    }

    /// Scan `root` for input assets. Reads every `.inputaction` and
    /// `.inputmap` file, so call it off the UI thread for large projects.
    pub fn scan(root: &Path) -> Self {
        // The plugins' folders (`plugins/Gameplay/input/...`: the default character's
        // actions and mapping) are part of the project once it is mounted. This library's
        // copy of `engine_fs` knows no mount of the host's, so mount it here (idempotent);
        // otherwise the packager's check and a game do not see those actions.
        engine_fs::virtual_fs::mount_project(root);
        let mut library = Self::empty(root.to_path_buf());
        let mut files = Vec::new();
        collect(root, &mut files);
        // Opening a file costs far more than parsing it, so they are read side by
        // side; they are added in the order found, which lookups by id keep.
        let read: Vec<ReadFile> = files
            .par_iter()
            .map(|(path, is_action)| ReadFile::read(root, path, *is_action))
            .collect();
        for ((path, _), file) in files.into_iter().zip(read) {
            library.add(path, file);
        }
        library.problems.sort_by(|a, b| a.path.cmp(&b.path));
        library
    }

    /// When `path` was written, as of the scan reading it. `None` for a file
    /// the scan did not read.
    pub(crate) fn file_stamp(&self, path: &Path) -> Option<Option<u128>> {
        self.stamps.get(path).copied()
    }

    fn add(&mut self, path: PathBuf, file: ReadFile) {
        self.stamps.insert(path.clone(), file.written);
        match file.found {
            Ok(Found::Action(entry)) => {
                self.actions
                    .entry(entry.id.clone())
                    .or_default()
                    .push(entry);
            }
            Ok(Found::Mapping(entry)) => {
                self.mappings
                    .entry(entry.id.clone())
                    .or_default()
                    .push(entry);
            }
            Err(kind) => self.problems.push(Problem { path, kind }),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    // ── Actions ────────────────────────────────────────────────────────────

    /// The action `id`, unless it is missing or ambiguous.
    pub fn action_entry(&self, id: &AssetId) -> Option<&ActionEntry> {
        match self.actions.get(id).map(Vec::as_slice) {
            Some([only]) => Some(only),
            _ => None,
        }
    }

    /// Every file that claims the action `id` (more than one: a copied file).
    pub fn action_claimants(&self, id: &AssetId) -> &[ActionEntry] {
        self.actions.get(id).map_or(&[], Vec::as_slice)
    }

    /// All actions, by name then path.
    pub fn actions(&self) -> Vec<&ActionEntry> {
        let mut all: Vec<&ActionEntry> = self.actions.values().flatten().collect();
        all.sort_by(|a, b| {
            a.stem
                .to_lowercase()
                .cmp(&b.stem.to_lowercase())
                .then_with(|| a.path.cmp(&b.path))
        });
        all
    }

    /// The id of the action file at `path`, if the library has indexed it.
    pub fn action_id_at(&self, path: &Path) -> Option<&AssetId> {
        self.actions
            .values()
            .flatten()
            .find(|e| same_file(&e.path, path))
            .map(|e| &e.id)
    }

    // ── Mappings ───────────────────────────────────────────────────────────

    pub fn mapping_entry(&self, id: &AssetId) -> Option<&MappingEntry> {
        match self.mappings.get(id).map(Vec::as_slice) {
            Some([only]) => Some(only),
            _ => None,
        }
    }

    pub fn mapping_claimants(&self, id: &AssetId) -> &[MappingEntry] {
        self.mappings.get(id).map_or(&[], Vec::as_slice)
    }

    /// All mappings, by name then path.
    pub fn mappings(&self) -> Vec<&MappingEntry> {
        let mut all: Vec<&MappingEntry> = self.mappings.values().flatten().collect();
        all.sort_by(|a, b| {
            a.stem
                .to_lowercase()
                .cmp(&b.stem.to_lowercase())
                .then_with(|| a.path.cmp(&b.path))
        });
        all
    }

    /// The mapping at a project-relative `path` (any separators, any case of
    /// the extension).
    pub fn mapping_at_relative(&self, path: &str) -> Option<&MappingEntry> {
        let wanted = path.replace('\\', "/");
        self.mappings
            .values()
            .flatten()
            .find(|e| e.relative.eq_ignore_ascii_case(&wanted))
    }

    // ── The whole ──────────────────────────────────────────────────────────

    pub fn len(&self) -> usize {
        self.actions.values().map(Vec::len).sum::<usize>()
            + self.mappings.values().map(Vec::len).sum::<usize>()
    }

    pub fn is_empty(&self) -> bool {
        self.actions.is_empty() && self.mappings.is_empty()
    }

    /// Action ids claimed by more than one file.
    pub fn action_conflicts(&self) -> Vec<(&AssetId, &[ActionEntry])> {
        let mut out: Vec<_> = self
            .actions
            .iter()
            .filter(|(_, v)| v.len() > 1)
            .map(|(k, v)| (k, v.as_slice()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(b.0));
        out
    }

    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// The mappings that bind the action `id`.
    pub fn mappings_using(&self, id: &AssetId) -> Vec<&MappingEntry> {
        self.mappings()
            .into_iter()
            .filter(|m| m.asset.used_actions().contains(id))
            .collect()
    }

    /// For each action, how many mappings bind it.
    pub fn usage_counts(&self) -> BTreeMap<AssetId, usize> {
        let mut counts = BTreeMap::new();
        for mapping in self.mappings.values().flatten() {
            for id in mapping.asset.used_actions() {
                *counts.entry(id).or_insert(0) += 1;
            }
        }
        counts
    }

    /// A copy of the library in which the action at `path` is `action`
    /// instead of what is on disk, so checks see unsaved edits.
    pub fn with_current_action(&self, path: &Path, action: &ActionAsset) -> Library {
        let mut copy = self.clone();
        for entries in copy.actions.values_mut() {
            entries.retain(|e| !same_file(&e.path, path));
        }
        copy.actions.retain(|_, v| !v.is_empty());
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        copy.actions
            .entry(action.id.clone())
            .or_default()
            .push(ActionEntry {
                id: action.id.clone(),
                path: path.to_path_buf(),
                relative: relative_path(&self.root, path),
                stem,
                asset: Arc::new(action.clone()),
            });
        copy
    }
}

impl ActionSource for Library {
    fn action(&self, id: &AssetId) -> Option<ActionInfo> {
        self.action_entry(id).map(|e| ActionInfo {
            name: e.event_name(),
            value_type: e.asset.value_type,
            path: e.relative.clone(),
            consume_input: e.asset.consume_input,
        })
    }

    fn is_ambiguous(&self, id: &AssetId) -> bool {
        self.action_claimants(id).len() > 1
    }

    fn name_clash(&self, name: &str, me: &AssetId) -> Option<String> {
        self.actions
            .values()
            .flatten()
            .find(|e| &e.id != me && e.event_name().eq_ignore_ascii_case(name))
            .map(|e| e.relative.clone())
    }
}

/// Whether two paths name one file, by their spelling: the editors ask for every
/// action of the project while they draw, so no disk access. A file reached
/// through a link is another path.
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    a == b || path_key(a) == path_key(b)
}

/// `path` with `.` and `..` applied and, on Windows, its case folded and the
/// verbatim prefix dropped.
fn path_key(path: &Path) -> PathBuf {
    let mut key = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !key.pop() {
                    key.push(component);
                }
            }
            other => key.push(other),
        }
    }
    if cfg!(windows) {
        let folded = key.to_string_lossy().to_lowercase();
        return PathBuf::from(folded.strip_prefix(r"\\?\").unwrap_or(&folded));
    }
    key
}

fn collect(dir: &Path, out: &mut Vec<(PathBuf, bool)>) {
    let Ok(mut entries) = engine_fs::virtual_fs::list_dir(dir) else {
        return;
    };
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    for entry in entries {
        if out.len() >= MAX_FILES {
            return;
        }
        let path = dir.join(&entry.name);
        let name = entry.name.as_str();
        if entry.is_dir {
            if !SKIPPED_DIRS.contains(&name) && !name.starts_with('.') {
                collect(&path, out);
            }
        } else if let Some(ext) = path.extension() {
            if ext.eq_ignore_ascii_case(ACTION_EXTENSION) {
                out.push((path, true));
            } else if ext.eq_ignore_ascii_case(MAPPING_EXTENSION) {
                out.push((path, false));
            }
        }
    }
}

/// Write an id into the file at `path` if it has none, changing nothing
/// else. Gives older or hand-made files their stable id.
pub fn stamp_file(path: &Path) -> Result<AssetId, String> {
    let text = engine_fs::virtual_fs::read_to_string(path).map_err(|e| e.to_string())?;
    let is_action = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(ACTION_EXTENSION));
    if is_action {
        let (mut asset, _) = ActionAsset::parse(&text)?;
        if asset.stamp() {
            engine_fs::virtual_fs::save_file(path, asset.to_text().as_bytes())
                .map_err(|e| e.to_string())?;
        }
        Ok(asset.id)
    } else {
        let (mut asset, _) = MappingAsset::parse(&text)?;
        if asset.stamp() {
            engine_fs::virtual_fs::save_file(path, asset.to_text().as_bytes())
                .map_err(|e| e.to_string())?;
        }
        Ok(asset.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ActionRef;

    fn project(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("input_plugin_lib_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// What scanning a project with no input file finds: the plugins' own mounted
    /// folders (`Library::scan` mounts the project, and this plugin ships example
    /// actions and a mapping in its folder), which every scan sees.
    fn mounted_baseline() -> (usize, usize) {
        let dir = project("baseline");
        let lib = Library::scan(&dir);
        std::fs::remove_dir_all(&dir).ok();
        (lib.len(), lib.problems().len())
    }

    fn write(dir: &Path, rel: &str, text: String) -> PathBuf {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn actions_and_mappings_are_found_by_id_wherever_they_are() {
        let dir = project("find");
        let jump = ActionAsset::new();
        let map = MappingAsset::new();
        write(&dir, "input/Jump.inputaction", jump.to_text());
        write(&dir, "deep/er/Gameplay.INPUTMAP", map.to_text());
        write(
            &dir,
            "target/Skipped.inputaction",
            ActionAsset::new().to_text(),
        );
        write(&dir, "notes.txt", "x".into());

        let lib = Library::scan(&dir);
        assert_eq!(lib.len(), mounted_baseline().0 + 2);
        let found = lib.action_entry(&jump.id).unwrap();
        assert_eq!(found.stem, "Jump");
        assert_eq!(found.relative, "input/Jump.inputaction");
        assert_eq!(lib.mapping_entry(&map.id).unwrap().stem, "Gameplay");
        assert!(lib.problems().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn moving_an_action_keeps_the_mapping_working() {
        let dir = project("move");
        let jump = ActionAsset::new();
        let from = write(&dir, "input/Jump.inputaction", jump.to_text());
        let mut map = MappingAsset::new();
        let cat = map.categories[0].id;
        map.add_entry(
            cat,
            "Keyboard.Space",
            Some(ActionRef::new(jump.id.clone(), "input/Jump.inputaction")),
        );
        write(&dir, "Map.inputmap", map.to_text());

        std::fs::create_dir_all(dir.join("renamed")).unwrap();
        std::fs::rename(&from, dir.join("renamed/Leap.inputaction")).unwrap();
        let lib = Library::scan(&dir);
        let info = lib.action(&jump.id).expect("still found by id");
        assert_eq!(info.path, "renamed/Leap.inputaction");
        let issues = map.validate(&lib);
        assert_eq!(
            issues.len(),
            1,
            "only the stale hint is reported, not a missing action"
        );
        assert!(issues[0].fix.is_some());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_copied_action_makes_its_id_ambiguous() {
        let dir = project("copy");
        let jump = ActionAsset::new();
        write(&dir, "A.inputaction", jump.to_text());
        write(&dir, "B.inputaction", jump.to_text());
        let lib = Library::scan(&dir);
        assert!(lib.action_entry(&jump.id).is_none());
        assert!(lib.is_ambiguous(&jump.id));
        assert_eq!(lib.action_conflicts().len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn files_without_an_id_or_unreadable_are_reported_not_indexed() {
        let dir = project("problems");
        write(&dir, "Empty.inputaction", String::new());
        write(&dir, "NoId.inputmap", "{}".into());
        write(&dir, "Broken.inputaction", "{ nope".into());
        let lib = Library::scan(&dir);
        assert_eq!(
            lib.len(),
            mounted_baseline().0,
            "no file of this project is indexed"
        );
        let kinds: Vec<_> = lib.problems().iter().map(|p| p.kind.clone()).collect();
        assert_eq!(kinds.iter().filter(|k| **k == ProblemKind::NoId).count(), 2);
        assert!(kinds
            .iter()
            .any(|k| matches!(k, ProblemKind::Unreadable(_))));

        let id = stamp_file(&dir.join("Empty.inputaction")).unwrap();
        assert_eq!(Library::scan(&dir).action_entry(&id).unwrap().stem, "Empty");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn usage_and_name_clashes_are_answered_from_the_scan() {
        let dir = project("usage");
        let jump = ActionAsset::new();
        let mut other = ActionAsset::new();
        other.identifier = "Vault".into();
        write(&dir, "Vault.inputaction", jump.to_text());
        write(&dir, "Hurdle.inputaction", other.to_text());
        let mut map = MappingAsset::new();
        let cat = map.categories[0].id;
        map.add_entry(
            cat,
            "Keyboard.Space",
            Some(ActionRef::new(jump.id.clone(), "")),
        );
        write(&dir, "M.inputmap", map.to_text());
        let lib = Library::scan(&dir);
        assert_eq!(lib.mappings_using(&jump.id).len(), 1);
        assert_eq!(lib.usage_counts().get(&jump.id), Some(&1));
        assert_eq!(
            lib.name_clash("vault", &jump.id).as_deref(),
            Some("Hurdle.inputaction")
        );
        assert!(lib.name_clash("Unique", &jump.id).is_none());
        assert_eq!(lib.mapping_at_relative("M.inputmap").unwrap().id, map.id);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_file_is_matched_by_spelling_without_looking_at_the_disk() {
        // Nothing here exists, so anything that asked the disk would differ.
        let root = std::env::temp_dir().join("input_plugin_no_such_project");
        let file = root.join("input/Jump.inputaction");
        assert!(same_file(
            &file,
            &root.join("input/./old/../Jump.inputaction")
        ));
        assert!(!same_file(&file, &root.join("input/Run.inputaction")));
        if cfg!(windows) {
            assert!(same_file(&file, &root.join("INPUT/jump.inputaction")));
        }
        assert_eq!(root_in(&file, &root), root);
    }

    #[test]
    fn a_file_outside_the_open_project_finds_its_own_root() {
        let dir = project("outside");
        std::fs::write(dir.join("Pulsar.toml"), "").unwrap();
        let file = dir.join("input/Jump.inputaction");
        assert_eq!(root_in(&file, &dir.join("another_project")), dir);
        assert_eq!(root_in(&file, Path::new("")), dir);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unsaved_edits_replace_the_file_on_disk_in_a_checked_copy() {
        let dir = project("current");
        let mut jump = ActionAsset::new();
        let path = write(&dir, "Jump.inputaction", jump.to_text());
        let lib = Library::scan(&dir);
        jump.identifier = "Leap".into();
        let copy = lib.with_current_action(&path, &jump);
        assert_eq!(copy.action(&jump.id).unwrap().name, "Leap");
        assert_eq!(lib.action(&jump.id).unwrap().name, "Jump");
        std::fs::remove_dir_all(&dir).ok();
    }
}
