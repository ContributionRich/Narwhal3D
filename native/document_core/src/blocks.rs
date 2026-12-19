// SPDX-License-Identifier: GPL-3.0-or-later

//! Pure-Rust block definition/instance table and `CreateUniqueBlock` operation (#991).
//!
//! Models block definitions (with cloned member geometry descriptors and opaque
//! analytic master references), document objects (block instances and non-instance
//! objects), deterministic case-insensitive unique definition naming, and single-step
//! Undo/Redo tracking without touching geometry or analytic masters.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Stable 16-byte object identifier. All-zero is reserved as nil.
pub type ObjectId = [u8; 16];

/// Stable 16-byte block definition identifier. All-zero is reserved as nil.
pub type BlockDefId = [u8; 16];

/// All-zero invalid identifier sentinel.
pub const NIL_ID: [u8; 16] = [0u8; 16];

/// OURS: maximum block definitions admitted in one table.
pub const MAX_DEFINITIONS: usize = 65_536;

/// OURS: maximum document objects admitted in one table.
pub const MAX_OBJECTS: usize = 65_536;

/// OURS: maximum member geometry descriptors per block definition.
pub const MAX_MEMBERS_PER_DEFINITION: usize = 65_536;

/// OURS: maximum UTF-8 bytes in a block definition or object name.
pub const MAX_NAME_BYTES: usize = 4_096;

/// OURS: maximum UTF-8 bytes in a block definition description.
pub const MAX_DESCRIPTION_BYTES: usize = 16_384;

/// 4x4 row-major identity transform matrix.
pub const IDENTITY_TRANSFORM: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0, //
];

/// Visibility and lock state of a document object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectState {
    Normal,
    Hidden,
    Locked,
}

/// Geometry category of a block definition member descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberGeometryKind {
    Point,
    Curve,
    Surface,
    Polysurface,
    Solid,
    Extrusion,
    Mesh,
    Other,
}

/// Immutable descriptor of one member inside a block definition.
///
/// Cloning a block definition clones these descriptors verbatim without creating
/// new geometry or mutating any referenced analytic master.
#[derive(Clone, Debug, PartialEq)]
pub struct MemberGeometryDescriptor {
    pub member_id: ObjectId,
    pub kind: MemberGeometryKind,
    pub master_id: Option<ObjectId>,
    pub layer_index: u32,
    pub name: String,
    pub local_transform: [f64; 16],
}

/// Block definition stored in a [`BlockTable`].
#[derive(Clone, Debug, PartialEq)]
pub struct BlockDefinition {
    pub id: BlockDefId,
    pub name: String,
    pub description: String,
    pub base_point: [f64; 3],
    pub member_descriptors: Vec<MemberGeometryDescriptor>,
}

/// Category of a non-instance document object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NonInstanceKind {
    Curve,
    Surface,
    Polysurface,
    Solid,
    Point,
    Other,
}

/// Object-specific payload in a [`DocumentObject`].
#[derive(Clone, Debug, PartialEq)]
pub enum ObjectPayload {
    BlockInstance {
        definition_id: BlockDefId,
        transform: [f64; 16],
    },
    NonInstance {
        kind: NonInstanceKind,
    },
}

/// Document object tracked by a [`BlockTable`].
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentObject {
    pub id: ObjectId,
    pub name: String,
    pub state: ObjectState,
    pub payload: ObjectPayload,
}

/// Single atomic Undo/Redo record produced by `create_unique_block`.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockUndoRecord {
    pub source_definition_id: BlockDefId,
    pub created_definition: BlockDefinition,
    pub retargeted_instance_ids: Vec<ObjectId>,
}

/// Typed failure codes for block table operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockErrorCode {
    EmptySelection,
    InvalidId,
    InvalidName,
    DuplicateDefinitionId,
    DuplicateDefinitionName,
    DuplicateObjectId,
    UnknownObject,
    LockedObject,
    NotABlockInstance,
    UnknownDefinition,
    MixedDefinitions,
    NonFiniteValue,
    LimitExceeded,
    DefinitionInUse,
    NothingToUndo,
    NothingToRedo,
}

/// Structured error returned when a block table operation is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockError {
    pub code: BlockErrorCode,
    pub message: String,
}

