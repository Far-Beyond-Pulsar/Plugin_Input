//! One input session: devices in, active mappings, action events out.
//!
//! A [`Driver`] belongs to one world. Each frame, [`Driver::frame`]:
//!
//! 1. takes the raw input that arrived on the event hub since last frame
//!    (keys, mouse buttons, motion, wheel) and what the controllers did;
//! 2. brings the active mappings in line with what the world wants (one per
//!    enabled `PlayerInputComponent`) and with what scripts asked for;
//! 3. notices when a mapping or an action it uses was edited on disk, and
//!    recompiles it, so changes show up while the game is running;
//! 4. evaluates every mapping and publishes the actions' events.
//!
//! Nothing here touches the world, so it is tested without one; `tick` in the
//! parent module is the thin layer that reads components and calls it.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pulsar_events::EventHub;

use super::assets::{read_outside, Assets, OutsideMapping, Stamps};
use super::bindings::{self, choose, Keeper};
use super::events::{Command, HubBinding, Inbox, Raw};
use super::force::{self, ForceSettings, Forces};
use super::gamepad::{self, Gamepads};
use super::listen::Listener;
use super::raw::RawInput;
use super::settings::InputSettings;
use super::system::{merge, slots_in, ActionSlots, ContextHandle, InputSystem, Phase};
use super::wheel::{self, Wheels};
use crate::wheel::WheelControl;

/// How often files are checked for edits.
const WATCH_EVERY: Duration = Duration::from_millis(500);

/// A mapping the world wants active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    /// Identifies the thing that wants it (a component instance), so a
    /// change to it replaces the old mapping.
    pub holder: u64,
    /// The object the mapping belongs to.
    pub owner: u64,
    /// Project-relative path or id of the mapping.
    pub mapping: String,
    /// Added to the mapping's own priority.
    pub priority: i32,
}

/// What a background check of the attached files found.
struct Stale {
    /// Outside mappings that changed, read again.
    outside: Vec<(PathBuf, Option<OutsideMapping>)>,
    holders: Vec<u64>,
    commanded: Vec<(String, u64)>,
    /// The project read again, when anything changed.
    library: Option<Arc<crate::library::Library>>,
}

struct Attachment {
    mapping: String,
    priority: i32,
    owner: Option<u64>,
    handle: Option<ContextHandle>,
    stamps: Stamps,
    /// Its mapping was still being read: try again.
    pending: bool,
    /// Scripts can switch a mapping off before it is in.
    enabled: bool,
}

pub struct Driver {
    assets: Assets,
    system: InputSystem,
    raw: RawInput,
    binding: Option<HubBinding>,
    pads: Option<Gamepads>,
    /// The wheel thread, while the project reads wheels.
    wheels: Option<Wheels>,
    /// The last wheel reading, to be applied again after input was released.
    wheel_held: Option<wheel::Frame>,
    /// Force feedback, for a session that has real devices.
    forces: Option<Forces>,
    /// Whether this session reads controllers when the project allows them.
    wants_pads: bool,
    /// The project reads controllers (a host's own, `GamepadChanged`,
    /// included).
    gamepad: bool,
    /// Mappings the world wants, by holder.
    attached: HashMap<u64, Attachment>,
    /// Mappings scripts added, by (mapping, owner).
    commanded: HashMap<(String, u64), Attachment>,
    last_watch: Instant,
    /// A check of the attached files running off the tick
    /// ([`Assets::scan_in_background`]).
    watch: Option<std::sync::mpsc::Receiver<Stale>>,
    /// Problems already reported, so they're said once.
    reported: std::collections::HashSet<String>,
    /// The game is in a menu: the devices read nothing.
    suppressed: bool,
    /// A text field of the game is typed into: the keyboard reads nothing.
    keyboard_taken: bool,
    /// Actions still read while suppressed (a cutscene's skip).
    passthrough: Vec<String>,
    /// The game paused itself: only actions that work while paused are read.
    paused: bool,
    /// The keys the player chose.
    keeper: Keeper,
    /// While a controls menu asks which key is pressed.
    listener: Option<Listener>,
}

impl Driver {
    /// `root` is the project (found automatically if `None`); `pads` starts
    /// reading controllers.
    pub fn new(root: Option<PathBuf>, pads: bool) -> Self {
        Self {
            assets: Assets::new(root),
            system: InputSystem::new(),
            raw: RawInput::new(),
            binding: None,
            pads: pads.then(Gamepads::spawn),
            wheels: pads.then(Wheels::spawn),
            wheel_held: None,
            forces: pads.then(Forces::start),
            wants_pads: pads,
            gamepad: true,
            attached: HashMap::new(),
            commanded: HashMap::new(),
            last_watch: Instant::now(),
            watch: None,
            reported: Default::default(),
            suppressed: false,
            keyboard_taken: false,
            passthrough: Vec::new(),
            paused: false,
            keeper: Keeper::default(),
            listener: None,
        }
    }

    /// Read the devices as the project says. Controllers turned off are let go
    /// of, so nothing they held stays down.
    pub fn configure(&mut self, settings: &InputSettings) {
        self.raw
            .set_stick_direction(settings.stick_direction_threshold);
        self.configure_wheel(settings);
        if self.forces.is_some() {
            force::configure(ForceSettings {
                config: settings.force,
                wheel_device: settings.wheel.device.clone(),
                wheels: settings.wheel_enabled,
                gamepads: settings.gamepad,
            });
        }
        let read_pads = self.wants_pads && settings.gamepad;
        let turned_off = self.gamepad && !settings.gamepad;
        self.gamepad = settings.gamepad;
        if (!read_pads && self.pads.take().is_some()) || turned_off {
            gamepad::apply(
                &mut self.raw,
                crate::keys::Pad::ALL.iter().map(|pad| (*pad, 0.0)),
            );
        } else if read_pads && self.pads.is_none() {
            self.pads = Some(Gamepads::spawn());
        }
    }

    /// Read the wheel as `settings` say, or not at all.
    fn configure_wheel(&mut self, settings: &InputSettings) {
        wheel::configure(settings.wheel.clone());
        if !(self.wants_pads && settings.wheel_enabled) {
            if self.wheels.take().is_some() {
                self.wheel_held = None;
                for control in WheelControl::all() {
                    self.raw.wheel_control(control, 0.0);
                }
            }
        } else if self.wheels.is_none() {
            self.wheels = Some(Wheels::spawn());
        }
    }

