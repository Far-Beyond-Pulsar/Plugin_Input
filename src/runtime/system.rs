//! Evaluating mappings against the devices, frame by frame.
//!
//! An [`InputSystem`] holds the *active mappings* (contexts). Each frame it
//! reads the keys from [`RawInput`], runs them through every entry's
//! modifiers and triggers and every action's, and reports what happened to
//! each action as [`ActionEvent`]s.
//!
//! # Per action, per frame
//!
//! 1. Each enabled entry reads its key (zero if a higher-priority action
//!    consumed it this frame) and runs it through its own modifiers.
//! 2. The entries' values are combined, the largest magnitude per component
//!    winning, so holding W and the stick together never doubles.
//! 3. The action's modifiers shape the result, and the action's value type
//!    cuts it to size.
//! 4. Triggers decide the action's state. With no triggers anywhere it is
//!    *Triggered* while actuated. Otherwise it is the strongest state any
//!    trigger (the action's, or an entry's own) reports. A chord gates the
//!    result: unless the chorded action is Triggered, nothing fires.
//! 5. The state change is reported: *Started* when it leaves None, *Ongoing*
//!    and *Triggered* each frame they hold, *Completed* when a Triggered
//!    action stops and *Canceled* when an Ongoing one stops before firing.
//! 6. If the action consumes input and is active, its keys are hidden from
//!    lower-priority mappings for the rest of the frame.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::keys::{catalog, Source};
use crate::model::behavior::{magnitude, Modifier, Trigger, Value3, ValueType};
use crate::model::{ActionAsset, AssetId, MappingAsset};

use super::bindings::{slot_names, Bindings, Slot, SlotOf};
use super::modify::Chain;
use super::raw::RawInput;
use super::trigger::{TriggerRt, TriggerState};

/// What happened to an action this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Phase {
    /// It left idle: the first frame of an activation.
    Started,
    /// Building toward firing.
    Ongoing,
    /// Firing.
    Triggered,
    /// A firing action stopped.
    Completed,
    /// An action that was building stopped before it fired.
    Canceled,
}

impl Phase {
    pub const ALL: [Phase; 5] = [
        Phase::Started,
        Phase::Ongoing,
        Phase::Triggered,
        Phase::Completed,
        Phase::Canceled,
    ];

    /// The word used in event names (`Jump.triggered`).
    pub fn word(self) -> &'static str {
        match self {
            Phase::Started => "started",
            Phase::Ongoing => "ongoing",
            Phase::Triggered => "triggered",
            Phase::Completed => "completed",
            Phase::Canceled => "canceled",
        }
    }
}

/// One thing that happened to one action.
#[derive(Clone, Debug, PartialEq)]
pub struct ActionEvent {
    /// Which active mapping reported it.
    pub context: ContextHandle,
    pub mapping: AssetId,
    pub action: AssetId,
    /// The event name (`Jump`).
    pub name: Arc<str>,
    /// The object the mapping is attached to, if any.
    pub owner: Option<u64>,
    pub phase: Phase,
    pub value_type: ValueType,
    pub value: Value3,
    /// Seconds since the action left idle.
    pub elapsed: f32,
    /// Seconds it has been firing in this activation.
    pub triggered_for: f32,
}

/// Names an active mapping, to remove it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContextHandle(pub u64);

/// Where the system gets the actions a mapping refers to.
pub trait ActionLookup {
    /// The action and the name its events go by.
    fn action(&self, id: &AssetId) -> Option<(Arc<ActionAsset>, String)>;
}

impl ActionLookup for crate::library::Library {
    fn action(&self, id: &AssetId) -> Option<(Arc<ActionAsset>, String)> {
        self.action_entry(id)
            .map(|e| (e.asset.clone(), e.event_name()))
    }
}

impl ActionLookup for HashMap<AssetId, (Arc<ActionAsset>, String)> {
    fn action(&self, id: &AssetId) -> Option<(Arc<ActionAsset>, String)> {
        self.get(id).cloned()
    }
}

// ── Compiled form ───────────────────────────────────────────────────────────

struct EntryRt {
    /// The key read for it: the player's choice, else the mapping's own.
    key: usize,
    slot: Slot,
    mods: Chain,
    triggers: Vec<TriggerRt>,
    /// Whether the mapping's entry counts for conflicts
    /// (`Entry::claims_its_key`).
    claims: bool,
    /// Chorded actions (indices into the context's actions) that must fire
    /// for this entry to count; `None` is one that can't exist here.
    gates: Vec<Option<usize>>,
}

struct ActionRt {
    id: AssetId,
    name: Arc<str>,
    value_type: ValueType,
    threshold: f32,
    consume: bool,
    when_paused: bool,
    mods: Chain,
    triggers: Vec<TriggerRt>,
    gates: Vec<Option<usize>>,
    entries: Vec<EntryRt>,
    // State between frames.
    state: TriggerState,
    value: Value3,
    elapsed: f32,
    triggered_for: f32,
}

struct Active {
    handle: ContextHandle,
    mapping: AssetId,
    priority: i32,
    owner: Option<u64>,
    enabled: bool,
    actions: Vec<ActionRt>,
    /// Evaluation order: chorded actions after the ones they depend on.
    order: Vec<usize>,
}

