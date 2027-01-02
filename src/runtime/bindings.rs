//! The keys a player chose over a mapping's own, and the file that keeps them
//! between runs.
//!
//! What a controls menu changes is a *slot*: one key of an action, named by its
//! device and the direction it gives (`Keyboard.Up`, `Gamepad`). The name comes
//! from the mapping's own entry ([`slot_names`]), so it stays the same whatever
//! key the player puts there and still fits when the game is updated.
//!
//! A choice belongs to the action, not to one mapping: *Pause* moved to `P`
//! is `P` on foot and in the car.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::modify::Chain;
use crate::keys::{catalog, Device};
use crate::model::behavior::Modifier;
use crate::model::{AssetId, ValueType};

/// The file in the player's data folder (the project's `.pulsar` while it is not
/// packaged).
pub const FILE: &str = "player_keys.json";

/// The keys chosen for the slots of each action: key ids, by slot name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bindings {
    /// By the action's id.
    actions: BTreeMap<String, BTreeMap<String, String>>,
}

impl Bindings {
    /// The key (its index in the catalog) chosen for `slot` of `action`.
    pub fn key(&self, action: &AssetId, slot: &str) -> Option<usize> {
        let key = self.actions.get(&action.to_string())?.get(slot)?;
        catalog().index_of(key)
    }

    fn set(&mut self, action: &AssetId, slot: &str, key: &str) {
        self.actions
            .entry(action.to_string())
            .or_default()
            .insert(slot.to_owned(), key.to_owned());
    }

    fn forget(&mut self, action: &AssetId) {
        self.actions.remove(&action.to_string());
    }

    /// Take what `earlier` says of the slots nothing is said of here.
    fn fill_from(&mut self, earlier: Bindings) {
        for (action, slots) in earlier.actions {
            let here = self.actions.entry(action).or_default();
            for (slot, key) in slots {
                here.entry(slot).or_insert(key);
            }
        }
    }
}

/// One entry of an action, as far as its slot's name goes.
pub struct SlotOf<'a> {
    /// Its key in the mapping, an index into the catalog.
    pub key: usize,
    pub modifiers: &'a [Modifier],
}

/// The slot names of an action's `entries`, in order: the device, the
/// direction when a key gives one of several, and a number from the second
/// entry of the same name on (`Keyboard.Up`, `Keyboard.Up.2`).
pub fn slot_names(
    value_type: ValueType,
    action_modifiers: &[Modifier],
    entries: &[SlotOf<'_>],
) -> Vec<String> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    entries
        .iter()
        .map(|entry| {
            let key = catalog().at(entry.key);
            let mut name = key.device.label().to_owned();
            if key.kind.width() == 1 {
                if let Some(direction) = direction(value_type, entry.modifiers, action_modifiers) {
                    name.push('.');
                    name.push_str(direction);
                }
            }
            let count = seen.entry(name.clone()).or_default();
            *count += 1;
            if *count > 1 {
                name.push_str(&format!(".{count}"));
            }
            name
        })
        .collect()
}

/// Which way a key that reads 1 moves the action, when the action has ways.
fn direction(value_type: ValueType, own: &[Modifier], action: &[Modifier]) -> Option<&'static str> {
    // What bends or delays the value does not turn it.
    let turns = |m: &&Modifier| {
        matches!(
            m,
            Modifier::Scale { .. } | Modifier::Negate { .. } | Modifier::Swizzle { .. }
        )
    };
    let turning: Vec<Modifier> = own.iter().chain(action).filter(turns).cloned().collect();
    let value = Chain::new(turning).apply_linear([1.0, 0.0, 0.0])?;
    let names: &[[&'static str; 2]] = match value_type {
        ValueType::Bool => return None,
        ValueType::Axis1D => &[["Negative", "Positive"]],
        ValueType::Axis2D => &[["Left", "Right"], ["Down", "Up"]],
        ValueType::Axis3D => &[["Left", "Right"], ["Down", "Up"], ["Back", "Forward"]],
    };
    let (axis, names) = names
        .iter()
        .enumerate()
        .max_by(|(a, _), (b, _)| value[*a].abs().total_cmp(&value[*b].abs()))?;
    match value[axis] {
        v if v > 0.0 => Some(names[1]),
        v if v < 0.0 => Some(names[0]),
        _ => None,
    }
}

/// Whether `key` can stand in for `own`, the key the mapping has there: read
/// with the same hands, and as many values wide. A mouse button can take over a
/// key's work, a controller's button can not.
fn fits(own: usize, key: usize) -> Result<(), String> {
    let (own, key) = (catalog().at(own), catalog().at(key));
    if hands(own.device) != hands(key.device) {
        return Err(format!(
            "`{}` is not on the {}",
            key.id,
            own.device.label().to_lowercase()
        ));
    }
    if own.kind.width() != key.kind.width() {
        return Err(format!(
            "`{}` is a {} and the slot needs a {}",
            key.id,
            key.kind.label().to_lowercase(),
            own.kind.label().to_lowercase()
        ));
    }
    Ok(())
}

