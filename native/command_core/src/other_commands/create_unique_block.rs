// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline V1 command-state and planning foundation for `CreateUniqueBlock` (#991).
//!
//! `CreateUniqueBlock` selects one or more unlocked instances of the same block
//! definition, computes or accepts a collision-free unique definition name via
//! the shared [`narwhal_document_core::blocks::BlockTable`], and emits an
//! immutable [`v1::PlanV1`] to clone the definition (preserving metadata and
//! nested/geometry member descriptors) and retarget only the selected instances
//! in place (preserving instance IDs and [`narwhal_document_core::blocks::AffineTransform4x4`]
//! transforms, creating no new geometry, leaving analytic masters untouched,
//! and recording a single Undo step on host apply).
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library contract** under
//! `other_commands::create_unique_block::v1`. It does **not** allocate a
//! production `CommandId`, set `Executor::Native` in `catalog.rs`, add C ABI
//! exports, or mutate any live host document implicitly during planning.
//! Explicit callers may apply a validated [`v1::PlanV1`] to a caller-owned
//! [`narwhal_document_core::blocks::BlockTable`] via [`v1::apply_plan_to_table`].
//!
//! # OURS choices
//!
//! - Prompt text, V1 correlation/request watermarks, resource bounds, and the
//!   `ResolveUniqueBlock` service exchange are this project's V1 contract.
//! - Auto-generated unique names delegate directly to
//!   [`narwhal_document_core::blocks::BlockTable::next_unique_definition_name`]
//!   (`"<SourceName>_1"`, `"<SourceName>_2"`, ...), skipping any name that
//!   collides case-insensitively with an existing block definition.
//! - `Cancel` is accepted at every live stage (including while a service reply
//!   is pending) and completes cleanly with no plan and no Undo record.

/// Version 1 offline Rust contract for `CreateUniqueBlock`.
pub mod v1 {
    use crate::protocol::{strip, Descriptor, StepKind};
    pub use narwhal_document_core::blocks::{
        fold_definition_name, normalize_definition_name, AffineTransform4x4, BlockDefinition,
        BlockDefinitionId, BlockError, BlockInstance, BlockLinkMode, BlockMember, BlockMemberKind,
        BlockTable, GroupId, LayerId, MemberGeometryKind, NonInstanceObject, ObjectId, ObjectState,
        MAX_BLOCK_NAME_BYTES, MAX_NESTING_DEPTH, NIL_ID,
    };
    use std::collections::{BTreeMap, BTreeSet};

    /// Required V1 schema version for all inputs, events, service messages,
    /// steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS: maximum total records across nested operand, definition, object,
    /// retarget, and action lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;

    /// OURS: maximum planned retarget output instances in one [`PlanV1`].
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS: derived target bound so `expected_operands` + `instance_retargets`
    /// fit comfortably inside `MAX_TOTAL_RECORDS`.
    pub const MAX_SELECTED_TARGETS: usize = MAX_TOTAL_RECORDS / 2;

    /// OURS: maximum UTF-8 byte length for any individual text field.
    pub const MAX_TEXT_FIELD_BYTES: usize = 16_384;

    /// OURS: maximum aggregate byte length across text payloads in one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// OURS: prompt for selecting block instances to make unique.
    pub const CREATE_UNIQUE_BLOCK_SELECT_PROMPT: &str = "Select block instances to make unique:";

    /// OURS: prompt prefix for confirming or overriding the new unique definition name.
    pub const CREATE_UNIQUE_BLOCK_NAME_PROMPT_PREFIX: &str = "Unique block definition name";

    /// Three-dimensional coordinate or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Non-nil `u64` object identifier from [`narwhal_document_core::blocks::ObjectId`].
    pub type ObjectIdV1 = ObjectId;

    /// Non-nil `u64` block definition identifier from [`narwhal_document_core::blocks::BlockDefinitionId`].
    pub type BlockDefIdV1 = BlockDefinitionId;

    /// Session-local correlation header carried by inputs, events, steps, and plans.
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

    /// Stable component reference preserving owner identity and revision.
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

