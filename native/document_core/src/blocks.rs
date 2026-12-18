// SPDX-License-Identifier: GPL-3.0-or-later

//! Pure-Rust block definition and block instance table for Narwhal document state.
//!
//! Stores block definitions, block instances (with visibility, lock state, 4x4
//! affine transform matrix, and layer/owner metadata), and non-instance model
//! entries in deterministic insertion order using `BTreeMap`/`BTreeSet` (never
//! randomly seeded hash maps). All public operations return typed [`BlockError`]
//! values without panicking.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Stable 16-byte block definition identifier (all-zero is nil and rejected).
pub type BlockId = [u8; 16];

/// Stable 16-byte document object identifier (all-zero is nil and rejected).
pub type ObjectId = [u8; 16];

/// Stable 16-byte layer identifier (all-zero is nil and rejected).
pub type LayerId = [u8; 16];

/// Stable 16-byte owner identifier (all-zero is nil and rejected).
pub type OwnerId = [u8; 16];

/// Maximum number of definitions or model entries accepted in one [`BlockTable`].
pub const MAX_BLOCK_RECORDS: usize = 65_536;

/// Maximum UTF-8 byte length for a single block or instance name/description.
pub const MAX_BLOCK_TEXT_BYTES: usize = 16_384;

/// Row-major 4x4 identity affine transform matrix.
pub const IDENTITY_TRANSFORM: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

/// Typed errors returned by [`BlockTable`] validation and queries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockError {
    NilId(&'static str),
    EmptyName,
    TextTooLong(&'static str),
    DuplicateDefinition(BlockId),
    DuplicateDefinitionName(String),
    UnknownDefinition(BlockId),
    DuplicateObject(ObjectId),
    UnknownObject(ObjectId),
    InvalidObjectKind(&'static str),
    NonFinitePoint,
    NonFiniteTransform,
    SingularTransform,
    CyclicDefinition {
        definition_id: BlockId,
        owner_id: OwnerId,
    },
    LimitExceeded(&'static str),
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NilId(field) => write!(f, "blocks: {field} must be non-nil"),
            Self::EmptyName => write!(f, "blocks: definition name must not be empty"),
            Self::TextTooLong(field) => write!(f, "blocks: {field} exceeds byte limit"),
            Self::DuplicateDefinition(_) => write!(f, "blocks: duplicate block definition id"),
            Self::DuplicateDefinitionName(name) => {
                write!(f, "blocks: duplicate block definition name '{name}'")
            }
            Self::UnknownDefinition(_) => write!(f, "blocks: unknown block definition id"),
            Self::DuplicateObject(_) => write!(f, "blocks: duplicate object id"),
            Self::UnknownObject(_) => write!(f, "blocks: unknown object id"),
            Self::InvalidObjectKind(msg) => write!(f, "blocks: {msg}"),
            Self::NonFinitePoint => write!(f, "blocks: base point must be finite"),
            Self::NonFiniteTransform => write!(f, "blocks: transform matrix must be finite"),
            Self::SingularTransform => write!(f, "blocks: transform matrix must be invertible"),
            Self::CyclicDefinition { .. } => {
                write!(f, "blocks: nested block instance introduces a cycle")
            }
            Self::LimitExceeded(msg) => write!(f, "blocks: {msg}"),
        }
    }
}

impl std::error::Error for BlockError {}

/// Document object classification for model entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ObjectKind {
    BlockInstance,
    Curve,
    Surface,
    Polysurface,
    Point,
    Mesh,
    Extrusion,
    Other,
}

/// Reusable block definition stored in [`BlockTable`].
#[derive(Clone, Debug, PartialEq)]
pub struct BlockDefinition {
    pub id: BlockId,
    pub name: String,
    pub base_point: [f64; 3],
    pub description: String,
    pub member_ids: Vec<ObjectId>,
    pub layer_id: Option<LayerId>,
    pub owner_id: Option<OwnerId>,
    pub revision: u64,
}

/// Placed block instance referencing a [`BlockDefinition`].
#[derive(Clone, Debug, PartialEq)]
pub struct BlockInstance {
    pub id: ObjectId,
    pub definition_id: BlockId,
    pub name: Option<String>,
    pub visible: bool,
    pub locked: bool,
    pub transform: [f64; 16],
    pub layer_id: Option<LayerId>,
    pub owner_id: Option<OwnerId>,
    pub revision: u64,
}

impl BlockInstance {
    /// Returns `true` when this block instance can be selected (visible and unlocked).
    pub const fn is_selectable(&self) -> bool {
        self.visible && !self.locked
    }
}

/// Non-instance document object stored alongside block instances in a model snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NonInstanceObject {
    pub id: ObjectId,
    pub kind: ObjectKind,
    pub visible: bool,
    pub locked: bool,
    pub layer_id: Option<LayerId>,
    pub owner_id: Option<OwnerId>,
    pub revision: u64,
}