    /// In a menu (the game's input mode is UI) no device is read: every key
    /// reads released from the next frame, so held actions complete. Mappings
    /// stay active, and the script commands still apply. A key held across
    /// the menu counts again once it is pressed again.
    pub fn set_suppressed(&mut self, suppressed: bool) {
        self.suppressed = suppressed;
    }

    /// While a text field of the game has the focus, what the player types is
    /// the field's: keyboard keys read released (held actions complete). The
    /// mouse, controllers and wheels are read as before.
    pub fn set_keyboard_taken(&mut self, taken: bool) {
        self.keyboard_taken = taken;
    }

    /// The game is paused: actions are silent but for those that work while
    /// paused, and no force is felt.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    /// While [suppressed](Self::set_suppressed), still read the keys of these
    /// actions and publish them. Every other key reads released.
    pub fn set_passthrough(&mut self, actions: &[String]) {
        if self.passthrough != actions {
            self.passthrough = actions.to_vec();
        }
    }

    /// Look for mappings in the project at `root` from now on. Nothing
    /// happens when it already is; otherwise the project is read again, and
    /// the mappings in use are re-attached by the next frame.
    pub fn use_project_root(&mut self, root: PathBuf) {
        if self.assets.root() == Some(root.as_path()) {
            return;
        }
        let background = self.assets.is_background();
        self.assets = Assets::new(Some(root));
        if background {
            self.assets.scan_in_background();
        }
        self.system.remove_all();
        self.attached.clear();
        self.commanded.clear();
        self.raw.release_all();
    }

    /// Read the project on a thread of its own instead of in the frame that first
    /// needs a mapping ([`Assets::scan_in_background`]).
    pub fn scan_in_background(&mut self) {
        self.assets.scan_in_background();
    }

    /// The mappings now active, highest priority first.
    pub fn active_mappings(&self) -> usize {
        self.system.len()
    }

    // ── The player's keys ──────────────────────────────────────────────────

    /// Keep the keys the player chooses in `folder` ([`bindings::FILE`]), and
    /// use those already there.
    pub fn keep_bindings_in(&mut self, folder: &Path) {
        self.keeper
            .open(folder.join(bindings::FILE), self.assets.is_background());
    }

    /// The slots of `action` (its event name) in the mappings now active, or
    /// when none of them binds it (a menu before the game) in the project's.
    pub fn slots(&mut self, action: &str) -> Vec<ActionSlots> {
        let active = self.system.slots(action);
        if !active.is_empty() {
            return active;
        }
        let library = self.assets.library();
        let mut found = Vec::new();
        for mapping in library.mappings() {
            if let Some(slots) = slots_in(&mapping.asset, library.as_ref(), action) {
                merge(&mut found, slots);
            }
        }
        found
    }

    /// The key id in `slot` of `action`: the player's choice, else the
    /// mapping's own. An empty `slot` is the first one.
    pub fn bound_key(&mut self, action: &str, slot: &str) -> Option<String> {
        let slot = slot.trim();
        self.slots(action).iter().find_map(|found| {
            let slot = found
                .slots
                .iter()
                .find(|s| slot.is_empty() || s.name.eq_ignore_ascii_case(slot))?;
            let chosen = self.keeper.bindings().key(&found.action, &slot.name);
            Some(
                crate::keys::catalog()
                    .at(chosen.unwrap_or(slot.own))
                    .id
                    .clone(),
            )
        })
    }

    /// The actions that use `key` (a key id) in the active mappings, or with
    /// none active in the project's ([`InputSystem::key_users`]).
    pub fn key_users(&mut self, key: &str) -> Vec<String> {
        let Some(key) = crate::keys::catalog().index_of(key.trim()) else {
            return Vec::new();
        };
        if !self.system.is_empty() {
            return self.system.key_users(key);
        }
        self.project_mappings().key_users(key)
    }

    /// The actions in conflict with `action` over any of its keys, in the
    /// mappings [`Self::slots`] answers from ([`InputSystem::conflicts`]).
    pub fn conflicts(&mut self, action: &str) -> Vec<String> {
        self.conflicts_on(action, None)
    }

    fn conflicts_on(&mut self, action: &str, key: Option<usize>) -> Vec<String> {
        if !self.system.slots(action).is_empty() {
            return self.system.conflicts(action, key);
        }
        self.project_mappings().conflicts(action, key)
    }

    /// Every mapping of the project with the player's keys, for a question
    /// asked before the game has one active.
    fn project_mappings(&mut self) -> InputSystem {
        let library = self.assets.library();
        let mut all = InputSystem::new();
        all.set_bindings(self.keeper.bindings());
        for mapping in library.mappings() {
            all.add(&mapping.asset, library.as_ref(), 0, None);
        }
        all
    }

    /// Put `key` (a key id like `Keyboard.KeyJ`) in `slot` of `action`, and keep
    /// it for the next run. The action's other slots stay. An empty `slot` is the
    /// one on the key's device, if all of them there do the same.
    ///
    /// The key is bound even where other actions use it: their names are
    /// returned, empty when there is no conflict.
    pub fn bind(&mut self, action: &str, slot: &str, key: &str) -> Result<Vec<String>, String> {
        let Some(index) = crate::keys::catalog().index_of(key.trim()) else {
            return Err(format!("`{}` isn't a known key", key.trim()));
        };
        let found = self.slots(action);
        let mut refused = format!("no mapping binds `{action}`");
        let mut bound = false;
        for ActionSlots { action, slots } in &found {
            match choose(slots, slot, index) {
                Ok(slot) => {
                    let background = self.assets.is_background();
                    self.keeper.set(action, &slot.name, index, background);
                    bound = true;
                }
                Err(error) => refused = error,
            }
        }
        if !bound {
            return Err(refused);
        }
        self.system.set_bindings(self.keeper.bindings());
        Ok(self.conflicts_on(action, Some(index)))
    }

    /// Give `action` (its event name), or with `None` every action, the keys of
    /// the game's own mappings again.
    pub fn reset_bindings(&mut self, action: Option<&str>) -> Result<(), String> {
        let background = self.assets.is_background();
        match action {
            Some(name) => {
                let found = self.slots(name);
                if found.is_empty() {
                    return Err(format!("no mapping binds `{name}`"));
                }
                for ActionSlots { action, .. } in &found {
                    self.keeper.reset(Some(action), background);
                }
            }
            None => self.keeper.reset(None, background),
        }
        self.system.set_bindings(self.keeper.bindings());
        Ok(())
    }

