// SPDX-License-Identifier: GPL-3.0-or-later

//! Pure-Rust block definition/instance table and `BlockManager` query/action engine (#987).
//!
//! Uses deterministic ordered maps and sets (`BTreeMap`/`BTreeSet`) with no randomly
//! seeded collections so builds remain reproducible across Linux and Windows targets.
//!
//! All mutating actions (`Rename`, `Delete`, `Duplicate`, `PurgeUnused`) execute in a
//! single Undo step, preserve original IDs across Undo/Redo, and never touch analytic
//! master geometry records.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Stable 16-byte block definition identifier. All-zero is invalid.
pub type DefinitionId = [u8; 16];

/// Stable 16-byte document object or instance identifier. All-zero is invalid.
pub type ObjectId = [u8; 16];

/// All-zero nil identifier sentinel.
pub const NIL_ID: [u8; 16] = [0u8; 16];

/// Maximum supported block nesting depth to bound traversal deterministically.
pub const MAX_NESTING_DEPTH: usize = 256;

/// Kind of geometric member inside a block definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MemberGeometryKind {
    Curve,
    Surface,
    Polysurface,
    Solid,
    Mesh,
    Point,
    Annotation,
    Other,
}

impl MemberGeometryKind {
    /// Human-readable category label for member breakdowns.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Curve => "Curve",
            Self::Surface => "Surface",
            Self::Polysurface => "Polysurface",
            Self::Solid => "Solid",
            Self::Mesh => "Mesh",
            Self::Point => "Point",
            Self::Annotation => "Annotation",
            Self::Other => "Other",
        }
    }
}

/// What a block definition member represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BlockMemberKind {
    /// A geometric object belonging to the definition.
    Geometry(MemberGeometryKind),
    /// A nested reference to another block definition.
    NestedInstance { definition_id: DefinitionId },
}

/// One member item owned by a [`BlockDefinition`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockMember {
    pub object_id: ObjectId,
    pub kind: BlockMemberKind,
    pub layer: String,
    pub name: String,
}

/// A reusable block definition in the document table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockDefinition {
    pub id: DefinitionId,
    pub name: String,
    pub description: String,
    pub url: String,
    pub members: Vec<BlockMember>,
}

/// A top-level placed block instance in model space.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockInstance {
    pub id: ObjectId,
    pub definition_id: DefinitionId,
    pub name: String,
    pub layer: String,
    pub visible: bool,
    pub locked: bool,
    pub transform: [f64; 16],
}

/// An exact analytic master geometry record stored independently in the document.
///
/// `BlockManager` queries and actions must never modify or delete analytic masters.
#[derive(Clone, Debug, PartialEq)]
pub struct AnalyticMaster {
    pub id: ObjectId,
    pub kind: MemberGeometryKind,
    pub recipe_digest: [u8; 32],
}

/// Query and filter parameters for the `BlockManager` panel table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockManagerQuery {
    /// Case-insensitive wildcard search (`*` = 0+ chars, `?` = 1 char).
    /// Empty string matches every definition.
    pub search: String,
    /// When `true`, include definitions with `total_instances == 0`.
    pub show_unused: bool,
    /// When `true`, include purely nested definitions (`top_level_instances == 0`
    /// while referenced inside another definition) and populate per-row nested member summaries.
    pub show_nested_members: bool,
}

impl Default for BlockManagerQuery {
    fn default() -> Self {
        Self {
            search: String::new(),
            show_unused: true,
            show_nested_members: true,
        }
    }
}

/// Summary of one nested child definition inside a parent definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NestedMemberUsage {
    pub definition_id: DefinitionId,
    pub name: String,
    pub count: usize,
}

/// Summary of one parent definition that nests a given child definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NestedParentUsage {
    pub definition_id: DefinitionId,
    pub name: String,
    pub occurrences_in_parent: usize,
}

/// One row displayed in the `BlockManager` table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockManagerRow {
    pub definition_id: DefinitionId,
    pub name: String,
    pub top_level_instances: usize,
    pub nested_instances: usize,
    pub total_instances: usize,
    pub member_count: usize,
    pub is_unused: bool,
    pub is_nested_in_other: bool,
    pub nested_members: Vec<NestedMemberUsage>,
}

/// Detailed definition summary returned by `BlockManagerAction::Info`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinitionInfo {
    pub definition_id: DefinitionId,
    pub name: String,
    pub description: String,
    pub url: String,
    pub top_level_instances: usize,
    pub nested_instances: usize,
    pub total_instances: usize,
    pub member_count: usize,
    pub geometry_member_count: usize,
    pub nested_member_count: usize,
    pub member_breakdown: BTreeMap<String, usize>,
    pub nested_members: Vec<NestedMemberUsage>,
    pub nested_in_parents: Vec<NestedParentUsage>,
    pub is_unused: bool,
}