/// Unified model object entry in deterministic document order.
#[derive(Clone, Debug, PartialEq)]
pub enum ModelEntry {
    BlockInstance(BlockInstance),
    OtherObject(NonInstanceObject),
}

impl ModelEntry {
    /// Returns the object identifier for this model entry.
    pub const fn id(&self) -> ObjectId {
        match self {
            Self::BlockInstance(inst) => inst.id,
            Self::OtherObject(obj) => obj.id,
        }
    }

    /// Returns the object kind for this model entry.
    pub const fn kind(&self) -> ObjectKind {
        match self {
            Self::BlockInstance(_) => ObjectKind::BlockInstance,
            Self::OtherObject(obj) => obj.kind,
        }
    }

    /// Returns `Some(&BlockInstance)` if and only if this entry is a selectable
    /// (visible and unlocked) block instance.
    pub const fn as_selectable_block_instance(&self) -> Option<&BlockInstance> {
        match self {
            Self::BlockInstance(inst) if inst.is_selectable() => Some(inst),
            _ => None,
        }
    }
}

/// Deterministic, dependency-free block definition and instance table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockTable {
    definitions: Vec<BlockDefinition>,
    def_index: BTreeMap<BlockId, usize>,
    def_names: BTreeMap<String, BlockId>,
    entries: Vec<ModelEntry>,
    entry_index: BTreeMap<ObjectId, usize>,
    /// Parent block definition -> child block definition IDs (via owner_id or member_ids).
    owner_children: BTreeMap<BlockId, BTreeSet<BlockId>>,
    /// Member object ID -> block definition IDs that list it in `member_ids`.
    member_owners: BTreeMap<ObjectId, BTreeSet<BlockId>>,
}

impl BlockTable {
    /// Creates an empty [`BlockTable`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a validated [`BlockDefinition`].
    pub fn add_definition(&mut self, def: BlockDefinition) -> Result<(), BlockError> {
        if self.definitions.len() >= MAX_BLOCK_RECORDS {
            return Err(BlockError::LimitExceeded(
                "block definition count exceeds limit",
            ));
        }
        validate_non_nil(def.id, "definition id")?;
        let normalized_name = normalize_definition_name(&def.name)?;
        if def.description.len() > MAX_BLOCK_TEXT_BYTES {
            return Err(BlockError::TextTooLong("definition description"));
        }
        if !def.base_point.iter().all(|v| v.is_finite()) {
            return Err(BlockError::NonFinitePoint);
        }
        if def.member_ids.len() > MAX_BLOCK_RECORDS {
            return Err(BlockError::LimitExceeded(
                "definition member count exceeds limit",
            ));
        }
        let mut seen_members = BTreeSet::new();
        for &member_id in &def.member_ids {
            validate_non_nil(member_id, "member object id")?;
            if !seen_members.insert(member_id) {
                return Err(BlockError::DuplicateObject(member_id));
            }
        }
        if let Some(layer_id) = def.layer_id {
            validate_non_nil(layer_id, "layer id")?;
        }
        if let Some(owner_id) = def.owner_id {
            validate_non_nil(owner_id, "owner id")?;
        }
        if self.def_index.contains_key(&def.id) {
            return Err(BlockError::DuplicateDefinition(def.id));
        }
        if self.def_names.contains_key(&normalized_name) {
            return Err(BlockError::DuplicateDefinitionName(def.name));
        }

        let idx = self.definitions.len();
        let def_id = def.id;
        for &member_id in &def.member_ids {
            self.member_owners
                .entry(member_id)
                .or_default()
                .insert(def_id);
        }
        self.def_index.insert(def_id, idx);
        self.def_names.insert(normalized_name, def_id);
        self.definitions.push(def);
        Ok(())
    }

