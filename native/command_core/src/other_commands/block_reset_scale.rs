// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline V1 command-state and planning contract for `BlockResetScale` (#988).
//!
//! # Activation Boundary (Option A Offline Pattern)
//!
//! `BlockResetScale` is not yet part of `catalog::BASE`, `catalog::LATE`,
//! `tests/data/command_registry_{base,final}.tsv`, or `narwhal3d/commands.py`.
//! To preserve catalog/menubar/toolbar parity, this module defines only the
//! offline pure-Rust library contract under
//! `other_commands::block_reset_scale::v1`. It does not allocate a production
//! `CommandId`, register in `catalog::NATIVE`, add C ABI exports, or touch
//! Python files.
//!
//! # Behaviour Summary
//!
//! - Selects block instances (`"Select block instances to reset scale:"`).
//!   Non-instance objects in preselection or interactive selection are ignored
//!   and counted (`ignored_non_instance_count`).
//! - Preselection with at least one block instance applies the remembered
//!   `Mode=One|Auto` immediately without prompting.
//! - Option `Mode=One|Auto` persists across session state via
//!   [`v1::SessionDefaultsV1`] and [`v1::Session::remembered_mode`].
//! - Decomposes each instance's 4x4 affine transform as `T * R * S` and resets
//!   scale while keeping rotation `R` and insertion point `T` fixed within
//!   `1e-12`:
//!   - `One`: `(1.0, 1.0, 1.0)`
//!   - `Auto`: if two axes match within `1e-12`, the third takes that matching
//!     value; otherwise all three take `(sx + sy + sz) / 3.0`.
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
    use std::collections::{BTreeMap, BTreeSet};

    /// Required V1 schema version for all inputs, events, service messages,
    /// steps, plans, and errors in this module.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 bound: maximum total records across nested operand, component,
    /// document-object, selection, patch, and action lists.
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

    /// Tolerance used for axis scale equality and `R`/`T` preservation checks.
    pub const SCALE_MATCH_TOLERANCE: f64 = 1e-12;

    const ORTHOGONALITY_TOLERANCE: f64 = 1e-12;
    const SINGULAR_TOLERANCE: f64 = 1e-12;

    /// Prompt text for selecting block instances.
    pub const SELECT_INSTANCES_PROMPT: &str = "Select block instances to reset scale:";

    /// Prompt text for selecting the `Mode` option (`One` / `Auto`).
    pub const MODE_OPTION_PROMPT: &str = "Scale reset mode (One/Auto):";

    /// Three-dimensional point or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Row-major 3x3 linear matrix.
    pub type Matrix3 = [[f64; 3]; 3];

    /// Row-major 4x4 affine transform matrix transforming column vectors `p' = M * p`.
    pub type Matrix4 = [[f64; 4]; 4];

    /// Non-nil 16-byte stable object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil 16-byte stable block definition identifier.
    pub type BlockDefinitionIdV1 = [u8; 16];

    const NIL_ID: [u8; 16] = [0u8; 16];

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
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable operand reference preserving object ID and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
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
        /// If two axes match within `1e-12`, the third takes that value;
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

    /// Document object classification for `BlockResetScale` admission.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum DocumentObjectKindV1 {
        BlockInstance {
            definition_id: BlockDefinitionIdV1,
            transform: Matrix4,
        },
        NonInstance,
    }

    /// Authoritative immutable document object fact supplied at [`Session::begin`].
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct DocumentObjectFactV1 {
        pub operand: OperandRefV1,
        pub kind: DocumentObjectKindV1,
    }

    /// Family-specific initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: BlockResetScaleOperationV1,
        pub remembered_mode: ResetScaleModeV1,
        pub document_objects: Vec<DocumentObjectFactV1>,
        pub preselected_ids: Vec<ObjectIdV1>,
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
        SelectIds(Vec<ObjectIdV1>),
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
        pub staged_instance_ids: Vec<ObjectIdV1>,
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
        pub instance_id: ObjectIdV1,
        pub definition_id: BlockDefinitionIdV1,
        pub original_scale: [f64; 3],
        pub new_scale: [f64; 3],
        pub old_transform: Matrix4,
        pub new_transform: Matrix4,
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
        pub consume_ids: Vec<ObjectIdV1>,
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
                || is_nil_id(self.correlation.document_id)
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
                if is_nil_id(patch.instance_id)
                    || is_nil_id(patch.definition_id)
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
                let old_dec = decompose_trs(&patch.old_transform, corr, FamilyFieldV1::Patches)?;
                let new_dec = decompose_trs(&patch.new_transform, corr, FamilyFieldV1::Patches)?;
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
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidTransform,
                        corr,
                        FamilyFieldV1::Patches,
                        "BlockResetScale patch must preserve rotation and translation",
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
                let [ox, oy, oz] = old_dec.scale;
                let is_noop = approx_equal_scale(ox, expected_target)
                    && approx_equal_scale(oy, expected_target)
                    && approx_equal_scale(oz, expected_target)
                    && max_matrix_diff(&patch.old_transform, &patch.new_transform) <= target_tol;
                if is_noop {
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
            let patch_ids_ordered: Vec<ObjectIdV1> =
                patches.iter().map(|p| p.instance_id).collect();
            let operand_ids_ordered: Vec<ObjectIdV1> =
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
        /// document identity, revision, and block instance snapshot before
        /// host publication.
        pub fn verify_preconditions(
            &self,
            live_document_id: [u8; 16],
            live_revision: u64,
            live_objects: &[DocumentObjectFactV1],
        ) -> Result<(), ErrorV1> {
            self.validate()?;
            let corr = Some(self.correlation);
            if is_nil_id(live_document_id) || live_document_id != self.correlation.document_id {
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

            let mut live_by_id: BTreeMap<ObjectIdV1, &DocumentObjectFactV1> = BTreeMap::new();
            for fact in live_objects {
                if is_nil_id(fact.operand.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::DocumentObjects,
                        "live object ID must be nonnil",
                        false,
                    ));
                }
                if fact.operand.component.is_some() {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::DocumentObjects,
                        "sub-object components cannot be acknowledged as whole block instances",
                        false,
                    ));
                }
                if live_by_id.insert(fact.operand.object_id, fact).is_some() {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::DocumentObjects,
                        "duplicate object ID in live_objects at acknowledgement",
                        false,
                    ));
                }
            }

            let FamilyPlanV1::BlockResetScale { patches, .. } = &self.family;
            for (expected_op, patch) in self.expected_operands.iter().zip(patches.iter()) {
                let Some(live) = live_by_id.get(&patch.instance_id) else {
                    return Err(make_error(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::Patches,
                        "target block instance is no longer present in the live document",
                        false,
                    ));
                };
                if live.operand.revision != expected_op.revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Operands,
                        "target block instance revision changed between planning and acknowledgement",
                        false,
                    ));
                }
                match live.kind {
                    DocumentObjectKindV1::BlockInstance {
                        definition_id,
                        transform,
                    } => {
                        if definition_id != patch.definition_id || transform != patch.old_transform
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
                    DocumentObjectKindV1::NonInstance => {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Patches,
                            "target object is no longer a block instance",
                            false,
                        ));
                    }
                }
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

    #[derive(Clone, Copy, Debug, PartialEq)]
    struct InstanceEntry {
        revision: u64,
        definition_id: BlockDefinitionIdV1,
        transform: Matrix4,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitInput {
            stage: PromptStageV1,
            staged_instance_ids: Vec<ObjectIdV1>,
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
        instances: BTreeMap<ObjectIdV1, InstanceEntry>,
        non_instances: BTreeSet<ObjectIdV1>,
        operand_revisions: BTreeMap<ObjectIdV1, u64>,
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
        /// If `preselected_ids` contains at least one block instance, non-instances
        /// in `preselected_ids` are ignored and counted and the session computes
        /// the plan immediately using `input.family.remembered_mode` without
        /// prompting.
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
            if input.correlation.session_id == 0 || is_nil_id(input.correlation.document_id) {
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
                    input.family.document_objects.len(),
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

            let mut instances = BTreeMap::new();
            let mut non_instances = BTreeSet::new();
            let mut operand_revisions = BTreeMap::new();

            for fact in &input.family.document_objects {
                let id = fact.operand.object_id;
                if is_nil_id(id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::DocumentObjects,
                        "document object ID must be nonnil",
                        false,
                    ));
                }
                if fact.operand.component.is_some() {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::DocumentObjects,
                        "sub-object components cannot be block instances",
                        false,
                    ));
                }
                if operand_revisions.contains_key(&id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::DocumentObjects,
                        "duplicate object ID in document_objects",
                        false,
                    ));
                }
                operand_revisions.insert(id, fact.operand.revision);
                match fact.kind {
                    DocumentObjectKindV1::BlockInstance {
                        definition_id,
                        transform,
                    } => {
                        if is_nil_id(definition_id) {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::DocumentObjects,
                                "block instance definition_id must be nonnil",
                                false,
                            ));
                        }
                        instances.insert(
                            id,
                            InstanceEntry {
                                revision: fact.operand.revision,
                                definition_id,
                                transform,
                            },
                        );
                    }
                    DocumentObjectKindV1::NonInstance => {
                        non_instances.insert(id);
                    }
                }
            }

            for op in &input.operands {
                if let Some(&existing_rev) = operand_revisions.get(&op.object_id) {
                    if existing_rev != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Operands,
                            "operand revision conflicts with document_objects snapshot",
                            false,
                        ));
                    }
                } else {
                    operand_revisions.insert(op.object_id, op.revision);
                }
            }

            for &id in &input.family.preselected_ids {
                if is_nil_id(id) {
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
                instances,
                non_instances,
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
                if session.instances.contains_key(&id) {
                    preselected_instances.push(id);
                } else {
                    // Any non-instance (explicit NonInstance or unknown object) is ignored and counted.
                    let _ = session.non_instances.contains(&id);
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
                    "preselection contained no block instances; non-instance objects were ignored",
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

            if event.correlation.session_id == 0 || is_nil_id(event.correlation.document_id) {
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
            staged_instance_ids: &[ObjectIdV1],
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
                        let ids: Vec<ObjectIdV1> = operands.iter().map(|op| op.object_id).collect();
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
            staged_ids: &[ObjectIdV1],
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
            staged_ids: &mut Vec<ObjectIdV1>,
            ignored: &mut usize,
            candidate_ids: &[ObjectIdV1],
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

            let mut seen_instances: BTreeSet<ObjectIdV1> = staged_ids.iter().copied().collect();
            let mut next_staged = staged_ids.clone();
            let mut seen_in_batch = BTreeSet::new();
            let mut newly_ignored = 0usize;
            let mut added_instances = 0usize;

            for &id in candidate_ids {
                if !seen_in_batch.insert(id) {
                    continue;
                }
                if let Some(entry) = self.instances.get(&id) {
                    // Validate transform before staging so invalid/singular targets
                    // never enter staged_ids.
                    let _ = decompose_trs(
                        &entry.transform,
                        Some(correlation),
                        FamilyFieldV1::DocumentObjects,
                    )?;
                    if seen_instances.insert(id) {
                        next_staged.push(id);
                        added_instances += 1;
                    }
                } else {
                    let _ = self.non_instances.contains(&id);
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
                if self.instances.contains_key(&id) || self.non_instances.contains(&id) {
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
            instance_ids: &[ObjectIdV1],
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let mut patches = Vec::new();
            let mut expected_operands = Vec::new();
            let mut unchanged_instance_count = 0usize;

            for &id in instance_ids {
                let entry = self.instances.get(&id).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::MissingObject,
                        Some(correlation),
                        FamilyFieldV1::Patches,
                        "selected block instance missing from snapshot",
                        false,
                    )
                })?;
                let reset = reset_transform_scale(
                    &entry.transform,
                    self.mode,
                    Some(correlation),
                    FamilyFieldV1::DocumentObjects,
                )?;
                if reset.changed {
                    patches.push(BlockTransformPatchV1 {
                        instance_id: id,
                        definition_id: entry.definition_id,
                        original_scale: reset.original_scale,
                        new_scale: reset.new_scale,
                        old_transform: entry.transform,
                        new_transform: reset.matrix,
                    });
                    expected_operands.push(OperandRefV1 {
                        object_id: id,
                        revision: entry.revision,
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

    struct TrsDecomposition {
        translation: Point3,
        rotation: Matrix3,
        scale: [f64; 3],
    }

    struct ResetTransformResult {
        original_scale: [f64; 3],
        new_scale: [f64; 3],
        matrix: Matrix4,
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
        matrix: &Matrix4,
        mode: ResetScaleModeV1,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<ResetTransformResult, ErrorV1> {
        let decomp = decompose_trs(matrix, correlation, field)?;
        let target = compute_target_scale(decomp.scale, mode);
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
        let recomposed = compose_trs(
            decomp.translation,
            &decomp.rotation,
            new_scale,
            correlation,
            field,
        )?;
        let [ox, oy, oz] = decomp.scale;
        let changed = !approx_equal_scale(ox, target)
            || !approx_equal_scale(oy, target)
            || !approx_equal_scale(oz, target)
            || max_matrix_diff(matrix, &recomposed)
                > SCALE_MATCH_TOLERANCE * 1.0_f64.max(target.abs());
        Ok(ResetTransformResult {
            original_scale: decomp.scale,
            new_scale,
            matrix: recomposed,
            changed,
        })
    }

    fn validate_affine_matrix(
        matrix: &Matrix4,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        for row in matrix {
            for &value in row {
                if !value.is_finite() {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        correlation,
                        field,
                        "transform matrix contains NaN or infinite entry",
                        false,
                    ));
                }
            }
        }
        let [_, _, _, [b0, b1, b2, b3]] = *matrix;
        if b0 != 0.0 || b1 != 0.0 || b2 != 0.0 || b3 != 1.0 {
            return Err(make_error(
                ErrorCodeV1::InvalidTransform,
                correlation,
                field,
                "affine matrix bottom row must be [0, 0, 0, 1]",
                false,
            ));
        }
        Ok(())
    }

    fn decompose_trs(
        matrix: &Matrix4,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<TrsDecomposition, ErrorV1> {
        validate_affine_matrix(matrix, correlation, field)?;
        let [[m00, m01, m02, tx], [m10, m11, m12, ty], [m20, m21, m22, tz], _] = *matrix;
        let translation = [tx, ty, tz];

        let c0 = [m00, m10, m20];
        let c1 = [m01, m11, m21];
        let c2 = [m02, m12, m22];

        let s0 = norm3(c0);
        let s1 = norm3(c1);
        let s2 = norm3(c2);
        if !s0.is_finite()
            || !s1.is_finite()
            || !s2.is_finite()
            || s0 <= SINGULAR_TOLERANCE
            || s1 <= SINGULAR_TOLERANCE
            || s2 <= SINGULAR_TOLERANCE
        {
            return Err(make_error(
                ErrorCodeV1::SingularTransform,
                correlation,
                field,
                "transform matrix has zero-scale or singular column",
                false,
            ));
        }

        let u0 = scale3(c0, 1.0 / s0);
        let u1 = scale3(c1, 1.0 / s1);
        let u2 = scale3(c2, 1.0 / s2);

        let u_det = det3_cols(u0, u1, u2);
        if !u_det.is_finite() || u_det.abs() <= SINGULAR_TOLERANCE {
            return Err(make_error(
                ErrorCodeV1::SingularTransform,
                correlation,
                field,
                "transform matrix has linearly dependent axes",
                false,
            ));
        }

        let max_dot = dot3(u0, u1)
            .abs()
            .max(dot3(u0, u2).abs())
            .max(dot3(u1, u2).abs());
        if max_dot <= ORTHOGONALITY_TOLERANCE {
            return Ok(TrsDecomposition {
                translation,
                rotation: cols_to_mat3(u0, u1, u2),
                scale: [s0, s1, s2],
            });
        }

        let linear = [[m00, m01, m02], [m10, m11, m12], [m20, m21, m22]];
        let max_s = s0.max(s1).max(s2);
        let initial_scale = max_s * ((s0 / max_s) * (s1 / max_s) * (s2 / max_s)).cbrt();
        let rotation = polar_orthogonal_factor(&linear, initial_scale, correlation, field)?;
        let stretch = mat3_mul(&mat3_transpose(&rotation), &linear);
        let [[p00, _, _], [_, p11, _], [_, _, p22]] = stretch;
        if !p00.is_finite()
            || !p11.is_finite()
            || !p22.is_finite()
            || p00 <= SINGULAR_TOLERANCE
            || p11 <= SINGULAR_TOLERANCE
            || p22 <= SINGULAR_TOLERANCE
        {
            return Err(make_error(
                ErrorCodeV1::SingularTransform,
                correlation,
                field,
                "sheared transform decomposed to singular stretch",
                false,
            ));
        }
        Ok(TrsDecomposition {
            translation,
            rotation,
            scale: [p00, p11, p22],
        })
    }

    fn compose_trs(
        translation: Point3,
        rotation: &Matrix3,
        scale: [f64; 3],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<Matrix4, ErrorV1> {
        let [[r00, r01, r02], [r10, r11, r12], [r20, r21, r22]] = *rotation;
        let [tx, ty, tz] = translation;
        let [sx, sy, sz] = scale;
        if !sx.is_finite()
            || !sy.is_finite()
            || !sz.is_finite()
            || sx.abs() <= SINGULAR_TOLERANCE
            || sy.abs() <= SINGULAR_TOLERANCE
            || sz.abs() <= SINGULAR_TOLERANCE
        {
            return Err(make_error(
                ErrorCodeV1::SingularTransform,
                correlation,
                field,
                "compose_trs scale must be finite and non-zero",
                false,
            ));
        }
        let c0 = [r00, r10, r20];
        let c1 = [r01, r11, r21];
        let c2 = [r02, r12, r22];
        let n0 = norm3(c0);
        let n1 = norm3(c1);
        let n2 = norm3(c2);
        if !n0.is_finite()
            || !n1.is_finite()
            || !n2.is_finite()
            || n0 <= SINGULAR_TOLERANCE
            || n1 <= SINGULAR_TOLERANCE
            || n2 <= SINGULAR_TOLERANCE
        {
            return Err(make_error(
                ErrorCodeV1::SingularTransform,
                correlation,
                field,
                "compose_trs rotation basis has zero-length column",
                false,
            ));
        }
        let unit_det = det3_cols(
            scale3(c0, 1.0 / n0),
            scale3(c1, 1.0 / n1),
            scale3(c2, 1.0 / n2),
        );
        if !unit_det.is_finite() || unit_det.abs() <= SINGULAR_TOLERANCE {
            return Err(make_error(
                ErrorCodeV1::SingularTransform,
                correlation,
                field,
                "compose_trs rotation basis is singular or indeterminate",
                false,
            ));
        }
        let matrix = [
            [r00 * sx, r01 * sy, r02 * sz, tx],
            [r10 * sx, r11 * sy, r12 * sz, ty],
            [r20 * sx, r21 * sy, r22 * sz, tz],
            [0.0, 0.0, 0.0, 1.0],
        ];
        validate_affine_matrix(&matrix, correlation, field)?;
        Ok(matrix)
    }

    fn approx_equal_scale(a: f64, b: f64) -> bool {
        (a - b).abs() <= SCALE_MATCH_TOLERANCE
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

    fn mat3_close(a: &Matrix3, b: &Matrix3, tol: f64) -> bool {
        a.iter().zip(b.iter()).all(|(ra, rb)| {
            ra.iter()
                .zip(rb.iter())
                .all(|(va, vb)| (va - vb).abs() <= tol)
        })
    }

    fn max_matrix_diff(a: &Matrix4, b: &Matrix4) -> f64 {
        let mut max_diff = 0.0_f64;
        for (ra, rb) in a.iter().zip(b.iter()) {
            for (&va, &vb) in ra.iter().zip(rb.iter()) {
                let diff = (va - vb).abs();
                if diff > max_diff {
                    max_diff = diff;
                }
            }
        }
        max_diff
    }

    fn dot3(a: Point3, b: Point3) -> f64 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    fn norm3(a: Point3) -> f64 {
        let max_abs = a[0].abs().max(a[1].abs()).max(a[2].abs());
        if max_abs == 0.0 || !max_abs.is_finite() {
            return max_abs;
        }
        let inv = 1.0 / max_abs;
        let [x, y, z] = [a[0] * inv, a[1] * inv, a[2] * inv];
        max_abs * (x * x + y * y + z * z).sqrt()
    }

    fn scale3(a: Point3, s: f64) -> Point3 {
        [a[0] * s, a[1] * s, a[2] * s]
    }

    fn cols_to_mat3(c0: Point3, c1: Point3, c2: Point3) -> Matrix3 {
        [
            [c0[0], c1[0], c2[0]],
            [c0[1], c1[1], c2[1]],
            [c0[2], c1[2], c2[2]],
        ]
    }

    fn det3_cols(c0: Point3, c1: Point3, c2: Point3) -> f64 {
        c0[0] * (c1[1] * c2[2] - c1[2] * c2[1]) - c1[0] * (c0[1] * c2[2] - c0[2] * c2[1])
            + c2[0] * (c0[1] * c1[2] - c0[2] * c1[1])
    }

    fn det3(m: &Matrix3) -> f64 {
        let [[a00, a01, a02], [a10, a11, a12], [a20, a21, a22]] = *m;
        a00 * (a11 * a22 - a12 * a21) - a01 * (a10 * a22 - a12 * a20)
            + a02 * (a10 * a21 - a11 * a20)
    }

    fn mat3_transpose(m: &Matrix3) -> Matrix3 {
        let [[a00, a01, a02], [a10, a11, a12], [a20, a21, a22]] = *m;
        [[a00, a10, a20], [a01, a11, a21], [a02, a12, a22]]
    }

    fn mat3_mul(a: &Matrix3, b: &Matrix3) -> Matrix3 {
        let [[a00, a01, a02], [a10, a11, a12], [a20, a21, a22]] = *a;
        let [[b00, b01, b02], [b10, b11, b12], [b20, b21, b22]] = *b;
        [
            [
                a00 * b00 + a01 * b10 + a02 * b20,
                a00 * b01 + a01 * b11 + a02 * b21,
                a00 * b02 + a01 * b12 + a02 * b22,
            ],
            [
                a10 * b00 + a11 * b10 + a12 * b20,
                a10 * b01 + a11 * b11 + a12 * b21,
                a10 * b02 + a11 * b12 + a12 * b22,
            ],
            [
                a20 * b00 + a21 * b10 + a22 * b20,
                a20 * b01 + a21 * b11 + a22 * b21,
                a20 * b02 + a21 * b12 + a22 * b22,
            ],
        ]
    }

    fn frobenius_norm(m: &Matrix3) -> f64 {
        let mut max_abs = 0.0_f64;
        for row in m {
            for &v in row {
                let a = v.abs();
                if !a.is_finite() {
                    return a;
                }
                if a > max_abs {
                    max_abs = a;
                }
            }
        }
        if max_abs == 0.0 {
            return 0.0;
        }
        let inv = 1.0 / max_abs;
        let mut sum = 0.0_f64;
        for row in m {
            for &v in row {
                let s = v * inv;
                sum += s * s;
            }
        }
        max_abs * sum.sqrt()
    }

    fn inverse_transpose_3x3(
        m: &Matrix3,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<Matrix3, ErrorV1> {
        let det = det3(m);
        if !det.is_finite() || det.abs() <= 1e-30 {
            return Err(make_error(
                ErrorCodeV1::SingularTransform,
                correlation,
                field,
                "singular linear matrix in polar decomposition",
                false,
            ));
        }
        let [[a00, a01, a02], [a10, a11, a12], [a20, a21, a22]] = *m;
        let inv_det = 1.0 / det;
        let result = [
            [
                (a11 * a22 - a12 * a21) * inv_det,
                (a12 * a20 - a10 * a22) * inv_det,
                (a10 * a21 - a11 * a20) * inv_det,
            ],
            [
                (a02 * a21 - a01 * a22) * inv_det,
                (a00 * a22 - a02 * a20) * inv_det,
                (a01 * a20 - a00 * a21) * inv_det,
            ],
            [
                (a01 * a12 - a02 * a11) * inv_det,
                (a02 * a10 - a00 * a12) * inv_det,
                (a00 * a11 - a01 * a10) * inv_det,
            ],
        ];
        for row in &result {
            for &v in row {
                if !v.is_finite() {
                    return Err(make_error(
                        ErrorCodeV1::SingularTransform,
                        correlation,
                        field,
                        "non-finite inverse in polar decomposition",
                        false,
                    ));
                }
            }
        }
        Ok(result)
    }

    fn polar_orthogonal_factor(
        linear: &Matrix3,
        initial_scale: f64,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<Matrix3, ErrorV1> {
        if !initial_scale.is_finite() || initial_scale <= SINGULAR_TOLERANCE {
            return Err(make_error(
                ErrorCodeV1::SingularTransform,
                correlation,
                field,
                "degenerate initial scale in polar decomposition",
                false,
            ));
        }
        let inv_s = 1.0 / initial_scale;
        let mut q = [
            [
                linear[0][0] * inv_s,
                linear[0][1] * inv_s,
                linear[0][2] * inv_s,
            ],
            [
                linear[1][0] * inv_s,
                linear[1][1] * inv_s,
                linear[1][2] * inv_s,
            ],
            [
                linear[2][0] * inv_s,
                linear[2][1] * inv_s,
                linear[2][2] * inv_s,
            ],
        ];
        for _ in 0..32 {
            let inv_t = inverse_transpose_3x3(&q, correlation, field)?;
            let n_q = frobenius_norm(&q);
            let n_inv_t = frobenius_norm(&inv_t);
            if !n_q.is_finite() || !n_inv_t.is_finite() || n_q <= 1e-30 || n_inv_t <= 1e-30 {
                return Err(make_error(
                    ErrorCodeV1::SingularTransform,
                    correlation,
                    field,
                    "singular polar iteration step",
                    false,
                ));
            }
            let gamma = (n_inv_t / n_q).sqrt();
            let inv_gamma = 1.0 / gamma;
            let mut next = [[0.0_f64; 3]; 3];
            let mut step_diff = 0.0_f64;
            for ((row_n, row_q), row_it) in next.iter_mut().zip(q.iter()).zip(inv_t.iter()) {
                for ((cell_n, &cell_q), &cell_it) in
                    row_n.iter_mut().zip(row_q.iter()).zip(row_it.iter())
                {
                    let val = 0.5 * (gamma * cell_q + inv_gamma * cell_it);
                    if !val.is_finite() {
                        return Err(make_error(
                            ErrorCodeV1::SingularTransform,
                            correlation,
                            field,
                            "non-finite polar iteration step",
                            false,
                        ));
                    }
                    *cell_n = val;
                    let diff = (val - cell_q).abs();
                    if diff > step_diff {
                        step_diff = diff;
                    }
                }
            }
            q = next;
            if step_diff <= 1e-14 {
                break;
            }
        }
        let qtq = mat3_mul(&mat3_transpose(&q), &q);
        for (r, row) in qtq.iter().enumerate() {
            for (c, &val) in row.iter().enumerate() {
                let expected = if r == c { 1.0 } else { 0.0 };
                if !val.is_finite() || (val - expected).abs() > 1e-9 {
                    return Err(make_error(
                        ErrorCodeV1::SingularTransform,
                        correlation,
                        field,
                        "polar decomposition did not converge to orthogonal basis",
                        false,
                    ));
                }
            }
        }
        Ok(q)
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

    fn is_nil_id(id: [u8; 16]) -> bool {
        id == NIL_ID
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
            if is_nil_id(op.object_id) {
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
                        if is_nil_id(id) {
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
                    || is_nil_id(reply.correlation.document_id)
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
