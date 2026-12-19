// SPDX-License-Identifier: GPL-3.0-or-later

//! Deterministic pure-Rust block definition and block instance table (`#998`).
//!
//! Models block definitions, block instances (each with a stable [`ObjectId`],
//! [`BlockDefinitionId`], 4x4 [`Transform4x4`], [`ObjectMode`], and optional
//! enclosing [`BlockDefinitionId`]), and the atomic [`BlockTable::replace_block`]
//! operation with transitive cycle detection and single-step Undo/Redo records.
//!
//! Uses only ordered collections (`BTreeMap`, `BTreeSet`, `VecDeque`) for
//! deterministic iteration and never touches geometry or analytic masters.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

/// Non-nil 16-byte stable object identifier.
pub type ObjectId = [u8; 16];

/// Non-nil 16-byte stable block definition identifier.
pub type BlockDefinitionId = [u8; 16];

/// 4x4 homogeneous transform matrix preserved bit-for-bit on block replacement.
pub type Transform4x4 = [f64; 16];

/// Canonical 4x4 identity transform.
pub const IDENTITY_TRANSFORM: Transform4x4 = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

const NIL_ID: [u8; 16] = [0u8; 16];

/// Visibility and lock state of a document object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectMode {
    Normal,
    Hidden,
    Locked,
}

/// A named block definition and its member object identifiers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockDefinition {
    pub id: BlockDefinitionId,
    pub name: String,
    pub member_ids: Vec<ObjectId>,
}

/// A placed instance referencing a [`BlockDefinition`].
#[derive(Clone, Debug, PartialEq)]
pub struct BlockInstance {
    pub id: ObjectId,
    pub definition_id: BlockDefinitionId,
    pub transform: Transform4x4,
    pub mode: ObjectMode,
    /// Enclosing definition if this instance is nested inside another block definition.
    pub owner_definition_id: Option<BlockDefinitionId>,
}

/// How the replacement block definition is specified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplacementTarget<'a> {
    DefinitionId(BlockDefinitionId),
    DefinitionName(&'a str),
    PickedInstance(ObjectId),
}

/// One instance change recorded during [`BlockTable::replace_block`].
#[derive(Clone, Debug, PartialEq)]
pub struct ReplacedInstance {
    pub instance_id: ObjectId,
    pub previous_definition_id: BlockDefinitionId,
    pub new_definition_id: BlockDefinitionId,
    pub transform: Transform4x4,
    pub mode: ObjectMode,
}

/// Single-step Undo/Redo record for a committed block replacement.
#[derive(Clone, Debug, PartialEq)]
pub struct ReplaceUndoRecord {
    pub changes: Vec<ReplacedInstance>,
}

/// Outcome of [`BlockTable::replace_block`].
#[derive(Clone, Debug, PartialEq)]
pub enum ReplaceOutcome {
    /// Every target instance already referred to the replacement definition; no Undo record created.
    NoChange,
    /// One or more instances switched definition; one Undo record represents the batch.
    Replaced {
        changed: Vec<ReplacedInstance>,
        undo: ReplaceUndoRecord,
    },
}