fn compile(
    mapping: &MappingAsset,
    lookup: &dyn ActionLookup,
    handle: ContextHandle,
    priority: i32,
    owner: Option<u64>,
) -> (Active, Vec<String>) {
    let keys = catalog();
    let mut problems = Vec::new();
    let mut index_of: HashMap<AssetId, usize> = HashMap::new();
    let mut actions: Vec<ActionRt> = Vec::new();
    let mut gate_ids: Vec<Vec<AssetId>> = Vec::new();

    let mut ensure =
        |id: &AssetId, actions: &mut Vec<ActionRt>, problems: &mut Vec<String>| -> Option<usize> {
            if let Some(&i) = index_of.get(id) {
                return Some(i);
            }
            let Some((asset, name)) = lookup.action(id) else {
                problems.push(format!("action {id} can't be found"));
                return None;
            };
            let mut gates = Vec::new();
            let mut triggers = Vec::new();
            for t in asset.known_triggers() {
                match t {
                    Trigger::Chorded { action } => gates.push(action.id.clone()),
                    other => triggers.extend(TriggerRt::new(other.clone())),
                }
            }
            let i = actions.len();
            index_of.insert(id.clone(), i);
            actions.push(ActionRt {
                id: id.clone(),
                name: name.into(),
                value_type: asset.value_type,
                threshold: asset.actuation_threshold,
                consume: asset.consume_input,
                when_paused: asset.trigger_when_paused,
                mods: Chain::new(asset.known_modifiers().cloned().collect::<Vec<Modifier>>()),
                triggers,
                gates: Vec::new(),
                entries: Vec::new(),
                state: TriggerState::None,
                value: [0.0; 3],
                elapsed: 0.0,
                triggered_for: 0.0,
            });
            gate_ids.push(gates);
            Some(i)
        };

    // First pass: every action the mapping binds.
    let mut entry_gates: Vec<(usize, usize, Vec<AssetId>)> = Vec::new();
    for (_, entry) in mapping.entries() {
        if !entry.enabled {
            continue;
        }
        let Some(reference) = &entry.action else {
            continue;
        };
        let Some(key) = keys.index_of(&entry.key) else {
            problems.push(format!("`{}` isn't a known key", entry.key));
            continue;
        };
        let Some(action) = ensure(&reference.id, &mut actions, &mut problems) else {
            continue;
        };
        let mut gates = Vec::new();
        let mut triggers = Vec::new();
        for t in entry.triggers.iter().filter_map(|t| t.known()) {
            match t {
                Trigger::Chorded { action } => gates.push(action.id.clone()),
                other => triggers.extend(TriggerRt::new(other.clone())),
            }
        }
        let slot = actions[action].entries.len();
        actions[action].entries.push(EntryRt {
            key,
            // Named below, once all the action's entries are known.
            slot: Slot {
                name: String::new(),
                own: key,
            },
            mods: Chain::new(
                entry
                    .modifiers
                    .iter()
                    .filter_map(|m| m.known())
                    .cloned()
                    .collect(),
            ),
            triggers,
            claims: entry.claims_its_key(),
            gates: Vec::new(),
        });
        entry_gates.push((action, slot, gates));
    }

    for action in &mut actions {
        let entries: Vec<SlotOf<'_>> = action
            .entries
            .iter()
            .map(|entry| SlotOf {
                key: entry.key,
                modifiers: entry.mods.modifiers(),
            })
            .collect();
        let names = slot_names(action.value_type, action.mods.modifiers(), &entries);
        for (entry, name) in action.entries.iter_mut().zip(names) {
            entry.slot.name = name;
        }
    }

    // Second pass: resolve chords against the actions this mapping has.
    let resolve = |ids: &[AssetId], problems: &mut Vec<String>| -> Vec<Option<usize>> {
        ids.iter()
            .map(|id| {
                let found = index_of.get(id).copied();
                if found.is_none() {
                    problems.push(format!(
                        "a chord needs action {id}, which this mapping doesn't bind"
                    ));
                }
                found
            })
            .collect()
    };
    for (i, gates) in gate_ids.iter().enumerate() {
        actions[i].gates = resolve(gates, &mut problems);
    }
    for (action, slot, gates) in entry_gates {
        actions[action].entries[slot].gates = resolve(&gates, &mut problems);
    }

    let order = evaluation_order(&actions);
    (
        Active {
            handle,
            mapping: mapping.id.clone(),
            priority,
            owner,
            enabled: true,
            actions,
            order,
        },
        problems,
    )
}