    /// The key that went down since the last frame, if any, whatever the input
    /// mode. Listening starts with the first question, so ask every frame while
    /// a menu waits for a key.
    pub fn pressed_key(&mut self) -> Option<String> {
        self.listener.get_or_insert_default().pressed()
    }

    /// [`Self::bind`] without a slot, where a mapping owned by `owner` (`None`:
    /// a global one) binds `action`.
    pub fn rebind(
        &mut self,
        owner: Option<u64>,
        action: &str,
        key: &str,
    ) -> Result<Vec<String>, String> {
        if !self.system.binds(owner, action) {
            return Err(match owner {
                Some(owner) => format!("no mapping of owner {owner} binds `{action}`"),
                None => format!("no global mapping binds `{action}`"),
            });
        }
        self.bind(action, "", key)
    }

    /// The keys `action` (its event name) is bound to in the mappings owned
    /// by `owner` (`None`: the global ones) ([`InputSystem::keys`]).
    pub fn keys(&self, owner: Option<u64>, action: &str) -> Vec<String> {
        self.system.keys(owner, action)
    }

    /// What the player's input action `action` of the mapping attached to `owner`
    /// reads for `motion` of the pointer alone ([`InputSystem::pointer_value`]).
    pub fn pointer_value(&self, owner: u64, action: &str, motion: [f32; 2]) -> Option<[f32; 3]> {
        self.system.pointer_value(&self.raw, owner, action, motion)
    }

    /// Run one frame.
    pub fn frame(&mut self, hub: &EventHub, dt: f32, wanted: &[Wanted]) {
        // The force feedback watchdog: no ticks, or a menu, no force.
        if self.forces.is_some() {
            if self.suppressed || self.paused {
                force::suspend();
            } else {
                force::beat();
            }
        }
        if !self.binding.as_ref().is_some_and(|b| b.hub().ptr_eq(hub)) {
            // A different hub is a different session: nothing carries over.
            self.system.remove_all();
            self.attached.clear();
            self.commanded.clear();
            self.raw.release_all();
            self.binding = Some(HubBinding::attach(hub));
        }

        let inbox = self
            .binding
            .as_ref()
            .map(HubBinding::drain)
            .unwrap_or_default();
        let pads = self.pads.as_ref().map(Gamepads::take);
        // Told in every input mode: moving through a menu is not gameplay.
        if let (Some(pads), Some(binding)) = (&pads, &self.binding) {
            for (control, value) in pads {
                binding.publish_control(*control, *value);
            }
        }
        let wheel = self.wheels.as_ref().and_then(Wheels::take);
        if self.listener.as_ref().is_some_and(Listener::is_forgotten) {
            self.listener = None;
        }
        if let Some(listener) = &mut self.listener {
            // In every input mode too: a controls menu is a menu.
            listener.frame(|raw| {
                feed(raw, &inbox, self.gamepad);
                gamepad::apply(raw, pads.iter().flatten().copied());
                if let Some(wheel) = &wheel {
                    wheel::apply(raw, wheel);
                }
            });
        }
        if self.keeper.poll(self.assets.is_background()) {
            self.system.set_bindings(self.keeper.bindings());
        }
        let only_passthrough = self.suppressed && !self.passthrough.is_empty();
        if self.suppressed && !only_passthrough {
            self.raw.release_all();
        } else {
            feed(&mut self.raw, &inbox, self.gamepad);
            if let Some(pads) = pads {
                gamepad::apply(&mut self.raw, pads);
            }
            self.apply_wheel(wheel);
        }
        if self.keyboard_taken {
            self.raw.release_keyboard();
        }

        {
            profiling::profile_scope!("Input::sync_wanted");
            self.sync_wanted(wanted);
        }
        self.run_commands(inbox.commands);
        {
            profiling::profile_scope!("Input::watch_files");
            self.watch_files();
        }

        self.raw.derive();
        // After deriving: an action may be bound to a derived key.
        if only_passthrough {
            self.raw.retain(&self.system.keys_behind(&self.passthrough));
        }
        let events = self.system.update(&self.raw, dt, self.paused);
        self.raw.end_frame();
        if let Some(binding) = &self.binding {
            for event in &events {
                // Another action on the same key stays silent, but may end.
                if only_passthrough
                    && !matches!(event.phase, Phase::Completed | Phase::Canceled)
                    && !self.passthrough.iter().any(|a| **a == *event.name)
                {
                    continue;
                }
                binding.publish(event);
            }
        }
    }

    /// Put the wheel's reading into the key state: what changed, or what it
    /// holds again after input was released (a menu closed with a pedal down).
    fn apply_wheel(&mut self, frame: Option<wheel::Frame>) {
        if self.wheels.is_none() {
            return;
        }
        let Some(frame) = frame.or_else(|| self.wheel_held.clone()) else {
            return;
        };
        wheel::apply(&mut self.raw, &frame);
        self.wheel_held = Some(wheel::Frame {
            tapped: Vec::new(),
            ..frame
        });
    }

    // ── Which mappings are active ──────────────────────────────────────────

    fn sync_wanted(&mut self, wanted: &[Wanted]) {
        let gone: Vec<u64> = self
            .attached
            .keys()
            .copied()
            .filter(|h| !wanted.iter().any(|w| w.holder == *h))
            .collect();
        for holder in gone {
            if let Some(a) = self.attached.remove(&holder) {
                self.detach(a);
            }
        }
        for w in wanted {
            let unchanged = self.attached.get(&w.holder).is_some_and(|a| {
                a.mapping == w.mapping && a.priority == w.priority && a.owner == Some(w.owner)
            });
            if unchanged {
                continue;
            }
            if let Some(old) = self.attached.remove(&w.holder) {
                self.detach(old);
            }
            let attachment = self.attach(&w.mapping, w.priority, Some(w.owner));
            self.attached.insert(w.holder, attachment);
        }
        // A script asks for its mapping once: one that was still being read
        // then is attached when it is in.
        let pending: Vec<(String, u64)> = self
            .commanded
            .iter()
            .filter(|(_, a)| a.pending)
            .map(|(key, _)| key.clone())
            .collect();
        for key in pending {
            if let Some(a) = self.commanded.remove(&key) {
                let again = self.attach_again(a);
                self.commanded.insert(key, again);
            }
        }
        // A mapping that wasn't found yet may exist now.
        let retry: Vec<u64> = self
            .attached
            .iter()
            .filter(|(_, a)| a.handle.is_none())
            .map(|(h, _)| *h)
            .collect();
        for holder in retry {
            if let Some(a) = self.attached.remove(&holder) {
                let again = self.attach(&a.mapping, a.priority, a.owner);
                self.attached.insert(holder, again);
            }
        }
    }