/// Errors returned by [`BlockTable`] construction and [`BlockTable::replace_block`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockError {
    InvalidId,
    InvalidName,
    DuplicateDefinitionId(BlockDefinitionId),
    DuplicateDefinitionName(String),
    DuplicateObjectId(ObjectId),
    ConflictingMemberOwner(ObjectId),
    NonFiniteTransform,
    EmptySelection,
    UnknownObject(ObjectId),
    NotABlockInstance(ObjectId),
    UnknownDefinition(BlockDefinitionId),
    UnknownDefinitionName(String),
    NestingCycle {
        owner_definition_id: Option<BlockDefinitionId>,
        target_definition_id: BlockDefinitionId,
    },
    StaleUndoState,
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId => write!(f, "identifier must be non-nil"),
            Self::InvalidName => write!(f, "block definition name must be non-empty"),
            Self::DuplicateDefinitionId(id) => {
                write!(f, "duplicate block definition id {id:02x?}")
            }
            Self::DuplicateDefinitionName(name) => {
                write!(f, "duplicate block definition name '{name}'")
            }
            Self::DuplicateObjectId(id) => write!(f, "duplicate object id {id:02x?}"),
            Self::ConflictingMemberOwner(id) => {
                write!(
                    f,
                    "member object {id:02x?} has a conflicting enclosing definition"
                )
            }
            Self::NonFiniteTransform => write!(f, "instance transform contains non-finite values"),
            Self::EmptySelection => write!(f, "at least one block instance must be selected"),
            Self::UnknownObject(id) => write!(f, "object {id:02x?} was not found"),
            Self::NotABlockInstance(id) => write!(f, "object {id:02x?} is not a block instance"),
            Self::UnknownDefinition(id) => write!(f, "block definition {id:02x?} was not found"),
            Self::UnknownDefinitionName(name) => {
                write!(f, "block definition named '{name}' was not found")
            }
            Self::NestingCycle { .. } => {
                write!(f, "replacement would create a block nesting cycle")
            }
            Self::StaleUndoState => {
                write!(
                    f,
                    "block instance state no longer matches the Undo/Redo record"
                )
            }
        }
    }
}

impl std::error::Error for BlockError {}

/// Deterministic in-memory block definition and instance table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockTable {
    definitions: BTreeMap<BlockDefinitionId, BlockDefinition>,
    names_to_ids: BTreeMap<String, BlockDefinitionId>,
    instances: BTreeMap<ObjectId, BlockInstance>,
    non_instances: BTreeSet<ObjectId>,
    member_owners: BTreeMap<ObjectId, BlockDefinitionId>,
    insertion_order: Vec<ObjectId>,
}

impl BlockTable {
    /// Creates an empty [`BlockTable`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a non-instance document object (for example, geometry or an analytic master)
    /// so selection validation can distinguish non-instances from missing objects.
    pub fn add_non_instance(&mut self, id: ObjectId) -> Result<(), BlockError> {
        if id == NIL_ID {
            return Err(BlockError::InvalidId);
        }
        if self.instances.contains_key(&id) || self.non_instances.contains(&id) {
            return Err(BlockError::DuplicateObjectId(id));
        }
        self.non_instances.insert(id);
        Ok(())
    }

    /// Registers a named block definition with optional member object IDs.
    pub fn add_definition(
        &mut self,
        id: BlockDefinitionId,
        name: impl Into<String>,
        member_ids: Vec<ObjectId>,
    ) -> Result<(), BlockError> {
        if id == NIL_ID {
            return Err(BlockError::InvalidId);
        }
        let raw_name = name.into();
        let trimmed = raw_name.trim();
        if trimmed.is_empty() {
            return Err(BlockError::InvalidName);
        }
        if self.definitions.contains_key(&id) {
            return Err(BlockError::DuplicateDefinitionId(id));
        }
        let normalized_name = trimmed.to_lowercase();
        if self.names_to_ids.contains_key(&normalized_name) {
            return Err(BlockError::DuplicateDefinitionName(trimmed.to_owned()));
        }
        let mut deduped_members = Vec::with_capacity(member_ids.len());
        let mut seen_members = BTreeSet::new();
        for member_id in member_ids {
            if member_id == NIL_ID {
                return Err(BlockError::InvalidId);
            }
            if let Some(&existing_owner) = self.member_owners.get(&member_id) {
                if existing_owner != id {
                    return Err(BlockError::ConflictingMemberOwner(member_id));
                }
            }
            if let Some(inst) = self.instances.get(&member_id) {
                if inst.owner_definition_id != Some(id) {
                    return Err(BlockError::ConflictingMemberOwner(member_id));
                }
            }
            if seen_members.insert(member_id) {
                deduped_members.push(member_id);
            }
        }
        let clean_name = trimmed.to_owned();
        for &member_id in &deduped_members {
            self.member_owners.insert(member_id, id);
        }
        self.names_to_ids.insert(normalized_name, id);
        self.definitions.insert(
            id,
            BlockDefinition {
                id,
                name: clean_name,
                member_ids: deduped_members,
            },
        );
        Ok(())
    }

