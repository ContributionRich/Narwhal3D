// SPDX-License-Identifier: GPL-3.0-or-later

//! Pure-Rust deterministic block definition and instance table (`#1001`).
//!
//! Uses `BTreeMap` and `BTreeSet` for deterministic lookup and ordering across
//! platforms without randomly seeded std collections. Supports:
//!
//! - case-insensitive trimmed definition-name matching;
//! - multiple chosen definition names in a single query;
//! - pre-ticking definitions referenced by preselected top-level instances;
//! - top-level vs. nested instance distinction so only visible, unlocked,
//!   top-level instances are selected.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Stable 16-byte object identity. The all-zero value is nil and invalid.
pub type ObjectId = [u8; 16];

/// Stable 16-byte block definition identity. The all-zero value is nil and invalid.
pub type BlockDefinitionId = [u8; 16];

const NIL_ID: [u8; 16] = [0u8; 16];

/// Canonical block definition record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockDefinition {
    pub id: BlockDefinitionId,
    pub name: String,
}

/// Canonical block instance record.
///
/// Top-level instances placed in document model space have
/// `parent_definition_id: None`. Instances nested inside another block
/// definition carry `parent_definition_id: Some(parent_id)` and are never
/// directly selected by `SelBlockInstanceNamed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockInstance {
    pub id: ObjectId,
    pub definition_id: BlockDefinitionId,
    pub visible: bool,
    pub locked: bool,
    pub parent_definition_id: Option<BlockDefinitionId>,
}

impl BlockInstance {
    /// True when the instance resides at the document top level (not nested
    /// inside another block definition).
    pub const fn is_top_level(&self) -> bool {
        self.parent_definition_id.is_none()
    }

    /// True when the instance is visible, unlocked, and top-level.
    pub const fn is_selectable_top_level(&self) -> bool {
        self.visible && !self.locked && self.parent_definition_id.is_none()
    }
}

/// Definition entry formatted for interactive list presentation, including
/// whether preselected instances pre-tick this definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinitionChoice {
    pub id: BlockDefinitionId,
    pub name: String,
    pub pre_ticked: bool,
    pub selectable_instance_count: usize,
    pub total_top_level_instance_count: usize,
}

/// Deterministic result of querying block instances by definition name(s).
///
/// When any requested name is unknown (`!unknown_names.is_empty()`),
/// `selected_instance_ids` is guaranteed empty so partial subsets are never
/// silently selected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionQueryResult {
    pub matched_definition_ids: Vec<BlockDefinitionId>,
    pub matched_definition_names: Vec<String>,
    pub selected_instance_ids: Vec<ObjectId>,
    pub unknown_names: Vec<String>,
    pub skipped_hidden: usize,
    pub skipped_locked: usize,
    pub skipped_nested: usize,
}

/// Validation errors returned when constructing a [`BlockTable`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockTableError {
    NilDefinitionId,
    DuplicateDefinitionId(BlockDefinitionId),
    EmptyDefinitionName(BlockDefinitionId),
    DuplicateDefinitionName(String),
    NilInstanceId,
    DuplicateInstanceId(ObjectId),
    UnknownDefinitionForInstance {
        instance_id: ObjectId,
        definition_id: BlockDefinitionId,
    },
    UnknownParentDefinitionForInstance {
        instance_id: ObjectId,
        parent_definition_id: BlockDefinitionId,
    },
    SelfNestedInstance {
        instance_id: ObjectId,
        definition_id: BlockDefinitionId,
    },
}

impl fmt::Display for BlockTableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NilDefinitionId => write!(f, "block definition id must not be nil"),
            Self::DuplicateDefinitionId(_) => write!(f, "duplicate block definition id"),
            Self::EmptyDefinitionName(_) => write!(f, "block definition name must not be empty"),
            Self::DuplicateDefinitionName(name) => {
                write!(f, "duplicate block definition name: {name}")
            }
            Self::NilInstanceId => write!(f, "block instance id must not be nil"),
            Self::DuplicateInstanceId(_) => write!(f, "duplicate block instance id"),
            Self::UnknownDefinitionForInstance { .. } => {
                write!(f, "block instance references an unknown definition")
            }
            Self::UnknownParentDefinitionForInstance { .. } => {
                write!(
                    f,
                    "nested block instance references an unknown parent definition"
                )
            }
            Self::SelfNestedInstance { .. } => {
                write!(
                    f,
                    "block instance cannot be nested directly inside its own definition"
                )
            }
        }
    }
}

impl std::error::Error for BlockTableError {}