/// Actions supported by `BlockManager`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockManagerAction {
    /// Select all visible, unlocked top-level instances of the definition.
    SelectInstances { definition_id: DefinitionId },
    /// Emit an insert intent for the definition.
    Insert { definition_id: DefinitionId },
    /// Rename the definition (refuses empty or case-insensitive duplicate names).
    Rename {
        definition_id: DefinitionId,
        new_name: String,
    },
    /// Delete the definition and its top-level instances in one Undo step.
    /// Refuses if the definition is nested inside another definition.
    Delete { definition_id: DefinitionId },
    /// Clone the definition with an optional explicit name or auto-generated unique name.
    Duplicate {
        definition_id: DefinitionId,
        new_name: Option<String>,
    },
    /// Inspect detailed definition metadata, counts, and nesting relationships.
    Info { definition_id: DefinitionId },
    /// Remove all unused definitions (not placed and not nested in any remaining definition)
    /// in one Undo step using fixed-point pruning.
    PurgeUnused,
}

/// Outcome returned by executing a [`BlockManagerAction`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockActionOutcome {
    InstancesSelected {
        definition_id: DefinitionId,
        definition_name: String,
        selected_instance_ids: Vec<ObjectId>,
        skipped_hidden: usize,
        skipped_locked: usize,
    },
    InsertIntent {
        definition_id: DefinitionId,
        definition_name: String,
    },
    Renamed {
        definition_id: DefinitionId,
        old_name: String,
        new_name: String,
    },
    Deleted {
        definition_id: DefinitionId,
        definition_name: String,
        deleted_instance_ids: Vec<ObjectId>,
    },
    Duplicated {
        source_definition_id: DefinitionId,
        new_definition_id: DefinitionId,
        new_name: String,
    },
    Info(DefinitionInfo),
    PurgedUnused {
        purged_definitions: Vec<(DefinitionId, String)>,
    },
    NoChange {
        reason: String,
    },
}

/// Typed errors emitted by `BlockDocument` and `BlockManager`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockError {
    InvalidIdentity(&'static str),
    DuplicateId(&'static str),
    DefinitionNotFound(DefinitionId),
    MissingNestedDefinition {
        parent_id: DefinitionId,
        missing_child_id: DefinitionId,
    },
    EmptyName,
    DuplicateName {
        name: String,
    },
    DefinitionIsNested {
        target_id: DefinitionId,
        target_name: String,
        containing_definitions: Vec<String>,
    },
    CyclicNesting {
        cycle: Vec<String>,
    },
    CountOverflow,
    NonFiniteTransform,
    NothingToUndo,
    NothingToRedo,
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentity(msg) | Self::DuplicateId(msg) => write!(f, "{msg}"),
            Self::DefinitionNotFound(_) => write!(f, "BlockManager: block definition not found"),
            Self::MissingNestedDefinition { .. } => {
                write!(f, "BlockManager: nested block definition is missing")
            }
            Self::EmptyName => write!(f, "BlockManager: block definition name cannot be empty"),
            Self::DuplicateName { name } => {
                write!(
                    f,
                    "BlockManager: a block definition named '{name}' already exists"
                )
            }
            Self::DefinitionIsNested {
                target_name,
                containing_definitions,
                ..
            } => {
                write!(
                    f,
                    "BlockManager: cannot delete '{target_name}' because it is nested inside: {}",
                    containing_definitions.join(", ")
                )
            }
            Self::CyclicNesting { cycle } => {
                write!(
                    f,
                    "BlockManager: cyclic block nesting detected ({})",
                    cycle.join(" -> ")
                )
            }
            Self::CountOverflow => write!(f, "BlockManager: instance count overflow"),
            Self::NonFiniteTransform => {
                write!(
                    f,
                    "BlockManager: block instance transform contains non-finite value"
                )
            }
            Self::NothingToUndo => write!(f, "Nothing to undo"),
            Self::NothingToRedo => write!(f, "Nothing to redo."),
        }
    }
}

impl std::error::Error for BlockError {}

#[derive(Clone, Debug, PartialEq)]
struct DocumentSnapshot {
    definitions: BTreeMap<DefinitionId, BlockDefinition>,
    top_level_instances: BTreeMap<ObjectId, BlockInstance>,
    selected_ids: BTreeSet<ObjectId>,
    next_id_seq: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct UndoEntry {
    label: String,
    before: DocumentSnapshot,
    after: DocumentSnapshot,
}

/// Pure-Rust block document state supporting queries, actions, and single-step Undo/Redo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockDocument {
    definitions: BTreeMap<DefinitionId, BlockDefinition>,
    top_level_instances: BTreeMap<ObjectId, BlockInstance>,
    selected_ids: BTreeSet<ObjectId>,
    analytic_masters: BTreeMap<ObjectId, AnalyticMaster>,
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    next_id_seq: u64,
}

impl BlockDocument {
    /// Create an empty block document.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an exact analytic master record (read-only witness for `BlockManager` isolation).
    pub fn insert_analytic_master(&mut self, master: AnalyticMaster) -> Result<(), BlockError> {
        if master.id == NIL_ID {
            return Err(BlockError::InvalidIdentity(
                "analytic master ID must not be nil",
            ));
        }
        if self.analytic_masters.contains_key(&master.id) {
            return Err(BlockError::DuplicateId("duplicate analytic master ID"));
        }
        self.analytic_masters.insert(master.id, master);
        Ok(())
    }