    /// [`Self::attach`] what `old` asked for, keeping it switched off if a
    /// script did that.
    fn attach_again(&mut self, old: Attachment) -> Attachment {
        let mut again = self.attach(&old.mapping, old.priority, old.owner);
        again.enabled = old.enabled;
        if let (Some(handle), false) = (again.handle, again.enabled) {
            self.system.set_enabled(handle, false);
        }
        again
    }

    fn run_commands(&mut self, commands: Vec<Command>) {
        for command in commands {
            match command {
                Command::Add {
                    mapping,
                    priority,
                    entity,
                } => {
                    let key = (mapping.clone(), entity);
                    if let Some(old) = self.commanded.remove(&key) {
                        self.detach(old);
                    }
                    let owner = (entity != 0).then_some(entity);
                    let attachment = self.attach(
                        &mapping,
                        priority.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                        owner,
                    );
                    self.commanded.insert(key, attachment);
                }
                Command::Remove { mapping, entity } => {
                    if let Some(old) = self.commanded.remove(&(mapping, entity)) {
                        self.detach(old);
                    }
                }
                Command::SetEnabled {
                    mapping,
                    entity,
                    enabled,
                } => {
                    if let Some(a) = self.commanded.get_mut(&(mapping, entity)) {
                        a.enabled = enabled;
                        if let Some(handle) = a.handle {
                            self.system.set_enabled(handle, enabled);
                        }
                    }
                }
                Command::Rebind {
                    entity,
                    action,
                    key,
                } => {
                    let owner = (entity != 0).then_some(entity);
                    let problem = match self.rebind(owner, &action, &key) {
                        Ok(others) => conflict_message(&action, &key, &others),
                        Err(error) => Some(error),
                    };
                    // Said once, like a mapping that can't be found.
                    if let Some(problem) = problem {
                        if self
                            .reported
                            .insert(format!("rebind:{entity}:{action}:{key}"))
                        {
                            tracing::warn!("input: {problem}");
                        }
                    }
                }
            }
        }
    }

    fn attach(&mut self, mapping: &str, priority: i32, owner: Option<u64>) -> Attachment {
        let none = |pending: bool| Attachment {
            mapping: mapping.to_string(),
            priority,
            owner,
            handle: None,
            stamps: Stamps::default(),
            pending,
            enabled: true,
        };
        let Some(entry) = self.assets.mapping(mapping) else {
            // Still being read: ask again next frame.
            if self.assets.scanning() || self.assets.reading(mapping) {
                return none(true);
            }
            if !mapping.trim().is_empty() && self.reported.insert(format!("missing:{mapping}")) {
                tracing::warn!("input: the mapping `{mapping}` can't be found in the project");
            }
            // A scan asked for just now may still find it.
            return none(self.assets.rescanning());
        };
        let library = self.assets.library();
        let used = entry.asset.used_actions();
        let mut watched = vec![entry.path.clone()];
        for id in &used {
            if let Some(action) = library.action_entry(id) {
                watched.push(action.path.clone());
                if let Some(binding) = &mut self.binding {
                    binding.declare_action(&action.event_name().into());
                }
            }
        }
        let effective = entry.asset.priority.saturating_add(priority);
        let (handle, problems) = self
            .system
            .add(&entry.asset, library.as_ref(), effective, owner);
        for problem in problems {
            if self.reported.insert(format!("{}:{problem}", entry.id)) {
                tracing::warn!("input: mapping `{}`: {problem}", entry.relative);
            }
        }
        Attachment {
            mapping: mapping.to_string(),
            priority,
            owner,
            handle: Some(handle),
            stamps: self.assets.stamps(watched),
            pending: false,
            enabled: true,
        }
    }

    fn detach(&mut self, attachment: Attachment) {
        if let Some(handle) = attachment.handle {
            self.system.remove(handle);
        }
    }

    // ── Hot reload ─────────────────────────────────────────────────────────

    fn watch_files(&mut self) {
        if self.assets.is_background() {
            self.watch_files_in_background();
            return;
        }
        if self.last_watch.elapsed() < WATCH_EVERY {
            return;
        }
        self.last_watch = Instant::now();
        let stale = |a: &Attachment| a.handle.is_some() && a.stamps.changed();
        let holders: Vec<u64> = self
            .attached
            .iter()
            .filter(|(_, a)| stale(a))
            .map(|(h, _)| *h)
            .collect();
        let commanded: Vec<(String, u64)> = self
            .commanded
            .iter()
            .filter(|(_, a)| stale(a))
            .map(|(k, _)| k.clone())
            .collect();
        if holders.is_empty() && commanded.is_empty() {
            return;
        }
        self.assets.rescan();
        self.reattach(holders, commanded);
    }