/// Devices that are used together count as one.
fn hands(device: Device) -> Device {
    match device {
        Device::Mouse => Device::Keyboard,
        other => other,
    }
}

/// A slot of an action, as the mappings have it.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub name: String,
    /// The mapping's own key.
    pub own: usize,
}

impl Slot {
    /// The name without the number that tells keys for the same thing apart.
    fn base(&self) -> &str {
        match self.name.rsplit_once('.') {
            Some((base, number)) if number.parse::<usize>().is_ok() => base,
            _ => &self.name,
        }
    }
}

/// Which of `slots` the player means by `slot` for `key`; an empty `slot` asks
/// for the one that takes the key, on the key's own device if there is one there.
pub fn choose<'a>(slots: &'a [Slot], slot: &str, key: usize) -> Result<&'a Slot, String> {
    let names = |slots: &[&Slot]| {
        let names: Vec<&str> = slots.iter().map(|s| s.name.as_str()).collect();
        names.join("`, `")
    };
    let slot = slot.trim();
    if !slot.is_empty() {
        let found = slots
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(slot))
            .ok_or_else(|| {
                format!(
                    "there is no slot `{slot}`, only `{}`",
                    names(&slots.iter().collect::<Vec<_>>())
                )
            })?;
        return fits(found.own, key).map(|()| found);
    }
    let mut fitting: Vec<&Slot> = slots.iter().filter(|s| fits(s.own, key).is_ok()).collect();
    let device = |key: usize| catalog().at(key).device;
    if fitting.iter().any(|s| device(s.own) == device(key)) {
        fitting.retain(|s| device(s.own) == device(key));
    }
    let Some(&first) = fitting.first() else {
        return Err(format!("no slot takes `{}`", catalog().at(key).id));
    };
    // The first of several keys that do the same.
    if fitting.iter().all(|s| s.base() == first.base()) {
        Ok(first)
    } else {
        Err(format!("which slot: `{}`?", names(&fitting)))
    }
}

/// The player's bindings and the file they are kept in.
#[derive(Default)]
pub struct Keeper {
    bindings: Bindings,
    file: Option<PathBuf>,
    /// The file being read off the tick.
    reading: Option<Receiver<Bindings>>,
    /// Changed before the file was read: written once it is.
    unsaved: bool,
    /// Set by a reset of everything while the file is still being read.
    ignore_file: bool,
    /// What the file holds is not known: it is left as it is.
    keep_file: bool,
    writer: Writer,
}

impl Keeper {
    pub fn bindings(&self) -> &Bindings {
        &self.bindings
    }

    /// Keep the bindings in `file`, and take those it holds. On another thread
    /// when `background`: [`Self::poll`] then says when they are in.
    pub fn open(&mut self, file: PathBuf, background: bool) {
        if self.file.as_ref() == Some(&file) {
            return;
        }
        self.file = Some(file.clone());
        self.keep_file = false;
        let (send, receive) = channel();
        let read = move || {
            let _ = send.send(read(&file));
        };
        if background {
            editor_task_queue::pools::spawn_background(read);
        } else {
            read();
        }
        self.reading = Some(receive);
    }

    /// Take what the file held if it is in: whether the bindings changed.
    pub fn poll(&mut self, background: bool) -> bool {
        let Some(reading) = &self.reading else {
            return false;
        };
        let held = match reading.try_recv() {
            Ok(held) => held,
            Err(TryRecvError::Empty) => return false,
            // The job that read ended without an answer. Writing now could put the game's
            // own keys over the player's.
            Err(TryRecvError::Disconnected) => {
                tracing::warn!(
                    "input: the player's keys were not read; their file is left as it is, \
                     and changes are not saved"
                );
                self.keep_file = true;
                Bindings::default()
            }
        };
        self.reading = None;
        let before = self.bindings.clone();
        if !std::mem::take(&mut self.ignore_file) {
            self.bindings.fill_from(held);
        }
        if std::mem::take(&mut self.unsaved) {
            self.save(background);
        }
        self.bindings != before
    }

    pub fn set(&mut self, action: &AssetId, slot: &str, key: usize, background: bool) {
        self.bindings.set(action, slot, &catalog().at(key).id);
        self.save(background);
    }

    /// Go back to the mapping's own keys, for `action` or for every action.
    pub fn reset(&mut self, action: Option<&AssetId>, background: bool) {
        match action {
            Some(action) => self.bindings.forget(action),
            None => {
                self.bindings = Bindings::default();
                self.ignore_file = self.reading.is_some();
            }
        }
        self.save(background);
    }