    /// Read-only view of stored analytic masters.
    pub fn analytic_masters(&self) -> &BTreeMap<ObjectId, AnalyticMaster> {
        &self.analytic_masters
    }

    /// Insert a block definition directly into the document fixture/table.
    pub fn add_definition(&mut self, definition: BlockDefinition) -> Result<(), BlockError> {
        if definition.id == NIL_ID {
            return Err(BlockError::InvalidIdentity(
                "block definition ID must not be nil",
            ));
        }
        if self.definitions.contains_key(&definition.id) {
            return Err(BlockError::DuplicateId("duplicate block definition ID"));
        }
        let trimmed = definition.name.trim().to_string();
        if trimmed.is_empty() {
            return Err(BlockError::EmptyName);
        }
        let lower = trimmed.to_lowercase();
        if self
            .definitions
            .values()
            .any(|existing| existing.name.trim().to_lowercase() == lower)
        {
            return Err(BlockError::DuplicateName { name: trimmed });
        }
        for member in &definition.members {
            if member.object_id == NIL_ID {
                return Err(BlockError::InvalidIdentity(
                    "block member ID must not be nil",
                ));
            }
            if let BlockMemberKind::NestedInstance { definition_id } = member.kind {
                if definition_id == definition.id {
                    return Err(BlockError::CyclicNesting {
                        cycle: vec![trimmed.clone(), trimmed],
                    });
                }
                if !self.definitions.contains_key(&definition_id) {
                    return Err(BlockError::MissingNestedDefinition {
                        parent_id: definition.id,
                        missing_child_id: definition_id,
                    });
                }
            }
        }
        let mut stored = definition;
        stored.name = trimmed;
        self.definitions.insert(stored.id, stored);
        Ok(())
    }

    /// Insert a top-level block instance directly into the document fixture/table.
    pub fn add_instance(&mut self, instance: BlockInstance) -> Result<(), BlockError> {
        if instance.id == NIL_ID || instance.definition_id == NIL_ID {
            return Err(BlockError::InvalidIdentity(
                "block instance ID and definition ID must not be nil",
            ));
        }
        if self.top_level_instances.contains_key(&instance.id) {
            return Err(BlockError::DuplicateId("duplicate block instance ID"));
        }
        if !self.definitions.contains_key(&instance.definition_id) {
            return Err(BlockError::DefinitionNotFound(instance.definition_id));
        }
        if !instance.transform.iter().all(|v| v.is_finite()) {
            return Err(BlockError::NonFiniteTransform);
        }
        self.top_level_instances.insert(instance.id, instance);
        Ok(())
    }

    /// Read-only access to stored definitions keyed by [`DefinitionId`].
    pub fn definitions(&self) -> &BTreeMap<DefinitionId, BlockDefinition> {
        &self.definitions
    }

    /// Read-only access to stored top-level block instances keyed by [`ObjectId`].
    pub fn top_level_instances(&self) -> &BTreeMap<ObjectId, BlockInstance> {
        &self.top_level_instances
    }

    /// Currently selected top-level instance IDs.
    pub fn selected_ids(&self) -> &BTreeSet<ObjectId> {
        &self.selected_ids
    }

    /// Number of recorded Undo steps.
    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    /// Number of available Redo steps.
    pub fn redo_depth(&self) -> usize {
        self.redo_stack.len()
    }

    /// Undo the most recent mutating `BlockManager` action.
    pub fn undo(&mut self) -> Result<String, BlockError> {
        let entry = self.undo_stack.pop().ok_or(BlockError::NothingToUndo)?;
        self.apply_snapshot(&entry.before);
        let label = entry.label.clone();
        self.redo_stack.push(entry);
        Ok(label)
    }

    /// Redo the most recently undone mutating `BlockManager` action.
    pub fn redo(&mut self) -> Result<String, BlockError> {
        let entry = self.redo_stack.pop().ok_or(BlockError::NothingToRedo)?;
        self.apply_snapshot(&entry.after);
        let label = entry.label.clone();
        self.undo_stack.push(entry);
        Ok(label)
    }

    /// Query `BlockManager` rows sorted by natural name ordering and filtered by `query`.
    pub fn query(&self, query: &BlockManagerQuery) -> Result<Vec<BlockManagerRow>, BlockError> {
        let stats = self.compute_stats()?;
        let mut rows = Vec::new();
        for (def_id, def) in &self.definitions {
            let Some(stat) = stats.get(def_id) else {
                continue;
            };
            let is_unused = stat.total_instances == 0;
            if !query.show_unused && is_unused {
                continue;
            }
            let is_nested_only =
                stat.top_level_instances == 0 && !stat.nested_in_parents.is_empty();
            if !query.show_nested_members && is_nested_only {
                continue;
            }
            if !query.search.is_empty()
                && !wildcard_match_case_insensitive(&query.search, &def.name)
            {
                continue;
            }
            let nested_members = if query.show_nested_members {
                stat.nested_members.clone()
            } else {
                Vec::new()
            };
            rows.push(BlockManagerRow {
                definition_id: *def_id,
                name: def.name.clone(),
                top_level_instances: stat.top_level_instances,
                nested_instances: stat.nested_instances,
                total_instances: stat.total_instances,
                member_count: def.members.len(),
                is_unused,
                is_nested_in_other: !stat.nested_in_parents.is_empty(),
                nested_members,
            });
        }
        rows.sort_by(|a, b| {
            natural_cmp(&a.name, &b.name).then_with(|| a.definition_id.cmp(&b.definition_id))
        });
        Ok(rows)
    }