impl BlockError {
    fn new(code: BlockErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for BlockError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for BlockError {}

/// Summary of a committed `create_unique_block` operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateUniqueBlockResult {
    pub source_definition_id: BlockDefId,
    pub new_definition_id: BlockDefId,
    pub new_definition_name: String,
    pub retargeted_instance_ids: Vec<ObjectId>,
    pub source_remaining_use_count: usize,
    pub new_use_count: usize,
}

/// Deterministic, pure-Rust block definition and instance table.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct BlockTable {
    definitions: BTreeMap<BlockDefId, BlockDefinition>,
    names_lower: BTreeMap<String, BlockDefId>,
    objects: BTreeMap<ObjectId, DocumentObject>,
    undo_stack: Vec<BlockUndoRecord>,
    redo_stack: Vec<BlockUndoRecord>,
    revision: u64,
}

impl BlockTable {
    /// Creates an empty block table at revision 0.
    pub fn new() -> Self {
        Self::default()
    }

    /// Monotonic revision counter incremented on committed mutations and Undo/Redo.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Looks up a block definition by stable ID.
    pub fn definition(&self, id: BlockDefId) -> Option<&BlockDefinition> {
        self.definitions.get(&id)
    }

    /// Ordered map of all registered block definitions.
    pub fn definitions(&self) -> &BTreeMap<BlockDefId, BlockDefinition> {
        &self.definitions
    }

    /// Looks up a document object by stable ID.
    pub fn object(&self, id: ObjectId) -> Option<&DocumentObject> {
        self.objects.get(&id)
    }

    /// Ordered map of all registered document objects.
    pub fn objects(&self) -> &BTreeMap<ObjectId, DocumentObject> {
        &self.objects
    }

    /// Counts how many block instances in the table currently reference `id`.
    pub fn definition_use_count(&self, id: BlockDefId) -> usize {
        self.objects
            .values()
            .filter(|obj| {
                matches!(
                    obj.payload,
                    ObjectPayload::BlockInstance { definition_id, .. } if definition_id == id
                )
            })
            .count()
    }

    /// Number of Undo records currently held by the table.
    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    /// Number of Redo records currently held by the table.
    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    /// Inserts a validated block definition into the table.
    pub fn insert_definition(&mut self, def: BlockDefinition) -> Result<(), BlockError> {
        if self.definitions.len() >= MAX_DEFINITIONS {
            return Err(BlockError::new(
                BlockErrorCode::LimitExceeded,
                "block definition table limit exceeded",
            ));
        }
        if def.id == NIL_ID {
            return Err(BlockError::new(
                BlockErrorCode::InvalidId,
                "block definition ID must be non-nil",
            ));
        }
        if self.definitions.contains_key(&def.id) {
            return Err(BlockError::new(
                BlockErrorCode::DuplicateDefinitionId,
                "block definition ID already exists",
            ));
        }
        let trimmed_name = def.name.trim().to_owned();
        if trimmed_name.is_empty() || trimmed_name.len() > MAX_NAME_BYTES {
            return Err(BlockError::new(
                BlockErrorCode::InvalidName,
                "block definition name must be non-empty and within the byte limit",
            ));
        }
        if def.description.len() > MAX_DESCRIPTION_BYTES {
            return Err(BlockError::new(
                BlockErrorCode::LimitExceeded,
                "block definition description exceeds the byte limit",
            ));
        }
        if !def.base_point.iter().all(|v| v.is_finite()) {
            return Err(BlockError::new(
                BlockErrorCode::NonFiniteValue,
                "block definition base_point must be finite",
            ));
        }
        if def.member_descriptors.len() > MAX_MEMBERS_PER_DEFINITION {
            return Err(BlockError::new(
                BlockErrorCode::LimitExceeded,
                "block definition member count exceeds the limit",
            ));
        }
        let mut seen_members = BTreeSet::new();
        for member in &def.member_descriptors {
            if member.member_id == NIL_ID || !seen_members.insert(member.member_id) {
                return Err(BlockError::new(
                    BlockErrorCode::InvalidId,
                    "block member_id must be non-nil and unique within the definition",
                ));
            }
            if let Some(master_id) = member.master_id {
                if master_id == NIL_ID {
                    return Err(BlockError::new(
                        BlockErrorCode::InvalidId,
                        "block member master_id must be non-nil when present",
                    ));
                }
            }
            if member.name.len() > MAX_NAME_BYTES {
                return Err(BlockError::new(
                    BlockErrorCode::LimitExceeded,
                    "block member name exceeds the byte limit",
                ));
            }
            if !member.local_transform.iter().all(|v| v.is_finite()) {
                return Err(BlockError::new(
                    BlockErrorCode::NonFiniteValue,
                    "block member local_transform must be finite",
                ));
            }
        }
        let lower = trimmed_name.to_lowercase();
        if self.names_lower.contains_key(&lower) {
            return Err(BlockError::new(
                BlockErrorCode::DuplicateDefinitionName,
                "a block definition with that name already exists",
            ));
        }
        let next_revision = self.revision.checked_add(1).ok_or_else(|| {
            BlockError::new(BlockErrorCode::LimitExceeded, "document revision overflow")
        })?;
        let mut normalized = def;
        normalized.name = trimmed_name;
        self.names_lower.insert(lower, normalized.id);
        self.definitions.insert(normalized.id, normalized);
        self.revision = next_revision;
        Ok(())
    }