    /// Registers a validated [`BlockInstance`] referencing an existing [`BlockDefinition`].
    pub fn add_instance(&mut self, instance: BlockInstance) -> Result<(), BlockError> {
        if self.entries.len() >= MAX_BLOCK_RECORDS {
            return Err(BlockError::LimitExceeded("model entry count exceeds limit"));
        }
        validate_non_nil(instance.id, "instance id")?;
        validate_non_nil(instance.definition_id, "definition id")?;
        if !self.def_index.contains_key(&instance.definition_id) {
            return Err(BlockError::UnknownDefinition(instance.definition_id));
        }
        if let Some(name) = &instance.name {
            if name.len() > MAX_BLOCK_TEXT_BYTES {
                return Err(BlockError::TextTooLong("instance name"));
            }
        }
        if let Some(layer_id) = instance.layer_id {
            validate_non_nil(layer_id, "layer id")?;
        }
        let mut parent_defs = BTreeSet::new();
        if let Some(owner_id) = instance.owner_id {
            validate_non_nil(owner_id, "owner id")?;
            parent_defs.insert(owner_id);
        }
        if let Some(listed_owners) = self.member_owners.get(&instance.id) {
            parent_defs.extend(listed_owners.iter().copied());
        }
        for &parent_id in &parent_defs {
            if self.would_introduce_cycle(instance.definition_id, parent_id) {
                return Err(BlockError::CyclicDefinition {
                    definition_id: instance.definition_id,
                    owner_id: parent_id,
                });
            }
        }
        validate_transform(&instance.transform)?;
        if self.entry_index.contains_key(&instance.id) {
            return Err(BlockError::DuplicateObject(instance.id));
        }

        let idx = self.entries.len();
        let inst_def_id = instance.definition_id;
        self.entry_index.insert(instance.id, idx);
        self.entries.push(ModelEntry::BlockInstance(instance));
        for parent_id in parent_defs {
            self.owner_children
                .entry(parent_id)
                .or_default()
                .insert(inst_def_id);
        }
        Ok(())
    }

    /// Registers a non-instance object in the model entry table.
    pub fn add_other_object(&mut self, object: NonInstanceObject) -> Result<(), BlockError> {
        if self.entries.len() >= MAX_BLOCK_RECORDS {
            return Err(BlockError::LimitExceeded("model entry count exceeds limit"));
        }
        validate_non_nil(object.id, "object id")?;
        if object.kind == ObjectKind::BlockInstance {
            return Err(BlockError::InvalidObjectKind(
                "block instances must be added via add_instance",
            ));
        }
        if let Some(layer_id) = object.layer_id {
            validate_non_nil(layer_id, "layer id")?;
        }
        if let Some(owner_id) = object.owner_id {
            validate_non_nil(owner_id, "owner id")?;
        }
        if self.entry_index.contains_key(&object.id) {
            return Err(BlockError::DuplicateObject(object.id));
        }

        let idx = self.entries.len();
        self.entry_index.insert(object.id, idx);
        self.entries.push(ModelEntry::OtherObject(object));
        Ok(())
    }

    /// Looks up a block definition by its stable ID.
    pub fn get_definition(&self, id: &BlockId) -> Option<&BlockDefinition> {
        self.def_index
            .get(id)
            .and_then(|&idx| self.definitions.get(idx))
    }

    /// Looks up a block definition case-insensitively by trimmed name.
    pub fn get_definition_by_name(&self, name: &str) -> Option<&BlockDefinition> {
        let key = name.trim().to_lowercase();
        let id = self.def_names.get(&key)?;
        self.get_definition(id)
    }

    /// Looks up a block instance by its object ID.
    pub fn get_instance(&self, id: &ObjectId) -> Option<&BlockInstance> {
        let &idx = self.entry_index.get(id)?;
        match self.entries.get(idx)? {
            ModelEntry::BlockInstance(inst) => Some(inst),
            ModelEntry::OtherObject(_) => None,
        }
    }

    /// Updates visibility for a registered block instance and bumps its revision
    /// when the state changes so stale selection plans can detect the change.
    pub fn set_instance_visibility(
        &mut self,
        id: &ObjectId,
        visible: bool,
    ) -> Result<(), BlockError> {
        let idx = *self
            .entry_index
            .get(id)
            .ok_or(BlockError::UnknownObject(*id))?;
        match self.entries.get_mut(idx) {
            Some(ModelEntry::BlockInstance(inst)) => {
                if inst.visible != visible {
                    inst.visible = visible;
                    inst.revision = inst.revision.saturating_add(1);
                }
                Ok(())
            }
            _ => Err(BlockError::InvalidObjectKind(
                "target object is not a block instance",
            )),
        }
    }

    /// Updates lock state for a registered block instance and bumps its revision
    /// when the state changes so stale selection plans can detect the change.
    pub fn set_instance_locked(&mut self, id: &ObjectId, locked: bool) -> Result<(), BlockError> {
        let idx = *self
            .entry_index
            .get(id)
            .ok_or(BlockError::UnknownObject(*id))?;
        match self.entries.get_mut(idx) {
            Some(ModelEntry::BlockInstance(inst)) => {
                if inst.locked != locked {
                    inst.locked = locked;
                    inst.revision = inst.revision.saturating_add(1);
                }
                Ok(())
            }
            _ => Err(BlockError::InvalidObjectKind(
                "target object is not a block instance",
            )),
        }
    }

    /// Returns the number of registered block definitions.
    pub fn definition_count(&self) -> usize {
        self.definitions.len()
    }