    /// Compute detailed [`DefinitionInfo`] for a single definition.
    pub fn definition_info(
        &self,
        definition_id: DefinitionId,
    ) -> Result<DefinitionInfo, BlockError> {
        let def = self
            .definitions
            .get(&definition_id)
            .ok_or(BlockError::DefinitionNotFound(definition_id))?;
        let stats = self.compute_stats()?;
        let stat = stats
            .get(&definition_id)
            .ok_or(BlockError::DefinitionNotFound(definition_id))?;

        let mut geometry_member_count = 0usize;
        let mut nested_member_count = 0usize;
        let mut member_breakdown: BTreeMap<String, usize> = BTreeMap::new();
        for member in &def.members {
            let label = match member.kind {
                BlockMemberKind::Geometry(kind) => {
                    geometry_member_count = geometry_member_count
                        .checked_add(1)
                        .ok_or(BlockError::CountOverflow)?;
                    kind.label().to_string()
                }
                BlockMemberKind::NestedInstance {
                    definition_id: child_id,
                } => {
                    nested_member_count = nested_member_count
                        .checked_add(1)
                        .ok_or(BlockError::CountOverflow)?;
                    let child_name = self
                        .definitions
                        .get(&child_id)
                        .map(|d| d.name.as_str())
                        .unwrap_or("Unknown");
                    format!("NestedBlock ({child_name})")
                }
            };
            let entry = member_breakdown.entry(label).or_insert(0);
            *entry = entry.checked_add(1).ok_or(BlockError::CountOverflow)?;
        }

        Ok(DefinitionInfo {
            definition_id: def.id,
            name: def.name.clone(),
            description: def.description.clone(),
            url: def.url.clone(),
            top_level_instances: stat.top_level_instances,
            nested_instances: stat.nested_instances,
            total_instances: stat.total_instances,
            member_count: def.members.len(),
            geometry_member_count,
            nested_member_count,
            member_breakdown,
            nested_members: stat.nested_members.clone(),
            nested_in_parents: stat.nested_in_parents.clone(),
            is_unused: stat.total_instances == 0,
        })
    }

    /// Execute a [`BlockManagerAction`] against this document.
    pub fn execute(
        &mut self,
        action: BlockManagerAction,
    ) -> Result<BlockActionOutcome, BlockError> {
        match action {
            BlockManagerAction::SelectInstances { definition_id } => {
                let def = self
                    .definitions
                    .get(&definition_id)
                    .ok_or(BlockError::DefinitionNotFound(definition_id))?;
                let mut selected_instance_ids = Vec::new();
                let mut skipped_hidden = 0usize;
                let mut skipped_locked = 0usize;
                for inst in self.top_level_instances.values() {
                    if inst.definition_id != definition_id {
                        continue;
                    }
                    if !inst.visible {
                        skipped_hidden = skipped_hidden
                            .checked_add(1)
                            .ok_or(BlockError::CountOverflow)?;
                        continue;
                    }
                    if inst.locked {
                        skipped_locked = skipped_locked
                            .checked_add(1)
                            .ok_or(BlockError::CountOverflow)?;
                        continue;
                    }
                    selected_instance_ids.push(inst.id);
                }
                self.selected_ids.clear();
                for id in &selected_instance_ids {
                    self.selected_ids.insert(*id);
                }
                Ok(BlockActionOutcome::InstancesSelected {
                    definition_id,
                    definition_name: def.name.clone(),
                    selected_instance_ids,
                    skipped_hidden,
                    skipped_locked,
                })
            }
            BlockManagerAction::Insert { definition_id } => {
                let def = self
                    .definitions
                    .get(&definition_id)
                    .ok_or(BlockError::DefinitionNotFound(definition_id))?;
                Ok(BlockActionOutcome::InsertIntent {
                    definition_id,
                    definition_name: def.name.clone(),
                })
            }
            BlockManagerAction::Info { definition_id } => {
                let info = self.definition_info(definition_id)?;
                Ok(BlockActionOutcome::Info(info))
            }
            BlockManagerAction::Rename {
                definition_id,
                new_name,
            } => self.rename_definition(definition_id, &new_name),
            BlockManagerAction::Delete { definition_id } => self.delete_definition(definition_id),
            BlockManagerAction::Duplicate {
                definition_id,
                new_name,
            } => self.duplicate_definition(definition_id, new_name.as_deref()),
            BlockManagerAction::PurgeUnused => self.purge_unused(),
        }
    }

    fn snapshot(&self) -> DocumentSnapshot {
        DocumentSnapshot {
            definitions: self.definitions.clone(),
            top_level_instances: self.top_level_instances.clone(),
            selected_ids: self.selected_ids.clone(),
            next_id_seq: self.next_id_seq,
        }
    }