/// Actions in an order where each comes after the ones it is chorded with.
/// A cycle (which validation reports) is broken wherever it is met.
fn evaluation_order(actions: &[ActionRt]) -> Vec<usize> {
    fn visit(i: usize, actions: &[ActionRt], seen: &mut HashSet<usize>, out: &mut Vec<usize>) {
        if !seen.insert(i) {
            return;
        }
        let deps = actions[i].gates.iter().flatten().chain(
            actions[i]
                .entries
                .iter()
                .flat_map(|e| e.gates.iter().flatten()),
        );
        for &dep in deps {
            visit(dep, actions, seen, out);
        }
        out.push(i);
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for i in 0..actions.len() {
        visit(i, actions, &mut seen, &mut out);
    }
    out
}

// ── The system ──────────────────────────────────────────────────────────────

/// The active mappings and what they are doing.
#[derive(Default)]
pub struct InputSystem {
    contexts: Vec<Active>,
    next_handle: u64,
    /// Events from removing a mapping, delivered with the next update.
    pending: Vec<ActionEvent>,
    /// The keys the player chose over the mappings' own.
    bindings: Bindings,
}

/// The slots of one action, in the order its mappings have them.
#[derive(Clone, Debug, PartialEq)]
pub struct ActionSlots {
    pub action: AssetId,
    pub slots: Vec<Slot>,
}

/// The slots of the action named `action` in `mapping`, which need not be
/// active.
pub fn slots_in(
    mapping: &MappingAsset,
    lookup: &dyn ActionLookup,
    action: &str,
) -> Option<ActionSlots> {
    let (compiled, _) = compile(mapping, lookup, ContextHandle(0), 0, None);
    let action = compiled.actions.iter().find(|a| &*a.name == action)?;
    Some(slots_of(action))
}

fn slots_of(action: &ActionRt) -> ActionSlots {
    ActionSlots {
        action: action.id.clone(),
        slots: action.entries.iter().map(|e| e.slot.clone()).collect(),
    }
}

/// Put the player's keys where `context` has slots for them, the mapping's own
/// everywhere else.
fn bind(context: &mut Active, bindings: &Bindings) {
    for action in &mut context.actions {
        for entry in &mut action.entries {
            entry.key = bindings
                .key(&action.id, &entry.slot.name)
                .unwrap_or(entry.slot.own);
        }
    }
}

impl InputSystem {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start using `mapping`. A higher `priority` sees input first. Returns
    /// the handle to remove it with, and anything about the mapping that
    /// can't work here (an action that can't be found, a chord that can't be
    /// satisfied).
    pub fn add(
        &mut self,
        mapping: &MappingAsset,
        lookup: &dyn ActionLookup,
        priority: i32,
        owner: Option<u64>,
    ) -> (ContextHandle, Vec<String>) {
        self.next_handle += 1;
        let handle = ContextHandle(self.next_handle);
        let (mut active, problems) = compile(mapping, lookup, handle, priority, owner);
        bind(&mut active, &self.bindings);
        self.contexts.push(active);
        // Stable: equal priorities keep the order they were added in.
        self.contexts.sort_by_key(|c| std::cmp::Reverse(c.priority));
        (handle, problems)
    }

    /// Stop using a mapping. Its actions that were active end: a firing one
    /// completes, a building one is canceled, and those events come with the
    /// next update.
    pub fn remove(&mut self, handle: ContextHandle) {
        if let Some(at) = self.contexts.iter().position(|c| c.handle == handle) {
            let mut context = self.contexts.remove(at);
            end_all(&mut context, &mut self.pending);
        }
    }

    /// Remove every mapping attached to `owner`.
    pub fn remove_owned_by(&mut self, owner: u64) {
        let handles: Vec<_> = self
            .contexts
            .iter()
            .filter(|c| c.owner == Some(owner))
            .map(|c| c.handle)
            .collect();
        for handle in handles {
            self.remove(handle);
        }
    }

    pub fn remove_all(&mut self) {
        for mut context in self.contexts.drain(..) {
            end_all(&mut context, &mut self.pending);
        }
    }

    /// Turn a mapping on or off without losing its place. Turning it off
    /// ends what its actions were doing.
    pub fn set_enabled(&mut self, handle: ContextHandle, enabled: bool) {
        if let Some(context) = self.contexts.iter_mut().find(|c| c.handle == handle) {
            if context.enabled && !enabled {
                end_all(context, &mut self.pending);
            }
            context.enabled = enabled;
        }
    }

    pub fn len(&self) -> usize {
        self.contexts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.contexts.is_empty()
    }

    pub fn contains(&self, handle: ContextHandle) -> bool {
        self.contexts.iter().any(|c| c.handle == handle)
    }

    /// The mapping ids now active, highest priority first.
    pub fn active_mappings(&self) -> Vec<AssetId> {
        self.contexts.iter().map(|c| c.mapping.clone()).collect()
    }

    /// What `action` reads in the highest-priority mapping that has it.
    pub fn value_of(&self, action: &AssetId) -> Option<(TriggerState, Value3)> {
        self.contexts
            .iter()
            .flat_map(|c| &c.actions)
            .find(|a| &a.id == action)
            .map(|a| (a.state, a.value))
    }

    /// Read the keys the player chose from the next update on. The modifiers,
    /// triggers and chords of an entry stay: only its key changes.
    pub fn set_bindings(&mut self, bindings: &Bindings) {
        self.bindings = bindings.clone();
        for context in &mut self.contexts {
            bind(context, bindings);
        }
    }

    /// The slots of the action named `action` in the active mappings: every one
    /// that binds it, highest priority first, a slot two of them have once.
    pub fn slots(&self, action: &str) -> Vec<ActionSlots> {
        let mut found: Vec<ActionSlots> = Vec::new();
        let named = self.contexts.iter().flat_map(|c| &c.actions);
        for slots in named.filter(|a| &*a.name == action).map(slots_of) {
            merge(&mut found, slots);
        }
        found
    }

    /// Whether an active mapping owned by `owner` (`None`: a global one) binds
    /// the action named `action`.
    pub fn binds(&self, owner: Option<u64>, action: &str) -> bool {
        self.contexts
            .iter()
            .filter(|c| c.owner == owner)
            .any(|c| c.actions.iter().any(|a| &*a.name == action))
    }

    /// The keys `action` (its event name) is bound to in the
    /// highest-priority mapping owned by `owner` that has it, as key ids in
    /// binding order; empty when no mapping of that owner has the action.
    pub fn keys(&self, owner: Option<u64>, action: &str) -> Vec<String> {
        let keys = catalog();
        self.contexts
            .iter()
            .filter(|c| c.owner == owner)
            .find_map(|c| c.actions.iter().find(|a| &*a.name == action))
            .map_or_else(Vec::new, |action| {
                action
                    .entries
                    .iter()
                    .map(|entry| keys.at(entry.key).id.clone())
                    .collect()
            })
    }

    /// The actions (event names, sorted) on `key` in an active mapping, with
    /// the player's choices applied. Entries that don't count for conflicts
    /// (`Entry::claims_its_key`) are left out.
    pub fn key_users(&self, key: usize) -> Vec<String> {
        let users = self
            .contexts
            .iter()
            .flat_map(|c| &c.actions)
            .filter(|a| claims(a, key));
        names(users)
    }

    /// The other actions on a key of the action named `action` (only `key`,
    /// when given) in a mapping that has both: what
    /// [`MappingAsset::validate`] warns about, with the player's keys.
    pub fn conflicts(&self, action: &str, key: Option<usize>) -> Vec<String> {
        let users = self.contexts.iter().flat_map(|context| {
            let mine: Vec<&ActionRt> = context
                .actions
                .iter()
                .filter(|a| &*a.name == action)
                .collect();
            context.actions.iter().filter(move |other| {
                mine.iter().any(|mine| {
                    mine.id != other.id
                        && mine
                            .entries
                            .iter()
                            .filter(|e| e.claims && key.is_none_or(|key| e.key == key))
                            .any(|e| claims(other, e.key))
                })
            })
        });
        names(users)
    }

    /// The keys that drive the actions named (by event name) in any mapping,
    /// those of the actions they are chorded with included.
    pub fn keys_behind(&self, names: &[String]) -> Vec<usize> {
        let mut keys = Vec::new();
        for context in &self.contexts {
            let mut wanted: Vec<usize> = (0..context.actions.len())
                .filter(|&i| names.iter().any(|n| **n == *context.actions[i].name))
                .collect();
            let mut next = 0;
            while let Some(&index) = wanted.get(next) {
                next += 1;
                let action = &context.actions[index];
                let chords = action.entries.iter().flat_map(|e| &e.gates);
                for gate in action.gates.iter().chain(chords).flatten() {
                    if !wanted.contains(gate) {
                        wanted.push(*gate);
                    }
                }
                keys.extend(action.entries.iter().map(|e| e.key));
            }
        }
        keys
    }

    /// The value `action` (by its event name) of a mapping attached to `owner` would
    /// take for `motion` of the pointer (`Mouse.XY`: x right, y up, device counts)
    /// alone, if that is known ahead of the frame that evaluates it: the action is
    /// bound to the pointer by one entry and no other device, and every modifier on
    /// the way is linear and no trigger shapes it, so the value of a sum of motions
    /// is the sum of their values and nothing else changes it. `raw` is the
    /// devices as the last frame left them: another key bound to the action must
    /// read zero. `None` where any of that fails.
    pub fn pointer_value(
        &self,
        raw: &RawInput,
        owner: u64,
        action: &str,
        motion: [f32; 2],
    ) -> Option<Value3> {
        let keys = catalog();
        let pointer = keys.index_of("Mouse.XY")?;
        let context = self
            .contexts
            .iter()
            .filter(|c| c.enabled && c.owner == Some(owner))
            .find(|c| c.actions.iter().any(|a| &*a.name == action))?;
        let action = context.actions.iter().find(|a| &*a.name == action)?;
        if !action.triggers.is_empty() || !action.gates.is_empty() {
            return None;
        }
        let mut shaped = None;
        for entry in &action.entries {
            if !entry.triggers.is_empty() || !entry.gates.is_empty() {
                return None;
            }
            if entry.key == pointer {
                if shaped.is_some() {
                    return None;
                }
                shaped = Some(entry.mods.apply_linear([motion[0], motion[1], 0.0])?);
            } else if matches!(keys.at(entry.key).source, Source::MouseAxis(_))
                || magnitude(raw.value(entry.key)) > 0.0
            {
                return None;
            }
        }
        let shaped = action.mods.apply_linear(shaped?)?;
        let value = action.value_type.fit(shaped, action.threshold);
        let actuated = magnitude(value) >= action.threshold && magnitude(value) > 0.0;
        Some(if actuated { value } else { [0.0; 3] })
    }

    /// Evaluate one frame. `raw` must have had [`RawInput::derive`] called;
    /// the caller ends the frame on it afterwards. `paused` silences actions
    /// that don't work while the game is paused.
    pub fn update(&mut self, raw: &RawInput, dt: f32, paused: bool) -> Vec<ActionEvent> {
        let mut events = std::mem::take(&mut self.pending);
        let mut consumed: HashSet<usize> = HashSet::new();
        for context in &mut self.contexts {
            if !context.enabled {
                continue;
            }
            // The state each action had last frame, for chords on actions
            // that come later in the order.
            let before: Vec<TriggerState> = context.actions.iter().map(|a| a.state).collect();
            let mut now: Vec<Option<TriggerState>> = vec![None; context.actions.len()];
            for &i in &context.order {
                let gate_state = |gate: &Option<usize>, now: &[Option<TriggerState>]| match gate {
                    Some(g) => now[*g].unwrap_or(before[*g]) == TriggerState::Triggered,
                    None => false,
                };
                let open: bool = context.actions[i].gates.iter().all(|g| gate_state(g, &now));
                let entry_open: Vec<bool> = context.actions[i]
                    .entries
                    .iter()
                    .map(|e| e.gates.iter().all(|g| gate_state(g, &now)))
                    .collect();
                let action = &mut context.actions[i];
                let silenced = paused && !action.when_paused;
                let (state, value, used) =
                    evaluate(action, raw, dt, &consumed, silenced, open, &entry_open);
                now[i] = Some(state);
                if action.consume && state != TriggerState::None {
                    consumed.extend(used);
                }
                transition(
                    action,
                    context.handle,
                    &context.mapping,
                    context.owner,
                    state,
                    value,
                    dt,
                    &mut events,
                );
            }
        }
        events
    }
}

fn claims(action: &ActionRt, key: usize) -> bool {
    action.entries.iter().any(|e| e.claims && e.key == key)
}

fn names<'a>(actions: impl Iterator<Item = &'a ActionRt>) -> Vec<String> {
    let names: BTreeSet<&str> = actions.map(|a| &*a.name).collect();
    names.into_iter().map(str::to_owned).collect()
}