    /// Returns the number of registered block instances.
    pub fn instance_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| matches!(entry, ModelEntry::BlockInstance(_)))
            .count()
    }

    /// Returns the total number of registered model entries (instances + other objects).
    pub fn object_count(&self) -> usize {
        self.entries.len()
    }

    /// Returns all registered block definitions in deterministic insertion order.
    pub fn definitions(&self) -> &[BlockDefinition] {
        &self.definitions
    }

    /// Returns all registered model entries in deterministic insertion order.
    pub fn entries(&self) -> &[ModelEntry] {
        &self.entries
    }

    /// Returns all block instances (regardless of visibility/lock state) in deterministic order.
    pub fn all_instances(&self) -> Vec<&BlockInstance> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                ModelEntry::BlockInstance(inst) => Some(inst),
                ModelEntry::OtherObject(_) => None,
            })
            .collect()
    }

    /// Returns all visible, unlocked block instances in deterministic insertion order.
    pub fn selectable_block_instances(&self) -> Vec<&BlockInstance> {
        select_block_instances(&self.entries)
    }

    /// Returns the object IDs of all visible, unlocked block instances in deterministic order.
    pub fn selectable_block_instance_ids(&self) -> Vec<ObjectId> {
        self.selectable_block_instances()
            .into_iter()
            .map(|inst| inst.id)
            .collect()
    }

    /// Returns all block instances referencing `definition_id` in deterministic order.
    pub fn instances_for_definition(&self, definition_id: &BlockId) -> Vec<&BlockInstance> {
        self.all_instances()
            .into_iter()
            .filter(|inst| &inst.definition_id == definition_id)
            .collect()
    }

    /// Returns all visible, unlocked block instances referencing `definition_id`.
    pub fn selectable_instances_for_definition(
        &self,
        definition_id: &BlockId,
    ) -> Vec<&BlockInstance> {
        self.selectable_block_instances()
            .into_iter()
            .filter(|inst| &inst.definition_id == definition_id)
            .collect()
    }

    /// Returns all visible, unlocked block instances assigned to `layer_id`.
    pub fn selectable_instances_on_layer(&self, layer_id: &LayerId) -> Vec<&BlockInstance> {
        self.selectable_block_instances()
            .into_iter()
            .filter(|inst| inst.layer_id.as_ref() == Some(layer_id))
            .collect()
    }

    /// Checks whether adding an instance of `definition_id` owned by `owner_id`
    /// creates a cycle through indexed definition-ownership edges.
    fn would_introduce_cycle(&self, definition_id: BlockId, owner_id: OwnerId) -> bool {
        if definition_id == owner_id {
            return true;
        }
        let mut visited = BTreeSet::new();
        let mut stack = vec![definition_id];
        while let Some(current_def) = stack.pop() {
            if !visited.insert(current_def) {
                continue;
            }
            if let Some(children) = self.owner_children.get(&current_def) {
                for &child_def in children {
                    if child_def == owner_id {
                        return true;
                    }
                    if !visited.contains(&child_def) {
                        stack.push(child_def);
                    }
                }
            }
        }
        false
    }
}

/// Deterministic stateless query returning every visible, unlocked block instance
/// in `entries`, skipping hidden instances, locked instances, and non-instance objects.
pub fn select_block_instances(entries: &[ModelEntry]) -> Vec<&BlockInstance> {
    entries
        .iter()
        .filter_map(ModelEntry::as_selectable_block_instance)
        .collect()
}

fn validate_non_nil(id: [u8; 16], field: &'static str) -> Result<(), BlockError> {
    if id == [0u8; 16] {
        return Err(BlockError::NilId(field));
    }
    Ok(())
}

fn normalize_definition_name(name: &str) -> Result<String, BlockError> {
    if name.len() > MAX_BLOCK_TEXT_BYTES {
        return Err(BlockError::TextTooLong("definition name"));
    }
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(BlockError::EmptyName);
    }
    Ok(trimmed.to_lowercase())
}

fn validate_transform(matrix: &[f64; 16]) -> Result<(), BlockError> {
    if !matrix.iter().all(|v| v.is_finite()) {
        return Err(BlockError::NonFiniteTransform);
    }
    if matrix[12] != 0.0 || matrix[13] != 0.0 || matrix[14] != 0.0 || matrix[15] != 1.0 {
        return Err(BlockError::SingularTransform);
    }
    let det3 = matrix[0] * (matrix[5] * matrix[10] - matrix[6] * matrix[9])
        - matrix[1] * (matrix[4] * matrix[10] - matrix[6] * matrix[8])
        + matrix[2] * (matrix[4] * matrix[9] - matrix[5] * matrix[8]);
    if !det3.is_finite() || det3 == 0.0 {
        return Err(BlockError::SingularTransform);
    }
    Ok(())
}