    /// Adds a placed block instance referencing `definition_id`.
    ///
    /// If `owner_definition_id` is `Some(parent)`, verifies that `parent` exists,
    /// refuses cycles in the nesting graph, and appends `id` to `parent.member_ids`.
    pub fn add_instance(
        &mut self,
        id: ObjectId,
        definition_id: BlockDefinitionId,
        transform: Transform4x4,
        mode: ObjectMode,
        owner_definition_id: Option<BlockDefinitionId>,
    ) -> Result<(), BlockError> {
        if id == NIL_ID || definition_id == NIL_ID {
            return Err(BlockError::InvalidId);
        }
        if !transform.iter().all(|value| value.is_finite()) {
            return Err(BlockError::NonFiniteTransform);
        }
        if self.instances.contains_key(&id) || self.non_instances.contains(&id) {
            return Err(BlockError::DuplicateObjectId(id));
        }
        if !self.definitions.contains_key(&definition_id) {
            return Err(BlockError::UnknownDefinition(definition_id));
        }
        if let Some(&claimed_owner) = self.member_owners.get(&id) {
            if owner_definition_id != Some(claimed_owner) {
                return Err(BlockError::ConflictingMemberOwner(id));
            }
        }
        if let Some(owner_id) = owner_definition_id {
            if owner_id == NIL_ID {
                return Err(BlockError::InvalidId);
            }
            if !self.definitions.contains_key(&owner_id) {
                return Err(BlockError::UnknownDefinition(owner_id));
            }
            if self.would_edge_create_cycle(owner_id, definition_id) {
                return Err(BlockError::NestingCycle {
                    owner_definition_id: Some(owner_id),
                    target_definition_id: definition_id,
                });
            }
        }
        if let Some(owner_id) = owner_definition_id {
            self.member_owners.insert(id, owner_id);
            if let Some(owner_def) = self.definitions.get_mut(&owner_id) {
                if !owner_def.member_ids.contains(&id) {
                    owner_def.member_ids.push(id);
                }
            }
        }
        self.instances.insert(
            id,
            BlockInstance {
                id,
                definition_id,
                transform,
                mode,
                owner_definition_id,
            },
        );
        self.insertion_order.push(id);
        Ok(())
    }

    /// Looks up a definition by its stable ID.
    pub fn definition(&self, id: &BlockDefinitionId) -> Option<&BlockDefinition> {
        self.definitions.get(id)
    }