/// Add `slots` to those `found` has of the same action.
pub fn merge(found: &mut Vec<ActionSlots>, slots: ActionSlots) {
    match found.iter_mut().find(|f| f.action == slots.action) {
        Some(known) => {
            for slot in slots.slots {
                if !known.slots.iter().any(|s| s.name == slot.name) {
                    known.slots.push(slot);
                }
            }
        }
        None => found.push(slots),
    }
}

/// An action's state and value this frame, and the keys it used that are
/// actuated (for consumption).
fn evaluate(
    action: &mut ActionRt,
    raw: &RawInput,
    dt: f32,
    consumed: &HashSet<usize>,
    silenced: bool,
    open: bool,
    entry_open: &[bool],
) -> (TriggerState, Value3, Vec<usize>) {
    let threshold = action.threshold;
    let actuated = |v: Value3| magnitude(v) >= threshold && magnitude(v) > 0.0;

    let mut combined = [0.0f32; 3];
    let mut used = Vec::new();
    let mut entry_states = Vec::new();
    let mut any_explicit = !action.triggers.is_empty();
    for (slot, entry) in action.entries.iter_mut().enumerate() {
        any_explicit |= !entry.triggers.is_empty();
        let blocked = silenced
            || consumed.contains(&entry.key)
            || !entry_open.get(slot).copied().unwrap_or(true);
        let raw_value = if blocked {
            [0.0; 3]
        } else {
            raw.value(entry.key)
        };
        let value = entry.mods.apply(raw_value, dt);
        if actuated(value) {
            used.push(entry.key);
        }
        for t in &mut entry.triggers {
            entry_states.push(t.update(actuated(value), dt));
        }
        for c in 0..3 {
            if value[c].abs() > combined[c].abs() {
                combined[c] = value[c];
            }
        }
    }
    let shaped = action.mods.apply(combined, dt);
    let value = action.value_type.fit(shaped, threshold);
    let is_actuated = actuated(value);

    let mut state = if any_explicit {
        let mut strongest = TriggerState::None;
        for t in &mut action.triggers {
            strongest = strongest.max(t.update(is_actuated, dt));
        }
        for s in entry_states {
            strongest = strongest.max(s);
        }
        strongest
    } else if is_actuated {
        TriggerState::Triggered
    } else {
        TriggerState::None
    };
    if !open {
        state = TriggerState::None;
    }
    (state, value, used)
}