    fn save(&mut self, background: bool) {
        let Some(file) = &self.file else {
            return;
        };
        if self.keep_file {
            return;
        }
        if self.reading.is_some() {
            self.unsaved = true;
            return;
        }
        self.writer
            .write(file.clone(), self.bindings.clone(), background);
    }
}

/// Writes the newest bindings, never an older one over them: a slider or a menu
/// can change them faster than the disk takes them.
#[derive(Default)]
struct Writer {
    next: Arc<Mutex<Option<(PathBuf, Bindings)>>>,
    disk: Arc<Mutex<()>>,
}

impl Writer {
    fn write(&self, file: PathBuf, bindings: Bindings, background: bool) {
        *lock(&self.next) = Some((file, bindings));
        let (next, disk) = (self.next.clone(), self.disk.clone());
        let write = move || flush(&next, &disk);
        if background {
            editor_task_queue::pools::spawn_background(write);
        } else {
            write();
        }
    }
}

/// A game that quits right after a rebind must not lose it: the background
/// pool may not have come to the write, and ends with the process.
impl Drop for Writer {
    fn drop(&mut self) {
        flush(&self.next, &self.disk);
    }
}

/// Write what waits to be written, if anything still does.
fn flush(next: &Mutex<Option<(PathBuf, Bindings)>>, disk: &Mutex<()>) {
    let _one_at_a_time = lock(disk);
    let Some((file, bindings)) = lock(next).take() else {
        return;
    };
    if let Err(error) = write(&file, &bindings) {
        tracing::warn!("input: the player's keys were not saved: {error}");
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

fn read(file: &std::path::Path) -> Bindings {
    if !engine_fs::virtual_fs::is_file(file) {
        return Bindings::default();
    }
    engine_fs::virtual_fs::read_file(file)
        .map_err(|error| error.to_string())
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|error| error.to_string()))
        .unwrap_or_else(|error| {
            tracing::warn!(
                "input: the player's keys were not read, the game's own are used: {error}"
            );
            Bindings::default()
        })
}