    fn apply_snapshot(&mut self, snapshot: &DocumentSnapshot) {
        self.definitions = snapshot.definitions.clone();
        self.top_level_instances = snapshot.top_level_instances.clone();
        self.selected_ids = snapshot.selected_ids.clone();
        self.next_id_seq = snapshot.next_id_seq;
    }

    fn push_undo(&mut self, label: impl Into<String>, before: DocumentSnapshot) {
        let after = self.snapshot();
        self.undo_stack.push(UndoEntry {
            label: label.into(),
            before,
            after,
        });
        self.redo_stack.clear();
    }

    fn rename_definition(
        &mut self,
        definition_id: DefinitionId,
        raw_name: &str,
    ) -> Result<BlockActionOutcome, BlockError> {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() {
            return Err(BlockError::EmptyName);
        }
        let current = self
            .definitions
            .get(&definition_id)
            .ok_or(BlockError::DefinitionNotFound(definition_id))?
            .name
            .clone();
        let target_lower = trimmed.to_lowercase();
        for (other_id, other_def) in &self.definitions {
            if *other_id != definition_id && other_def.name.trim().to_lowercase() == target_lower {
                return Err(BlockError::DuplicateName {
                    name: other_def.name.clone(),
                });
            }
        }
        if current == trimmed {
            return Ok(BlockActionOutcome::NoChange {
                reason: "Block definition name is unchanged".to_string(),
            });
        }
        let before = self.snapshot();
        if let Some(def) = self.definitions.get_mut(&definition_id) {
            def.name = trimmed.to_string();
        }
        self.push_undo(format!("Rename block {current}"), before);
        Ok(BlockActionOutcome::Renamed {
            definition_id,
            old_name: current,
            new_name: trimmed.to_string(),
        })
    }

    fn delete_definition(
        &mut self,
        definition_id: DefinitionId,
    ) -> Result<BlockActionOutcome, BlockError> {
        let target_name = self
            .definitions
            .get(&definition_id)
            .ok_or(BlockError::DefinitionNotFound(definition_id))?
            .name
            .clone();
        let stats = self.compute_stats()?;
        if let Some(stat) = stats.get(&definition_id) {
            if !stat.nested_in_parents.is_empty() {
                let containing_definitions = stat
                    .nested_in_parents
                    .iter()
                    .map(|p| p.name.clone())
                    .collect();
                return Err(BlockError::DefinitionIsNested {
                    target_id: definition_id,
                    target_name,
                    containing_definitions,
                });
            }
        }

        let before = self.snapshot();
        let mut deleted_instance_ids = Vec::new();
        for (inst_id, inst) in &self.top_level_instances {
            if inst.definition_id == definition_id {
                deleted_instance_ids.push(*inst_id);
            }
        }
        for inst_id in &deleted_instance_ids {
            self.top_level_instances.remove(inst_id);
            self.selected_ids.remove(inst_id);
        }
        self.definitions.remove(&definition_id);
        self.push_undo(format!("Delete block {target_name}"), before);
        Ok(BlockActionOutcome::Deleted {
            definition_id,
            definition_name: target_name,
            deleted_instance_ids,
        })
    }