#[expect(clippy::too_many_arguments)]
fn transition(
    action: &mut ActionRt,
    context: ContextHandle,
    mapping: &AssetId,
    owner: Option<u64>,
    state: TriggerState,
    value: Value3,
    dt: f32,
    out: &mut Vec<ActionEvent>,
) {
    use TriggerState::*;
    let before = action.state;
    action.state = state;
    action.value = value;
    if state != None {
        action.elapsed += if before == None { 0.0 } else { dt };
    } else {
        action.elapsed = 0.0;
    }
    if state == Triggered {
        action.triggered_for += if before == Triggered { dt } else { 0.0 };
    } else if state == None {
        action.triggered_for = 0.0;
    }
    let phases: &[Phase] = match (before, state) {
        (None, None) => &[],
        (None, Ongoing) => &[Phase::Started, Phase::Ongoing],
        (None, Triggered) => &[Phase::Started, Phase::Triggered],
        (Ongoing, Ongoing) | (Triggered, Ongoing) => &[Phase::Ongoing],
        (Ongoing, Triggered) | (Triggered, Triggered) => &[Phase::Triggered],
        (Ongoing, None) => &[Phase::Canceled],
        (Triggered, None) => &[Phase::Completed],
    };
    // A completion that follows a firing frame leaves the triggered time
    // visible for the handler.
    for &phase in phases {
        out.push(ActionEvent {
            context,
            mapping: mapping.clone(),
            action: action.id.clone(),
            name: action.name.clone(),
            owner,
            phase,
            value_type: action.value_type,
            value,
            elapsed: action.elapsed,
            triggered_for: action.triggered_for,
        });
    }
}