    /// [`Self::watch_files`] for a game: its tick runs with the world locked,
    /// so the files' times are read, and a changed project scanned, on
    /// another thread. A later tick takes the answer.
    fn watch_files_in_background(&mut self) {
        if let Some(watch) = &self.watch {
            match watch.try_recv() {
                Ok(stale) => {
                    self.watch = None;
                    for (path, read) in stale.outside {
                        self.assets.set_outside(path, read);
                    }
                    if let Some(library) = stale.library {
                        self.assets.set_library(library);
                        self.reattach(stale.holders, stale.commanded);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.watch = None,
            }
            return;
        }
        if self.last_watch.elapsed() < WATCH_EVERY {
            return;
        }
        self.last_watch = Instant::now();
        let holders: Vec<(u64, Stamps)> = self
            .attached
            .iter()
            .filter(|(_, a)| a.handle.is_some())
            .map(|(h, a)| (*h, a.stamps.clone()))
            .collect();
        let commanded: Vec<((String, u64), Stamps)> = self
            .commanded
            .iter()
            .filter(|(_, a)| a.handle.is_some())
            .map(|(k, a)| (k.clone(), a.stamps.clone()))
            .collect();
        if holders.is_empty() && commanded.is_empty() {
            return;
        }
        let outside = self.assets.outside_stamps();
        let root = self.assets.root().map(Path::to_path_buf);
        let (send, receive) = std::sync::mpsc::channel();
        editor_task_queue::pools::spawn_background(move || {
            let holders: Vec<u64> = holders
                .into_iter()
                .filter(|(_, stamps)| stamps.changed())
                .map(|(h, _)| h)
                .collect();
            let commanded: Vec<(String, u64)> = commanded
                .into_iter()
                .filter(|(_, stamps)| stamps.changed())
                .map(|(k, _)| k)
                .collect();
            let library = (!holders.is_empty() || !commanded.is_empty()).then(|| {
                Arc::new(match &root {
                    Some(root) => crate::library::Library::scan(root),
                    None => crate::library::Library::empty(PathBuf::new()),
                })
            });
            let outside = outside
                .into_iter()
                .filter(|(_, stamps)| stamps.changed())
                .map(|(path, _)| {
                    let read = read_outside(&path);
                    (path, read)
                })
                .collect();
            let _ = send.send(Stale {
                outside,
                holders,
                commanded,
                library,
            });
        });
        self.watch = Some(receive);
    }

    /// Attach again what was read from files that changed.
    fn reattach(&mut self, holders: Vec<u64>, commanded: Vec<(String, u64)>) {
        self.reported.clear();
        for holder in holders {
            if let Some(a) = self.attached.remove(&holder) {
                let (mapping, priority, owner) = (a.mapping.clone(), a.priority, a.owner);
                self.detach(a);
                let again = self.attach(&mapping, priority, owner);
                self.attached.insert(holder, again);
            }
        }
        for key in commanded {
            if let Some(a) = self.commanded.remove(&key) {
                if let Some(handle) = a.handle {
                    self.system.remove(handle);
                }
                let again = self.attach_again(a);
                self.commanded.insert(key, again);
            }
        }
    }

    /// The project's library as the driver last scanned it.
    pub fn library(&mut self) -> Arc<crate::library::Library> {
        self.assets.library()
    }
}

/// Put what arrived on the hub into `raw`; `gamepad`: controllers count.
fn feed(raw: &mut RawInput, inbox: &Inbox, gamepad: bool) {
    for input in &inbox.raw {
        match *input {
            Raw::Key { code, down } => raw.key_code(code, down),
            Raw::MouseButton { button, down } => raw.mouse_button(button, down),
            Raw::MouseMoved { dx, dy } => raw.mouse_moved(dx, dy),
            Raw::Wheel { x, y } => raw.wheel(x, y),
            Raw::Pad { control, value } if gamepad => raw.pad(control, value),
            Raw::Pad { .. } => {}
            Raw::Touch { ref key, x, y } => raw.touch(key, x, y),
        }
    }
}

/// What to say of a key bound while `others` use it; `None` when none do.
pub(super) fn conflict_message(action: &str, key: &str, others: &[String]) -> Option<String> {
    (!others.is_empty()).then(|| {
        format!(
            "`{key}` of `{action}` is also used by `{}`",
            others.join("`, `")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::behavior::Tolerant;
    use crate::model::{ActionAsset, ActionRef, Asset, MappingAsset, Trigger};
    use pulsar_events::gamma::{Channel, DynValue, SubscribeOptions};
    use pulsar_events::FlushPoint;
    use std::sync::Mutex;

    const SPACE: i64 = 62;

    struct Project {
        root: PathBuf,
        jump: ActionAsset,
    }

    impl Project {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("input_plugin_driver_{}_{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("input")).unwrap();
            let jump = ActionAsset::new();
            std::fs::write(root.join("input/Jump.inputaction"), jump.to_text()).unwrap();
            let mut map = MappingAsset::new();
            let cat = map.categories[0].id;
            map.add_entry(
                cat,
                "Keyboard.Space",
                Some(ActionRef::new(jump.id.clone(), "input/Jump.inputaction")),
            );
            std::fs::write(root.join("input/Game.inputmap"), map.to_text()).unwrap();
            Self { root, jump }
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.root).ok();
        }
    }

    fn wanted(owner: u64) -> Vec<Wanted> {
        vec![Wanted {
            holder: 1,
            owner,
            mapping: "input/Game.inputmap".into(),
            priority: 0,
        }]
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
            move |e| sink.lock().unwrap().push(e.fields.clone()),
        ));
        seen
    }

    #[test]
    fn pressing_a_key_publishes_the_action_to_a_script_on_the_owner() {
        let project = Project::new("press");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        frame(&mut driver, &hub, &wanted(77));
        assert_eq!(driver.active_mappings(), 1);

        let started = listen(&hub, "input::Jump.started", Channel::Entity(77));
        let triggered = listen(&hub, "input::Jump.triggered", Channel::Entity(77));
        let completed = listen(&hub, "input::Jump.completed", Channel::Entity(77));

        hub.publish(
            Channel::Global,
            pulsar_events::builtin::KeyDown { key: SPACE },
        );
        frame(&mut driver, &hub, &wanted(77));
        frame(&mut driver, &hub, &wanted(77));
        hub.publish(
            Channel::Global,
            pulsar_events::builtin::KeyUp { key: SPACE },
        );
        frame(&mut driver, &hub, &wanted(77));

        assert_eq!(started.lock().unwrap().len(), 1);
        assert_eq!(triggered.lock().unwrap().len(), 2);
        assert_eq!(completed.lock().unwrap().len(), 1);
        assert_eq!(triggered.lock().unwrap()[0][0], DynValue::U64(77));
        assert_eq!(triggered.lock().unwrap()[0][1], DynValue::F64(1.0));
    }

    #[test]
    fn a_paused_game_fires_no_action_that_does_not_work_while_paused() {
        let project = Project::new("paused");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        frame(&mut driver, &hub, &wanted(7));
        let triggered = listen(&hub, "input::Jump.triggered", Channel::Entity(7));
        driver.set_paused(true);
        hub.publish(
            Channel::Global,
            pulsar_events::builtin::KeyDown { key: SPACE },
        );
        frame(&mut driver, &hub, &wanted(7));
        assert!(triggered.lock().unwrap().is_empty());
    }

    #[test]
    fn a_menu_releases_held_actions_and_reads_no_device() {
        let project = Project::new("menu");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        frame(&mut driver, &hub, &wanted(7));
        let triggered = listen(&hub, "input::Jump.triggered", Channel::Entity(7));
        let completed = listen(&hub, "input::Jump.completed", Channel::Entity(7));
        let press = || {
            hub.publish(
                Channel::Global,
                pulsar_events::builtin::KeyDown { key: SPACE },
            )
        };
        press();
        frame(&mut driver, &hub, &wanted(7));
        driver.set_suppressed(true);
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(
            completed.lock().unwrap().len(),
            1,
            "the held jump completes"
        );
        press();
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(
            triggered.lock().unwrap().len(),
            1,
            "nothing is read in a menu"
        );
        driver.set_suppressed(false);
        press();
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(
            triggered.lock().unwrap().len(),
            2,
            "the game reads it again"
        );
        assert_eq!(driver.active_mappings(), 1);
    }

    #[test]
    fn typing_in_a_text_field_drives_no_keyboard_action() {
        let project = Project::new("typing");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        frame(&mut driver, &hub, &wanted(7));
        let triggered = listen(&hub, "input::Jump.triggered", Channel::Entity(7));
        let completed = listen(&hub, "input::Jump.completed", Channel::Entity(7));
        let press = || {
            hub.publish(
                Channel::Global,
                pulsar_events::builtin::KeyDown { key: SPACE },
            )
        };
        press();
        frame(&mut driver, &hub, &wanted(7));
        driver.set_keyboard_taken(true);
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(
            completed.lock().unwrap().len(),
            1,
            "the held jump completes"
        );
        press();
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(triggered.lock().unwrap().len(), 1, "the space is typed");
        driver.set_keyboard_taken(false);
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(
            triggered.lock().unwrap().len(),
            1,
            "a key counts again once pressed again"
        );
        press();
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(triggered.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_staged_game_still_hears_the_actions_let_through() {
        let project = Project::new("staged");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        frame(&mut driver, &hub, &wanted(7));
        let triggered = listen(&hub, "input::Jump.triggered", Channel::Entity(7));
        let completed = listen(&hub, "input::Jump.completed", Channel::Entity(7));
        let key = |down| {
            if down {
                hub.publish(
                    Channel::Global,
                    pulsar_events::builtin::KeyDown { key: SPACE },
                )
            } else {
                hub.publish(
                    Channel::Global,
                    pulsar_events::builtin::KeyUp { key: SPACE },
                )
            }
        };
        driver.set_suppressed(true);
        driver.set_passthrough(&["Skip".to_string()]);
        key(true);
        frame(&mut driver, &hub, &wanted(7));
        key(false);
        frame(&mut driver, &hub, &wanted(7));
        assert!(triggered.lock().unwrap().is_empty(), "not let through");

        driver.set_passthrough(&["Jump".to_string()]);
        key(true);
        frame(&mut driver, &hub, &wanted(7));
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(triggered.lock().unwrap().len(), 2, "held and read");
        key(false);
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(completed.lock().unwrap().len(), 1);
    }

    #[test]
    fn removing_the_component_ends_the_mapping_and_completes_its_actions() {
        let project = Project::new("remove");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        frame(&mut driver, &hub, &wanted(5));
        let completed = listen(&hub, "input::Jump.completed", Channel::Entity(5));
        hub.publish(
            Channel::Global,
            pulsar_events::builtin::KeyDown { key: SPACE },
        );
        frame(&mut driver, &hub, &wanted(5));
        frame(&mut driver, &hub, &[]);
        assert_eq!(driver.active_mappings(), 0);
        assert_eq!(completed.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_driver_told_the_project_later_finds_its_mappings_there() {
        let project = Project::new("late_root");
        let hub = EventHub::new();
        // Started where no project can be found, as a game's first frame is.
        let mut driver = Driver::new(Some(project.root.join("elsewhere")), false);
        frame(&mut driver, &hub, &wanted(3));
        assert_eq!(driver.active_mappings(), 0, "not in that project");
        driver.use_project_root(project.root.clone());
        frame(&mut driver, &hub, &wanted(3));
        assert_eq!(driver.active_mappings(), 1);
        driver.use_project_root(project.root.clone());
        frame(&mut driver, &hub, &wanted(3));
        assert_eq!(
            driver.active_mappings(),
            1,
            "the same project changes nothing"
        );
    }

    #[test]
    fn changing_a_components_mapping_swaps_it() {
        let project = Project::new("swap");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        frame(&mut driver, &hub, &wanted(1));
        assert_eq!(driver.active_mappings(), 1);
        let other = vec![Wanted {
            holder: 1,
            owner: 1,
            mapping: "input/Missing.inputmap".into(),
            priority: 0,
        }];
        frame(&mut driver, &hub, &other);
        assert_eq!(
            driver.active_mappings(),
            0,
            "a mapping that can't be found is simply not active"
        );
        frame(&mut driver, &hub, &wanted(1));
        assert_eq!(driver.active_mappings(), 1);
    }

    #[test]
    fn a_script_can_add_and_remove_a_global_mapping_by_event() {
        let project = Project::new("commands");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        frame(&mut driver, &hub, &[]);
        hub.publish_named(
            Channel::Global,
            "input::AddMapping",
            vec![
                DynValue::Str("input/Game.inputmap".into()),
                DynValue::I64(0),
                DynValue::U64(0),
            ],
        )
        .unwrap();
        frame(&mut driver, &hub, &[]);
        assert_eq!(driver.active_mappings(), 1);

        let seen = listen(&hub, "input::Jump.triggered", Channel::Global);
        hub.publish(
            Channel::Global,
            pulsar_events::builtin::KeyDown { key: SPACE },
        );
        frame(&mut driver, &hub, &[]);
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(
            seen.lock().unwrap()[0][0],
            DynValue::U64(0),
            "a global mapping has no entity"
        );

        hub.publish_named(
            Channel::Global,
            "input::SetMappingEnabled",
            vec![
                DynValue::Str("input/Game.inputmap".into()),
                DynValue::U64(0),
                DynValue::Bool(false),
            ],
        )
        .unwrap();
        frame(&mut driver, &hub, &[]);
        hub.publish_named(
            Channel::Global,
            "input::RemoveMapping",
            vec![
                DynValue::Str("input/Game.inputmap".into()),
                DynValue::U64(0),
            ],
        )
        .unwrap();
        frame(&mut driver, &hub, &[]);
        assert_eq!(driver.active_mappings(), 0);
    }

    #[test]
    fn editing_an_action_on_disk_takes_effect_in_the_running_game() {
        let project = Project::new("hot");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        frame(&mut driver, &hub, &wanted(3));
        let pressed = listen(&hub, "input::Jump.triggered", Channel::Entity(3));
        // Make Jump fire on press only.
        let mut jump = project.jump.clone();
        jump.triggers = vec![Tolerant::Known(Trigger::Pressed)];
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(project.root.join("input/Jump.inputaction"), jump.to_text()).unwrap();
        driver.last_watch = Instant::now() - WATCH_EVERY * 2;
        hub.publish(
            Channel::Global,
            pulsar_events::builtin::KeyDown { key: SPACE },
        );
        for _ in 0..4 {
            frame(&mut driver, &hub, &wanted(3));
        }
        assert_eq!(
            pressed.lock().unwrap().len(),
            1,
            "fires once, not every frame, now that it is a Pressed trigger"
        );
    }

    #[test]
    fn a_mapping_a_script_adds_from_outside_the_project_arrives() {
        let project = Project::new("added_outside");
        let outside = Project::new("added_outside_file");
        let file = outside.root.join("input/Game.inputmap");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        driver.scan_in_background();
        frame(&mut driver, &hub, &[]);
        let mapping = file.to_str().unwrap().to_string();
        driver.run_commands(vec![
            Command::Add {
                mapping: mapping.clone(),
                priority: 0,
                entity: 0,
            },
            Command::SetEnabled {
                mapping: mapping.clone(),
                entity: 0,
                enabled: false,
            },
        ]);
        for _ in 0..500 {
            frame(&mut driver, &hub, &[]);
            if driver.active_mappings() == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(driver.active_mappings(), 1);
        assert!(
            !driver.commanded[&(mapping, 0)].enabled,
            "still switched off"
        );
    }

    #[test]
    fn a_game_reads_a_changed_action_off_its_tick() {
        let project = Project::new("hot_background");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        driver.scan_in_background();
        for _ in 0..500 {
            frame(&mut driver, &hub, &wanted(3));
            if driver.active_mappings() == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(driver.active_mappings(), 1);
        let pressed = listen(&hub, "input::Jump.triggered", Channel::Entity(3));
        let mut jump = project.jump.clone();
        jump.triggers = vec![Tolerant::Known(Trigger::Pressed)];
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(project.root.join("input/Jump.inputaction"), jump.to_text()).unwrap();
        driver.last_watch = Instant::now() - WATCH_EVERY * 2;
        // The check is started by one tick and taken by a later one.
        for _ in 0..500 {
            frame(&mut driver, &hub, &wanted(3));
            if driver.watch.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        hub.publish(
            Channel::Global,
            pulsar_events::builtin::KeyDown { key: SPACE },
        );
        for _ in 0..4 {
            frame(&mut driver, &hub, &wanted(3));
        }
        assert_eq!(pressed.lock().unwrap().len(), 1);
    }

    #[test]
    fn mouse_motion_and_wheel_reach_the_mapping() {
        let project = Project::new("mouse");
        let look = {
            let mut a = ActionAsset::new();
            a.value_type = crate::model::ValueType::Axis2D;
            a.actuation_threshold = 0.1;
            a
        };
        std::fs::write(project.root.join("input/Look.inputaction"), look.to_text()).unwrap();
        let mut map = MappingAsset::new();
        let cat = map.categories[0].id;
        map.add_entry(cat, "Mouse.XY", Some(ActionRef::new(look.id.clone(), "")));
        std::fs::write(project.root.join("input/Mouse.inputmap"), map.to_text()).unwrap();

        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        let w = vec![Wanted {
            holder: 1,
            owner: 0,
            mapping: "input/Mouse.inputmap".into(),
            priority: 0,
        }];
        frame(&mut driver, &hub, &w);
        let seen = listen(&hub, "input::Look.triggered", Channel::Entity(0));
        hub.publish(
            Channel::Global,
            pulsar_events::builtin::MouseMoved {
                x: 0.0,
                y: 0.0,
                dx: 4.0,
                dy: -2.0,
            },
        );
        frame(&mut driver, &hub, &w);
        frame(&mut driver, &hub, &w);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "motion lasts the frame it arrived in");
        assert_eq!(seen[0][2], DynValue::F64(4.0));
        assert_eq!(
            seen[0][3],
            DynValue::F64(2.0),
            "dragging up reads as positive Y"
        );
    }

    #[test]
    fn a_new_hub_starts_the_session_over() {
        let project = Project::new("hubs");
        let mut driver = Driver::new(Some(project.root.clone()), false);
        let a = EventHub::new();
        frame(&mut driver, &a, &wanted(1));
        let b = EventHub::new();
        frame(&mut driver, &b, &[]);
        assert_eq!(driver.active_mappings(), 0);
        assert!(
            b.descriptor_by_name("input::ActionTriggered").is_some(),
            "the new hub has the fixed events"
        );
    }

    /// The raw key code of a catalog key id.
    fn code_of(key: &str) -> i64 {
        match crate::keys::catalog().get(key).expect("a known key").source {
            crate::keys::Source::Keyboard(code) => code,
            other => panic!("{key} is not a keyboard key: {other:?}"),
        }
    }

    #[test]
    fn a_script_rebinds_an_action_to_a_new_key() {
        let project = Project::new("rebind");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(driver.active_mappings(), 1);
        assert_eq!(driver.keys(Some(7), "Jump"), ["Keyboard.Space"]);

        hub.publish_named(
            Channel::Global,
            "input::RebindAction",
            vec![
                DynValue::U64(7),
                DynValue::Str("Jump".into()),
                DynValue::Str("Keyboard.KeyJ".into()),
            ],
        )
        .unwrap();
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(driver.keys(Some(7), "Jump"), ["Keyboard.KeyJ"]);

        let pressed = listen(&hub, "input::Jump.triggered", Channel::Entity(7));
        hub.publish(
            Channel::Global,
            pulsar_events::builtin::KeyDown { key: SPACE },
        );
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(pressed.lock().unwrap().len(), 0, "the old key does nothing");
        hub.publish(
            Channel::Global,
            pulsar_events::builtin::KeyUp { key: SPACE },
        );
        frame(&mut driver, &hub, &wanted(7));
        hub.publish(
            Channel::Global,
            pulsar_events::builtin::KeyDown {
                key: code_of("Keyboard.KeyJ"),
            },
        );
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(pressed.lock().unwrap().len(), 1, "the new key fires");
    }

    #[test]
    fn a_players_keys_come_back_in_the_next_run_until_they_are_reset() {
        let project = Project::new("keep");
        let folder = project.root.join(".pulsar");
        let run = |change: &dyn Fn(&mut Driver)| {
            let hub = EventHub::new();
            let mut driver = Driver::new(Some(project.root.clone()), false);
            driver.keep_bindings_in(&folder);
            frame(&mut driver, &hub, &wanted(7));
            let before = driver.keys(Some(7), "Jump");
            change(&mut driver);
            before
        };
        assert_eq!(
            run(&|d| {
                d.bind("Jump", "Keyboard", "Keyboard.KeyJ").unwrap();
            }),
            ["Keyboard.Space"]
        );
        assert_eq!(
            run(&|d| d.reset_bindings(Some("Jump")).unwrap()),
            ["Keyboard.KeyJ"]
        );
        assert_eq!(run(&|_| {}), ["Keyboard.Space"]);
    }

    #[test]
    fn a_rebind_reports_the_actions_that_already_use_the_key() {
        let project = Project::new("rebind_conflict");
        let fire = ActionAsset::new();
        let talk = ActionAsset::new();
        std::fs::write(project.root.join("input/Fire.inputaction"), fire.to_text()).unwrap();
        std::fs::write(project.root.join("input/Talk.inputaction"), talk.to_text()).unwrap();
        let mut map = MappingAsset::new();
        let cat = map.categories[0].id;
        let reference = |action: &ActionAsset, name: &str| {
            Some(ActionRef::new(
                action.id.clone(),
                format!("input/{name}.inputaction"),
            ))
        };
        map.add_entry(cat, "Keyboard.Space", reference(&project.jump, "Jump"));
        map.add_entry(cat, "Keyboard.KeyF", reference(&fire, "Fire"));
        // A held key is told apart from a plain press: no conflict.
        let held = map.add_entry(cat, "Keyboard.KeyG", reference(&talk, "Talk"));
        map.entry_mut(held.unwrap()).unwrap().triggers = vec![Tolerant::Known(Trigger::Hold {
            seconds: 0.5,
            once: false,
        })];
        std::fs::write(project.root.join("input/Game.inputmap"), map.to_text()).unwrap();

        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        // Before play every mapping of the project answers, the plugins' too.
        assert!(driver
            .key_users("Keyboard.KeyF")
            .contains(&"Fire".to_string()));
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(driver.key_users("Keyboard.KeyF"), ["Fire"]);
        assert!(driver.key_users("Keyboard.KeyG").is_empty());
        assert!(driver.key_users("Keyboard.Nope").is_empty());
        assert!(driver.conflicts("Jump").is_empty());

        let others = driver.rebind(Some(7), "Jump", "Keyboard.KeyF").unwrap();
        assert_eq!(others, ["Fire"]);
        assert_eq!(driver.keys(Some(7), "Jump"), ["Keyboard.KeyF"]);
        assert_eq!(driver.key_users("Keyboard.KeyF"), ["Fire", "Jump"]);
        assert_eq!(driver.conflicts("Jump"), ["Fire"]);
        assert_eq!(driver.conflicts("Fire"), ["Jump"]);

        assert!(driver.bind("Jump", "", "Keyboard.KeyG").unwrap().is_empty());
        assert!(driver.conflicts("Jump").is_empty());
    }

    #[test]
    fn a_menu_before_the_game_changes_the_projects_mappings() {
        let project = Project::new("rebind_menu");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        driver.set_suppressed(true);
        frame(&mut driver, &hub, &[]);
        assert_eq!(driver.slots("Jump")[0].slots[0].name, "Keyboard");
        assert_eq!(driver.pressed_key(), None);
        hub.publish(
            Channel::Global,
            pulsar_events::builtin::KeyDown {
                key: code_of("Keyboard.KeyJ"),
            },
        );
        frame(&mut driver, &hub, &[]);
        let key = driver.pressed_key().expect("a key went down");
        driver.bind("Jump", "", &key).unwrap();
        frame(&mut driver, &hub, &[]);
        assert_eq!(driver.pressed_key(), None, "held is not pressed again");
        assert_eq!(
            driver.bound_key("Jump", "Keyboard").as_deref(),
            Some("Keyboard.KeyJ")
        );
        // The game begins.
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(driver.keys(Some(7), "Jump"), ["Keyboard.KeyJ"]);
    }

    #[test]
    fn a_rebind_of_an_unknown_key_or_action_leaves_the_binding_alone() {
        let project = Project::new("rebind_bad");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        frame(&mut driver, &hub, &wanted(7));
        hub.publish_named(
            Channel::Global,
            "input::RebindAction",
            vec![
                DynValue::U64(7),
                DynValue::Str("Jump".into()),
                DynValue::Str("Keyboard.Nope".into()),
            ],
        )
        .unwrap();
        frame(&mut driver, &hub, &wanted(7));
        hub.publish_named(
            Channel::Global,
            "input::RebindAction",
            vec![
                DynValue::U64(7),
                DynValue::Str("Dash".into()),
                DynValue::Str("Keyboard.KeyJ".into()),
            ],
        )
        .unwrap();
        frame(&mut driver, &hub, &wanted(7));
        assert_eq!(driver.keys(Some(7), "Jump"), ["Keyboard.Space"]);
    }

    #[test]
    fn a_global_mapping_is_rebound_by_entity_zero() {
        let project = Project::new("rebind_global");
        let hub = EventHub::new();
        let mut driver = Driver::new(Some(project.root.clone()), false);
        frame(&mut driver, &hub, &[]);
        hub.publish_named(
            Channel::Global,
            "input::AddMapping",
            vec![
                DynValue::Str("input/Game.inputmap".into()),
                DynValue::I64(0),
                DynValue::U64(0),
            ],
        )
        .unwrap();
        frame(&mut driver, &hub, &[]);
        assert_eq!(driver.active_mappings(), 1);
        hub.publish_named(
            Channel::Global,
            "input::RebindAction",
            vec![
                DynValue::U64(0),
                DynValue::Str("Jump".into()),
                DynValue::Str("Keyboard.KeyJ".into()),
            ],
        )
        .unwrap();
        frame(&mut driver, &hub, &[]);
        assert_eq!(driver.keys(None, "Jump"), ["Keyboard.KeyJ"]);
    }
}