    /// Operation admitted by this command family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum BlockOperationV1 {
        CreateUniqueBlock,
    }

    impl BlockOperationV1 {
        /// Canonical command name.
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::CreateUniqueBlock => "CreateUniqueBlock",
            }
        }

        /// Builds the matching `protocol::Descriptor` and validates its invariants.
        pub fn descriptor(self) -> Descriptor {
            Descriptor {
                name: self.command_name().to_owned(),
                steps: vec![
                    (
                        CREATE_UNIQUE_BLOCK_SELECT_PROMPT.to_owned(),
                        StepKind::ObjectsMulti,
                    ),
                    (
                        format!("{CREATE_UNIQUE_BLOCK_NAME_PROMPT_PREFIX} <Auto>:"),
                        StepKind::Text,
                    ),
                ],
                variable_points: false,
                options: Vec::new(),
                preselect_names: 1,
                cancel_on_empty_set: true,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Family-specific initial snapshot for [`Session::begin`], backed by the
    /// shared [`BlockTable`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: BlockOperationV1,
        pub block_table: BlockTable,
        /// Optional per-object snapshot revisions; unlisted objects default to
        /// `correlation.document_revision`.
        pub object_revisions: BTreeMap<ObjectIdV1, u64>,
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

    /// Parsed interactive input variants accepted by [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        ConfirmSelection,
        AcceptDefaultName,
        DefinitionName(String),
    }

    /// Service kind discriminator for [`ServiceCorrelationV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveUniqueBlock,
        /// OURS: constructible wrong-kind discriminator for service-mismatch tests.
        UnexpectedKindControl,
    }

    /// Correlation header binding one pending service request to its exact reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Family-specific service request payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ResolveUniqueBlock {
            instance_ids: Vec<ObjectIdV1>,
            source_definition_id: BlockDefIdV1,
            target_definition_name: String,
        },
    }

    /// Versioned service request emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Family-specific service reply payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        BlockTargetsResolved {
            instance_ids: Vec<ObjectIdV1>,
            source_definition_id: BlockDefIdV1,
            source_definition_name: String,
            resolved_unique_name: String,
            transforms: Vec<AffineTransform4x4>,
        },
        NamedRefusal {
            error: ErrorV1,
        },
    }

    /// Versioned service reply fed back into [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Event payload distinguishing parsed user input from a typed service reply.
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

    /// Interactive prompt stage for `CreateUniqueBlock`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum BlockPromptStageV1 {
        SelectInstances,
        EnterDefinitionName,
    }

    /// Family prompt snapshot returned while awaiting interactive input.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyPromptV1 {
        pub operation: BlockOperationV1,
        pub stage: BlockPromptStageV1,
        pub prompt: String,
        pub staged_ids: Vec<ObjectIdV1>,
        pub source_definition_id: Option<BlockDefIdV1>,
        pub default_unique_name: Option<String>,
    }

    /// Source-compatible actions offered at an interactive prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        ConfirmSelection,
        AcceptDefaultName,
        Cancel,
    }

    /// Explicit no-change reason (reserved for V1 completeness).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Document history-record intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// One instance retarget instruction inside [`FamilyPlanV1::CreateUniqueBlock`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InstanceRetargetV1 {
        pub instance_id: ObjectIdV1,
        pub expected_source_definition_id: BlockDefIdV1,
        pub preserved_transform: AffineTransform4x4,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        CreateUniqueBlock {
            source_definition_id: BlockDefIdV1,
            source_definition_name: String,
            new_definition_name: String,
            instance_retargets: Vec<InstanceRetargetV1>,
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

    /// Result summary produced when [`apply_plan_to_table`] executes a [`PlanV1`]
    /// against a [`BlockTable`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct AppliedUniqueBlockV1 {
        pub source_definition_id: BlockDefIdV1,
        pub new_definition_id: BlockDefIdV1,
        pub new_definition_name: String,
        pub retargeted_instance_ids: Vec<ObjectIdV1>,
    }

    impl PlanV1 {
        /// Validates schema version, identity, non-deletion, resource bounds,
        /// operand matching, affine transform validity, and family invariants.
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
                    "plan correlation requires nonzero session_id, nonzero request_id, and non-nil document_id",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "CreateUniqueBlock retargets instances in place and must have empty consume_ids",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "CreateUniqueBlock plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }
            validate_operands(&self.expected_operands, corr, true)?;

            let FamilyPlanV1::CreateUniqueBlock {
                source_definition_id,
                source_definition_name,
                new_definition_name,
                instance_retargets,
            } = &self.family;

            if is_nil_u64_id(*source_definition_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::DefinitionId,
                    "source_definition_id must be non-nil",
                    false,
                ));
            }
            if instance_retargets.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::EmptySelection,
                    corr,
                    FamilyFieldV1::Plan,
                    "CreateUniqueBlock plan must retarget at least one instance",
                    false,
                ));
            }
            if instance_retargets.len() > MAX_OUTPUT_INSTANCES {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "CreateUniqueBlock planned retarget count exceeds V1 limit",
                    false,
                ));
            }
            let operand_records = count_operand_records(&self.expected_operands, corr)?;
            let total_records = checked_sum(
                &[
                    operand_records,
                    self.consume_ids.len(),
                    instance_retargets.len(),
                ],
                corr,
                FamilyFieldV1::Plan,
            )?;
            if total_records > MAX_TOTAL_RECORDS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "CreateUniqueBlock plan record count exceeds V1 limit",
                    false,
                ));
            }

            let mut payload_bytes: usize = 0;
            validate_text_field(
                source_definition_name,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::DefinitionName,
            )?;
            validate_text_field(
                new_definition_name,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::DefinitionName,
            )?;
            let source_norm = normalize_definition_name(source_definition_name)
                .map_err(|e| map_block_error(e, corr, FamilyFieldV1::DefinitionName, false))?;
            let target_norm = normalize_definition_name(new_definition_name)
                .map_err(|e| map_block_error(e, corr, FamilyFieldV1::DefinitionName, false))?;
            if fold_definition_name(&source_norm) == fold_definition_name(&target_norm) {
                return Err(make_error(
                    ErrorCodeV1::DuplicateDefinitionName,
                    corr,
                    FamilyFieldV1::DefinitionName,
                    "new_definition_name must differ case-insensitively from source_definition_name",
                    false,
                ));
            }

            let mut seen_ids = BTreeSet::new();
            for retarget in instance_retargets {
                if is_nil_u64_id(retarget.instance_id) || !seen_ids.insert(retarget.instance_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Plan,
                        "retargeted instance IDs must be non-nil and unique",
                        false,
                    ));
                }
                if retarget.expected_source_definition_id != *source_definition_id {
                    return Err(make_error(
                        ErrorCodeV1::MixedDefinitions,
                        corr,
                        FamilyFieldV1::Plan,
                        "all retargeted instances must share the same expected_source_definition_id",
                        false,
                    ));
                }
                validate_affine_transform(&retarget.preserved_transform, corr)?;
            }

            let mut seen_operands = BTreeSet::new();
            for op in &self.expected_operands {
                if !seen_operands.insert(op.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "expected_operands must not contain duplicate object IDs",
                        false,
                    ));
                }
            }
            let operand_ids: Vec<ObjectIdV1> =
                self.expected_operands.iter().map(|o| o.object_id).collect();
            let retarget_ids: Vec<ObjectIdV1> =
                instance_retargets.iter().map(|r| r.instance_id).collect();
            if operand_ids != retarget_ids {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands must match the exact ordered instance_retargets IDs",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Applies a validated [`PlanV1`] atomically to a caller-supplied [`BlockTable`],
    /// delegating definition cloning to [`BlockTable::clone_definition_unique`],
    /// nested acyclicity verification to [`BlockTable::would_create_cycle`], and
    /// per-instance retargeting to [`BlockTable::set_instance_definition`].
    pub fn apply_plan_to_table(
        plan: &PlanV1,
        table: &mut BlockTable,
    ) -> Result<AppliedUniqueBlockV1, ErrorV1> {
        plan.validate()?;
        let corr = Some(plan.correlation);

        let FamilyPlanV1::CreateUniqueBlock {
            source_definition_id,
            source_definition_name,
            new_definition_name,
            instance_retargets,
        } = &plan.family;

        let source_def = table.definition(*source_definition_id).ok_or_else(|| {
            make_error(
                ErrorCodeV1::UnknownDefinition,
                corr,
                FamilyFieldV1::DefinitionId,
                "CreateUniqueBlock: source definition not found in block table",
                false,
            )
        })?;
        let expected_source_norm = normalize_definition_name(source_definition_name)
            .map_err(|e| map_block_error(e, corr, FamilyFieldV1::DefinitionName, false))?;
        if source_def.name != expected_source_norm {
            return Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                corr,
                FamilyFieldV1::DefinitionName,
                "CreateUniqueBlock: source definition name does not match block table",
                false,
            ));
        }

        verify_definition_acyclic_in_table(table, *source_definition_id, corr)?;

        let normalized_new_name = normalize_definition_name(new_definition_name)
            .map_err(|e| map_block_error(e, corr, FamilyFieldV1::DefinitionName, false))?;
        if table.definition_by_name(&normalized_new_name).is_some() {
            return Err(make_error(
                ErrorCodeV1::DuplicateDefinitionName,
                corr,
                FamilyFieldV1::DefinitionName,
                "CreateUniqueBlock: target definition name already exists in block table",
                false,
            ));
        }

        // Pre-verify every target instance before any mutation so failures leave `table` intact.
        for retarget in instance_retargets {
            let Some(inst) = table.instance(retarget.instance_id) else {
                let code = if table.is_non_instance(retarget.instance_id) {
                    ErrorCodeV1::NotABlockInstance
                } else {
                    ErrorCodeV1::MissingObject
                };
                return Err(make_error(
                    code,
                    corr,
                    FamilyFieldV1::Objects,
                    "CreateUniqueBlock: target object is missing or not a block instance",
                    false,
                ));
            };
            if inst.state == ObjectState::Locked {
                return Err(make_error(
                    ErrorCodeV1::LockedObject,
                    corr,
                    FamilyFieldV1::Objects,
                    "CreateUniqueBlock: locked block instances cannot be modified",
                    false,
                ));
            }
            if !inst.state.is_selectable() {
                return Err(make_error(
                    ErrorCodeV1::HiddenObject,
                    corr,
                    FamilyFieldV1::Objects,
                    "CreateUniqueBlock: hidden block instances cannot be selected",
                    false,
                ));
            }
            if inst.definition_id != *source_definition_id {
                return Err(make_error(
                    ErrorCodeV1::MixedDefinitions,
                    corr,
                    FamilyFieldV1::DefinitionId,
                    "CreateUniqueBlock: target instance definition changed since planning",
                    false,
                ));
            }
            if !inst.transform.bit_eq(&retarget.preserved_transform) {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    corr,
                    FamilyFieldV1::Transform,
                    "CreateUniqueBlock: target instance transform differs from plan",
                    false,
                ));
            }
        }

        let new_def_id = table
            .clone_definition_unique(*source_definition_id, Some(&normalized_new_name))
            .map_err(|e| map_block_error(e, corr, FamilyFieldV1::DefinitionName, false))?;

        let cloned_matches_requested = table
            .definition(new_def_id)
            .is_some_and(|def| def.name == normalized_new_name);
        if !cloned_matches_requested {
            let _ = table.remove_definition(new_def_id);
            return Err(make_error(
                ErrorCodeV1::DuplicateDefinitionName,
                corr,
                FamilyFieldV1::DefinitionName,
                "CreateUniqueBlock: cloned definition name collided in block table",
                false,
            ));
        }

        let mut retargeted_instance_ids = Vec::with_capacity(instance_retargets.len());
        for retarget in instance_retargets {
            if let Err(err) = table.set_instance_definition(retarget.instance_id, new_def_id) {
                for &prev_id in &retargeted_instance_ids {
                    let _ = table.set_instance_definition(prev_id, *source_definition_id);
                }
                let _ = table.remove_definition(new_def_id);
                return Err(map_block_error(err, corr, FamilyFieldV1::Objects, false));
            }
            retargeted_instance_ids.push(retarget.instance_id);
        }

        Ok(AppliedUniqueBlockV1 {
            source_definition_id: *source_definition_id,
            new_definition_id: new_def_id,
            new_definition_name: normalized_new_name,
            retargeted_instance_ids,
        })
    }

    /// Typed error codes for structural, correlation, service, and family rejections.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ErrorCodeV1 {
        UnsupportedVersion,
        InvalidIdentity,
        StaleRevision,
        DuplicateRequest,
        OutOfOrderRequest,
        ReplyMismatch,
        UnexpectedService,
        NonFinite,
        InvalidTransform,
        LimitExceeded,
        UnsupportedRoute,
        AlreadyComplete,
        EmptySelection,
        MissingObject,
        LockedObject,
        HiddenObject,
        NotABlockInstance,
        UnknownDefinition,
        MixedDefinitions,
        InvalidDefinitionName,
        DuplicateDefinitionName,
        CycleDetected,
        NestingDepthExceeded,
    }

    /// Field discriminator identifying which part of an envelope or state triggered an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        Definitions,
        Objects,
        Selection,
        DefinitionId,
        DefinitionName,
        Transform,
        Input,
        ServiceReply,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Session,
    }

    /// Versioned structured error returned on rejection or refusal.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ErrorV1 {
        pub schema_version: u32,
        pub code: ErrorCodeV1,
        pub correlation: Option<CorrelationV1>,
        pub field: FamilyFieldV1,
        pub diagnostic: String,
        pub retryable: bool,
    }

    /// Typed transition outcome returned inside [`StepV1`].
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

    /// Versioned step returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct PendingService {
        request: ServiceRequestV1,
        instance_ids: Vec<ObjectIdV1>,
        source_definition_id: BlockDefIdV1,
        target_definition_name: String,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitSelection {
            staged_ids: Vec<ObjectIdV1>,
            source_definition_id: Option<BlockDefIdV1>,
        },
        AwaitName {
            selected_ids: Vec<ObjectIdV1>,
            source_definition_id: BlockDefIdV1,
            default_unique_name: Option<String>,
        },
        AwaitService(PendingService),
        Closed,
    }

    /// Independent offline V1 session state machine for `CreateUniqueBlock`,
    /// backed by the shared [`BlockTable`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        block_table: BlockTable,
        object_revisions: BTreeMap<ObjectIdV1, u64>,
        phase: Phase,
    }

    impl Session {
        /// Validates the complete V1 initial snapshot and starts an independent session.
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
                    "begin requires nonzero session_id and non-nil document_id",
                    false,
                ));
            }
            if input.correlation.request_id == 0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "begin request_id must be 1",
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
                    input.family.block_table.definition_count(),
                    input.family.block_table.object_count(),
                    input.family.object_revisions.len(),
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

            validate_operands(&input.operands, corr, true)?;

            if BlockOperationV1::CreateUniqueBlock
                .descriptor()
                .validate()
                .is_err()
            {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "internal descriptor validation failed",
                    false,
                ));
            }

            let mut payload_bytes: usize = 0;
            for def in input.family.block_table.definitions() {
                validate_text_field(
                    &def.name,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::Definitions,
                )?;
            }

            for &obj_id in input.family.object_revisions.keys() {
                if is_nil_u64_id(obj_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Objects,
                        "object_revisions keys must be non-nil",
                        false,
                    ));
                }
            }

            let mut seen_preselected = BTreeMap::new();
            for op in &input.operands {
                if let Some(&prev_rev) = seen_preselected.get(&op.object_id) {
                    if prev_rev != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Operands,
                            "conflicting revisions for the same preselected object_id",
                            false,
                        ));
                    }
                } else {
                    seen_preselected.insert(op.object_id, op.revision);
                }
                let snap_rev = expected_revision_for(
                    &input.family.object_revisions,
                    op.object_id,
                    input.correlation.document_revision,
                );
                if snap_rev != op.revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Operands,
                        "preselected operand revision does not match snapshot revision",
                        false,
                    ));
                }
            }

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                block_table: input.family.block_table,
                object_revisions: input.family.object_revisions,
                phase: Phase::Closed,
            };

            if input.operands.is_empty() {
                session.phase = Phase::AwaitSelection {
                    staged_ids: Vec::new(),
                    source_definition_id: None,
                };
                let step = StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt: session.current_prompt(),
                        diagnostic: None,
                        actions: session.current_actions(),
                    },
                };
                return Ok((session, step));
            }

            let (selected_ids, source_definition_id) =
                match session.validate_selection_operands(&input.operands, None, input.correlation)
                {
                    Ok(pair) => pair,
                    Err(refusal_error) => {
                        let step = StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: input.correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: refusal_error,
                                terminal: true,
                            },
                        };
                        return Ok((session, step));
                    }
                };

            let default_unique_name =
                session.compute_unique_name_for_def(source_definition_id, input.correlation)?;
            session.phase = Phase::AwaitName {
                selected_ids,
                source_definition_id,
                default_unique_name,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: input.correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: session.current_prompt(),
                    diagnostic: None,
                    actions: session.current_actions(),
                },
            };
            Ok((session, step))
        }

        /// Advances the session by one parsed user event or correlated service reply.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::Closed) {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "CreateUniqueBlock session is already complete",
                    false,
                ));
            }

            let corr = Some(event.correlation);
            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported EventV1 schema_version {}; expected {}",
                        event.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_event_value(&event.value, corr)?;

            if event.correlation.session_id == 0 || is_nil_id(event.correlation.document_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "event correlation requires nonzero session_id and non-nil document_id",
                    false,
                ));
            }
            if event.correlation.session_id != self.session_id
                || event.correlation.document_id != self.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "event session_id or document_id does not match this session",
                    false,
                ));
            }
            if event.correlation.document_revision != self.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr,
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
                    corr,
                    FamilyFieldV1::Correlation,
                    "request_id counter overflow",
                    false,
                )
            })?;
            if event.correlation.request_id <= self.last_request_id {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    corr,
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
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "expected next request_id {}, got {}",
                        expected_request_id, event.correlation.request_id
                    ),
                    false,
                ));
            }

            match event.value {
                EventValueV1::ServiceReply(reply) => {
                    self.handle_service_reply(event.correlation, reply)
                }
                EventValueV1::Parsed(parsed) => self.handle_parsed_input(event.correlation, parsed),
            }
        }

        /// True once the session has reached a terminal state.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Returns the session's initial correlation at request 1.
        pub fn correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: 1,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        /// Returns the last accepted request watermark.
        pub const fn last_accepted_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Returns the pending service request if awaiting one.
        pub fn pending_service_request(&self) -> Option<&ServiceRequestV1> {
            match &self.phase {
                Phase::AwaitService(pending) => Some(&pending.request),
                Phase::AwaitSelection { .. } | Phase::AwaitName { .. } | Phase::Closed => None,
            }
        }

        /// Returns a read-only view of the session's snapshot [`BlockTable`].
        pub const fn block_table(&self) -> &BlockTable {
            &self.block_table
        }

        fn last_correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: self.last_request_id,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        fn expected_revision(&self, object_id: ObjectIdV1) -> u64 {
            expected_revision_for(&self.object_revisions, object_id, self.document_revision)
        }

        fn current_prompt(&self) -> FamilyPromptV1 {
            match &self.phase {
                Phase::AwaitSelection {
                    staged_ids,
                    source_definition_id,
                } => FamilyPromptV1 {
                    operation: BlockOperationV1::CreateUniqueBlock,
                    stage: BlockPromptStageV1::SelectInstances,
                    prompt: CREATE_UNIQUE_BLOCK_SELECT_PROMPT.to_owned(),
                    staged_ids: staged_ids.clone(),
                    source_definition_id: *source_definition_id,
                    default_unique_name: None,
                },
                Phase::AwaitName {
                    selected_ids,
                    source_definition_id,
                    default_unique_name,
                } => FamilyPromptV1 {
                    operation: BlockOperationV1::CreateUniqueBlock,
                    stage: BlockPromptStageV1::EnterDefinitionName,
                    prompt: match default_unique_name {
                        Some(default_name) => {
                            format!("{CREATE_UNIQUE_BLOCK_NAME_PROMPT_PREFIX} <{default_name}>:")
                        }
                        None => format!("{CREATE_UNIQUE_BLOCK_NAME_PROMPT_PREFIX}:"),
                    },
                    staged_ids: selected_ids.clone(),
                    source_definition_id: Some(*source_definition_id),
                    default_unique_name: default_unique_name.clone(),
                },
                Phase::AwaitService(pending) => FamilyPromptV1 {
                    operation: BlockOperationV1::CreateUniqueBlock,
                    stage: BlockPromptStageV1::EnterDefinitionName,
                    prompt: format!(
                        "{CREATE_UNIQUE_BLOCK_NAME_PROMPT_PREFIX} <{}>:",
                        pending.target_definition_name
                    ),
                    staged_ids: pending.instance_ids.clone(),
                    source_definition_id: Some(pending.source_definition_id),
                    default_unique_name: Some(pending.target_definition_name.clone()),
                },
                Phase::Closed => FamilyPromptV1 {
                    operation: BlockOperationV1::CreateUniqueBlock,
                    stage: BlockPromptStageV1::EnterDefinitionName,
                    prompt: String::new(),
                    staged_ids: Vec::new(),
                    source_definition_id: None,
                    default_unique_name: None,
                },
            }
        }

        fn current_actions(&self) -> Vec<ActionV1> {
            match &self.phase {
                Phase::AwaitSelection { .. } => {
                    vec![ActionV1::ConfirmSelection, ActionV1::Cancel]
                }
                Phase::AwaitName {
                    default_unique_name: Some(_),
                    ..
                } => {
                    vec![ActionV1::AcceptDefaultName, ActionV1::Cancel]
                }
                Phase::AwaitName {
                    default_unique_name: None,
                    ..
                } => {
                    vec![ActionV1::Cancel]
                }
                Phase::AwaitService(_) | Phase::Closed => Vec::new(),
            }
        }

        fn close_with_refusal(&mut self, correlation: CorrelationV1, error: ErrorV1) -> StepV1 {
            self.last_request_id = correlation.request_id;
            self.phase = Phase::Closed;
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::Refused {
                    error,
                    terminal: true,
                },
            }
        }

        fn validate_selection_operands(
            &self,
            operands: &[OperandRefV1],
            existing_def_id: Option<BlockDefIdV1>,
            correlation: CorrelationV1,
        ) -> Result<(Vec<ObjectIdV1>, BlockDefIdV1), ErrorV1> {
            if operands.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::EmptySelection,
                    Some(correlation),
                    FamilyFieldV1::Selection,
                    "CreateUniqueBlock: select at least one block instance",
                    false,
                ));
            }
            let mut seen = BTreeSet::new();
            let mut selected_ids = Vec::with_capacity(operands.len());
            let mut expected_def_id = existing_def_id;

            for op in operands {
                let Some(inst) = self.block_table.instance(op.object_id) else {
                    if self.block_table.is_non_instance(op.object_id) {
                        return Err(make_error(
                            ErrorCodeV1::NotABlockInstance,
                            Some(correlation),
                            FamilyFieldV1::Selection,
                            "CreateUniqueBlock: selection contains a non-instance object",
                            false,
                        ));
                    }
                    return Err(make_error(
                        ErrorCodeV1::MissingObject,
                        Some(correlation),
                        FamilyFieldV1::Selection,
                        "CreateUniqueBlock: selected object is not in the document",
                        false,
                    ));
                };
                if inst.state == ObjectState::Locked {
                    return Err(make_error(
                        ErrorCodeV1::LockedObject,
                        Some(correlation),
                        FamilyFieldV1::Selection,
                        "CreateUniqueBlock: locked objects cannot be modified",
                        false,
                    ));
                }
                if !inst.state.is_selectable() {
                    return Err(make_error(
                        ErrorCodeV1::HiddenObject,
                        Some(correlation),
                        FamilyFieldV1::Selection,
                        "CreateUniqueBlock: hidden objects cannot be selected",
                        false,
                    ));
                }
                validate_affine_transform(&inst.transform, Some(correlation))?;
                if is_nil_u64_id(inst.definition_id)
                    || self.block_table.definition(inst.definition_id).is_none()
                {
                    return Err(make_error(
                        ErrorCodeV1::UnknownDefinition,
                        Some(correlation),
                        FamilyFieldV1::DefinitionId,
                        "CreateUniqueBlock: instance references an unknown block definition",
                        false,
                    ));
                }
                match expected_def_id {
                    None => expected_def_id = Some(inst.definition_id),
                    Some(first) if first == inst.definition_id => {}
                    Some(_) => {
                        return Err(make_error(
                            ErrorCodeV1::MixedDefinitions,
                            Some(correlation),
                            FamilyFieldV1::Selection,
                            "CreateUniqueBlock: all selected instances must share the same block definition",
                            false,
                        ));
                    }
                }
                if seen.insert(op.object_id) {
                    selected_ids.push(op.object_id);
                }
            }

            if selected_ids.len() > MAX_SELECTED_TARGETS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Selection,
                    "CreateUniqueBlock: selected instance count exceeds V1 limit",
                    false,
                ));
            }
            let source_def_id = expected_def_id.ok_or_else(|| {
                make_error(
                    ErrorCodeV1::EmptySelection,
                    Some(correlation),
                    FamilyFieldV1::Selection,
                    "CreateUniqueBlock: select at least one block instance",
                    false,
                )
            })?;
            verify_definition_acyclic_in_table(
                &self.block_table,
                source_def_id,
                Some(correlation),
            )?;
            Ok((selected_ids, source_def_id))
        }

        fn compute_unique_name_for_def(
            &self,
            def_id: BlockDefIdV1,
            correlation: CorrelationV1,
        ) -> Result<Option<String>, ErrorV1> {
            let Some(def) = self.block_table.definition(def_id) else {
                return Err(make_error(
                    ErrorCodeV1::UnknownDefinition,
                    Some(correlation),
                    FamilyFieldV1::DefinitionId,
                    "CreateUniqueBlock: source definition not found",
                    false,
                ));
            };
            match self.block_table.next_unique_definition_name(&def.name) {
                Ok(unique_name) => Ok(Some(unique_name)),
                Err(BlockError::CapacityExceeded | BlockError::InvalidName) => Ok(None),
                Err(err) => Err(map_block_error(
                    err,
                    Some(correlation),
                    FamilyFieldV1::DefinitionName,
                    false,
                )),
            }
        }

        fn handle_parsed_input(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::AwaitService(_)) {
                return match parsed {
                    ParsedInputV1::Cancel => {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Cancelled,
                        })
                    }
                    _ => Err(make_error(
                        ErrorCodeV1::OutOfOrderRequest,
                        Some(correlation),
                        FamilyFieldV1::Input,
                        "session is awaiting ResolveUniqueBlock reply; only the pending reply or Cancel is accepted",
                        false,
                    )),
                };
            }

            if matches!(parsed, ParsedInputV1::Cancel) {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Closed;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::Cancelled,
                });
            }

            match self.phase.clone() {
                Phase::AwaitSelection {
                    staged_ids,
                    source_definition_id,
                } => self.handle_selection_input(
                    correlation,
                    parsed,
                    staged_ids,
                    source_definition_id,
                ),
                Phase::AwaitName {
                    selected_ids,
                    source_definition_id,
                    default_unique_name,
                } => self.handle_name_input(
                    correlation,
                    parsed,
                    selected_ids,
                    source_definition_id,
                    default_unique_name,
                ),
                Phase::AwaitService(_) | Phase::Closed => Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "session is not awaiting input",
                    false,
                )),
            }
        }

        fn handle_selection_input(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
            mut staged_ids: Vec<ObjectIdV1>,
            source_definition_id: Option<BlockDefIdV1>,
        ) -> Result<StepV1, ErrorV1> {
            match parsed {
                ParsedInputV1::Enter => {
                    let Some(source_def_id) = source_definition_id else {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Cancelled,
                        });
                    };
                    if staged_ids.is_empty() {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Cancelled,
                        });
                    }
                    let default_unique_name =
                        self.compute_unique_name_for_def(source_def_id, correlation)?;
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::AwaitName {
                        selected_ids: staged_ids,
                        source_definition_id: source_def_id,
                        default_unique_name,
                    };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.current_prompt(),
                            diagnostic: None,
                            actions: self.current_actions(),
                        },
                    })
                }
                ParsedInputV1::ConfirmSelection => {
                    let Some(source_def_id) = source_definition_id else {
                        return Ok(self.close_with_refusal(
                            correlation,
                            make_error(
                                ErrorCodeV1::EmptySelection,
                                Some(correlation),
                                FamilyFieldV1::Selection,
                                "CreateUniqueBlock: select at least one block instance",
                                false,
                            ),
                        ));
                    };
                    if staged_ids.is_empty() {
                        return Ok(self.close_with_refusal(
                            correlation,
                            make_error(
                                ErrorCodeV1::EmptySelection,
                                Some(correlation),
                                FamilyFieldV1::Selection,
                                "CreateUniqueBlock: select at least one block instance",
                                false,
                            ),
                        ));
                    }
                    let default_unique_name =
                        self.compute_unique_name_for_def(source_def_id, correlation)?;
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::AwaitName {
                        selected_ids: staged_ids,
                        source_definition_id: source_def_id,
                        default_unique_name,
                    };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.current_prompt(),
                            diagnostic: None,
                            actions: self.current_actions(),
                        },
                    })
                }
                ParsedInputV1::Select(operands) => {
                    for op in &operands {
                        if self.expected_revision(op.object_id) != op.revision {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                Some(correlation),
                                FamilyFieldV1::Operands,
                                "selected operand revision does not match document snapshot",
                                false,
                            ));
                        }
                    }
                    let (new_ids, resolved_def_id) = match self.validate_selection_operands(
                        &operands,
                        source_definition_id,
                        correlation,
                    ) {
                        Ok(pair) => pair,
                        Err(err) => return Ok(self.close_with_refusal(correlation, err)),
                    };
                    let mut seen: BTreeSet<ObjectIdV1> = staged_ids.iter().copied().collect();
                    let mut to_append = Vec::new();
                    for id in new_ids {
                        if seen.insert(id) {
                            to_append.push(id);
                        }
                    }
                    let next_len =
                        staged_ids
                            .len()
                            .checked_add(to_append.len())
                            .ok_or_else(|| {
                                make_error(
                                    ErrorCodeV1::LimitExceeded,
                                    Some(correlation),
                                    FamilyFieldV1::Selection,
                                    "staged selection count overflow",
                                    false,
                                )
                            })?;
                    if next_len > MAX_SELECTED_TARGETS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Selection,
                            "staged selection exceeds V1 target limit",
                            false,
                        ));
                    }
                    staged_ids.extend(to_append);
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::AwaitSelection {
                        staged_ids,
                        source_definition_id: Some(resolved_def_id),
                    };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.current_prompt(),
                            diagnostic: None,
                            actions: self.current_actions(),
                        },
                    })
                }
                ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Text(_)
                | ParsedInputV1::AcceptDefaultName
                | ParsedInputV1::DefinitionName(_) => {
                    self.last_request_id = correlation.request_id;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.current_prompt(),
                            diagnostic: Some(make_error(
                                ErrorCodeV1::UnsupportedRoute,
                                Some(correlation),
                                FamilyFieldV1::Selection,
                                "CreateUniqueBlock: select block instances, ConfirmSelection/Enter, or Cancel",
                                true,
                            )),
                            actions: self.current_actions(),
                        },
                    })
                }
                ParsedInputV1::Cancel => unreachable_handled_earlier(correlation),
            }
        }

        fn handle_name_input(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
            selected_ids: Vec<ObjectIdV1>,
            source_definition_id: BlockDefIdV1,
            default_unique_name: Option<String>,
        ) -> Result<StepV1, ErrorV1> {
            let chosen_name = match parsed {
                ParsedInputV1::Enter | ParsedInputV1::AcceptDefaultName => {
                    let Some(default_name) = default_unique_name else {
                        self.last_request_id = correlation.request_id;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.current_prompt(),
                                diagnostic: Some(make_error(
                                    ErrorCodeV1::InvalidDefinitionName,
                                    Some(correlation),
                                    FamilyFieldV1::DefinitionName,
                                    "CreateUniqueBlock: automatic name unavailable; enter a custom unique definition name or Cancel",
                                    true,
                                )),
                                actions: self.current_actions(),
                            },
                        });
                    };
                    default_name
                }
                ParsedInputV1::DefinitionName(raw) | ParsedInputV1::Text(raw) => {
                    let normalized = match normalize_definition_name(&raw) {
                        Ok(name) => name,
                        Err(err) => {
                            self.last_request_id = correlation.request_id;
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::AwaitInput {
                                    prompt: self.current_prompt(),
                                    diagnostic: Some(map_block_error(
                                        err,
                                        Some(correlation),
                                        FamilyFieldV1::DefinitionName,
                                        true,
                                    )),
                                    actions: self.current_actions(),
                                },
                            });
                        }
                    };
                    if self.block_table.definition_by_name(&normalized).is_some() {
                        self.last_request_id = correlation.request_id;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.current_prompt(),
                                diagnostic: Some(make_error(
                                    ErrorCodeV1::DuplicateDefinitionName,
                                    Some(correlation),
                                    FamilyFieldV1::DefinitionName,
                                    "CreateUniqueBlock: a block definition with that name already exists",
                                    true,
                                )),
                                actions: self.current_actions(),
                            },
                        });
                    }
                    normalized
                }
                ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Select(_)
                | ParsedInputV1::ConfirmSelection => {
                    self.last_request_id = correlation.request_id;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.current_prompt(),
                            diagnostic: Some(make_error(
                                ErrorCodeV1::UnsupportedRoute,
                                Some(correlation),
                                FamilyFieldV1::DefinitionName,
                                "CreateUniqueBlock: enter a unique definition name, press Enter for auto, or Cancel",
                                true,
                            )),
                            actions: self.current_actions(),
                        },
                    });
                }
                ParsedInputV1::Cancel => return unreachable_handled_earlier(correlation),
            };

            let request = self.issue_service_request(
                correlation,
                selected_ids,
                source_definition_id,
                chosen_name,
            )?;
            self.last_request_id = correlation.request_id;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitService { request },
            })
        }

        fn issue_service_request(
            &mut self,
            correlation: CorrelationV1,
            instance_ids: Vec<ObjectIdV1>,
            source_definition_id: BlockDefIdV1,
            target_definition_name: String,
        ) -> Result<ServiceRequestV1, ErrorV1> {
            let service_request_id = self.next_service_request_id;
            let next_id = service_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "service_request_id counter overflow",
                    false,
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.document_revision,
                    kind: FamilyServiceKindV1::ResolveUniqueBlock,
                },
                request: FamilyServiceRequestV1::ResolveUniqueBlock {
                    instance_ids: instance_ids.clone(),
                    source_definition_id,
                    target_definition_name: target_definition_name.clone(),
                },
            };
            self.next_service_request_id = next_id;
            self.phase = Phase::AwaitService(PendingService {
                request: request.clone(),
                instance_ids,
                source_definition_id,
                target_definition_name,
            });
            Ok(request)
        }

        fn handle_service_reply(
            &mut self,
            correlation: CorrelationV1,
            reply: ServiceReplyV1,
        ) -> Result<StepV1, ErrorV1> {
            let pending = match &self.phase {
                Phase::AwaitService(pending) => pending.clone(),
                Phase::AwaitSelection { .. } | Phase::AwaitName { .. } => {
                    return Err(make_error(
                        ErrorCodeV1::UnexpectedService,
                        Some(correlation),
                        FamilyFieldV1::ServiceReply,
                        "received unsolicited service reply while no service request is pending",
                        false,
                    ));
                }
                Phase::Closed => {
                    return Err(make_error(
                        ErrorCodeV1::AlreadyComplete,
                        Some(correlation),
                        FamilyFieldV1::Session,
                        "CreateUniqueBlock session is already complete",
                        false,
                    ));
                }
            };

            let expected_corr = pending.request.correlation;
            if reply.correlation.session_id != expected_corr.session_id
                || reply.correlation.document_id != expected_corr.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "service reply session_id or document_id does not match pending request",
                    false,
                ));
            }
            if reply.correlation.base_revision != expected_corr.base_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    format!(
                        "service reply base_revision {} does not match pending revision {}",
                        reply.correlation.base_revision, expected_corr.base_revision
                    ),
                    false,
                ));
            }
            if reply.correlation != expected_corr {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "service reply correlation does not match pending ResolveUniqueBlock request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { error } => {
                    Ok(self.close_with_refusal(correlation, error))
                }
                FamilyServiceResultV1::BlockTargetsResolved {
                    instance_ids,
                    source_definition_id,
                    source_definition_name,
                    resolved_unique_name,
                    transforms,
                } => {
                    if instance_ids != pending.instance_ids
                        || source_definition_id != pending.source_definition_id
                        || instance_ids.len() != transforms.len()
                    {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "resolved block instances or source definition do not match pending request",
                            false,
                        ));
                    }
                    let resolved_norm =
                        normalize_definition_name(&resolved_unique_name).map_err(|e| {
                            map_block_error(
                                e,
                                Some(correlation),
                                FamilyFieldV1::DefinitionName,
                                false,
                            )
                        })?;
                    if resolved_norm != strip(&pending.target_definition_name) {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(correlation),
                            FamilyFieldV1::DefinitionName,
                            "resolved unique definition name does not match requested name",
                            false,
                        ));
                    }
                    let Some(source_def) = self.block_table.definition(source_definition_id) else {
                        return Ok(self.close_with_refusal(
                            correlation,
                            make_error(
                                ErrorCodeV1::UnknownDefinition,
                                Some(correlation),
                                FamilyFieldV1::DefinitionId,
                                "CreateUniqueBlock: source definition missing from snapshot",
                                false,
                            ),
                        ));
                    };
                    if strip(&source_definition_name) != source_def.name {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(correlation),
                            FamilyFieldV1::DefinitionName,
                            "resolved source definition name does not match snapshot",
                            false,
                        ));
                    }
                    if let Err(err) = verify_definition_acyclic_in_table(
                        &self.block_table,
                        source_definition_id,
                        Some(correlation),
                    ) {
                        return Ok(self.close_with_refusal(correlation, err));
                    }
                    if self
                        .block_table
                        .definition_by_name(&resolved_norm)
                        .is_some()
                    {
                        return Ok(self.close_with_refusal(
                            correlation,
                            make_error(
                                ErrorCodeV1::DuplicateDefinitionName,
                                Some(correlation),
                                FamilyFieldV1::DefinitionName,
                                "CreateUniqueBlock: resolved definition name collides with an existing definition",
                                false,
                            ),
                        ));
                    }

                    let mut expected_operands = Vec::with_capacity(instance_ids.len());
                    let mut instance_retargets = Vec::with_capacity(instance_ids.len());
                    for (&inst_id, &transform) in instance_ids.iter().zip(transforms.iter()) {
                        let Some(inst) = self.block_table.instance(inst_id) else {
                            let code = if self.block_table.is_non_instance(inst_id) {
                                ErrorCodeV1::NotABlockInstance
                            } else {
                                ErrorCodeV1::MissingObject
                            };
                            return Ok(self.close_with_refusal(
                                correlation,
                                make_error(
                                    code,
                                    Some(correlation),
                                    FamilyFieldV1::ServiceReply,
                                    "CreateUniqueBlock: resolved instance missing from snapshot",
                                    false,
                                ),
                            ));
                        };
                        if inst.state == ObjectState::Locked {
                            return Ok(self.close_with_refusal(
                                correlation,
                                make_error(
                                    ErrorCodeV1::LockedObject,
                                    Some(correlation),
                                    FamilyFieldV1::ServiceReply,
                                    "CreateUniqueBlock: locked objects cannot be modified",
                                    false,
                                ),
                            ));
                        }
                        if !inst.state.is_selectable() {
                            return Ok(self.close_with_refusal(
                                correlation,
                                make_error(
                                    ErrorCodeV1::HiddenObject,
                                    Some(correlation),
                                    FamilyFieldV1::ServiceReply,
                                    "CreateUniqueBlock: hidden objects cannot be selected",
                                    false,
                                ),
                            ));
                        }
                        if inst.definition_id != source_definition_id {
                            return Ok(self.close_with_refusal(
                                correlation,
                                make_error(
                                    ErrorCodeV1::MixedDefinitions,
                                    Some(correlation),
                                    FamilyFieldV1::ServiceReply,
                                    "CreateUniqueBlock: instance definition changed",
                                    false,
                                ),
                            ));
                        }
                        validate_affine_transform(&transform, Some(correlation))?;
                        if !transform.bit_eq(&inst.transform) {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(correlation),
                                FamilyFieldV1::Transform,
                                "resolved instance transform differs from preserved snapshot transform",
                                false,
                            ));
                        }
                        expected_operands.push(OperandRefV1 {
                            object_id: inst_id,
                            revision: self.expected_revision(inst_id),
                            component: None,
                        });
                        instance_retargets.push(InstanceRetargetV1 {
                            instance_id: inst_id,
                            expected_source_definition_id: source_definition_id,
                            preserved_transform: inst.transform,
                        });
                    }

                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands,
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::CreateUniqueBlock {
                            source_definition_id,
                            source_definition_name: source_def.name.clone(),
                            new_definition_name: resolved_norm,
                            instance_retargets,
                        },
                    };
                    plan.validate()?;
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Ready { plan },
                    })
                }
            }
        }
    }

    fn expected_revision_for(
        object_revisions: &BTreeMap<ObjectIdV1, u64>,
        object_id: ObjectIdV1,
        default_revision: u64,
    ) -> u64 {
        object_revisions
            .get(&object_id)
            .copied()
            .unwrap_or(default_revision)
    }

    fn verify_definition_acyclic_in_table(
        table: &BlockTable,
        def_id: BlockDefIdV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let Some(def) = table.definition(def_id) else {
            return Err(make_error(
                ErrorCodeV1::UnknownDefinition,
                correlation,
                FamilyFieldV1::DefinitionId,
                "CreateUniqueBlock: source definition not found",
                false,
            ));
        };
        for member in &def.members {
            if let BlockMemberKind::NestedInstance { definition_id, .. } = member.kind {
                let creates_cycle =
                    table
                        .would_create_cycle(def_id, definition_id)
                        .map_err(|e| {
                            map_block_error(e, correlation, FamilyFieldV1::DefinitionId, false)
                        })?;
                if creates_cycle {
                    return Err(make_error(
                        ErrorCodeV1::CycleDetected,
                        correlation,
                        FamilyFieldV1::DefinitionId,
                        "CreateUniqueBlock: nested block definition contains a cycle",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_affine_transform(
        transform: &AffineTransform4x4,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let all_finite = transform.to_row_major().iter().all(|v| v.is_finite());
        if !all_finite {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::Transform,
                "affine transform contains a non-finite value",
                false,
            ));
        }
        transform
            .validate()
            .map_err(|e| map_block_error(e, correlation, FamilyFieldV1::Transform, false))
    }

    fn map_block_error(
        err: BlockError,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        retryable: bool,
    ) -> ErrorV1 {
        let code = match err {
            BlockError::NilId | BlockError::DuplicateId => ErrorCodeV1::InvalidIdentity,
            BlockError::InvalidName => ErrorCodeV1::InvalidDefinitionName,
            BlockError::DuplicateName => ErrorCodeV1::DuplicateDefinitionName,
            BlockError::DefinitionNotFound => ErrorCodeV1::UnknownDefinition,
            BlockError::InstanceNotFound => ErrorCodeV1::MissingObject,
            BlockError::DefinitionInUse => ErrorCodeV1::UnsupportedRoute,
            BlockError::CycleDetected => ErrorCodeV1::CycleDetected,
            BlockError::NestingDepthExceeded => ErrorCodeV1::NestingDepthExceeded,
            BlockError::CapacityExceeded => ErrorCodeV1::LimitExceeded,
            BlockError::InvalidTransform
            | BlockError::SingularTransform
            | BlockError::NonOrthogonalTransform
            | BlockError::InvalidMirrorNormal => ErrorCodeV1::InvalidTransform,
        };
        make_error(code, correlation, field, err.to_string(), retryable)
    }

    fn is_nil_id(id: [u8; 16]) -> bool {
        id == [0u8; 16]
    }

    const fn is_nil_u64_id(id: u64) -> bool {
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

    fn unreachable_handled_earlier(correlation: CorrelationV1) -> Result<StepV1, ErrorV1> {
        Err(make_error(
            ErrorCodeV1::UnsupportedRoute,
            Some(correlation),
            FamilyFieldV1::Input,
            "unexpected control flow in CreateUniqueBlock session",
            false,
        ))
    }

    fn checked_sum(
        terms: &[usize],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<usize, ErrorV1> {
        let mut total = 0usize;
        for &term in terms {
            total = total.checked_add(term).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    field,
                    "record count overflow",
                    false,
                )
            })?;
        }
        Ok(total)
    }

    fn validate_text_field(
        text: &str,
        payload_bytes: &mut usize,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if text.len() > MAX_TEXT_FIELD_BYTES {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                format!(
                    "text field length {} exceeds V1 limit {MAX_TEXT_FIELD_BYTES}",
                    text.len()
                ),
                false,
            ));
        }
        let next = payload_bytes.checked_add(text.len()).ok_or_else(|| {
            make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                "aggregate payload byte count overflow",
                false,
            )
        })?;
        if next > MAX_AGGREGATE_PAYLOAD_BYTES {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                format!(
                    "aggregate payload bytes {next} exceeds V1 limit {MAX_AGGREGATE_PAYLOAD_BYTES}"
                ),
                false,
            ));
        }
        *payload_bytes = next;
        Ok(())
    }

    fn validate_frame(
        frame: &CPlaneFrameV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let all_finite = frame
            .origin
            .iter()
            .chain(&frame.x_axis)
            .chain(&frame.y_axis)
            .chain(&frame.z_axis)
            .all(|v| v.is_finite());
        if !all_finite {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::Frame,
                "CPlane frame contains a non-finite coordinate",
                false,
            ));
        }
        Ok(())
    }

    fn count_operand_records(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut count = 0usize;
        for op in operands {
            count = count.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Operands,
                    "operand record count overflow",
                    false,
                )
            })?;
            if op.component.is_some() {
                count = count.checked_add(1).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Operands,
                        "operand component record count overflow",
                        false,
                    )
                })?;
            }
        }
        Ok(count)
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
        disallow_components: bool,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            if is_nil_u64_id(op.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operands,
                    "operand object_id must be non-nil",
                    false,
                ));
            }
            if let Some(comp) = &op.component {
                if disallow_components {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        correlation,
                        FamilyFieldV1::Operands,
                        "CreateUniqueBlock cannot target sub-object components",
                        false,
                    ));
                }
                if is_nil_u64_id(comp.owner_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::Operands,
                        "component owner_id must be non-nil",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_event_value(
        value: &EventValueV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let mut payload_bytes: usize = 0;
        match value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Point(pt) => {
                    if !pt.iter().all(|v| v.is_finite()) {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Input,
                            "point input contains a non-finite coordinate",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Scalar(val) => {
                    if !val.is_finite() {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Input,
                            "scalar input is non-finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Text(text) | ParsedInputV1::DefinitionName(text) => {
                    validate_text_field(
                        text,
                        &mut payload_bytes,
                        correlation,
                        FamilyFieldV1::DefinitionName,
                    )?;
                }
                ParsedInputV1::Select(operands) => {
                    let count = count_operand_records(operands, correlation)?;
                    if count > MAX_TOTAL_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Selection,
                            "selection record count exceeds V1 limit",
                            false,
                        ));
                    }
                    validate_operands(operands, correlation, true)?;
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::ConfirmSelection
                | ParsedInputV1::AcceptDefaultName => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION_V1 {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedVersion,
                        correlation,
                        FamilyFieldV1::SchemaVersion,
                        "unsupported ServiceReplyV1 schema_version",
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::BlockTargetsResolved {
                        instance_ids,
                        source_definition_id,
                        source_definition_name,
                        resolved_unique_name,
                        transforms,
                    } => {
                        if is_nil_u64_id(*source_definition_id) {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                correlation,
                                FamilyFieldV1::ServiceReply,
                                "resolved source_definition_id must be non-nil",
                                false,
                            ));
                        }
                        if instance_ids.len() > MAX_TOTAL_RECORDS
                            || transforms.len() > MAX_TOTAL_RECORDS
                        {
                            return Err(make_error(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::ServiceReply,
                                "service reply exceeds V1 record limit",
                                false,
                            ));
                        }
                        for &id in instance_ids {
                            if is_nil_u64_id(id) {
                                return Err(make_error(
                                    ErrorCodeV1::InvalidIdentity,
                                    correlation,
                                    FamilyFieldV1::ServiceReply,
                                    "resolved instance_id must be non-nil",
                                    false,
                                ));
                            }
                        }
                        for t in transforms {
                            validate_affine_transform(t, correlation)?;
                        }
                        validate_text_field(
                            source_definition_name,
                            &mut payload_bytes,
                            correlation,
                            FamilyFieldV1::ServiceReply,
                        )?;
                        validate_text_field(
                            resolved_unique_name,
                            &mut payload_bytes,
                            correlation,
                            FamilyFieldV1::ServiceReply,
                        )?;
                    }
                    FamilyServiceResultV1::NamedRefusal { error } => {
                        if error.schema_version != SCHEMA_VERSION_V1 {
                            return Err(make_error(
                                ErrorCodeV1::UnsupportedVersion,
                                correlation,
                                FamilyFieldV1::SchemaVersion,
                                "unsupported ErrorV1 schema_version in NamedRefusal",
                                false,
                            ));
                        }
                        validate_text_field(
                            &error.diagnostic,
                            &mut payload_bytes,
                            correlation,
                            FamilyFieldV1::ServiceReply,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }
}