fn write(file: &std::path::Path, bindings: &Bindings) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(bindings).map_err(|error| error.to_string())?;
    if let Some(folder) = file.parent() {
        engine_fs::virtual_fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    engine_fs::virtual_fs::write_file_atomically(file, &bytes)
        .map_err(|error| format!("{}: {error}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::behavior::Swizzle;

    fn key(id: &str) -> usize {
        catalog().index_of(id).unwrap()
    }

    fn slots(value_type: ValueType, entries: &[(&str, &[Modifier])]) -> Vec<String> {
        let entries: Vec<SlotOf<'_>> = entries
            .iter()
            .map(|(id, modifiers)| SlotOf {
                key: key(id),
                modifiers,
            })
            .collect();
        slot_names(value_type, &[], &entries)
    }

    #[test]
    fn a_dead_read_never_writes_over_the_players_file() {
        let folder = std::env::temp_dir().join(format!("pulsar-dead-read-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("player_keys.json");
        std::fs::write(&file, "the player's own").unwrap();
        let (send, receive) = channel();
        let mut keeper = Keeper {
            file: Some(file.clone()),
            reading: Some(receive),
            ..Keeper::default()
        };
        let jump = AssetId::new();
        let space = key("Keyboard.Space");
        // Changed while the read was still going on, and again after it died.
        keeper.set(&jump, "Keyboard", space, false);
        drop(send);
        keeper.poll(false);
        keeper.set(&jump, "Keyboard", space, false);
        keeper.reset(None, false);
        assert!(keeper.reading.is_none());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "the player's own");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn slots_are_named_by_device_and_direction() {
        let negate = Modifier::Negate {
            x: true,
            y: true,
            z: true,
        };
        let up = Modifier::Swizzle {
            order: Swizzle::Yxz,
        };
        assert_eq!(
            slots(
                ValueType::Axis2D,
                &[
                    ("Keyboard.KeyW", &[up.clone()]),
                    ("Keyboard.KeyS", &[negate.clone(), up.clone()]),
                    ("Keyboard.KeyA", &[negate.clone()]),
                    ("Keyboard.KeyD", &[]),
                    ("Keyboard.ArrowUp", &[up]),
                    ("Gamepad.LeftStick", &[]),
                ]
            ),
            [
                "Keyboard.Up",
                "Keyboard.Down",
                "Keyboard.Left",
                "Keyboard.Right",
                "Keyboard.Up.2",
                "Gamepad"
            ]
        );
        assert_eq!(
            slots(
                ValueType::Bool,
                &[
                    ("Keyboard.Space", &[]),
                    ("Mouse.Left", &[]),
                    ("Gamepad.FaceBottom", &[negate])
                ]
            ),
            ["Keyboard", "Mouse", "Gamepad"]
        );
    }

    #[test]
    fn a_slot_takes_what_the_same_hands_reach() {
        let slot = |name: &str, own: &str| Slot {
            name: name.into(),
            own: key(own),
        };
        let slots = [
            slot("Keyboard", "Keyboard.Space"),
            slot("Gamepad", "Gamepad.FaceBottom"),
        ];
        let chosen = |slot: &str, id: &str| choose(&slots, slot, key(id)).map(|s| s.name.as_str());
        assert_eq!(chosen("", "Keyboard.KeyJ"), Ok("Keyboard"));
        assert_eq!(chosen("", "Mouse.Right"), Ok("Keyboard"));
        assert_eq!(chosen("gamepad", "Gamepad.FaceTop"), Ok("Gamepad"));
        assert!(chosen("Gamepad", "Keyboard.KeyJ").is_err());
        assert!(chosen("Gamepad", "Gamepad.LeftStick").is_err());
        assert!(chosen("Wheel", "Keyboard.KeyJ").is_err());
        assert!(chosen("", "Wheel.PaddleLeft").is_err());

        let walk = [
            slot("Keyboard.Up", "Keyboard.KeyW"),
            slot("Keyboard.Up.2", "Keyboard.ArrowUp"),
        ];
        let j = key("Keyboard.KeyJ");
        assert_eq!(choose(&walk, "", j).unwrap().name, "Keyboard.Up");
        let both = [walk[0].clone(), slot("Keyboard.Down", "Keyboard.KeyS")];
        assert!(choose(&both, "", j).is_err());
    }

    #[test]
    fn a_choice_made_before_the_file_is_read_wins_and_keeps_the_others() {
        let folder = std::env::temp_dir().join(format!("input_bindings_{}", std::process::id()));
        let file = folder.join(FILE);
        let (jump, dash) = (AssetId::new(), AssetId::new());
        let mut first = Keeper::default();
        first.open(file.clone(), false);
        first.poll(false);
        first.set(&jump, "Keyboard", key("Keyboard.KeyJ"), false);
        first.set(&dash, "Keyboard", key("Keyboard.KeyK"), false);

        let mut second = Keeper::default();
        second.open(file.clone(), false);
        second.set(&jump, "Keyboard", key("Keyboard.KeyL"), false);
        assert!(second.poll(false));
        let mut third = Keeper::default();
        third.open(file.clone(), false);
        assert!(third.poll(false));
        for keeper in [&second, &third] {
            assert_eq!(
                keeper.bindings().key(&jump, "Keyboard"),
                Some(key("Keyboard.KeyL"))
            );
            assert_eq!(
                keeper.bindings().key(&dash, "Keyboard"),
                Some(key("Keyboard.KeyK"))
            );
        }

        // Everything back to the game's own, asked for before the file is in.
        let mut fourth = Keeper::default();
        fourth.open(file.clone(), false);
        fourth.reset(None, false);
        assert!(!fourth.poll(false));
        assert_eq!(read(&file), Bindings::default());
        std::fs::remove_dir_all(folder).ok();
    }

    #[test]
    fn a_rebind_is_on_disk_when_the_session_ends_before_the_write_ran() {
        use std::sync::{Barrier, RwLock};
        let folder = std::env::temp_dir().join(format!("input_quit_{}", std::process::id()));
        let file = folder.join(FILE);
        // Every thread of the background pool is busy until the gate opens.
        let threads = (std::thread::available_parallelism().map_or(1, usize::from) / 2).max(1);
        let gate = Arc::new(RwLock::new(()));
        let shut = gate.write().unwrap();
        let busy = Arc::new(Barrier::new(threads + 1));
        for _ in 0..threads {
            let (gate, busy) = (gate.clone(), busy.clone());
            editor_task_queue::pools::spawn_background(move || {
                busy.wait();
                drop(gate.read());
            });
        }
        busy.wait();

        let jump = AssetId::new();
        let mut keeper = Keeper::default();
        keeper.open(file.clone(), false);
        keeper.poll(false);
        keeper.set(&jump, "Keyboard", key("Keyboard.KeyJ"), true);
        assert!(!file.exists(), "the write waits for the pool");
        drop(keeper);
        assert_eq!(
            read(&file).key(&jump, "Keyboard"),
            Some(key("Keyboard.KeyJ"))
        );
        drop(shut);
        std::fs::remove_dir_all(folder).ok();
    }

    #[test]
    fn a_damaged_file_is_the_games_own_keys() {
        let folder = std::env::temp_dir().join(format!("input_damaged_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(FILE), "{ not json").unwrap();
        assert_eq!(read(&folder.join(FILE)), Bindings::default());
        std::fs::remove_dir_all(folder).ok();
    }
}