    /// Inserts a document object (block instance or non-instance) into the table.
    ///
    /// Dangling `definition_id` values on `BlockInstance` are permitted at insertion
    /// time so callers and tests can model corrupted or unknown-definition documents
    /// and verify `create_unique_block` refuses them cleanly.
    pub fn insert_object(&mut self, obj: DocumentObject) -> Result<(), BlockError> {
        if self.objects.len() >= MAX_OBJECTS {
            return Err(BlockError::new(
                BlockErrorCode::LimitExceeded,
                "document object table limit exceeded",
            ));
        }
        if obj.id == NIL_ID {
            return Err(BlockError::new(
                BlockErrorCode::InvalidId,
                "document object ID must be non-nil",
            ));
        }
        if self.objects.contains_key(&obj.id) {
            return Err(BlockError::new(
                BlockErrorCode::DuplicateObjectId,
                "document object ID already exists",
            ));
        }
        if obj.name.len() > MAX_NAME_BYTES {
            return Err(BlockError::new(
                BlockErrorCode::LimitExceeded,
                "document object name exceeds the byte limit",
            ));
        }
        if let ObjectPayload::BlockInstance { transform, .. } = &obj.payload {
            if !transform.iter().all(|v| v.is_finite()) {
                return Err(BlockError::new(
                    BlockErrorCode::NonFiniteValue,
                    "block instance transform must be finite",
                ));
            }
        }
        let next_revision = self.revision.checked_add(1).ok_or_else(|| {
            BlockError::new(BlockErrorCode::LimitExceeded, "document revision overflow")
        })?;
        self.objects.insert(obj.id, obj);
        self.revision = next_revision;
        Ok(())
    }

    /// Generates a deterministic unique definition name from `base_name`, avoiding
    /// collisions with existing definition names case-insensitively.
    ///
    /// For example, `"Chair"` produces `"Chair 01"`, or `"Chair 02"` if `"Chair 01"`
    /// already exists (in any case).
    pub fn next_unique_definition_name(&self, base_name: &str) -> Result<String, BlockError> {
        let trimmed = base_name.trim();
        let stem = if trimmed.is_empty() { "Block" } else { trimmed };
        for counter in 1usize.. {
            let candidate = format!("{stem} {counter:02}");
            if candidate.len() > MAX_NAME_BYTES {
                return Err(BlockError::new(
                    BlockErrorCode::LimitExceeded,
                    "generated unique block definition name exceeds the byte limit",
                ));
            }
            if !self.names_lower.contains_key(&candidate.to_lowercase()) {
                return Ok(candidate);
            }
        }
        Err(BlockError::new(
            BlockErrorCode::LimitExceeded,
            "exhausted unique block definition name counter",
        ))
    }