    fn duplicate_definition(
        &mut self,
        definition_id: DefinitionId,
        requested_name: Option<&str>,
    ) -> Result<BlockActionOutcome, BlockError> {
        let source = self
            .definitions
            .get(&definition_id)
            .ok_or(BlockError::DefinitionNotFound(definition_id))?
            .clone();
        let existing_lower: BTreeSet<String> = self
            .definitions
            .values()
            .map(|d| d.name.trim().to_lowercase())
            .collect();

        let new_name = match requested_name {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(BlockError::EmptyName);
                }
                if existing_lower.contains(&trimmed.to_lowercase()) {
                    return Err(BlockError::DuplicateName {
                        name: trimmed.to_string(),
                    });
                }
                trimmed.to_string()
            }
            None => unique_duplicate_name(&source.name, &existing_lower),
        };

        let before = self.snapshot();
        let new_definition_id = self.allocate_definition_id()?;
        let mut cloned_members = Vec::with_capacity(source.members.len());
        for member in &source.members {
            let new_obj_id = self.allocate_object_id()?;
            cloned_members.push(BlockMember {
                object_id: new_obj_id,
                kind: member.kind,
                layer: member.layer.clone(),
                name: member.name.clone(),
            });
        }
        self.definitions.insert(
            new_definition_id,
            BlockDefinition {
                id: new_definition_id,
                name: new_name.clone(),
                description: source.description,
                url: source.url,
                members: cloned_members,
            },
        );
        self.push_undo(format!("Duplicate block {}", source.name), before);
        Ok(BlockActionOutcome::Duplicated {
            source_definition_id: definition_id,
            new_definition_id,
            new_name,
        })
    }

    /// Fixed-point purge: repeatedly removes definitions with `total_instances == 0`
    /// that are not nested inside any remaining definition, recording everything in ONE Undo step.
    fn purge_unused(&mut self) -> Result<BlockActionOutcome, BlockError> {
        let stats = self.compute_stats()?;
        let mut remaining_unused: BTreeSet<DefinitionId> = stats
            .iter()
            .filter_map(|(id, stat)| (stat.total_instances == 0).then_some(*id))
            .collect();

        if remaining_unused.is_empty() {
            return Ok(BlockActionOutcome::NoChange {
                reason: "No unused block definitions to purge".to_string(),
            });
        }

        // Fixed-point loop: if Outer is unused and only contains Inner (also unused),
        // removing Outer first frees Inner to be purged in the next iteration, all in one Undo step.
        let mut active_defs: BTreeSet<DefinitionId> = self.definitions.keys().copied().collect();
        let mut to_purge: Vec<(DefinitionId, String)> = Vec::new();
        loop {
            let mut nested_children: BTreeSet<DefinitionId> = BTreeSet::new();
            for def_id in &active_defs {
                if let Some(def) = self.definitions.get(def_id) {
                    for member in &def.members {
                        if let BlockMemberKind::NestedInstance {
                            definition_id: child_id,
                        } = member.kind
                        {
                            nested_children.insert(child_id);
                        }
                    }
                }
            }
            let mut pass_removed = Vec::new();
            for &def_id in &remaining_unused {
                if !nested_children.contains(&def_id) {
                    pass_removed.push(def_id);
                }
            }
            if pass_removed.is_empty() {
                break;
            }
            for def_id in pass_removed {
                remaining_unused.remove(&def_id);
                active_defs.remove(&def_id);
                if let Some(def) = self.definitions.get(&def_id) {
                    to_purge.push((def_id, def.name.clone()));
                }
            }
        }

        if to_purge.is_empty() {
            return Ok(BlockActionOutcome::NoChange {
                reason: "No unused block definitions to purge".to_string(),
            });
        }

        to_purge.sort_by(|a, b| natural_cmp(&a.1, &b.1).then_with(|| a.0.cmp(&b.0)));

        let before = self.snapshot();
        for (def_id, _) in &to_purge {
            self.definitions.remove(def_id);
        }
        self.push_undo("Purge unused blocks", before);
        Ok(BlockActionOutcome::PurgedUnused {
            purged_definitions: to_purge,
        })
    }

    fn allocate_definition_id(&mut self) -> Result<DefinitionId, BlockError> {
        loop {
            self.next_id_seq = self
                .next_id_seq
                .checked_add(1)
                .ok_or(BlockError::CountOverflow)?;
            let mut id = [0u8; 16];
            id[0] = 0xBD;
            id[8..16].copy_from_slice(&self.next_id_seq.to_be_bytes());
            if id != NIL_ID && !self.definitions.contains_key(&id) {
                return Ok(id);
            }
        }
    }

    fn allocate_object_id(&mut self) -> Result<ObjectId, BlockError> {
        loop {
            self.next_id_seq = self
                .next_id_seq
                .checked_add(1)
                .ok_or(BlockError::CountOverflow)?;
            let mut id = [0u8; 16];
            id[0] = 0xBE;
            id[8..16].copy_from_slice(&self.next_id_seq.to_be_bytes());
            if id != NIL_ID && !self.top_level_instances.contains_key(&id) {
                let used_by_member = self
                    .definitions
                    .values()
                    .any(|def| def.members.iter().any(|m| m.object_id == id));
                if !used_by_member && !self.analytic_masters.contains_key(&id) {
                    return Ok(id);
                }
            }
        }
    }

    fn compute_stats(&self) -> Result<BTreeMap<DefinitionId, DefinitionStats>, BlockError> {
        let mut top_level_counts: BTreeMap<DefinitionId, usize> = BTreeMap::new();
        for inst in self.top_level_instances.values() {
            if !self.definitions.contains_key(&inst.definition_id) {
                return Err(BlockError::DefinitionNotFound(inst.definition_id));
            }
            let entry = top_level_counts.entry(inst.definition_id).or_insert(0);
            *entry = entry.checked_add(1).ok_or(BlockError::CountOverflow)?;
        }

        // Direct parent -> { child -> multiplicity } and reverse parent references.
        let mut children_by_parent: BTreeMap<DefinitionId, BTreeMap<DefinitionId, usize>> =
            BTreeMap::new();
        let mut parents_by_child: BTreeMap<DefinitionId, BTreeMap<DefinitionId, usize>> =
            BTreeMap::new();
        for (&parent_id, def) in &self.definitions {
            let mut children: BTreeMap<DefinitionId, usize> = BTreeMap::new();
            for member in &def.members {
                if let BlockMemberKind::NestedInstance {
                    definition_id: child_id,
                } = member.kind
                {
                    if !self.definitions.contains_key(&child_id) {
                        return Err(BlockError::MissingNestedDefinition {
                            parent_id,
                            missing_child_id: child_id,
                        });
                    }
                    let c_entry = children.entry(child_id).or_insert(0);
                    *c_entry = c_entry.checked_add(1).ok_or(BlockError::CountOverflow)?;
                    let p_entry = parents_by_child
                        .entry(child_id)
                        .or_default()
                        .entry(parent_id)
                        .or_insert(0);
                    *p_entry = p_entry.checked_add(1).ok_or(BlockError::CountOverflow)?;
                }
            }
            children_by_parent.insert(parent_id, children);
        }

        // Detect cycles and build topological order (parents before children).
        let topo_order = topological_sort_definitions(&self.definitions, &children_by_parent)?;

        let mut nested_counts: BTreeMap<DefinitionId, usize> = BTreeMap::new();
        let mut total_counts: BTreeMap<DefinitionId, usize> = BTreeMap::new();
        for &def_id in self.definitions.keys() {
            let top = top_level_counts.get(&def_id).copied().unwrap_or(0);
            nested_counts.insert(def_id, 0);
            total_counts.insert(def_id, top);
        }

        for parent_id in topo_order {
            let parent_total = total_counts.get(&parent_id).copied().unwrap_or(0);
            if let Some(children) = children_by_parent.get(&parent_id) {
                for (&child_id, &multiplicity) in children {
                    let added = parent_total
                        .checked_mul(multiplicity)
                        .ok_or(BlockError::CountOverflow)?;
                    let child_nested = nested_counts.get(&child_id).copied().unwrap_or(0);
                    let next_nested = child_nested
                        .checked_add(added)
                        .ok_or(BlockError::CountOverflow)?;
                    nested_counts.insert(child_id, next_nested);

                    let child_total = total_counts.get(&child_id).copied().unwrap_or(0);
                    let next_total = child_total
                        .checked_add(added)
                        .ok_or(BlockError::CountOverflow)?;
                    total_counts.insert(child_id, next_total);
                }
            }
        }

        let mut out = BTreeMap::new();
        for &def_id in self.definitions.keys() {
            let top_level_instances = top_level_counts.get(&def_id).copied().unwrap_or(0);
            let nested_instances = nested_counts.get(&def_id).copied().unwrap_or(0);
            let total_instances = total_counts.get(&def_id).copied().unwrap_or(0);

            let mut nested_members = Vec::new();
            if let Some(children) = children_by_parent.get(&def_id) {
                for (&child_id, &count) in children {
                    let name = self
                        .definitions
                        .get(&child_id)
                        .map(|d| d.name.clone())
                        .unwrap_or_default();
                    nested_members.push(NestedMemberUsage {
                        definition_id: child_id,
                        name,
                        count,
                    });
                }
                nested_members.sort_by(|a, b| {
                    natural_cmp(&a.name, &b.name)
                        .then_with(|| a.definition_id.cmp(&b.definition_id))
                });
            }

            let mut nested_in_parents = Vec::new();
            if let Some(parents) = parents_by_child.get(&def_id) {
                for (&parent_id, &occurrences_in_parent) in parents {
                    let name = self
                        .definitions
                        .get(&parent_id)
                        .map(|d| d.name.clone())
                        .unwrap_or_default();
                    nested_in_parents.push(NestedParentUsage {
                        definition_id: parent_id,
                        name,
                        occurrences_in_parent,
                    });
                }
                nested_in_parents.sort_by(|a, b| {
                    natural_cmp(&a.name, &b.name)
                        .then_with(|| a.definition_id.cmp(&b.definition_id))
                });
            }

            out.insert(
                def_id,
                DefinitionStats {
                    top_level_instances,
                    nested_instances,
                    total_instances,
                    nested_members,
                    nested_in_parents,
                },
            );
        }
        Ok(out)
    }
}

