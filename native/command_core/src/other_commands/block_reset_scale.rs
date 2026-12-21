// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline V1 command-state and planning contract for `BlockResetScale` (#988).
//!
//! # Activation Boundary (Option A Offline Pattern)
//!
//! `BlockResetScale` is not yet part of `catalog::BASE`, `catalog::LATE`,
//! `tests/data/command_registry_{base,final}.tsv`, or `narwhal3d/commands.py`.
//! To preserve catalog/menubar/toolbar parity, this module defines only the
//! offline pure-Rust library contract under
//! `other_commands::block_reset_scale::v1` built on the shared
//! `narwhal_document_core::blocks` table and transform model. It does not
//! allocate a production `CommandId`, register in `catalog::NATIVE`, add C ABI
//! exports, or touch Python files.
//!
//! # Behaviour Summary
//!
//! - Selects block instances (`"Select block instances to reset scale:"`).
//!   Non-instance objects in preselection or interactive selection are ignored
//!   and counted (`ignored_non_instance_count`).
//! - Preselection with at least one selectable block instance applies the
//!   remembered `Mode=One|Auto` immediately without prompting.
//! - Option `Mode=One|Auto` persists across session state via
//!   [`v1::SessionDefaultsV1`] and [`v1::Session::remembered_mode`].
//! - Decomposes each instance's [`narwhal_document_core::blocks::AffineTransform4x4`]
//!   into [`narwhal_document_core::blocks::TrsDecomposition`] and resets scale
//!   while keeping rotation `R`, mirror orientation, and insertion point `T`
//!   fixed:
//!   - `One`: `(1.0, 1.0, 1.0)` via `AffineTransform4x4::reset_scale(ResetScaleMode::All)`
//!     when `!trs.is_unit_scale(SINGULAR_TOLERANCE)`
//!   - `Auto`: if `!trs.is_uniform_scale(SCALE_MATCH_TOLERANCE)`, if two axes
//!     match within scaled `SCALE_MATCH_TOLERANCE`, the third takes that
//!     matching value; otherwise all three take `(sx + sy + sz) / 3.0`,
//!     recomposed via `AffineTransform4x4::compose_trs`.
//! - Committing emits a [`v1::PlanV1`] with
//!   `HistoryIntentV1::ExistingSingleRecordOnApply` (single Undo step), empty
//!   `consume_ids`, `creates_geometry: false`, and
//!   `touches_analytic_masters: false`.
//! - Cancelling at any prompt closes the session cleanly with
//!   [`v1::StepOutcomeV1::Cancelled`], leaving the document unchanged with no
//!   Undo record.

/// Version 1 offline Rust contract for `BlockResetScale`.
pub mod v1 {
    use crate::protocol::{strip, Descriptor, OptionKind, OptionSpec, StepKind, Value};
    use narwhal_document_core::blocks::{
        AffineTransform4x4, BlockDefinitionId, BlockError, BlockTable, ObjectId,
        ResetScaleMode as TableResetScaleMode, TrsDecomposition, NIL_ID, SCALE_MATCH_TOLERANCE,
        SINGULAR_TOLERANCE,
    };
    use std::collections::{BTreeMap, BTreeSet};

    /// Required V1 schema version for all inputs, events, service messages,
    /// steps, plans, and errors in this module.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 bound: maximum total records across nested operand, component,
    /// block-table object, revision, selection, patch, and action lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;

    /// OURS V1 bound: maximum planned output patch instances emitted by one [`PlanV1`].
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS V1 derived target bound: each patch occupies 2 records in
    /// `PlanV1` (`expected_operands` + `patches`).
    pub const MAX_SELECTED_TARGETS: usize = MAX_TOTAL_RECORDS / 2;

    /// OURS V1 bound: maximum UTF-8 byte length for any single text field.
    pub const MAX_TEXT_FIELD_BYTES: usize = 16_384;

    /// OURS V1 bound: maximum aggregate UTF-8/blob/token payload bytes across
    /// one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// Prompt text for selecting block instances.
    pub const SELECT_INSTANCES_PROMPT: &str = "Select block instances to reset scale:";

    /// Prompt text for selecting the `Mode` option (`One` / `Auto`).
    pub const MODE_OPTION_PROMPT: &str = "Scale reset mode (One/Auto):";

    /// Three-dimensional point or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Non-nil `u64` stable object identifier from `narwhal_document_core::blocks`.
    pub type ObjectIdV1 = ObjectId;

    /// Non-nil `u64` stable block definition identifier from `narwhal_document_core::blocks`.
    pub type BlockDefinitionIdV1 = BlockDefinitionId;

    const NIL_DOC_ID: [u8; 16] = [0u8; 16];