    /// Gives all `selected_ids` their own cloned copy of their shared block definition.
    ///
    /// Refuses empty selections, unknown objects, locked objects, non-instance objects,
    /// unknown source definitions, mixed source definitions, duplicate definition IDs,
    /// or colliding requested names without mutating the table or pushing an Undo record.
    pub fn create_unique_block(
        &mut self,
        selected_ids: &[ObjectId],
        new_def_id: BlockDefId,
        requested_name: Option<&str>,
    ) -> Result<CreateUniqueBlockResult, BlockError> {
        if selected_ids.is_empty() {
            return Err(BlockError::new(
                BlockErrorCode::EmptySelection,
                "CreateUniqueBlock: select at least one block instance",
            ));
        }
        if new_def_id == NIL_ID {
            return Err(BlockError::new(
                BlockErrorCode::InvalidId,
                "CreateUniqueBlock: new definition ID must be non-nil",
            ));
        }
        if self.definitions.contains_key(&new_def_id) || self.objects.values().any(|obj| {
            matches!(
                obj.payload,
                ObjectPayload::BlockInstance { definition_id, .. } if definition_id == new_def_id
            )
        }) {
            return Err(BlockError::new(
                BlockErrorCode::DuplicateDefinitionId,
                "CreateUniqueBlock: new definition ID is already in use",
            ));
        }
        if self.definitions.len() >= MAX_DEFINITIONS {
            return Err(BlockError::new(
                BlockErrorCode::LimitExceeded,
                "CreateUniqueBlock: block definition table limit exceeded",
            ));
        }

        let mut seen = BTreeSet::new();
        let mut deduped = Vec::with_capacity(selected_ids.len());
        let mut expected_def_id: Option<BlockDefId> = None;

        for &id in selected_ids {
            if id == NIL_ID {
                return Err(BlockError::new(
                    BlockErrorCode::InvalidId,
                    "CreateUniqueBlock: selected object ID must be non-nil",
                ));
            }
            if !seen.insert(id) {
                continue;
            }
            let obj = self.objects.get(&id).ok_or_else(|| {
                BlockError::new(
                    BlockErrorCode::UnknownObject,
                    "CreateUniqueBlock: selected object is not in the document",
                )
            })?;
            if obj.state == ObjectState::Locked {
                return Err(BlockError::new(
                    BlockErrorCode::LockedObject,
                    "CreateUniqueBlock: locked objects cannot be modified",
                ));
            }
            let (def_id, transform) = match &obj.payload {
                ObjectPayload::BlockInstance {
                    definition_id,
                    transform,
                } => (*definition_id, *transform),
                ObjectPayload::NonInstance { .. } => {
                    return Err(BlockError::new(
                        BlockErrorCode::NotABlockInstance,
                        "CreateUniqueBlock: selection contains a non-instance object",
                    ));
                }
            };
            if !transform.iter().all(|v| v.is_finite()) {
                return Err(BlockError::new(
                    BlockErrorCode::NonFiniteValue,
                    "CreateUniqueBlock: instance transform contains a non-finite value",
                ));
            }
            if def_id == NIL_ID || !self.definitions.contains_key(&def_id) {
                return Err(BlockError::new(
                    BlockErrorCode::UnknownDefinition,
                    "CreateUniqueBlock: instance references an unknown block definition",
                ));
            }
            match expected_def_id {
                None => expected_def_id = Some(def_id),
                Some(first) if first == def_id => {}
                Some(_) => {
                    return Err(BlockError::new(
                        BlockErrorCode::MixedDefinitions,
                        "CreateUniqueBlock: all selected instances must share the same block definition",
                    ));
                }
            }
            deduped.push(id);
        }

        let source_def_id = expected_def_id.ok_or_else(|| {
            BlockError::new(
                BlockErrorCode::EmptySelection,
                "CreateUniqueBlock: select at least one block instance",
            )
        })?;
        let source_def = self.definitions.get(&source_def_id).ok_or_else(|| {
            BlockError::new(
                BlockErrorCode::UnknownDefinition,
                "CreateUniqueBlock: source block definition was not found",
            )
        })?;

        let new_name = match requested_name {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.len() > MAX_NAME_BYTES {
                    return Err(BlockError::new(
                        BlockErrorCode::InvalidName,
                        "CreateUniqueBlock: definition name must be non-empty and within the byte limit",
                    ));
                }
                if self.names_lower.contains_key(&trimmed.to_lowercase()) {
                    return Err(BlockError::new(
                        BlockErrorCode::DuplicateDefinitionName,
                        "CreateUniqueBlock: a block definition with that name already exists",
                    ));
                }
                trimmed.to_owned()
            }
            None => self.next_unique_definition_name(&source_def.name)?,
        };

        let next_revision = self.revision.checked_add(1).ok_or_else(|| {
            BlockError::new(BlockErrorCode::LimitExceeded, "document revision overflow")
        })?;

        let created_def = BlockDefinition {
            id: new_def_id,
            name: new_name.clone(),
            description: source_def.description.clone(),
            base_point: source_def.base_point,
            member_descriptors: source_def.member_descriptors.clone(),
        };

        self.names_lower.insert(new_name.to_lowercase(), new_def_id);
        self.definitions.insert(new_def_id, created_def.clone());

        for &id in &deduped {
            if let Some(obj) = self.objects.get_mut(&id) {
                if let ObjectPayload::BlockInstance { definition_id, .. } = &mut obj.payload {
                    *definition_id = new_def_id;
                }
            }
        }