struct DefinitionStats {
    top_level_instances: usize,
    nested_instances: usize,
    total_instances: usize,
    nested_members: Vec<NestedMemberUsage>,
    nested_in_parents: Vec<NestedParentUsage>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitState {
    Visiting,
    Visited,
}

fn topological_sort_definitions(
    definitions: &BTreeMap<DefinitionId, BlockDefinition>,
    children_by_parent: &BTreeMap<DefinitionId, BTreeMap<DefinitionId, usize>>,
) -> Result<Vec<DefinitionId>, BlockError> {
    let mut state: BTreeMap<DefinitionId, VisitState> = BTreeMap::new();
    let mut post_order: Vec<DefinitionId> = Vec::with_capacity(definitions.len());

    for &start_id in definitions.keys() {
        if state.contains_key(&start_id) {
            continue;
        }
        // Iterative DFS to avoid recursion depth issues on deep hierarchies.
        let mut stack: Vec<(DefinitionId, usize, Vec<DefinitionId>)> = Vec::new();
        let mut active_path: Vec<DefinitionId> = Vec::new();
        state.insert(start_id, VisitState::Visiting);
        active_path.push(start_id);
        let initial_children: Vec<DefinitionId> = children_by_parent
            .get(&start_id)
            .map(|m| m.keys().copied().collect())
            .unwrap_or_default();
        stack.push((start_id, 0, initial_children));

        while !stack.is_empty() {
            if stack.len() > MAX_NESTING_DEPTH {
                let cycle = active_path
                    .iter()
                    .map(|id| {
                        definitions
                            .get(id)
                            .map(|d| d.name.clone())
                            .unwrap_or_else(|| "?".to_string())
                    })
                    .collect();
                return Err(BlockError::CyclicNesting { cycle });
            }
            let next_child = {
                let Some(top) = stack.last_mut() else {
                    break;
                };
                let child = top.2.get(top.1).copied();
                if child.is_some() {
                    top.1 += 1;
                }
                child
            };
            if let Some(child_id) = next_child {
                match state.get(&child_id).copied() {
                    Some(VisitState::Visiting) => {
                        let cycle_start = active_path
                            .iter()
                            .position(|id| *id == child_id)
                            .unwrap_or(0);
                        let mut cycle: Vec<String> = active_path
                            .get(cycle_start..)
                            .unwrap_or(&[])
                            .iter()
                            .map(|id| {
                                definitions
                                    .get(id)
                                    .map(|d| d.name.clone())
                                    .unwrap_or_else(|| "?".to_string())
                            })
                            .collect();
                        let end_name = definitions
                            .get(&child_id)
                            .map(|d| d.name.clone())
                            .unwrap_or_else(|| "?".to_string());
                        cycle.push(end_name);
                        return Err(BlockError::CyclicNesting { cycle });
                    }
                    Some(VisitState::Visited) => {}
                    None => {
                        state.insert(child_id, VisitState::Visiting);
                        active_path.push(child_id);
                        let next_children: Vec<DefinitionId> = children_by_parent
                            .get(&child_id)
                            .map(|m| m.keys().copied().collect())
                            .unwrap_or_default();
                        stack.push((child_id, 0, next_children));
                    }
                }
            } else if let Some((finished_id, _, _)) = stack.pop() {
                active_path.pop();
                state.insert(finished_id, VisitState::Visited);
                post_order.push(finished_id);
            }
        }
    }

    post_order.reverse();
    Ok(post_order)
}

fn unique_duplicate_name(base_name: &str, existing_lower: &BTreeSet<String>) -> String {
    let trimmed = base_name.trim();
    let candidate = format!("{trimmed} Copy");
    if !existing_lower.contains(&candidate.to_lowercase()) {
        return candidate;
    }
    let mut suffix = 2usize;
    loop {
        let numbered = format!("{trimmed} Copy {suffix}");
        if !existing_lower.contains(&numbered.to_lowercase()) {
            return numbered;
        }
        suffix = suffix.saturating_add(1);
    }
}

/// Natural sort comparison: ASCII digit runs are compared numerically (`1, 2, 3, 10`),
/// while non-digit chunks are compared case-insensitively; exact codepoint order breaks
/// ties only when two strings are completely equal case-insensitively.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let a_bytes = a.as_bytes();
    let b_bytes = b.as_bytes();
    let (mut ia, mut ib) = (0usize, 0usize);