/// Finish whatever `context`'s actions were doing.
fn end_all(context: &mut Active, out: &mut Vec<ActionEvent>) {
    for action in &mut context.actions {
        let phase = match action.state {
            TriggerState::None => continue,
            TriggerState::Ongoing => Phase::Canceled,
            TriggerState::Triggered => Phase::Completed,
        };
        out.push(ActionEvent {
            context: context.handle,
            mapping: context.mapping.clone(),
            action: action.id.clone(),
            name: action.name.clone(),
            owner: context.owner,
            phase,
            value_type: action.value_type,
            value: [0.0; 3],
            elapsed: action.elapsed,
            triggered_for: action.triggered_for,
        });
        action.state = TriggerState::None;
        action.elapsed = 0.0;
        action.triggered_for = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::behavior::{Swizzle, Tolerant};
    use crate::model::ActionRef;

    type Lookup = HashMap<AssetId, (Arc<ActionAsset>, String)>;

    struct Rig {
        lookup: Lookup,
        mapping: MappingAsset,
        category: u32,
        system: InputSystem,
        raw: RawInput,
    }

    impl Rig {
        fn new() -> Self {
            let mapping = MappingAsset::new();
            let category = mapping.categories[0].id;
            Self {
                lookup: HashMap::new(),
                mapping,
                category,
                system: InputSystem::new(),
                raw: RawInput::new(),
            }
        }

        fn action(&mut self, name: &str, build: impl FnOnce(&mut ActionAsset)) -> ActionRef {
            let mut asset = ActionAsset::new();
            build(&mut asset);
            let reference = ActionRef::new(asset.id.clone(), format!("{name}.inputaction"));
            self.lookup
                .insert(asset.id.clone(), (Arc::new(asset), name.to_string()));
            reference
        }

        fn bind(&mut self, key: &str, action: &ActionRef) -> u32 {
            self.mapping
                .add_entry(self.category, key, Some(action.clone()))
                .unwrap()
        }

        fn start(&mut self) -> ContextHandle {
            let (handle, problems) = self.system.add(&self.mapping, &self.lookup, 0, None);
            assert!(problems.is_empty(), "{problems:?}");
            handle
        }

        /// One 0.1 second frame; returns the events as `name.phase`.
        fn frame(&mut self) -> Vec<String> {
            self.raw.derive();
            let events = self.system.update(&self.raw, 0.1, false);
            self.raw.end_frame();
            events
                .iter()
                .map(|e| format!("{}.{}", e.name, e.phase.word()))
                .collect()
        }

        fn frame_events(&mut self) -> Vec<ActionEvent> {
            self.raw.derive();
            let events = self.system.update(&self.raw, 0.1, false);
            self.raw.end_frame();
            events
        }

        fn press(&mut self, code: i64) {
            self.raw.key_code(code, true);
        }

        fn release(&mut self, code: i64) {
            self.raw.key_code(code, false);
        }
    }

    const SPACE: i64 = 62;
    const W: i64 = 41;
    const SHIFT: i64 = 60;

    #[test]
    fn an_action_with_no_triggers_fires_while_held_and_completes_on_release() {
        let mut rig = Rig::new();
        let jump = rig.action("Jump", |_| {});
        rig.bind("Keyboard.Space", &jump);
        rig.start();
        assert_eq!(rig.frame(), Vec::<String>::new());
        rig.press(SPACE);
        assert_eq!(rig.frame(), ["Jump.started", "Jump.triggered"]);
        assert_eq!(rig.frame(), ["Jump.triggered"]);
        rig.release(SPACE);
        assert_eq!(rig.frame(), ["Jump.completed"]);
        assert_eq!(rig.frame(), Vec::<String>::new());
    }

    #[test]
    fn a_tap_between_two_frames_is_not_lost() {
        let mut rig = Rig::new();
        let jump = rig.action("Jump", |a| {
            a.triggers = vec![Tolerant::Known(Trigger::Pressed)]
        });
        rig.bind("Keyboard.Space", &jump);
        rig.start();
        rig.press(SPACE);
        rig.release(SPACE);
        assert_eq!(rig.frame(), ["Jump.started", "Jump.triggered"]);
        assert_eq!(rig.frame(), ["Jump.completed"]);
    }

    #[test]
    fn several_keys_drive_one_action_without_adding_up() {
        let mut rig = Rig::new();
        let fire = rig.action("Fire", |_| {});
        rig.bind("Keyboard.Space", &fire);
        rig.bind("Mouse.Left", &fire);
        rig.start();
        rig.press(SPACE);
        rig.raw.mouse_button(0, true);
        let events = rig.frame_events();
        let triggered: Vec<_> = events
            .iter()
            .filter(|e| e.phase == Phase::Triggered)
            .collect();
        assert_eq!(triggered.len(), 1);
        assert_eq!(triggered[0].value[0], 1.0);
    }

    /// The value the frame shows ahead of a tick is the value the tick evaluates:
    /// for any split of the motion, the values of the parts add up to the value of
    /// the whole, and the whole is what the system reports for it.
    #[test]
    fn the_pointer_value_ahead_of_the_frame_is_the_value_the_frame_evaluates() {
        let mut rig = Rig::new();
        let look = rig.action("Look", |a| a.value_type = ValueType::Axis2D);
        let entry = rig.bind("Mouse.XY", &look);
        rig.mapping.entry_mut(entry).unwrap().modifiers = vec![Tolerant::Known(Modifier::Scale {
            x: 0.12,
            y: -0.5,
            z: 1.0,
        })];
        let (_handle, problems) = rig.system.add(&rig.mapping, &rig.lookup, 0, Some(7));
        assert!(problems.is_empty(), "{problems:?}");

        let ahead =
            |rig: &Rig, motion: [f32; 2]| rig.system.pointer_value(&rig.raw, 7, "Look", motion);
        let whole = ahead(&rig, [9.0, -4.0]).expect("a linear mapping");
        let a = ahead(&rig, [2.0, -3.0]).unwrap();
        let b = ahead(&rig, [7.0, -1.0]).unwrap();
        for i in 0..2 {
            assert!(
                (a[i] + b[i] - whole[i]).abs() < 1e-5,
                "{a:?} + {b:?} vs {whole:?}"
            );
        }
        // Another owner's player input is not this pawn's.
        assert!(rig
            .system
            .pointer_value(&rig.raw, 8, "Look", [1.0, 1.0])
            .is_none());

        // What the evaluation of the same motion reports (the mouse's y is up).
        rig.raw.mouse_moved(9.0, 4.0);
        let events = rig.frame_events();
        let seen = events
            .iter()
            .find(|e| e.phase == Phase::Triggered)
            .expect("looked");
        assert_eq!(seen.value, whole);
    }

    /// A mapping whose value cannot be told ahead of the frame is not late-looked:
    /// smoothing keeps state, a dead zone bends the sum, and a second device (the
    /// stick) can move the same action.
    #[test]
    fn the_pointer_value_is_not_told_ahead_when_the_tick_could_differ() {
        let build = |entry_mod: Option<Modifier>, action_mod: Option<Modifier>, stick: bool| {
            let mut rig = Rig::new();
            let look = rig.action("Look", |a| {
                a.value_type = ValueType::Axis2D;
                a.modifiers = action_mod.into_iter().map(Tolerant::Known).collect();
            });
            let entry = rig.bind("Mouse.XY", &look);
            rig.mapping.entry_mut(entry).unwrap().modifiers =
                entry_mod.into_iter().map(Tolerant::Known).collect();
            if stick {
                rig.bind("Gamepad.RightStick", &look);
            }
            rig.system.add(&rig.mapping, &rig.lookup, 0, Some(7));
            rig
        };
        let told = |rig: &Rig| rig.system.pointer_value(&rig.raw, 7, "Look", [3.0, 3.0]);
        assert!(told(&build(None, None, false)).is_some());
        assert!(told(&build(Some(Modifier::Smooth { speed: 10.0 }), None, false)).is_none());
        let dead = Modifier::DeadZone {
            lower: 0.2,
            upper: 1.0,
            radial: true,
        };
        assert!(told(&build(None, Some(dead), false)).is_none());
        // An idle stick leaves the pointer alone; a pushed one does not.
        let mut rig = build(None, None, true);
        assert!(told(&rig).is_some());
        rig.raw.pad(crate::keys::Pad::RightStickX, 0.8);
        rig.raw.derive();
        assert!(told(&rig).is_none());
    }

    #[test]
    fn wasd_makes_a_two_dimensional_move() {
        let mut rig = Rig::new();
        let mv = rig.action("Move", |a| a.value_type = ValueType::Axis2D);
        rig.mapping.add_direction_keys(
            rig.category,
            &mv,
            "Keyboard.KeyW",
            "Keyboard.KeyS",
            "Keyboard.KeyA",
            "Keyboard.KeyD",
        );
        rig.start();
        rig.press(W);
        let e = rig.frame_events();
        assert_eq!(
            e.iter()
                .find(|e| e.phase == Phase::Triggered)
                .unwrap()
                .value[..2],
            [0.0, 1.0]
        );
        rig.press(22); // D
        let e = rig.frame_events();
        assert_eq!(
            e.iter()
                .find(|e| e.phase == Phase::Triggered)
                .unwrap()
                .value[..2],
            [1.0, 1.0]
        );
        rig.release(W);
        rig.release(22);
        rig.press(37); // S
        let e = rig.frame_events();
        assert_eq!(
            e.iter()
                .find(|e| e.phase == Phase::Triggered)
                .unwrap()
                .value[..2],
            [0.0, -1.0]
        );
    }

    #[test]
    fn a_stick_with_a_dead_zone_ignores_drift() {
        let mut rig = Rig::new();
        let look = rig.action("Look", |a| {
            a.value_type = ValueType::Axis2D;
            a.modifiers = vec![Tolerant::Known(Modifier::DeadZone {
                lower: 0.25,
                upper: 1.0,
                radial: true,
            })];
            a.actuation_threshold = 0.05;
        });
        rig.bind("Gamepad.RightStick", &look);
        rig.start();
        rig.raw.pad(crate::keys::Pad::RightStickX, 0.1);
        assert_eq!(rig.frame(), Vec::<String>::new(), "drift does nothing");
        rig.raw.pad(crate::keys::Pad::RightStickX, 1.0);
        let e = rig.frame_events();
        assert_eq!(
            e.iter()
                .find(|e| e.phase == Phase::Triggered)
                .unwrap()
                .value[0],
            1.0
        );
    }

    #[test]
    fn hold_reports_ongoing_then_triggered_and_cancels_when_released_early() {
        let mut rig = Rig::new();
        let charge = rig.action("Charge", |a| {
            a.triggers = vec![Tolerant::Known(Trigger::Hold {
                seconds: 0.25,
                once: false,
            })]
        });
        rig.bind("Keyboard.Space", &charge);
        rig.start();
        rig.press(SPACE);
        assert_eq!(rig.frame(), ["Charge.started", "Charge.ongoing"]);
        assert_eq!(rig.frame(), ["Charge.ongoing"]);
        assert_eq!(rig.frame(), ["Charge.triggered"]);
        rig.release(SPACE);
        assert_eq!(rig.frame(), ["Charge.completed"]);

        rig.press(SPACE);
        rig.frame();
        rig.release(SPACE);
        assert_eq!(rig.frame(), ["Charge.canceled"]);
    }

    #[test]
    fn an_entrys_own_trigger_applies_to_that_key_only() {
        let mut rig = Rig::new();
        let dodge = rig.action("Dodge", |_| {});
        let tap = rig.bind("Keyboard.Space", &dodge);
        rig.mapping.entry_mut(tap).unwrap().triggers =
            vec![Tolerant::Known(Trigger::DoubleTap { window: 0.5 })];
        rig.start();
        rig.press(SPACE);
        assert_eq!(rig.frame(), ["Dodge.started", "Dodge.ongoing"]);
        rig.release(SPACE);
        rig.frame();
        rig.press(SPACE);
        assert!(rig.frame().contains(&"Dodge.triggered".to_string()));
    }

    #[test]
    fn a_chord_needs_the_other_action_to_be_firing() {
        let mut rig = Rig::new();
        let modifier = rig.action("Modifier", |_| {});
        let save = rig.action("Save", {
            let modifier = modifier.clone();
            move |a| {
                a.triggers = vec![
                    Tolerant::Known(Trigger::Chorded { action: modifier }),
                    Tolerant::Known(Trigger::Pressed),
                ];
            }
        });
        rig.bind("Keyboard.ShiftLeft", &modifier);
        rig.bind("Keyboard.KeyS", &save);
        rig.start();
        rig.press(37);
        assert_eq!(rig.frame(), Vec::<String>::new(), "S alone does nothing");
        rig.release(37);
        rig.frame();
        rig.press(SHIFT);
        rig.press(37);
        let names = rig.frame();
        assert!(names.contains(&"Save.triggered".to_string()), "{names:?}");
    }

    #[test]
    fn a_chord_on_an_action_the_mapping_does_not_bind_never_fires() {
        let mut rig = Rig::new();
        let ghost = rig.action("Ghost", |_| {});
        let save = rig.action("Save", {
            let ghost = ghost.clone();
            move |a| a.triggers = vec![Tolerant::Known(Trigger::Chorded { action: ghost })]
        });
        rig.bind("Keyboard.KeyS", &save);
        let (_, problems) = rig.system.add(&rig.mapping, &rig.lookup, 0, None);
        assert_eq!(problems.len(), 1);
        rig.press(37);
        assert_eq!(rig.frame(), Vec::<String>::new());
    }

    #[test]
    fn a_higher_priority_mapping_consumes_the_key() {
        let mut rig = Rig::new();
        let walk = rig.action("Walk", |_| {});
        let menu = rig.action("MenuSelect", |_| {});
        rig.bind("Keyboard.Space", &walk);
        let mut menu_map = MappingAsset::new();
        let cat = menu_map.categories[0].id;
        menu_map.add_entry(cat, "Keyboard.Space", Some(menu));
        rig.system.add(&rig.mapping, &rig.lookup, 0, None);
        let (menu_handle, _) = rig.system.add(&menu_map, &rig.lookup, 10, None);
        rig.press(SPACE);
        assert_eq!(
            rig.frame(),
            ["MenuSelect.started", "MenuSelect.triggered"],
            "the menu sees it first and the game doesn't"
        );
        rig.system.remove(menu_handle);
        let names = rig.frame();
        assert!(
            names.contains(&"MenuSelect.completed".to_string()),
            "removing a mapping ends its actions: {names:?}"
        );
        assert!(
            names.contains(&"Walk.triggered".to_string()),
            "and the game gets the key back: {names:?}"
        );
    }

    #[test]
    fn an_action_that_does_not_consume_lets_lower_mappings_see_the_key() {
        let mut rig = Rig::new();
        let walk = rig.action("Walk", |_| {});
        let peek = rig.action("Peek", |a| a.consume_input = false);
        rig.bind("Keyboard.Space", &walk);
        let mut top = MappingAsset::new();
        let cat = top.categories[0].id;
        top.add_entry(cat, "Keyboard.Space", Some(peek));
        rig.system.add(&rig.mapping, &rig.lookup, 0, None);
        rig.system.add(&top, &rig.lookup, 5, None);
        rig.press(SPACE);
        let names = rig.frame();
        assert!(
            names.contains(&"Peek.triggered".to_string())
                && names.contains(&"Walk.triggered".to_string()),
            "{names:?}"
        );
    }

    #[test]
    fn disabling_a_mapping_cancels_and_completes_what_it_was_doing() {
        let mut rig = Rig::new();
        let jump = rig.action("Jump", |_| {});
        rig.bind("Keyboard.Space", &jump);
        let handle = rig.start();
        rig.press(SPACE);
        rig.frame();
        rig.system.set_enabled(handle, false);
        assert_eq!(rig.frame(), ["Jump.completed"]);
        assert_eq!(rig.frame(), Vec::<String>::new());
        rig.system.set_enabled(handle, true);
        assert_eq!(rig.frame(), ["Jump.started", "Jump.triggered"]);
    }

    #[test]
    fn a_paused_game_silences_actions_unless_they_opt_in() {
        let mut rig = Rig::new();
        let jump = rig.action("Jump", |_| {});
        let pause = rig.action("Pause", |a| a.trigger_when_paused = true);
        rig.bind("Keyboard.Space", &jump);
        rig.bind("Keyboard.Escape", &pause);
        rig.start();
        rig.press(SPACE);
        rig.press(114);
        rig.raw.derive();
        let events = rig.system.update(&rig.raw, 0.1, true);
        let names: Vec<_> = events.iter().map(|e| e.name.to_string()).collect();
        assert!(names.iter().all(|n| n == "Pause"), "{names:?}");
        assert!(!names.is_empty());
    }

    #[test]
    fn timings_count_from_the_start_of_the_activation() {
        let mut rig = Rig::new();
        let run = rig.action("Run", |_| {});
        rig.bind("Keyboard.Space", &run);
        rig.start();
        rig.press(SPACE);
        rig.frame();
        rig.frame();
        let e = rig.frame_events();
        let last = e.last().unwrap();
        assert!((last.elapsed - 0.2).abs() < 1e-4, "{}", last.elapsed);
        assert!((last.triggered_for - 0.2).abs() < 1e-4);
    }

    #[test]
    fn missing_actions_and_unknown_keys_are_reported_when_adding() {
        let mut rig = Rig::new();
        rig.mapping.add_entry(
            rig.category,
            "Keyboard.Space",
            Some(ActionRef::new(AssetId::new(), "")),
        );
        rig.mapping.add_entry(rig.category, "Keyboard.Nope", None);
        let jump = rig.action("Jump", |_| {});
        rig.bind("Keyboard.Nope", &jump);
        let (_, problems) = rig.system.add(&rig.mapping, &rig.lookup, 0, None);
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    #[test]
    fn owned_mappings_can_be_removed_together() {
        let mut rig = Rig::new();
        let jump = rig.action("Jump", |_| {});
        rig.bind("Keyboard.Space", &jump);
        rig.system.add(&rig.mapping, &rig.lookup, 0, Some(7));
        rig.system.add(&rig.mapping, &rig.lookup, 0, Some(8));
        rig.system.remove_owned_by(7);
        assert_eq!(rig.system.len(), 1);
        rig.system.remove_all();
        assert!(rig.system.is_empty());
    }

    #[test]
    fn events_carry_their_owner_and_value_type() {
        let mut rig = Rig::new();
        let jump = rig.action("Jump", |a| a.value_type = ValueType::Axis1D);
        rig.bind("Keyboard.Space", &jump);
        rig.system.add(&rig.mapping, &rig.lookup, 0, Some(42));
        rig.press(SPACE);
        let e = rig.frame_events();
        assert!(e
            .iter()
            .all(|e| e.owner == Some(42) && e.value_type == ValueType::Axis1D));
    }

    #[test]
    fn a_swizzled_entry_for_a_one_dimensional_action_uses_the_right_component() {
        let mut rig = Rig::new();
        let zoom = rig.action("Zoom", |a| a.value_type = ValueType::Axis1D);
        let e = rig.bind("Keyboard.KeyE", &zoom);
        rig.mapping.entry_mut(e).unwrap().modifiers = vec![
            Tolerant::Known(Modifier::Scale {
                x: 3.0,
                y: 1.0,
                z: 1.0,
            }),
            Tolerant::Known(Modifier::Swizzle {
                order: Swizzle::Yxz,
            }),
        ];
        rig.start();
        rig.press(23);
        assert!(
            rig.frame().is_empty(),
            "X was swizzled away, so there is nothing for a 1D action to read"
        );
    }

    /// The key id of a catalog name, as a raw key code.
    fn code_of(key: &str) -> i64 {
        match crate::keys::catalog().get(key).expect("a known key").source {
            crate::keys::Source::Keyboard(code) => code,
            other => panic!("{key} is not a keyboard key: {other:?}"),
        }
    }

    /// `key` in `slot` of `action`.
    fn choose(rig: &mut Rig, action: &AssetId, slot: &str, key: &str) {
        let mut bindings = crate::runtime::bindings::Keeper::default();
        let index = crate::keys::catalog().index_of(key).unwrap();
        bindings.set(action, slot, index, false);
        rig.system.set_bindings(bindings.bindings());
    }

    #[test]
    fn a_chosen_key_takes_one_slot_and_leaves_the_others() {
        let mut rig = Rig::new();
        let jump = rig.action("Jump", |_| {});
        rig.bind("Keyboard.Space", &jump);
        rig.bind("Gamepad.FaceBottom", &jump);
        rig.start();
        choose(&mut rig, &jump.id, "Keyboard", "Keyboard.KeyJ");
        assert_eq!(
            rig.system.keys(None, "Jump"),
            ["Keyboard.KeyJ", "Gamepad.FaceBottom"]
        );
        rig.press(SPACE);
        assert!(rig.frame().is_empty(), "the old key does nothing");
        rig.release(SPACE);
        rig.press(code_of("Keyboard.KeyJ"));
        assert_eq!(rig.frame(), ["Jump.started", "Jump.triggered"]);

        // A mapping put to use later has it too, and a reset undoes it in both.
        rig.system.add(&rig.mapping, &rig.lookup, 0, Some(7));
        assert_eq!(rig.system.keys(Some(7), "Jump")[0], "Keyboard.KeyJ");
        rig.system.set_bindings(&Bindings::default());
        for owner in [None, Some(7)] {
            assert_eq!(rig.system.keys(owner, "Jump")[0], "Keyboard.Space");
        }
    }

    #[test]
    fn a_chosen_key_moves_the_way_its_slot_does() {
        let mut rig = Rig::new();
        let walk = rig.action("Walk", |a| a.value_type = ValueType::Axis1D);
        rig.bind("Keyboard.KeyD", &walk);
        let back = rig.bind("Keyboard.KeyA", &walk);
        rig.mapping.entry_mut(back).unwrap().modifiers = vec![Tolerant::Known(Modifier::Negate {
            x: true,
            y: false,
            z: false,
        })];
        rig.start();
        assert_eq!(
            rig.system.slots("Walk")[0]
                .slots
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["Keyboard.Positive", "Keyboard.Negative"]
        );
        choose(&mut rig, &walk.id, "Keyboard.Negative", "Keyboard.KeyJ");
        rig.press(code_of("Keyboard.KeyJ"));
        rig.frame();
        let (_, value) = rig.system.value_of(&walk.id).unwrap();
        assert_eq!(value[0], -1.0);
    }

    #[test]
    fn a_rebound_action_ends_what_the_old_key_did() {
        let mut rig = Rig::new();
        let jump = rig.action("Jump", |_| {});
        rig.bind("Keyboard.Space", &jump);
        rig.start();
        rig.press(SPACE);
        assert_eq!(rig.frame(), ["Jump.started", "Jump.triggered"]);
        choose(&mut rig, &jump.id, "Keyboard", "Keyboard.KeyJ");
        // The new key is not held: the firing ends, it does not restart.
        assert_eq!(rig.frame(), ["Jump.completed"]);
        rig.press(code_of("Keyboard.KeyJ"));
        assert_eq!(rig.frame(), ["Jump.started", "Jump.triggered"]);
    }
}