/// Trim Unicode whitespace and C0/file-separator whitespace consistent with
/// command-line name normalization.
pub fn normalize_definition_name(raw: &str) -> &str {
    raw.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// Case-folded key used for deterministic Unicode case-insensitive name matching.
pub fn fold_definition_name(raw: &str) -> String {
    let trimmed = normalize_definition_name(raw);
    let mut out = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        match ch {
            '\u{03C2}' => out.push('\u{03C3}'),
            '\u{017F}' => out.push('s'),
            '\u{00DF}' | '\u{1E9E}' => out.push_str("ss"),
            '\u{FB00}' => out.push_str("ff"),
            '\u{FB01}' => out.push_str("fi"),
            '\u{FB02}' => out.push_str("fl"),
            '\u{FB03}' => out.push_str("ffi"),
            '\u{FB04}' => out.push_str("ffl"),
            '\u{FB05}' | '\u{FB06}' => out.push_str("st"),
            _ => {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }
    out
}

/// Core name-matching predicate comparing a normalized folded definition name
/// against a normalized folded query name.
#[inline]
pub fn definition_name_matches_folded(definition_folded: &str, query_folded: &str) -> bool {
    definition_folded == query_folded
}

/// Validated, deterministic table of block definitions and instances.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockTable {
    definitions: Vec<BlockDefinition>,
    definition_index_by_id: BTreeMap<BlockDefinitionId, usize>,
    definition_index_by_folded_name: BTreeMap<String, usize>,
    instances: Vec<BlockInstance>,
    instance_index_by_id: BTreeMap<ObjectId, usize>,
}

impl BlockTable {
    /// Builds and validates a deterministic block definition/instance table.
    pub fn new(
        definitions: Vec<BlockDefinition>,
        instances: Vec<BlockInstance>,
    ) -> Result<Self, BlockTableError> {
        let mut definition_index_by_id = BTreeMap::new();
        let mut definition_index_by_folded_name = BTreeMap::new();

        for (idx, def) in definitions.iter().enumerate() {
            if def.id == NIL_ID {
                return Err(BlockTableError::NilDefinitionId);
            }
            if definition_index_by_id.insert(def.id, idx).is_some() {
                return Err(BlockTableError::DuplicateDefinitionId(def.id));
            }
            let trimmed = normalize_definition_name(&def.name);
            if trimmed.is_empty() {
                return Err(BlockTableError::EmptyDefinitionName(def.id));
            }
            let folded = fold_definition_name(trimmed);
            if definition_index_by_folded_name
                .insert(folded, idx)
                .is_some()
            {
                return Err(BlockTableError::DuplicateDefinitionName(trimmed.to_owned()));
            }
        }

        let mut instance_index_by_id = BTreeMap::new();
        for (idx, inst) in instances.iter().enumerate() {
            if inst.id == NIL_ID {
                return Err(BlockTableError::NilInstanceId);
            }
            if instance_index_by_id.insert(inst.id, idx).is_some() {
                return Err(BlockTableError::DuplicateInstanceId(inst.id));
            }
            if !definition_index_by_id.contains_key(&inst.definition_id) {
                return Err(BlockTableError::UnknownDefinitionForInstance {
                    instance_id: inst.id,
                    definition_id: inst.definition_id,
                });
            }
            if let Some(parent_id) = inst.parent_definition_id {
                if parent_id == inst.definition_id {
                    return Err(BlockTableError::SelfNestedInstance {
                        instance_id: inst.id,
                        definition_id: inst.definition_id,
                    });
                }
                if !definition_index_by_id.contains_key(&parent_id) {
                    return Err(BlockTableError::UnknownParentDefinitionForInstance {
                        instance_id: inst.id,
                        parent_definition_id: parent_id,
                    });
                }
            }
        }

        Ok(Self {
            definitions,
            definition_index_by_id,
            definition_index_by_folded_name,
            instances,
            instance_index_by_id,
        })
    }

    /// Block definitions in table order.
    pub fn definitions(&self) -> &[BlockDefinition] {
        &self.definitions
    }

    /// Block instances in document order.
    pub fn instances(&self) -> &[BlockInstance] {
        &self.instances
    }

    /// Looks up a block definition by its stable ID.
    pub fn definition_by_id(&self, id: &BlockDefinitionId) -> Option<&BlockDefinition> {
        let &idx = self.definition_index_by_id.get(id)?;
        self.definitions.get(idx)
    }

    /// Looks up a block definition by name (trimmed, Unicode case-folded).
    pub fn definition_by_name(&self, name: &str) -> Option<&BlockDefinition> {
        let query_folded = fold_definition_name(name);
        if query_folded.is_empty() {
            return None;
        }
        let &idx = self.definition_index_by_folded_name.get(&query_folded)?;
        let def = self.definitions.get(idx)?;
        let def_folded = fold_definition_name(&def.name);
        definition_name_matches_folded(&def_folded, &query_folded).then_some(def)
    }

    /// Looks up a block instance by its stable object ID.
    pub fn instance_by_id(&self, id: &ObjectId) -> Option<&BlockInstance> {
        let &idx = self.instance_index_by_id.get(id)?;
        self.instances.get(idx)
    }

    /// Builds sorted definition choices for interactive selection, pre-ticking
    /// every definition referenced by a preselected top-level block instance.
    pub fn definition_choices(&self, preselected_ids: &[ObjectId]) -> Vec<DefinitionChoice> {
        let mut pre_ticked_defs = BTreeSet::new();
        for id in preselected_ids {
            if let Some(inst) = self.instance_by_id(id) {
                if inst.is_top_level() {
                    pre_ticked_defs.insert(inst.definition_id);
                }
            }
        }

        let mut total_top_level: BTreeMap<BlockDefinitionId, usize> = BTreeMap::new();
        let mut selectable_top_level: BTreeMap<BlockDefinitionId, usize> = BTreeMap::new();
        for inst in &self.instances {
            if inst.is_top_level() {
                *total_top_level.entry(inst.definition_id).or_insert(0) += 1;
                if inst.is_selectable_top_level() {
                    *selectable_top_level.entry(inst.definition_id).or_insert(0) += 1;
                }
            }
        }

        let mut ordered: Vec<(String, String, BlockDefinitionId, &BlockDefinition)> = self
            .definitions
            .iter()
            .map(|def| {
                (
                    fold_definition_name(&def.name),
                    def.name.clone(),
                    def.id,
                    def,
                )
            })
            .collect();
        ordered.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });

        ordered
            .into_iter()
            .map(|(_, _, _, def)| DefinitionChoice {
                id: def.id,
                name: def.name.clone(),
                pre_ticked: pre_ticked_defs.contains(&def.id),
                selectable_instance_count: selectable_top_level.get(&def.id).copied().unwrap_or(0),
                total_top_level_instance_count: total_top_level.get(&def.id).copied().unwrap_or(0),
            })
            .collect()
    }

    /// Selects all visible, unlocked top-level block instances matching one or
    /// more chosen definition names.
    ///
    /// Unknown names are reported in `unknown_names` and cause
    /// `selected_instance_ids` to remain empty so partial subsets are never
    /// silently selected.
    pub fn select_instances_by_names<S: AsRef<str>>(&self, names: &[S]) -> SelectionQueryResult {
        let mut matched_definition_ids = Vec::new();
        let mut matched_definition_names = Vec::new();
        let mut matched_def_set = BTreeSet::new();
        let mut unknown_names = Vec::new();
        let mut seen_unknown = BTreeSet::new();

        for raw in names {
            let trimmed = normalize_definition_name(raw.as_ref());
            if trimmed.is_empty() {
                if seen_unknown.insert(String::new()) {
                    unknown_names.push(String::new());
                }
                continue;
            }
            if let Some(def) = self.definition_by_name(trimmed) {
                if matched_def_set.insert(def.id) {
                    matched_definition_ids.push(def.id);
                    matched_definition_names.push(def.name.clone());
                }
            } else {
                let folded = fold_definition_name(trimmed);
                if seen_unknown.insert(folded) {
                    unknown_names.push(trimmed.to_owned());
                }
            }
        }

        if !unknown_names.is_empty() || matched_def_set.is_empty() {
            return SelectionQueryResult {
                matched_definition_ids,
                matched_definition_names,
                selected_instance_ids: Vec::new(),
                unknown_names,
                skipped_hidden: 0,
                skipped_locked: 0,
                skipped_nested: 0,
            };
        }

        let mut selected_instance_ids = Vec::new();
        let mut skipped_hidden = 0usize;
        let mut skipped_locked = 0usize;
        let mut skipped_nested = 0usize;

        for inst in &self.instances {
            if !matched_def_set.contains(&inst.definition_id) {
                continue;
            }
            if !inst.is_top_level() {
                skipped_nested += 1;
                continue;
            }
            if !inst.visible {
                skipped_hidden += 1;
                continue;
            }
            if inst.locked {
                skipped_locked += 1;
                continue;
            }
            selected_instance_ids.push(inst.id);
        }

        SelectionQueryResult {
            matched_definition_ids,
            matched_definition_names,
            selected_instance_ids,
            unknown_names,
            skipped_hidden,
            skipped_locked,
            skipped_nested,
        }
    }
}