    /// Looks up a definition by exact name first, then trimmed case-insensitive name.
    pub fn definition_by_name(&self, name: &str) -> Option<&BlockDefinition> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(exact) = self
            .definitions
            .values()
            .find(|definition| definition.name == trimmed)
        {
            return Some(exact);
        }
        let lowered = trimmed.to_lowercase();
        let id = self.names_to_ids.get(&lowered)?;
        self.definitions.get(id)
    }

    /// Returns all block definition names in deterministic sorted order.
    pub fn definition_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .definitions
            .values()
            .map(|definition| definition.name.clone())
            .collect();
        names.sort();
        names
    }

    /// Looks up a placed instance by its object ID.
    pub fn instance(&self, id: &ObjectId) -> Option<&BlockInstance> {
        self.instances.get(id)
    }

    /// Returns all instances in deterministic insertion order.
    pub fn instances_in_order(&self) -> Vec<&BlockInstance> {
        self.insertion_order
            .iter()
            .filter_map(|id| self.instances.get(id))
            .collect()
    }

    /// Returns `true` when `id` is registered as a non-instance object.
    pub fn is_non_instance(&self, id: &ObjectId) -> bool {
        self.non_instances.contains(id)
    }

    /// Returns `true` if any instance not in `selected_ids` shares a definition
    /// with any selected instance (including hidden and locked instances).
    pub fn has_other_instances_of_selected_definitions(
        &self,
        selected_ids: &[ObjectId],
    ) -> Result<bool, BlockError> {
        let selected_set = self.validate_selected_instances(selected_ids)?;
        let mut selected_defs = BTreeSet::new();
        for id in &selected_set {
            if let Some(inst) = self.instances.get(id) {
                selected_defs.insert(inst.definition_id);
            }
        }
        Ok(self.instances.values().any(|inst| {
            !selected_set.contains(&inst.id) && selected_defs.contains(&inst.definition_id)
        }))
    }

    /// Resolves a [`ReplacementTarget`] into a validated [`BlockDefinitionId`].
    pub fn resolve_replacement_target(
        &self,
        target: ReplacementTarget<'_>,
    ) -> Result<BlockDefinitionId, BlockError> {
        match target {
            ReplacementTarget::DefinitionId(def_id) => {
                if def_id == NIL_ID {
                    return Err(BlockError::InvalidId);
                }
                if self.definitions.contains_key(&def_id) {
                    Ok(def_id)
                } else {
                    Err(BlockError::UnknownDefinition(def_id))
                }
            }
            ReplacementTarget::DefinitionName(name) => {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    return Err(BlockError::UnknownDefinitionName(name.to_owned()));
                }
                self.definition_by_name(trimmed)
                    .map(|def| def.id)
                    .ok_or_else(|| BlockError::UnknownDefinitionName(trimmed.to_owned()))
            }
            ReplacementTarget::PickedInstance(instance_id) => {
                if instance_id == NIL_ID {
                    return Err(BlockError::InvalidId);
                }
                if let Some(inst) = self.instances.get(&instance_id) {
                    Ok(inst.definition_id)
                } else if self.non_instances.contains(&instance_id) {
                    Err(BlockError::NotABlockInstance(instance_id))
                } else {
                    Err(BlockError::UnknownObject(instance_id))
                }
            }
        }
    }

    /// Checks whether replacing `target_instance_ids` with `replacement_def_id`
    /// would create a direct or transitive cycle in the block definition nesting graph.
    pub fn would_create_cycle(
        &self,
        target_instance_ids: &BTreeSet<ObjectId>,
        replacement_def_id: BlockDefinitionId,
    ) -> bool {
        let mut overrides = BTreeMap::new();
        for &id in target_instance_ids {
            overrides.insert(id, replacement_def_id);
        }
        self.find_cycle_owner_for_overrides(&overrides).is_some()
    }

    fn find_cycle_owner_for_overrides(
        &self,
        overrides: &BTreeMap<ObjectId, BlockDefinitionId>,
    ) -> Option<BlockDefinitionId> {
        let mut adjacency: BTreeMap<BlockDefinitionId, BTreeSet<BlockDefinitionId>> =
            BTreeMap::new();
        let mut affected_owners: BTreeSet<BlockDefinitionId> = BTreeSet::new();

        for inst in self.instances.values() {
            let Some(owner_def) = inst.owner_definition_id else {
                continue;
            };
            let child_def = match overrides.get(&inst.id) {
                Some(&new_def) => {
                    if inst.definition_id != new_def {
                        affected_owners.insert(owner_def);
                    }
                    new_def
                }
                None => inst.definition_id,
            };
            adjacency.entry(owner_def).or_default().insert(child_def);
        }

        for owner in affected_owners {
            let mut visited: BTreeSet<BlockDefinitionId> = BTreeSet::new();
            let mut queue: VecDeque<BlockDefinitionId> = VecDeque::new();
            if let Some(children) = adjacency.get(&owner) {
                for &child in children {
                    if child == owner {
                        return Some(owner);
                    }
                    if visited.insert(child) {
                        queue.push_back(child);
                    }
                }
            }
            while let Some(current) = queue.pop_front() {
                if let Some(children) = adjacency.get(&current) {
                    for &next in children {
                        if next == owner {
                            return Some(owner);
                        }
                        if visited.insert(next) {
                            queue.push_back(next);
                        }
                    }
                }
            }
        }

        None
    }

    /// Atomically replaces the block definition referenced by the selected instances
    /// (and, if `include_all` is `true`, all other instances of the same definition(s),
    /// including hidden and locked instances) with `target`.
    ///
    /// Preserves every instance's [`ObjectId`] and [`Transform4x4`] bit-for-bit,
    /// refuses cycles or invalid selections without mutating the table, and emits
    /// [`ReplaceOutcome::NoChange`] when every target instance already refers to
    /// the replacement definition.
    pub fn replace_block(
        &mut self,
        selected_ids: &[ObjectId],
        include_all: bool,
        target: ReplacementTarget<'_>,
    ) -> Result<ReplaceOutcome, BlockError> {
        let selected_set = self.validate_selected_instances(selected_ids)?;
        let replacement_def_id = self.resolve_replacement_target(target)?;

        let target_ids = if include_all {
            let mut selected_defs = BTreeSet::new();
            for id in &selected_set {
                if let Some(inst) = self.instances.get(id) {
                    selected_defs.insert(inst.definition_id);
                }
            }
            let mut expanded = BTreeSet::new();
            for inst in self.instances.values() {
                if selected_defs.contains(&inst.definition_id) {
                    expanded.insert(inst.id);
                }
            }
            expanded
        } else {
            selected_set
        };

        let ordered_targets: Vec<ObjectId> = self
            .insertion_order
            .iter()
            .copied()
            .filter(|id| target_ids.contains(id))
            .collect();

        let changing_ids: Vec<ObjectId> = ordered_targets
            .iter()
            .copied()
            .filter(|id| {
                self.instances
                    .get(id)
                    .is_some_and(|inst| inst.definition_id != replacement_def_id)
            })
            .collect();

        if changing_ids.is_empty() {
            return Ok(ReplaceOutcome::NoChange);
        }

        if self.would_create_cycle(&target_ids, replacement_def_id) {
            let mut overrides = BTreeMap::new();
            for &id in &target_ids {
                overrides.insert(id, replacement_def_id);
            }
            let offending_owner = self.find_cycle_owner_for_overrides(&overrides);
            return Err(BlockError::NestingCycle {
                owner_definition_id: offending_owner,
                target_definition_id: replacement_def_id,
            });
        }

        let mut changes = Vec::with_capacity(changing_ids.len());
        for id in changing_ids {
            if let Some(inst) = self.instances.get_mut(&id) {
                let previous_definition_id = inst.definition_id;
                inst.definition_id = replacement_def_id;
                changes.push(ReplacedInstance {
                    instance_id: inst.id,
                    previous_definition_id,
                    new_definition_id: replacement_def_id,
                    transform: inst.transform,
                    mode: inst.mode,
                });
            }
        }

        let undo = ReplaceUndoRecord {
            changes: changes.clone(),
        };
        Ok(ReplaceOutcome::Replaced {
            changed: changes,
            undo,
        })
    }

    /// Reverts a single [`ReplaceUndoRecord`] atomically.
    pub fn undo_replace(&mut self, record: &ReplaceUndoRecord) -> Result<(), BlockError> {
        let mut overrides = BTreeMap::new();
        for change in &record.changes {
            let Some(inst) = self.instances.get(&change.instance_id) else {
                return Err(BlockError::StaleUndoState);
            };
            if inst.definition_id != change.new_definition_id
                || !transforms_bit_equal(&inst.transform, &change.transform)
            {
                return Err(BlockError::StaleUndoState);
            }
            if !self
                .definitions
                .contains_key(&change.previous_definition_id)
            {
                return Err(BlockError::UnknownDefinition(change.previous_definition_id));
            }
            if overrides
                .insert(change.instance_id, change.previous_definition_id)
                .is_some()
            {
                return Err(BlockError::StaleUndoState);
            }
        }
        if let Some(cycle_owner) = self.find_cycle_owner_for_overrides(&overrides) {
            let target_def = record
                .changes
                .iter()
                .find(|change| {
                    self.instances
                        .get(&change.instance_id)
                        .and_then(|inst| inst.owner_definition_id)
                        == Some(cycle_owner)
                })
                .map(|change| change.previous_definition_id)
                .unwrap_or(cycle_owner);
            return Err(BlockError::NestingCycle {
                owner_definition_id: Some(cycle_owner),
                target_definition_id: target_def,
            });
        }
        for change in &record.changes {
            if let Some(inst) = self.instances.get_mut(&change.instance_id) {
                inst.definition_id = change.previous_definition_id;
            }
        }
        Ok(())
    }

    /// Re-applies a single [`ReplaceUndoRecord`] atomically.
    pub fn redo_replace(&mut self, record: &ReplaceUndoRecord) -> Result<(), BlockError> {
        let Some(first) = record.changes.first() else {
            return Ok(());
        };
        let target_def = first.new_definition_id;
        if !self.definitions.contains_key(&target_def) {
            return Err(BlockError::UnknownDefinition(target_def));
        }
        let mut target_ids: BTreeSet<ObjectId> = BTreeSet::new();
        for change in &record.changes {
            if change.new_definition_id != target_def {
                return Err(BlockError::StaleUndoState);
            }
            let Some(inst) = self.instances.get(&change.instance_id) else {
                return Err(BlockError::StaleUndoState);
            };
            if inst.definition_id != change.previous_definition_id
                || !transforms_bit_equal(&inst.transform, &change.transform)
            {
                return Err(BlockError::StaleUndoState);
            }
            if !target_ids.insert(change.instance_id) {
                return Err(BlockError::StaleUndoState);
            }
        }
        if self.would_create_cycle(&target_ids, target_def) {
            let mut overrides = BTreeMap::new();
            for &id in &target_ids {
                overrides.insert(id, target_def);
            }
            let cycle_owner = self.find_cycle_owner_for_overrides(&overrides);
            return Err(BlockError::NestingCycle {
                owner_definition_id: cycle_owner,
                target_definition_id: target_def,
            });
        }
        for change in &record.changes {
            if let Some(inst) = self.instances.get_mut(&change.instance_id) {
                inst.definition_id = change.new_definition_id;
            }
        }
        Ok(())
    }

    fn validate_selected_instances(
        &self,
        selected_ids: &[ObjectId],
    ) -> Result<BTreeSet<ObjectId>, BlockError> {
        if selected_ids.is_empty() {
            return Err(BlockError::EmptySelection);
        }
        let mut selected = BTreeSet::new();
        for &id in selected_ids {
            if id == NIL_ID {
                return Err(BlockError::InvalidId);
            }
            if self.instances.contains_key(&id) {
                selected.insert(id);
            } else if self.non_instances.contains(&id) {
                return Err(BlockError::NotABlockInstance(id));
            } else {
                return Err(BlockError::UnknownObject(id));
            }
        }
        Ok(selected)
    }

    fn would_edge_create_cycle(
        &self,
        owner_def_id: BlockDefinitionId,
        child_def_id: BlockDefinitionId,
    ) -> bool {
        if owner_def_id == child_def_id {
            return true;
        }
        let mut adjacency: BTreeMap<BlockDefinitionId, BTreeSet<BlockDefinitionId>> =
            BTreeMap::new();
        for inst in self.instances.values() {
            if let Some(parent) = inst.owner_definition_id {
                adjacency
                    .entry(parent)
                    .or_default()
                    .insert(inst.definition_id);
            }
        }
        adjacency
            .entry(owner_def_id)
            .or_default()
            .insert(child_def_id);

        let mut visited: BTreeSet<BlockDefinitionId> = BTreeSet::new();
        let mut queue: VecDeque<BlockDefinitionId> = VecDeque::new();
        visited.insert(child_def_id);
        queue.push_back(child_def_id);

        while let Some(current) = queue.pop_front() {
            if let Some(children) = adjacency.get(&current) {
                for &next in children {
                    if next == owner_def_id {
                        return true;
                    }
                    if visited.insert(next) {
                        queue.push_back(next);
                    }
                }
            }
        }
        false
    }
}

/// Returns `true` when two 4x4 transforms are identical bit-for-bit (`f64::to_bits`).
pub fn transforms_bit_equal(left: &Transform4x4, right: &Transform4x4) -> bool {
    left.iter()
        .zip(right.iter())
        .all(|(a, b)| a.to_bits() == b.to_bits())
}