    /// Session-local request correlation header.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Stable component reference preserving object identity and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectId,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable operand reference preserving object ID and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectId,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane frame facts.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    /// Scale-reset mode option (`Mode=One|Auto`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub enum ResetScaleModeV1 {
        /// Reset scale to `(1.0, 1.0, 1.0)`.
        One,
        /// If two axes match within tolerance, the third takes that value;
        /// otherwise all three take `(sx + sy + sz) / 3.0`.
        #[default]
        Auto,
    }

    impl ResetScaleModeV1 {
        /// Canonical option value label.
        pub const fn label(self) -> &'static str {
            match self {
                Self::One => "One",
                Self::Auto => "Auto",
            }
        }

        /// Parses a trimmed ASCII option token (`One`/`Auto` or prefix `O`/`A`).
        pub fn from_option_value(raw: &str) -> Option<Self> {
            let trimmed = strip(raw);
            if trimmed.eq_ignore_ascii_case("one") || trimmed.eq_ignore_ascii_case("o") {
                Some(Self::One)
            } else if trimmed.eq_ignore_ascii_case("auto") || trimmed.eq_ignore_ascii_case("a") {
                Some(Self::Auto)
            } else {
                None
            }
        }
    }

    /// Persistent command-level defaults remembered across `BlockResetScale`
    /// sessions.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub struct SessionDefaultsV1 {
        pub mode: ResetScaleModeV1,
    }

    /// Operation discriminator for this offline family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum BlockResetScaleOperationV1 {
        BlockResetScale,
    }

    impl BlockResetScaleOperationV1 {
        /// Canonical command name.
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::BlockResetScale => "BlockResetScale",
            }
        }

        /// Builds the `protocol::Descriptor` for `BlockResetScale`.
        pub fn descriptor(self) -> Descriptor {
            Descriptor {
                name: self.command_name().to_string(),
                steps: vec![(SELECT_INSTANCES_PROMPT.to_string(), StepKind::ObjectsMulti)],
                variable_points: false,
                options: vec![OptionSpec {
                    name: "Mode".to_string(),
                    kind: OptionKind::Enum(vec!["One".to_string(), "Auto".to_string()]),
                    default: Some(Value::Text("Auto".to_string())),
                }],
                preselect_names: 1,
                cancel_on_empty_set: true,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Family-specific initial snapshot for [`Session::begin`], built on the
    /// shared [`BlockTable`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: BlockResetScaleOperationV1,
        pub remembered_mode: ResetScaleModeV1,
        pub block_table: BlockTable,
        pub object_revisions: BTreeMap<ObjectId, u64>,
        pub preselected_ids: Vec<ObjectId>,
    }

    /// Complete versioned initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Family-typed selection, option, confirmation, and cancel actions.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyActionV1 {
        SelectIds(Vec<ObjectId>),
        SetMode(ResetScaleModeV1),
        OpenModePrompt,
        ConfirmSelection,
        Cancel,
    }

    /// Parsed interactive input variants accepted by [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        Family(FamilyActionV1),
    }

    /// Service kind discriminator (constructible refusal control only; this pure
    /// Rust command issues no external service requests).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        NoService,
    }

    /// Service correlation header for refusal control.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Service request payload (constructible refusal control only).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        NoService,
    }

    /// Service reply payload (constructible refusal control only).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        Unsolicited,
    }

    /// Versioned service request envelope (never emitted by `BlockResetScale`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Versioned service reply envelope (always rejected as unexpected).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Event payload distinguishing parsed user input from a service reply.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// Versioned event fed to [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Prompt stage within an interactive `BlockResetScale` session.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PromptStageV1 {
        SelectInstances,
        ChooseMode,
    }

    /// Prompt state snapshot returned while awaiting interactive input.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyPromptV1 {
        pub stage: PromptStageV1,
        pub prompt: String,
        pub mode: ResetScaleModeV1,
        pub staged_instance_ids: Vec<ObjectId>,
        pub ignored_non_instance_count: usize,
    }

    /// Declared interactive session actions offered at a prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        ConfirmSelection,
        SetModeOne,
        SetModeAuto,
        OpenModePrompt,
        Cancel,
    }

    /// Explicit no-change completion reasons (no plan emitted, no Undo record).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoBlockInstancesSelected {
            ignored_non_instance_count: usize,
        },
        AlreadyUniformScale {
            mode: ResetScaleModeV1,
            ignored_non_instance_count: usize,
        },
    }

    /// Document Undo history intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Single block-instance transform update with optimistic old-transform
    /// precondition.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct BlockTransformPatchV1 {
        pub instance_id: ObjectId,
        pub definition_id: BlockDefinitionId,
        pub original_scale: [f64; 3],
        pub new_scale: [f64; 3],
        pub old_transform: AffineTransform4x4,
        pub new_transform: AffineTransform4x4,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        BlockResetScale {
            mode: ResetScaleModeV1,
            patches: Vec<BlockTransformPatchV1>,
            ignored_non_instance_count: usize,
            unchanged_instance_count: usize,
            creates_geometry: bool,
            touches_analytic_masters: bool,
        },
    }

    /// Immutable versioned execution intent. Never claims host application.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectId>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        /// Validates schema version, identity, non-deletion, single-Undo
        /// intent, non-geometry / non-master invariants, resource bounds, and
        /// every planned transform patch.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported PlanV1 schema_version {}; expected {}",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if self.correlation.session_id == 0
                || is_nil_doc_id(self.correlation.document_id)
                || self.correlation.request_id == 0
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "plan correlation requires nonzero session_id, nonzero request_id, and nonnil document_id",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "BlockResetScale updates instance transforms in place and must have empty consume_ids",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "BlockResetScale plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }

            validate_operands(&self.expected_operands, corr)?;

            let FamilyPlanV1::BlockResetScale {
                mode,
                patches,
                ignored_non_instance_count: _,
                unchanged_instance_count: _,
                creates_geometry,
                touches_analytic_masters,
            } = &self.family;

            if *creates_geometry || *touches_analytic_masters {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "BlockResetScale must neither create geometry nor modify analytic masters",
                    false,
                ));
            }
            if patches.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::EmptyEligibleSelection,
                    corr,
                    FamilyFieldV1::Patches,
                    "BlockResetScale plan must contain at least one transform patch",
                    false,
                ));
            }
            if patches.len() > MAX_OUTPUT_INSTANCES {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Patches,
                    format!(
                        "planned patch count {} exceeds V1 output limit {MAX_OUTPUT_INSTANCES}",
                        patches.len()
                    ),
                    false,
                ));
            }

            let operand_records = count_operand_records(&self.expected_operands, corr)?;
            let total_records = checked_sum(
                &[operand_records, self.consume_ids.len(), patches.len()],
                corr,
                FamilyFieldV1::Plan,
            )?;
            if total_records > MAX_TOTAL_RECORDS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!(
                        "plan record count {total_records} exceeds V1 limit {MAX_TOTAL_RECORDS}"
                    ),
                    false,
                ));
            }

            let mut seen_patch_ids = BTreeSet::new();
            for patch in patches {
                if patch.instance_id == NIL_ID
                    || patch.definition_id == NIL_ID
                    || !seen_patch_ids.insert(patch.instance_id)
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Patches,
                        "patch instance_id and definition_id must be nonnil and instance_ids unique",
                        false,
                    ));
                }
                let old_dec = patch
                    .old_transform
                    .decompose_trs()
                    .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Patches))?;
                let new_dec = patch
                    .new_transform
                    .decompose_trs()
                    .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Patches))?;
                if !patch.original_scale.iter().all(|v| v.is_finite())
                    || !vec3_close_scaled(&patch.original_scale, &old_dec.scale)
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidTransform,
                        corr,
                        FamilyFieldV1::Patches,
                        "BlockResetScale patch original_scale does not match old_transform",
                        false,
                    ));
                }
                if !vec3_close_scaled(&old_dec.translation, &new_dec.translation)
                    || !mat3_close(&old_dec.rotation, &new_dec.rotation, SCALE_MATCH_TOLERANCE)
                    || old_dec.is_mirrored() != new_dec.is_mirrored()
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidTransform,
                        corr,
                        FamilyFieldV1::Patches,
                        "BlockResetScale patch must preserve rotation, mirror sign, and translation",
                        false,
                    ));
                }
                let expected_target = compute_target_scale(old_dec.scale, *mode);
                let target_tol = SCALE_MATCH_TOLERANCE * 1.0_f64.max(expected_target.abs());
                if !patch.new_scale.iter().all(|v| v.is_finite())
                    || !vec3_close(
                        patch.new_scale,
                        [expected_target, expected_target, expected_target],
                        target_tol,
                    )
                    || !vec3_close(new_dec.scale, patch.new_scale, target_tol)
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidTransform,
                        corr,
                        FamilyFieldV1::Patches,
                        "BlockResetScale patch new_scale does not match mode target",
                        false,
                    ));
                }
                let already_satisfied = match mode {
                    ResetScaleModeV1::One => old_dec.is_unit_scale(SINGULAR_TOLERANCE),
                    ResetScaleModeV1::Auto => old_dec.is_uniform_scale(SCALE_MATCH_TOLERANCE),
                };
                if already_satisfied || patch.old_transform.bit_eq(&patch.new_transform) {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::Patches,
                        "BlockResetScale plan cannot emit a no-op patch",
                        false,
                    ));
                }
            }

            let mut seen_operand_ids = BTreeSet::new();
            for op in &self.expected_operands {
                if !seen_operand_ids.insert(op.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "expected_operands must not contain duplicate object IDs",
                        false,
                    ));
                }
            }
            let patch_ids_ordered: Vec<ObjectId> = patches.iter().map(|p| p.instance_id).collect();
            let operand_ids_ordered: Vec<ObjectId> =
                self.expected_operands.iter().map(|o| o.object_id).collect();
            if patch_ids_ordered != operand_ids_ordered {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands must match the exact ordered patch instance IDs",
                    false,
                ));
            }

            Ok(())
        }

        /// Verifies optimistic acknowledgement preconditions against the live
        /// document identity, revision, shared [`BlockTable`], and object
        /// revision map before host publication.
        pub fn verify_preconditions(
            &self,
            live_document_id: [u8; 16],
            live_revision: u64,
            live_table: &BlockTable,
            live_revisions: &BTreeMap<ObjectId, u64>,
        ) -> Result<(), ErrorV1> {
            self.validate()?;
            let corr = Some(self.correlation);
            if is_nil_doc_id(live_document_id) || live_document_id != self.correlation.document_id {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "live document_id at acknowledgement does not match plan document_id",
                    false,
                ));
            }
            if live_revision != self.correlation.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "stale document revision {} at acknowledgement; plan requires {}",
                        live_revision, self.correlation.document_revision
                    ),
                    false,
                ));
            }
            if live_revisions.contains_key(&NIL_ID) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::DocumentObjects,
                    "live object revision map must not contain nil object ID",
                    false,
                ));
            }

            let FamilyPlanV1::BlockResetScale { patches, .. } = &self.family;
            for (expected_op, patch) in self.expected_operands.iter().zip(patches.iter()) {
                let Some(live_inst) = live_table.instance(patch.instance_id) else {
                    if live_table.is_non_instance(patch.instance_id) {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Patches,
                            "target object is no longer a block instance",
                            false,
                        ));
                    }
                    return Err(make_error(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::Patches,
                        "target block instance is no longer present in the live document",
                        false,
                    ));
                };
                if !live_inst.state.is_selectable() {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Patches,
                        "target block instance is no longer selectable",
                        false,
                    ));
                }
                let live_obj_rev = live_revisions.get(&patch.instance_id).copied().unwrap_or(1);
                if live_obj_rev != expected_op.revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Operands,
                        "target block instance revision changed between planning and acknowledgement",
                        false,
                    ));
                }
                if live_inst.definition_id != patch.definition_id
                    || !live_inst.transform.bit_eq(&patch.old_transform)
                {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Patches,
                        "target block instance transform or definition changed between planning and acknowledgement",
                        false,
                    ));
                }
            }
            Ok(())
        }

        /// Atomically verifies preconditions and applies all planned transform
        /// patches onto a live [`BlockTable`] and object revision map.
        pub fn apply_to_block_table(
            &self,
            live_document_id: [u8; 16],
            live_revision: u64,
            live_table: &mut BlockTable,
            live_revisions: &mut BTreeMap<ObjectId, u64>,
        ) -> Result<(), ErrorV1> {
            self.verify_preconditions(live_document_id, live_revision, live_table, live_revisions)?;
            let corr = Some(self.correlation);
            let FamilyPlanV1::BlockResetScale { patches, .. } = &self.family;
            let mut next_revisions = Vec::with_capacity(patches.len());
            for (expected_op, patch) in self.expected_operands.iter().zip(patches.iter()) {
                let next_rev = expected_op.revision.checked_add(1).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Operands,
                        "object revision counter overflow",
                        false,
                    )
                })?;
                next_revisions.push((patch.instance_id, next_rev));
            }
            for patch in patches {
                live_table
                    .set_instance_transform(patch.instance_id, patch.new_transform)
                    .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Patches))?;
            }
            for (instance_id, next_rev) in next_revisions {
                live_revisions.insert(instance_id, next_rev);
            }
            Ok(())
        }
    }

    /// Typed step outcome returned inside [`StepV1`].
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
            actions: Vec<ActionV1>,
        },
        AwaitService {
            request: ServiceRequestV1,
        },
        Ready {
            plan: PlanV1,
        },
        NoChange {
            reason: FamilyNoChangeV1,
        },
        Refused {
            error: ErrorV1,
            terminal: bool,
        },
        Cancelled,
    }

    /// Versioned step result returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Typed error codes for structural, correlation, math, and family errors.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ErrorCodeV1 {
        UnsupportedVersion,
        InvalidIdentity,
        StaleRevision,
        DuplicateRequest,
        OutOfOrderRequest,
        UnexpectedService,
        NonFinite,
        InvalidTransform,
        SingularTransform,
        LimitExceeded,
        UnsupportedRoute,
        AlreadyComplete,
        MissingObject,
        EmptyEligibleSelection,
    }

    /// Field locator identifying which part of an envelope or state caused an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        DocumentObjects,
        PreselectedIds,
        Input,
        ServiceReply,
        Plan,
        Patches,
        ConsumeIds,
        HistoryIntent,
        Session,
    }

    /// Versioned structured error returned on rejection, refusal, or retryable
    /// prompt diagnostic.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ErrorV1 {
        pub schema_version: u32,
        pub code: ErrorCodeV1,
        pub correlation: Option<CorrelationV1>,
        pub field: FamilyFieldV1,
        pub diagnostic: String,
        pub retryable: bool,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitInput {
            stage: PromptStageV1,
            staged_instance_ids: Vec<ObjectId>,
            ignored_non_instance_count: usize,
        },
        Closed,
    }

    /// Independent offline command session for `BlockResetScale`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        mode: ResetScaleModeV1,
        block_table: BlockTable,
        operand_revisions: BTreeMap<ObjectId, u64>,
        ignored_non_instance_count: usize,
        phase: Phase,
    }

    impl Session {
        /// Starts a `BlockResetScale` session using the remembered mode stored in
        /// `defaults`.
        pub fn begin_with_defaults(
            mut input: InputV1,
            defaults: &SessionDefaultsV1,
        ) -> Result<(Self, StepV1), ErrorV1> {
            input.family.remembered_mode = defaults.mode;
            Self::begin(input)
        }

        /// Validates the initial snapshot and begins a `BlockResetScale` session.
        ///
        /// If `preselected_ids` contains at least one selectable block instance,
        /// non-instances in `preselected_ids` are ignored and counted and the
        /// session computes the plan immediately using `input.family.remembered_mode`
        /// without prompting.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported InputV1 schema_version {}; expected {}",
                        input.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if input.correlation.session_id == 0 || is_nil_doc_id(input.correlation.document_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "begin requires nonzero session_id and nonnil document_id",
                    false,
                ));
            }
            if input.correlation.request_id != 1 {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "begin requires request_id 1, got {}",
                        input.correlation.request_id
                    ),
                    false,
                ));
            }
            if let Some(frame) = &input.frame {
                validate_frame(frame, corr)?;
            }

            let operand_records = count_operand_records(&input.operands, corr)?;
            let total_records = checked_sum(
                &[
                    operand_records,
                    input.family.block_table.object_count(),
                    input.family.object_revisions.len(),
                    input.family.preselected_ids.len(),
                ],
                corr,
                FamilyFieldV1::Input,
            )?;
            if total_records > MAX_TOTAL_RECORDS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Input,
                    format!(
                        "input record count {total_records} exceeds V1 limit {MAX_TOTAL_RECORDS}"
                    ),
                    false,
                ));
            }
            validate_operands(&input.operands, corr)?;

            let descriptor = input.family.operation.descriptor();
            if descriptor.validate().is_err() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "internal descriptor validation failed",
                    false,
                ));
            }

            if input.family.object_revisions.contains_key(&NIL_ID) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::DocumentObjects,
                    "object_revisions must not contain nil object ID",
                    false,
                ));
            }

            let mut operand_revisions = input.family.object_revisions.clone();
            for inst in input.family.block_table.instances() {
                operand_revisions.entry(inst.id).or_insert(1);
            }

            for op in &input.operands {
                if let Some(&existing_rev) = operand_revisions.get(&op.object_id) {
                    if existing_rev != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Operands,
                            "operand revision conflicts with document object_revisions snapshot",
                            false,
                        ));
                    }
                } else {
                    operand_revisions.insert(op.object_id, op.revision);
                }
            }

            for &id in &input.family.preselected_ids {
                if id == NIL_ID {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::PreselectedIds,
                        "preselected object ID must be nonnil",
                        false,
                    ));
                }
            }

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                mode: input.family.remembered_mode,
                block_table: input.family.block_table,
                operand_revisions,
                ignored_non_instance_count: 0,
                phase: Phase::Closed,
            };

            let mut seen_pre = BTreeSet::new();
            let mut preselected_instances = Vec::new();
            let mut ignored = 0usize;
            for &id in &input.family.preselected_ids {
                if !seen_pre.insert(id) {
                    continue;
                }
                if let Some(inst) = session.block_table.instance(id) {
                    if inst.state.is_selectable() {
                        preselected_instances.push(id);
                    }
                } else {
                    // Any non-instance (explicit NonInstance or unknown object) is ignored and counted.
                    let _ = session.block_table.is_non_instance(id);
                    ignored += 1;
                }
            }

            if preselected_instances.len() > MAX_SELECTED_TARGETS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::PreselectedIds,
                    format!(
                        "preselected instance count {} exceeds V1 target limit {MAX_SELECTED_TARGETS}",
                        preselected_instances.len()
                    ),
                    false,
                ));
            }

            session.ignored_non_instance_count = ignored;

            if !preselected_instances.is_empty() {
                let outcome =
                    session.build_commit_outcome(input.correlation, &preselected_instances)?;
                return Ok((
                    session,
                    StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: input.correlation,
                        outcome,
                    },
                ));
            }

            session.phase = Phase::AwaitInput {
                stage: PromptStageV1::SelectInstances,
                staged_instance_ids: Vec::new(),
                ignored_non_instance_count: ignored,
            };
            let diagnostic = if !input.family.preselected_ids.is_empty() {
                Some(make_error(
                    ErrorCodeV1::EmptyEligibleSelection,
                    corr,
                    FamilyFieldV1::PreselectedIds,
                    "preselection contained no selectable block instances; non-instance objects were ignored",
                    true,
                ))
            } else {
                None
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: input.correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: session.prompt_snapshot(PromptStageV1::SelectInstances, &[], ignored),
                    diagnostic,
                    actions: select_prompt_actions(),
                },
            };
            Ok((session, step))
        }

        /// Advances the session with one parsed user input. Any rejected event
        /// leaves session state and request watermarks unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::Closed) {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "session is already complete",
                    false,
                ));
            }

            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported EventV1 schema_version {}; expected {}",
                        event.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_event_value(&event.value, Some(event.correlation))?;

            if event.correlation.session_id == 0 || is_nil_doc_id(event.correlation.document_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "event correlation requires nonzero session_id and nonnil document_id",
                    false,
                ));
            }
            if event.correlation.session_id != self.session_id
                || event.correlation.document_id != self.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "event session_id or document_id does not match this session",
                    false,
                ));
            }
            if event.correlation.document_revision != self.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "event document_revision {} does not match session revision {}",
                        event.correlation.document_revision, self.document_revision
                    ),
                    false,
                ));
            }

            let expected_request_id = self.last_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "request_id counter overflow",
                    false,
                )
            })?;
            if event.correlation.request_id <= self.last_request_id {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "duplicate or already-accepted request_id {} (watermark {})",
                        event.correlation.request_id, self.last_request_id
                    ),
                    false,
                ));
            }
            if event.correlation.request_id != expected_request_id {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "expected next request_id {}, got {}",
                        expected_request_id, event.correlation.request_id
                    ),
                    false,
                ));
            }

            match event.value {
                EventValueV1::ServiceReply(_) => Err(make_error(
                    ErrorCodeV1::UnexpectedService,
                    Some(event.correlation),
                    FamilyFieldV1::ServiceReply,
                    "BlockResetScale does not issue service requests; unexpected service reply",
                    false,
                )),
                EventValueV1::Parsed(parsed) => self.handle_parsed_input(event.correlation, parsed),
            }
        }

        /// Returns whether the session has reached a terminal state.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Returns the last accepted request ID watermark.
        pub const fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Returns the current/remembered `Mode` option (`One` or `Auto`).
        pub const fn remembered_mode(&self) -> ResetScaleModeV1 {
            self.mode
        }

        /// Saves the session's current `Mode` into `defaults` for subsequent
        /// sessions.
        pub fn persist_defaults(&self, defaults: &mut SessionDefaultsV1) {
            defaults.mode = self.mode;
        }

        /// Returns the number of ignored non-instance objects observed in this
        /// session.
        pub const fn ignored_non_instance_count(&self) -> usize {
            self.ignored_non_instance_count
        }

        fn last_correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: self.last_request_id,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        fn prompt_snapshot(
            &self,
            stage: PromptStageV1,
            staged_instance_ids: &[ObjectId],
            ignored_non_instance_count: usize,
        ) -> FamilyPromptV1 {
            let prompt = match stage {
                PromptStageV1::SelectInstances => SELECT_INSTANCES_PROMPT.to_string(),
                PromptStageV1::ChooseMode => MODE_OPTION_PROMPT.to_string(),
            };
            FamilyPromptV1 {
                stage,
                prompt,
                mode: self.mode,
                staged_instance_ids: staged_instance_ids.to_vec(),
                ignored_non_instance_count,
            }
        }

        fn handle_parsed_input(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            let (stage, mut staged_ids, mut ignored) = match &self.phase {
                Phase::AwaitInput {
                    stage,
                    staged_instance_ids,
                    ignored_non_instance_count,
                } => (
                    *stage,
                    staged_instance_ids.clone(),
                    *ignored_non_instance_count,
                ),
                Phase::Closed => {
                    return Err(make_error(
                        ErrorCodeV1::AlreadyComplete,
                        Some(correlation),
                        FamilyFieldV1::Session,
                        "session is already complete",
                        false,
                    ));
                }
            };

            if matches!(
                parsed,
                ParsedInputV1::Cancel | ParsedInputV1::Family(FamilyActionV1::Cancel)
            ) {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Closed;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::Cancelled,
                });
            }

            match stage {
                PromptStageV1::ChooseMode => match parsed {
                    ParsedInputV1::Enter => {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::AwaitInput {
                            stage: PromptStageV1::SelectInstances,
                            staged_instance_ids: staged_ids.clone(),
                            ignored_non_instance_count: ignored,
                        };
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(
                                    PromptStageV1::SelectInstances,
                                    &staged_ids,
                                    ignored,
                                ),
                                diagnostic: None,
                                actions: select_prompt_actions(),
                            },
                        })
                    }
                    ParsedInputV1::Family(FamilyActionV1::SetMode(mode)) => {
                        self.mode = mode;
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::AwaitInput {
                            stage: PromptStageV1::SelectInstances,
                            staged_instance_ids: staged_ids.clone(),
                            ignored_non_instance_count: ignored,
                        };
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(
                                    PromptStageV1::SelectInstances,
                                    &staged_ids,
                                    ignored,
                                ),
                                diagnostic: None,
                                actions: select_prompt_actions(),
                            },
                        })
                    }
                    ParsedInputV1::Text(text) => {
                        if let Some(mode) = ResetScaleModeV1::from_option_value(&text) {
                            self.mode = mode;
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::AwaitInput {
                                stage: PromptStageV1::SelectInstances,
                                staged_instance_ids: staged_ids.clone(),
                                ignored_non_instance_count: ignored,
                            };
                            Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::AwaitInput {
                                    prompt: self.prompt_snapshot(
                                        PromptStageV1::SelectInstances,
                                        &staged_ids,
                                        ignored,
                                    ),
                                    diagnostic: None,
                                    actions: select_prompt_actions(),
                                },
                            })
                        } else {
                            self.last_request_id = correlation.request_id;
                            let diagnostic = make_error(
                                ErrorCodeV1::UnsupportedRoute,
                                Some(correlation),
                                FamilyFieldV1::Input,
                                "BlockResetScale: choose Mode One or Auto",
                                true,
                            );
                            Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::AwaitInput {
                                    prompt: self.prompt_snapshot(
                                        PromptStageV1::ChooseMode,
                                        &staged_ids,
                                        ignored,
                                    ),
                                    diagnostic: Some(diagnostic),
                                    actions: mode_prompt_actions(),
                                },
                            })
                        }
                    }
                    _ => {
                        self.last_request_id = correlation.request_id;
                        let diagnostic = make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(correlation),
                            FamilyFieldV1::Input,
                            "BlockResetScale: expected Mode value (One or Auto) or Cancel",
                            true,
                        );
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(
                                    PromptStageV1::ChooseMode,
                                    &staged_ids,
                                    ignored,
                                ),
                                diagnostic: Some(diagnostic),
                                actions: mode_prompt_actions(),
                            },
                        })
                    }
                },
                PromptStageV1::SelectInstances => match parsed {
                    ParsedInputV1::Family(FamilyActionV1::SetMode(mode)) => {
                        self.mode = mode;
                        self.last_request_id = correlation.request_id;
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(
                                    PromptStageV1::SelectInstances,
                                    &staged_ids,
                                    ignored,
                                ),
                                diagnostic: None,
                                actions: select_prompt_actions(),
                            },
                        })
                    }
                    ParsedInputV1::Family(FamilyActionV1::OpenModePrompt) => {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::AwaitInput {
                            stage: PromptStageV1::ChooseMode,
                            staged_instance_ids: staged_ids.clone(),
                            ignored_non_instance_count: ignored,
                        };
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(
                                    PromptStageV1::ChooseMode,
                                    &staged_ids,
                                    ignored,
                                ),
                                diagnostic: None,
                                actions: mode_prompt_actions(),
                            },
                        })
                    }
                    ParsedInputV1::Text(text) => {
                        self.handle_select_stage_text(correlation, &text, &staged_ids, ignored)
                    }
                    ParsedInputV1::Family(FamilyActionV1::SelectIds(ids)) => self
                        .stage_candidate_ids(correlation, &mut staged_ids, &mut ignored, &ids, &[]),
                    ParsedInputV1::Select(operands) => {
                        let ids: Vec<ObjectId> = operands.iter().map(|op| op.object_id).collect();
                        self.stage_candidate_ids(
                            correlation,
                            &mut staged_ids,
                            &mut ignored,
                            &ids,
                            &operands,
                        )
                    }
                    ParsedInputV1::Enter
                    | ParsedInputV1::Family(FamilyActionV1::ConfirmSelection) => {
                        if staged_ids.is_empty() {
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            let outcome = if ignored == 0 {
                                StepOutcomeV1::Cancelled
                            } else {
                                StepOutcomeV1::NoChange {
                                    reason: FamilyNoChangeV1::NoBlockInstancesSelected {
                                        ignored_non_instance_count: ignored,
                                    },
                                }
                            };
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome,
                            });
                        }
                        let outcome = self.build_commit_outcome(correlation, &staged_ids)?;
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome,
                        })
                    }
                    ParsedInputV1::Cancel | ParsedInputV1::Family(FamilyActionV1::Cancel) => {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Cancelled,
                        })
                    }
                    ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) => {
                        self.last_request_id = correlation.request_id;
                        let diagnostic = make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(correlation),
                            FamilyFieldV1::Input,
                            "expected block instance selection, Mode option, Enter, or Cancel",
                            true,
                        );
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(
                                    PromptStageV1::SelectInstances,
                                    &staged_ids,
                                    ignored,
                                ),
                                diagnostic: Some(diagnostic),
                                actions: select_prompt_actions(),
                            },
                        })
                    }
                },
            }
        }

        fn handle_select_stage_text(
            &mut self,
            correlation: CorrelationV1,
            raw: &str,
            staged_ids: &[ObjectId],
            ignored: usize,
        ) -> Result<StepV1, ErrorV1> {
            let trimmed = strip(raw);
            if trimmed.eq_ignore_ascii_case("mode") {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::AwaitInput {
                    stage: PromptStageV1::ChooseMode,
                    staged_instance_ids: staged_ids.to_vec(),
                    ignored_non_instance_count: ignored,
                };
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt: self.prompt_snapshot(
                            PromptStageV1::ChooseMode,
                            staged_ids,
                            ignored,
                        ),
                        diagnostic: None,
                        actions: mode_prompt_actions(),
                    },
                });
            }

            if let Some((key, value)) = trimmed.split_once('=').or_else(|| trimmed.split_once(' '))
            {
                if strip(key).eq_ignore_ascii_case("mode") {
                    if let Some(mode) = ResetScaleModeV1::from_option_value(value) {
                        self.mode = mode;
                        self.last_request_id = correlation.request_id;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(
                                    PromptStageV1::SelectInstances,
                                    staged_ids,
                                    ignored,
                                ),
                                diagnostic: None,
                                actions: select_prompt_actions(),
                            },
                        });
                    }
                }
            }

            self.last_request_id = correlation.request_id;
            let diagnostic = make_error(
                ErrorCodeV1::UnsupportedRoute,
                Some(correlation),
                FamilyFieldV1::Input,
                "BlockResetScale: unrecognized option; use Mode=One or Mode=Auto",
                true,
            );
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.prompt_snapshot(
                        PromptStageV1::SelectInstances,
                        staged_ids,
                        ignored,
                    ),
                    diagnostic: Some(diagnostic),
                    actions: select_prompt_actions(),
                },
            })
        }

        fn stage_candidate_ids(
            &mut self,
            correlation: CorrelationV1,
            staged_ids: &mut Vec<ObjectId>,
            ignored: &mut usize,
            candidate_ids: &[ObjectId],
            operands: &[OperandRefV1],
        ) -> Result<StepV1, ErrorV1> {
            if candidate_ids.is_empty() {
                self.last_request_id = correlation.request_id;
                let diagnostic = make_error(
                    ErrorCodeV1::EmptyEligibleSelection,
                    Some(correlation),
                    FamilyFieldV1::Input,
                    "selection contained no object IDs",
                    true,
                );
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt: self.prompt_snapshot(
                            PromptStageV1::SelectInstances,
                            staged_ids,
                            *ignored,
                        ),
                        diagnostic: Some(diagnostic),
                        actions: select_prompt_actions(),
                    },
                });
            }

            let mut batch_revisions = BTreeMap::new();
            for op in operands {
                if let Some(&prev) = batch_revisions.get(&op.object_id) {
                    if prev != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            Some(correlation),
                            FamilyFieldV1::Operands,
                            "conflicting revisions for the same object ID in Select operands",
                            false,
                        ));
                    }
                } else if let Some(&existing_rev) = self.operand_revisions.get(&op.object_id) {
                    if existing_rev != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            Some(correlation),
                            FamilyFieldV1::Operands,
                            "Select operand revision conflicts with previously recorded revision",
                            false,
                        ));
                    }
                    batch_revisions.insert(op.object_id, op.revision);
                } else {
                    batch_revisions.insert(op.object_id, op.revision);
                }
            }

            let mut seen_instances: BTreeSet<ObjectId> = staged_ids.iter().copied().collect();
            let mut next_staged = staged_ids.clone();
            let mut seen_in_batch = BTreeSet::new();
            let mut newly_ignored = 0usize;
            let mut added_instances = 0usize;

            for &id in candidate_ids {
                if !seen_in_batch.insert(id) {
                    continue;
                }
                if let Some(inst) = self.block_table.instance(id) {
                    if !inst.state.is_selectable() {
                        continue;
                    }
                    // Validate transform before staging so invalid/singular/sheared
                    // targets never enter staged_ids.
                    let _ = inst.transform.decompose_trs().map_err(|err| {
                        map_block_error(err, Some(correlation), FamilyFieldV1::DocumentObjects)
                    })?;
                    if seen_instances.insert(id) {
                        next_staged.push(id);
                        added_instances += 1;
                    }
                } else {
                    let _ = self.block_table.is_non_instance(id);
                    newly_ignored += 1;
                }
            }

            if next_staged.len() > MAX_SELECTED_TARGETS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Input,
                    format!(
                        "staged instance count {} exceeds V1 target limit {MAX_SELECTED_TARGETS}",
                        next_staged.len()
                    ),
                    false,
                ));
            }

            let total_ignored = ignored.checked_add(newly_ignored).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Input,
                    "ignored object counter overflow",
                    false,
                )
            })?;

            for (id, rev) in batch_revisions {
                if self.block_table.instance(id).is_some() || self.block_table.is_non_instance(id) {
                    self.operand_revisions.insert(id, rev);
                }
            }
            *staged_ids = next_staged;
            *ignored = total_ignored;
            self.ignored_non_instance_count = total_ignored;
            self.last_request_id = correlation.request_id;
            self.phase = Phase::AwaitInput {
                stage: PromptStageV1::SelectInstances,
                staged_instance_ids: staged_ids.clone(),
                ignored_non_instance_count: total_ignored,
            };

            let diagnostic = if added_instances == 0 && newly_ignored > 0 {
                Some(make_error(
                    ErrorCodeV1::EmptyEligibleSelection,
                    Some(correlation),
                    FamilyFieldV1::Input,
                    "selected objects were not block instances and were ignored",
                    true,
                ))
            } else {
                None
            };

            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.prompt_snapshot(
                        PromptStageV1::SelectInstances,
                        staged_ids,
                        total_ignored,
                    ),
                    diagnostic,
                    actions: select_prompt_actions(),
                },
            })
        }

        fn build_commit_outcome(
            &self,
            correlation: CorrelationV1,
            instance_ids: &[ObjectId],
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let mut patches = Vec::new();
            let mut expected_operands = Vec::new();
            let mut unchanged_instance_count = 0usize;

            for &id in instance_ids {
                let inst = self.block_table.instance(id).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::MissingObject,
                        Some(correlation),
                        FamilyFieldV1::Patches,
                        "selected block instance missing from block table",
                        false,
                    )
                })?;
                if !inst.state.is_selectable() {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Patches,
                        "selected block instance is not selectable",
                        false,
                    ));
                }
                let revision = self.operand_revisions.get(&id).copied().unwrap_or(1);
                let reset = reset_transform_scale(
                    &inst.transform,
                    self.mode,
                    Some(correlation),
                    FamilyFieldV1::DocumentObjects,
                )?;
                if reset.changed {
                    patches.push(BlockTransformPatchV1 {
                        instance_id: id,
                        definition_id: inst.definition_id,
                        original_scale: reset.original_scale,
                        new_scale: reset.new_scale,
                        old_transform: inst.transform,
                        new_transform: reset.transform,
                    });
                    expected_operands.push(OperandRefV1 {
                        object_id: id,
                        revision,
                        component: None,
                    });
                } else {
                    unchanged_instance_count += 1;
                }
            }

            if patches.is_empty() {
                return Ok(StepOutcomeV1::NoChange {
                    reason: FamilyNoChangeV1::AlreadyUniformScale {
                        mode: self.mode,
                        ignored_non_instance_count: self.ignored_non_instance_count,
                    },
                });
            }

            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                expected_operands,
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::BlockResetScale {
                    mode: self.mode,
                    patches,
                    ignored_non_instance_count: self.ignored_non_instance_count,
                    unchanged_instance_count,
                    creates_geometry: false,
                    touches_analytic_masters: false,
                },
            };
            plan.validate()?;
            Ok(StepOutcomeV1::Ready { plan })
        }
    }

    struct ResetTransformResult {
        original_scale: [f64; 3],
        new_scale: [f64; 3],
        transform: AffineTransform4x4,
        changed: bool,
    }

    /// Computes the target uniform scale scalar for `mode` from `[sx, sy, sz]`.
    pub fn compute_target_scale(scale: [f64; 3], mode: ResetScaleModeV1) -> f64 {
        let [sx, sy, sz] = scale;
        match mode {
            ResetScaleModeV1::One => 1.0,
            ResetScaleModeV1::Auto => {
                let ab = approx_equal_scale(sx, sy);
                let ac = approx_equal_scale(sx, sz);
                let bc = approx_equal_scale(sy, sz);
                if ab && ac && bc {
                    (sx + sy + sz) / 3.0
                } else if ab {
                    0.5 * (sx + sy)
                } else if ac {
                    0.5 * (sx + sz)
                } else if bc {
                    0.5 * (sy + sz)
                } else {
                    (sx + sy + sz) / 3.0
                }
            }
        }
    }

    fn reset_transform_scale(
        transform: &AffineTransform4x4,
        mode: ResetScaleModeV1,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<ResetTransformResult, ErrorV1> {
        let trs = transform
            .decompose_trs()
            .map_err(|err| map_block_error(err, correlation, field))?;
        match mode {
            ResetScaleModeV1::One => {
                if trs.is_unit_scale(SINGULAR_TOLERANCE) {
                    return Ok(ResetTransformResult {
                        original_scale: trs.scale,
                        new_scale: trs.scale,
                        transform: *transform,
                        changed: false,
                    });
                }
                let updated = transform
                    .reset_scale(TableResetScaleMode::All)
                    .map_err(|err| map_block_error(err, correlation, field))?;
                let changed = !transform.bit_eq(&updated);
                Ok(ResetTransformResult {
                    original_scale: trs.scale,
                    new_scale: [1.0, 1.0, 1.0],
                    transform: updated,
                    changed,
                })
            }
            ResetScaleModeV1::Auto => {
                if trs.is_uniform_scale(SCALE_MATCH_TOLERANCE) {
                    return Ok(ResetTransformResult {
                        original_scale: trs.scale,
                        new_scale: trs.scale,
                        transform: *transform,
                        changed: false,
                    });
                }
                let target = compute_target_scale(trs.scale, mode);
                if !target.is_finite() || target <= SINGULAR_TOLERANCE {
                    return Err(make_error(
                        ErrorCodeV1::SingularTransform,
                        correlation,
                        field,
                        "target uniform scale is non-finite or singular",
                        false,
                    ));
                }
                let new_scale = [target, target, target];
                let reset_trs = TrsDecomposition {
                    translation: trs.translation,
                    rotation: trs.rotation,
                    scale: new_scale,
                    det3x3: trs.det3x3,
                };
                let updated = AffineTransform4x4::compose_trs(&reset_trs)
                    .map_err(|err| map_block_error(err, correlation, field))?;
                let changed = !transform.bit_eq(&updated);
                Ok(ResetTransformResult {
                    original_scale: trs.scale,
                    new_scale,
                    transform: updated,
                    changed,
                })
            }
        }
    }

    fn approx_equal_scale(a: f64, b: f64) -> bool {
        let tol = SCALE_MATCH_TOLERANCE * 1.0_f64.max(a.abs()).max(b.abs());
        (a - b).abs() <= tol
    }

    fn vec3_close_scaled(a: &[f64; 3], b: &[f64; 3]) -> bool {
        a.iter().zip(b.iter()).all(|(va, vb)| {
            let tol = SCALE_MATCH_TOLERANCE * 1.0_f64.max(va.abs()).max(vb.abs());
            (va - vb).abs() <= tol
        })
    }

    fn vec3_close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        a.iter()
            .zip(b.iter())
            .all(|(va, vb)| (va - vb).abs() <= tol)
    }

    fn mat3_close(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3], tol: f64) -> bool {
        a.iter().zip(b.iter()).all(|(ra, rb)| {
            ra.iter()
                .zip(rb.iter())
                .all(|(va, vb)| (va - vb).abs() <= tol)
        })
    }

    fn map_block_error(
        err: BlockError,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> ErrorV1 {
        let code = match err {
            BlockError::NilId | BlockError::DuplicateId | BlockError::DuplicateName => {
                ErrorCodeV1::InvalidIdentity
            }
            BlockError::DefinitionNotFound | BlockError::InstanceNotFound => {
                ErrorCodeV1::MissingObject
            }
            BlockError::SingularTransform => ErrorCodeV1::SingularTransform,
            BlockError::InvalidTransform
            | BlockError::NonOrthogonalTransform
            | BlockError::InvalidMirrorNormal => ErrorCodeV1::InvalidTransform,
            BlockError::CapacityExceeded | BlockError::NestingDepthExceeded => {
                ErrorCodeV1::LimitExceeded
            }
            BlockError::InvalidName | BlockError::DefinitionInUse | BlockError::CycleDetected => {
                ErrorCodeV1::UnsupportedRoute
            }
        };
        make_error(code, correlation, field, err.to_string(), false)
    }

    fn select_prompt_actions() -> Vec<ActionV1> {
        vec![
            ActionV1::ConfirmSelection,
            ActionV1::SetModeOne,
            ActionV1::SetModeAuto,
            ActionV1::OpenModePrompt,
            ActionV1::Cancel,
        ]
    }

    fn mode_prompt_actions() -> Vec<ActionV1> {
        vec![
            ActionV1::SetModeOne,
            ActionV1::SetModeAuto,
            ActionV1::Cancel,
        ]
    }

    fn is_nil_doc_id(id: [u8; 16]) -> bool {
        id == NIL_DOC_ID
    }

    fn make_error(
        code: ErrorCodeV1,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: impl Into<String>,
        retryable: bool,
    ) -> ErrorV1 {
        ErrorV1 {
            schema_version: SCHEMA_VERSION_V1,
            code,
            correlation,
            field,
            diagnostic: diagnostic.into(),
            retryable,
        }
    }

    fn checked_sum(
        parts: &[usize],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<usize, ErrorV1> {
        let mut total: usize = 0;
        for &part in parts {
            total = total.checked_add(part).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    field,
                    "record count arithmetic overflow",
                    false,
                )
            })?;
        }
        Ok(total)
    }

    fn count_operand_records(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let components = operands.iter().filter(|op| op.component.is_some()).count();
        checked_sum(
            &[operands.len(), components],
            correlation,
            FamilyFieldV1::Operands,
        )
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            if op.object_id == NIL_ID {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operands,
                    "operand object_id must be nonnil",
                    false,
                ));
            }
            if op.component.is_some() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::Operands,
                    "BlockResetScale applies only to whole block instances, not sub-object components",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_point(
        point: Point3,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if point.iter().all(|v| v.is_finite()) {
            Ok(())
        } else {
            Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                "point coordinates must be finite",
                false,
            ))
        }
    }

    fn validate_frame(
        frame: &CPlaneFrameV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        validate_point(frame.origin, correlation, FamilyFieldV1::Frame)?;
        validate_point(frame.x_axis, correlation, FamilyFieldV1::Frame)?;
        validate_point(frame.y_axis, correlation, FamilyFieldV1::Frame)?;
        validate_point(frame.z_axis, correlation, FamilyFieldV1::Frame)?;
        Ok(())
    }

    fn validate_text_bounds(
        text: &str,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let len = text.len();
        if len > MAX_TEXT_FIELD_BYTES || len > MAX_AGGREGATE_PAYLOAD_BYTES {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                format!("text byte length {len} exceeds V1 text limit {MAX_TEXT_FIELD_BYTES}"),
                false,
            ));
        }
        Ok(())
    }

    fn validate_event_value(
        value: &EventValueV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Family(
                    FamilyActionV1::SetMode(_)
                    | FamilyActionV1::OpenModePrompt
                    | FamilyActionV1::ConfirmSelection
                    | FamilyActionV1::Cancel,
                ) => Ok(()),
                ParsedInputV1::Point(point) => {
                    validate_point(*point, correlation, FamilyFieldV1::Input)
                }
                ParsedInputV1::Scalar(val) => {
                    if val.is_finite() {
                        Ok(())
                    } else {
                        Err(make_error(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Input,
                            "scalar value must be finite",
                            false,
                        ))
                    }
                }
                ParsedInputV1::Text(text) => {
                    validate_text_bounds(text, correlation, FamilyFieldV1::Input)
                }
                ParsedInputV1::Select(operands) => {
                    let count = count_operand_records(operands, correlation)?;
                    if count > MAX_TOTAL_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Operands,
                            format!(
                                "select operand record count {count} exceeds V1 limit {MAX_TOTAL_RECORDS}"
                            ),
                            false,
                        ));
                    }
                    validate_operands(operands, correlation)
                }
                ParsedInputV1::Family(FamilyActionV1::SelectIds(ids)) => {
                    if ids.len() > MAX_TOTAL_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Input,
                            format!(
                                "selection count {} exceeds V1 limit {MAX_TOTAL_RECORDS}",
                                ids.len()
                            ),
                            false,
                        ));
                    }
                    for &id in ids {
                        if id == NIL_ID {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                correlation,
                                FamilyFieldV1::Input,
                                "selected object ID must be nonnil",
                                false,
                            ));
                        }
                    }
                    Ok(())
                }
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION_V1 {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedVersion,
                        correlation,
                        FamilyFieldV1::ServiceReply,
                        format!(
                            "unsupported ServiceReplyV1 schema_version {}; expected {}",
                            reply.schema_version, SCHEMA_VERSION_V1
                        ),
                        false,
                    ));
                }
                if reply.correlation.session_id == 0
                    || reply.correlation.service_request_id == 0
                    || is_nil_doc_id(reply.correlation.document_id)
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::ServiceReply,
                        "service reply correlation requires nonzero IDs",
                        false,
                    ));
                }
                Ok(())
            }
        }
    }
}