    while let (Some(&ca), Some(&cb)) = (a_bytes.get(ia), b_bytes.get(ib)) {
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let start_a = ia;
            while a_bytes.get(ia).is_some_and(u8::is_ascii_digit) {
                ia += 1;
            }
            let start_b = ib;
            while b_bytes.get(ib).is_some_and(u8::is_ascii_digit) {
                ib += 1;
            }
            let run_a = a_bytes.get(start_a..ia).unwrap_or(&[]);
            let run_b = b_bytes.get(start_b..ib).unwrap_or(&[]);
            let ord = compare_numeric_runs(run_a, run_b);
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let mut sub_a = a.get(ia..).unwrap_or("").chars();
            let mut sub_b = b.get(ib..).unwrap_or("").chars();
            let (Some(cha), Some(chb)) = (sub_a.next(), sub_b.next()) else {
                break;
            };
            ia += cha.len_utf8();
            ib += chb.len_utf8();

            let ord = cha.to_lowercase().cmp(chb.to_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
        }
    }

    let rem_a = a_bytes.len().saturating_sub(ia);
    let rem_b = b_bytes.len().saturating_sub(ib);
    rem_a.cmp(&rem_b).then_with(|| a.cmp(b))
}

fn compare_numeric_runs(a: &[u8], b: &[u8]) -> Ordering {
    let sig_a = strip_leading_zeros(a);
    let sig_b = strip_leading_zeros(b);
    sig_a
        .len()
        .cmp(&sig_b.len())
        .then_with(|| sig_a.cmp(sig_b))
        .then_with(|| a.len().cmp(&b.len()))
}

fn strip_leading_zeros(mut digits: &[u8]) -> &[u8] {
    while let Some((&b'0', rest)) = digits.split_first() {
        digits = rest;
    }
    digits
}

/// Case-insensitive wildcard matcher (`*` matches 0+ chars, `?` matches 1 char).
///
/// Runs in worst-case `O(N * M)` time and `O(N + M)` space with zero exponential backtracking.
pub fn wildcard_match_case_insensitive(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let txt: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();

    let mut pi = 0usize;
    let mut ti = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while let Some(&tc) = txt.get(ti) {
        if let Some(&pc) = pat.get(pi) {
            if pc == '*' {
                star_pi = Some(pi);
                star_ti = ti;
                pi += 1;
                continue;
            }
            if pc == '?' || pc == tc {
                pi += 1;
                ti += 1;
                continue;
            }
        }
        if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pat.get(pi) == Some(&'*') {
        pi += 1;
    }
    pi == pat.len()
}