        self.undo_stack.push(BlockUndoRecord {
            source_definition_id: source_def_id,
            created_definition: created_def,
            retargeted_instance_ids: deduped.clone(),
        });
        self.redo_stack.clear();
        self.revision = next_revision;

        let source_remaining_use_count = self.definition_use_count(source_def_id);
        let new_use_count = self.definition_use_count(new_def_id);

        Ok(CreateUniqueBlockResult {
            source_definition_id: source_def_id,
            new_definition_id: new_def_id,
            new_definition_name: new_name,
            retargeted_instance_ids: deduped,
            source_remaining_use_count,
            new_use_count,
        })
    }

    /// Undoes the most recent `create_unique_block` commit in one step.
    pub fn undo(&mut self) -> Result<BlockUndoRecord, BlockError> {
        let Some(record) = self.undo_stack.last() else {
            return Err(BlockError::new(
                BlockErrorCode::NothingToUndo,
                "Nothing to undo",
            ));
        };
        let retargeted: BTreeSet<ObjectId> =
            record.retargeted_instance_ids.iter().copied().collect();
        let created_id = record.created_definition.id;
        let has_extra_refs = self.objects.iter().any(|(obj_id, obj)| {
            !retargeted.contains(obj_id)
                && matches!(
                    obj.payload,
                    ObjectPayload::BlockInstance { definition_id, .. } if definition_id == created_id
                )
        });
        if has_extra_refs {
            return Err(BlockError::new(
                BlockErrorCode::DefinitionInUse,
                "Cannot undo CreateUniqueBlock while additional instances reference the created definition",
            ));
        }
        let Some(record) = self.undo_stack.pop() else {
            return Err(BlockError::new(
                BlockErrorCode::NothingToUndo,
                "Nothing to undo",
            ));
        };
        let next_revision = self.revision.checked_add(1).unwrap_or(self.revision);
        for &id in &record.retargeted_instance_ids {
            if let Some(obj) = self.objects.get_mut(&id) {
                if let ObjectPayload::BlockInstance { definition_id, .. } = &mut obj.payload {
                    *definition_id = record.source_definition_id;
                }
            }
        }
        self.names_lower
            .remove(&record.created_definition.name.to_lowercase());
        self.definitions.remove(&record.created_definition.id);
        self.redo_stack.push(record.clone());
        self.revision = next_revision;
        Ok(record)
    }

    /// Redoes the most recently undone `create_unique_block` commit in one step.
    pub fn redo(&mut self) -> Result<BlockUndoRecord, BlockError> {
        let Some(record) = self.redo_stack.last() else {
            return Err(BlockError::new(
                BlockErrorCode::NothingToRedo,
                "Nothing to redo.",
            ));
        };
        if self.definitions.len() >= MAX_DEFINITIONS {
            return Err(BlockError::new(
                BlockErrorCode::LimitExceeded,
                "block definition table limit exceeded",
            ));
        }
        let created_id = record.created_definition.id;
        if self.definitions.contains_key(&created_id) || self.objects.values().any(|obj| {
            matches!(
                obj.payload,
                ObjectPayload::BlockInstance { definition_id, .. } if definition_id == created_id
            )
        }) {
            return Err(BlockError::new(
                BlockErrorCode::DuplicateDefinitionId,
                "Cannot redo CreateUniqueBlock: created definition ID is already in use",
            ));
        }
        let created_lower = record.created_definition.name.to_lowercase();
        if self.names_lower.contains_key(&created_lower) {
            return Err(BlockError::new(
                BlockErrorCode::DuplicateDefinitionName,
                "Cannot redo CreateUniqueBlock: created definition name is already in use",
            ));
        }
        let Some(record) = self.redo_stack.pop() else {
            return Err(BlockError::new(
                BlockErrorCode::NothingToRedo,
                "Nothing to redo.",
            ));
        };
        let next_revision = self.revision.checked_add(1).unwrap_or(self.revision);
        self.names_lower
            .insert(created_lower, record.created_definition.id);
        self.definitions.insert(
            record.created_definition.id,
            record.created_definition.clone(),
        );
        for &id in &record.retargeted_instance_ids {
            if let Some(obj) = self.objects.get_mut(&id) {
                if let ObjectPayload::BlockInstance { definition_id, .. } = &mut obj.payload {
                    *definition_id = record.created_definition.id;
                }
            }
        }
        self.undo_stack.push(record.clone());
        self.revision = next_revision;
        Ok(record)
    }
}
