// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline V1 command-state and selection planning for `SelBlockInstanceNamed`
//! (`#1001`), built on `narwhal_document_core::blocks`.
//!
//! Selects all visible, unlocked top-level block instances belonging to one or
//! more chosen block definition names (including case-insensitive and wildcard
//! matching via [`BlockTable::select_instances_by_names`]). Preselected
//! top-level block instances pre-tick their block definitions in the prompt
//! choices. Unknown definition names are reported clearly and select nothing.
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** under
//! `other_commands::sel_block_instance_named::v1`. Because
//! `SelBlockInstanceNamed` is not yet registered in `catalog::BASE` or the
//! host registry, catalog registration (`catalog::NATIVE`), C ABI exports, and
//! Python command wiring remain deferred to preserve catalog/menubar/toolbar
//! parity. This module never creates or modifies geometry, never touches
//! analytic masters, and emits `HistoryIntentV1::NoNewRecord` (and `Cancelled`
//! with zero Undo records on cancel).

/// Version 1 offline Rust contract for `SelBlockInstanceNamed`.
pub mod v1 {
    use crate::protocol::{strip, Descriptor, StepKind};
    pub use narwhal_document_core::blocks::{
        fold_definition_name, normalize_definition_name, wildcard_match_case_insensitive,
        AffineTransform4x4, BlockDefinition, BlockDefinitionId, BlockError, BlockInstance,
        BlockLinkMode, BlockMember, BlockMemberKind, BlockTable, GroupId, LayerId,
        MemberGeometryKind, NonInstanceObject, ObjectId, ObjectState, NIL_ID,
    };
    use std::collections::{BTreeMap, BTreeSet};

    /// Required V1 schema version for all inputs, events, steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit: maximum total records across nested operand,
    /// definition, instance, revision, and plan lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;

    /// OURS V1 resource limit: maximum planned output selection instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS V1 resource limit: maximum UTF-8 byte length for any single text field.
    pub const MAX_TEXT_FIELD_BYTES: usize = 16_384;

    /// OURS V1 resource limit: maximum aggregate UTF-8 payload bytes in one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// Default optimistic revision assumed when an instance ID has no explicit entry.
    pub const DEFAULT_INSTANCE_REVISION: u64 = 1;

    /// Canonical command name.
    pub const COMMAND_NAME: &str = "SelBlockInstanceNamed";

    /// Interactive prompt wording for choosing block definition name(s).
    pub const SELECT_BLOCK_NAME_PROMPT: &str = "Block definition name:";

    /// Three-dimensional coordinate or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    const NIL_DOCUMENT_ID: [u8; 16] = [0u8; 16];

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

    /// Command descriptor contract for `SelBlockInstanceNamed`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SelBlockInstanceNamedOperationV1;

    impl SelBlockInstanceNamedOperationV1 {
        /// Canonical command name.
        pub const fn command_name(self) -> &'static str {
            COMMAND_NAME
        }

        /// Builds the matching `protocol::Descriptor` for `SelBlockInstanceNamed`.
        pub fn descriptor(self) -> Descriptor {
            Descriptor {
                name: self.command_name().to_string(),
                steps: vec![(SELECT_BLOCK_NAME_PROMPT.to_string(), StepKind::Text)],
                variable_points: false,
                options: Vec::new(),
                preselect_names: 0,
                cancel_on_empty_set: true,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Family-specific initial snapshot for [`Session::begin`], backed by `#1270`'s [`BlockTable`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub block_table: BlockTable,
        pub instance_revisions: BTreeMap<ObjectId, u64>,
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
        /// Choose one or more definition names/patterns directly.
        ChooseNames(Vec<String>),
        /// Toggle a single definition name in the prompt's ticked set.
        ToggleDefinition(String),
        /// Confirm the currently ticked definition names.
        ConfirmSelection,
    }

    /// Service kind discriminator (constructible refusal control only; selection
    /// evaluates against the immutable snapshot and issues no service requests).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        UnexpectedKindControl,
    }

    /// Correlation header for service replies.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Family service reply payload (unused except for unexpected-service refusal).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        NamedRefusal { error: ErrorV1 },
    }

    /// Versioned service reply envelope.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Event payload distinguishing parsed user input from an unsolicited service reply.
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

    /// Definition choice offered at the interactive prompt.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct DefinitionChoiceV1 {
        pub id: BlockDefinitionId,
        pub name: String,
        pub pre_ticked: bool,
        pub selectable_instance_count: usize,
        pub total_top_level_instance_count: usize,
    }

    /// Family prompt snapshot returned while awaiting definition-name choice.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyPromptV1 {
        pub prompt: String,
        pub choices: Vec<DefinitionChoiceV1>,
        pub ticked_definition_ids: Vec<BlockDefinitionId>,
    }

    /// Declared session actions offered at the interactive prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        ChooseNames,
        ToggleDefinition,
        ConfirmSelection,
        Cancel,
    }

    /// Explicit no-change completion reasons (no selection change, no Undo record).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoSelectableInstances {
            definition_ids: Vec<BlockDefinitionId>,
            definition_names: Vec<String>,
            skipped_hidden: usize,
            skipped_locked: usize,
            skipped_nested: usize,
            message: String,
        },
    }

    /// Document history-record intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable selection plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        SelectBlockInstances {
            definition_ids: Vec<BlockDefinitionId>,
            definition_names: Vec<String>,
            selected_instance_ids: Vec<ObjectId>,
            selected_transforms: Vec<AffineTransform4x4>,
            skipped_hidden: usize,
            skipped_locked: usize,
            skipped_nested: usize,
        },
    }

    /// Immutable versioned selection intent. Never creates/modifies geometry,
    /// never touches analytic masters, and never creates a new Undo record.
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
        /// Validates schema version, identity, non-deletion, no-Undo-record
        /// invariant, resource bounds, transforms, and selection plan invariants.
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
            validate_correlation_identity(&self.correlation, corr)?;
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "selection plans never consume objects and must have empty consume_ids",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::NoNewRecord {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "selection plans must carry HistoryIntentV1::NoNewRecord",
                    false,
                ));
            }

            validate_operands(&self.expected_operands, corr)?;
            if self
                .expected_operands
                .iter()
                .any(|op| op.component.is_some())
            {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Operands,
                    "block instance selection plans must target whole objects without components",
                    false,
                ));
            }

            let FamilyPlanV1::SelectBlockInstances {
                definition_ids,
                definition_names,
                selected_instance_ids,
                selected_transforms,
                skipped_hidden: _,
                skipped_locked: _,
                skipped_nested: _,
            } = &self.family;

            if definition_ids.is_empty() || definition_ids.len() != definition_names.len() {
                return Err(make_error(
                    ErrorCodeV1::MissingSelection,
                    corr,
                    FamilyFieldV1::Definitions,
                    "selection plan must carry matching non-empty definition_ids and definition_names",
                    false,
                ));
            }
            if selected_instance_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::MissingSelection,
                    corr,
                    FamilyFieldV1::Selection,
                    "selection plan must select at least one instance",
                    false,
                ));
            }
            if selected_transforms.len() != selected_instance_ids.len() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Selection,
                    "selected_transforms length must match selected_instance_ids length",
                    false,
                ));
            }
            if selected_instance_ids.len() > MAX_OUTPUT_INSTANCES {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Selection,
                    format!(
                        "selected instance count {} exceeds V1 output limit {MAX_OUTPUT_INSTANCES}",
                        selected_instance_ids.len()
                    ),
                    false,
                ));
            }

            let operand_records = count_operand_records(&self.expected_operands, corr)?;
            let total_records = checked_sum(
                &[
                    operand_records,
                    self.consume_ids.len(),
                    definition_ids.len(),
                    definition_names.len(),
                    selected_instance_ids.len(),
                    selected_transforms.len(),
                ],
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

            let mut payload_bytes = 0usize;
            let mut seen_defs = BTreeSet::new();
            for (&def_id, def_name) in definition_ids.iter().zip(definition_names.iter()) {
                if def_id == NIL_ID || !seen_defs.insert(def_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Definitions,
                        "plan definition_ids must be non-nil and unique",
                        false,
                    ));
                }
                if normalize_definition_name(def_name).is_err() {
                    return Err(make_error(
                        ErrorCodeV1::EmptyDefinitionName,
                        corr,
                        FamilyFieldV1::Definitions,
                        "plan definition_names must be valid normalized block names",
                        false,
                    ));
                }
                validate_text_field(
                    def_name,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::Definitions,
                )?;
            }

            let mut seen_instances = BTreeSet::new();
            for (&inst_id, transform) in
                selected_instance_ids.iter().zip(selected_transforms.iter())
            {
                if inst_id == NIL_ID || !seen_instances.insert(inst_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Selection,
                        "plan selected_instance_ids must be non-nil and unique",
                        false,
                    ));
                }
                if transform.validate().is_err() {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Selection,
                        "plan selected_transforms must contain valid affine 4x4 matrices",
                        false,
                    ));
                }
            }

            let expected_ids: Vec<ObjectId> = self
                .expected_operands
                .iter()
                .map(|op| op.object_id)
                .collect();
            if &expected_ids != selected_instance_ids {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands must match selected_instance_ids in exact order",
                    false,
                ));
            }

            Ok(())
        }

        /// Verifies optimistic preconditions against the live document identity,
        /// revision, and `#1270` [`BlockTable`] before applying selection.
        pub fn verify_preconditions(
            &self,
            live_document_id: [u8; 16],
            live_revision: u64,
            live_table: &BlockTable,
            live_instance_revisions: &BTreeMap<ObjectId, u64>,
        ) -> Result<(), ErrorV1> {
            self.validate()?;
            let corr = Some(self.correlation);
            if is_nil_document_id(live_document_id)
                || live_document_id != self.correlation.document_id
            {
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

            let FamilyPlanV1::SelectBlockInstances {
                definition_ids,
                selected_transforms,
                ..
            } = &self.family;
            let allowed_defs: BTreeSet<BlockDefinitionId> =
                definition_ids.iter().copied().collect();

            for (expected, expected_transform) in self
                .expected_operands
                .iter()
                .zip(selected_transforms.iter())
            {
                let Some(live) = live_table.instance(expected.object_id) else {
                    return Err(make_error(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::Selection,
                        "selected block instance is no longer present in the live block table",
                        false,
                    ));
                };
                if live.transform.validate().is_err() {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Instances,
                        "live block instance transform is invalid",
                        false,
                    ));
                }
                let live_inst_rev = instance_revision(live_instance_revisions, live.id);
                if live_inst_rev != expected.revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Operands,
                        "selected block instance revision changed since planning",
                        false,
                    ));
                }
                if !live.transform.bit_eq(expected_transform) {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Selection,
                        "selected block instance transform changed since planning",
                        false,
                    ));
                }
                if !live.state.is_selectable() || !allowed_defs.contains(&live.definition_id) {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Selection,
                        "selected block instance is no longer a visible unlocked top-level match",
                        false,
                    ));
                }
            }

            Ok(())
        }
    }

    /// Typed error codes for structural, correlation, and family rejections.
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
        LimitExceeded,
        UnsupportedRoute,
        AlreadyComplete,
        MissingObject,
        MissingSelection,
        UnknownDefinition,
        DuplicateDefinition,
        EmptyDefinitionName,
        SelfNestedInstance,
    }

    /// Field locator identifying which envelope or state field triggered an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        Definitions,
        Instances,
        Selection,
        SuppliedName,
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
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
            actions: Vec<ActionV1>,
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

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitChoice,
        Closed,
    }

    /// Independent offline state machine for `SelBlockInstanceNamed`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        block_table: BlockTable,
        instance_revisions: BTreeMap<ObjectId, u64>,
        choices: Vec<DefinitionChoiceV1>,
        ticked_definition_ids: Vec<BlockDefinitionId>,
        phase: Phase,
    }

    impl Session {
        /// Validates the complete V1 initial snapshot and constructs an
        /// independent `Session` together with its first [`StepV1`].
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
            validate_correlation_identity(&input.correlation, corr)?;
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
                    input.family.block_table.instance_count(),
                    input.family.instance_revisions.len(),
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

            let descriptor = SelBlockInstanceNamedOperationV1.descriptor();
            if descriptor.validate().is_err() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "internal descriptor validation failed",
                    false,
                ));
            }

            let mut payload_bytes = 0usize;
            for def in input.family.block_table.definitions() {
                if def.id == NIL_ID {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Definitions,
                        "block definition id must be non-nil",
                        false,
                    ));
                }
                validate_text_field(
                    &def.name,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::Definitions,
                )?;
                if normalize_definition_name(&def.name).is_err() {
                    return Err(make_error(
                        ErrorCodeV1::EmptyDefinitionName,
                        corr,
                        FamilyFieldV1::Definitions,
                        "block definition name must be valid and non-empty",
                        false,
                    ));
                }
            }

            for inst in input.family.block_table.instances() {
                if inst.id == NIL_ID || inst.definition_id == NIL_ID || inst.layer_id == NIL_ID {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Instances,
                        "block instance ids must be non-nil",
                        false,
                    ));
                }
                if inst.transform.validate().is_err() {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Instances,
                        "block instance transform must be a valid affine 4x4 matrix",
                        false,
                    ));
                }
                if input
                    .family
                    .block_table
                    .definition(inst.definition_id)
                    .is_none()
                {
                    return Err(make_error(
                        ErrorCodeV1::UnknownDefinition,
                        corr,
                        FamilyFieldV1::Instances,
                        "block instance references an unknown block definition",
                        false,
                    ));
                }
            }

            for &inst_id in input.family.instance_revisions.keys() {
                if inst_id == NIL_ID {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Instances,
                        "instance_revisions object_id must be non-nil",
                        false,
                    ));
                }
                if input.family.block_table.instance(inst_id).is_none() {
                    return Err(make_error(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::Instances,
                        "instance_revisions references an object_id absent from block_table",
                        false,
                    ));
                }
            }

            // Preselected operands: validate revision consistency against top-level
            // instances and pre-tick definitions of preselected top-level instances.
            let mut preselected_revs = BTreeMap::new();
            let mut pre_ticked_defs = BTreeSet::new();
            for op in &input.operands {
                if let Some(&prev_rev) = preselected_revs.get(&op.object_id) {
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
                    preselected_revs.insert(op.object_id, op.revision);
                }

                if op.component.is_none() {
                    if let Some(inst) = input.family.block_table.instance(op.object_id) {
                        let snap_rev = instance_revision(&input.family.instance_revisions, inst.id);
                        if snap_rev != op.revision {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                corr,
                                FamilyFieldV1::Operands,
                                "preselected block instance revision does not match snapshot",
                                false,
                            ));
                        }
                        pre_ticked_defs.insert(inst.definition_id);
                    }
                }
            }

            let mut sorted_defs: Vec<&BlockDefinition> =
                input.family.block_table.definitions().collect();
            sorted_defs.sort_by(|a, b| {
                fold_definition_name(&a.name)
                    .cmp(&fold_definition_name(&b.name))
                    .then_with(|| a.name.cmp(&b.name))
                    .then_with(|| a.id.cmp(&b.id))
            });

            let mut choices = Vec::with_capacity(sorted_defs.len());
            let mut ticked_definition_ids = Vec::new();
            for def in sorted_defs {
                let pre_ticked = pre_ticked_defs.contains(&def.id);
                if pre_ticked {
                    ticked_definition_ids.push(def.id);
                }
                choices.push(DefinitionChoiceV1 {
                    id: def.id,
                    name: def.name.clone(),
                    pre_ticked,
                    selectable_instance_count: input
                        .family
                        .block_table
                        .selectable_instances_for_definition(def.id)
                        .len(),
                    total_top_level_instance_count: input
                        .family
                        .block_table
                        .top_level_use_count(def.id),
                });
            }

            let session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                block_table: input.family.block_table,
                instance_revisions: input.family.instance_revisions,
                choices,
                ticked_definition_ids,
                phase: Phase::AwaitChoice,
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

        /// Advances the session by one event.
        ///
        /// Closed sessions always return [`ErrorCodeV1::AlreadyComplete`]. Any
        /// rejected malformed, wrong-version, wrong-identity, stale-revision,
        /// out-of-order, or unsolicited-service-reply event leaves the session
        /// state and request watermark completely unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::Closed) {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "SelBlockInstanceNamed: session is already complete",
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

            if event.correlation.session_id == 0
                || is_nil_document_id(event.correlation.document_id)
            {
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
                EventValueV1::ServiceReply(_) => Err(make_error(
                    ErrorCodeV1::UnexpectedService,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    "SelBlockInstanceNamed does not issue service requests",
                    false,
                )),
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

        /// Returns the last accepted request ID watermark.
        pub const fn last_accepted_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Returns a reference to the session's immutable [`BlockTable`] snapshot.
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

        fn current_prompt(&self) -> FamilyPromptV1 {
            FamilyPromptV1 {
                prompt: SELECT_BLOCK_NAME_PROMPT.to_owned(),
                choices: self.choices.clone(),
                ticked_definition_ids: self.ticked_definition_ids.clone(),
            }
        }

        fn current_actions(&self) -> Vec<ActionV1> {
            match self.phase {
                Phase::AwaitChoice => vec![
                    ActionV1::ChooseNames,
                    ActionV1::ToggleDefinition,
                    ActionV1::ConfirmSelection,
                    ActionV1::Cancel,
                ],
                Phase::Closed => Vec::new(),
            }
        }

        fn lookup_definition_by_name(&self, raw_name: &str) -> Option<&BlockDefinition> {
            let normalized = normalize_definition_name(raw_name).ok()?;
            self.block_table.definition_by_name(&normalized)
        }

        fn handle_parsed_input(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            match parsed {
                ParsedInputV1::Cancel => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::Enter => {
                    if self.ticked_definition_ids.is_empty() {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Cancelled,
                        });
                    }
                    let def_ids = self.ticked_definition_ids.clone();
                    self.resolve_definition_ids(correlation, &def_ids)
                }
                ParsedInputV1::ConfirmSelection => {
                    if self.ticked_definition_ids.is_empty() {
                        self.last_request_id = correlation.request_id;
                        return Ok(self.retry_with_diagnostic(
                            correlation,
                            ErrorCodeV1::MissingSelection,
                            FamilyFieldV1::Selection,
                            "SelBlockInstanceNamed: select at least one block definition name",
                        ));
                    }
                    let def_ids = self.ticked_definition_ids.clone();
                    self.resolve_definition_ids(correlation, &def_ids)
                }
                ParsedInputV1::Text(raw) => {
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        return self.handle_parsed_input(correlation, ParsedInputV1::Enter);
                    }
                    let single = [trimmed.to_owned()];
                    self.resolve_definition_names(correlation, &single)
                }
                ParsedInputV1::ChooseNames(names) => {
                    if names.is_empty() {
                        self.last_request_id = correlation.request_id;
                        return Ok(self.retry_with_diagnostic(
                            correlation,
                            ErrorCodeV1::MissingSelection,
                            FamilyFieldV1::SuppliedName,
                            "SelBlockInstanceNamed: choose at least one block definition name",
                        ));
                    }
                    self.resolve_definition_names(correlation, &names)
                }
                ParsedInputV1::ToggleDefinition(raw) => {
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        self.last_request_id = correlation.request_id;
                        return Ok(self.retry_with_diagnostic(
                            correlation,
                            ErrorCodeV1::EmptyDefinitionName,
                            FamilyFieldV1::SuppliedName,
                            "SelBlockInstanceNamed: block definition name cannot be empty",
                        ));
                    }
                    let Some(def) = self.lookup_definition_by_name(trimmed) else {
                        self.last_request_id = correlation.request_id;
                        return Ok(self.retry_with_diagnostic(
                            correlation,
                            ErrorCodeV1::UnknownDefinition,
                            FamilyFieldV1::SuppliedName,
                            format!(
                                "SelBlockInstanceNamed: unknown block definition {}",
                                bounded_name_preview(trimmed)
                            ),
                        ));
                    };
                    let def_id = def.id;
                    if let Some(pos) = self
                        .ticked_definition_ids
                        .iter()
                        .position(|id| *id == def_id)
                    {
                        self.ticked_definition_ids.remove(pos);
                    } else {
                        self.ticked_definition_ids.push(def_id);
                    }
                    self.last_request_id = correlation.request_id;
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
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Select(_) => {
                    self.last_request_id = correlation.request_id;
                    Ok(self.retry_with_diagnostic(
                        correlation,
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Input,
                        "SelBlockInstanceNamed: expected block definition name(s), ConfirmSelection, or Cancel",
                    ))
                }
            }
        }

        fn retry_with_diagnostic(
            &self,
            correlation: CorrelationV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: impl Into<String>,
        ) -> StepV1 {
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.current_prompt(),
                    diagnostic: Some(make_error(code, Some(correlation), field, diagnostic, true)),
                    actions: self.current_actions(),
                },
            }
        }

        fn resolve_definition_names(
            &mut self,
            correlation: CorrelationV1,
            names: &[String],
        ) -> Result<StepV1, ErrorV1> {
            let mut matched_ids = Vec::new();
            let mut seen_ids = BTreeSet::new();
            let mut unknown_names = Vec::new();
            let mut seen_unknown = BTreeSet::new();

            for raw in names {
                let trimmed = strip(raw);
                if trimmed.is_empty() {
                    self.last_request_id = correlation.request_id;
                    return Ok(self.retry_with_diagnostic(
                        correlation,
                        ErrorCodeV1::EmptyDefinitionName,
                        FamilyFieldV1::SuppliedName,
                        "SelBlockInstanceNamed: block definition name cannot be empty",
                    ));
                }
                let Ok(normalized) = normalize_definition_name(trimmed) else {
                    self.last_request_id = correlation.request_id;
                    return Ok(self.retry_with_diagnostic(
                        correlation,
                        ErrorCodeV1::EmptyDefinitionName,
                        FamilyFieldV1::SuppliedName,
                        format!(
                            "SelBlockInstanceNamed: invalid block definition name {}",
                            bounded_name_preview(trimmed)
                        ),
                    ));
                };

                if let Some(def) = self.block_table.definition_by_name(&normalized) {
                    if seen_ids.insert(def.id) {
                        matched_ids.push(def.id);
                    }
                } else if normalized.contains('*') || normalized.contains('?') {
                    let mut wildcard_matched = false;
                    for def in self.block_table.definitions() {
                        if wildcard_match_case_insensitive(&normalized, &def.name) {
                            wildcard_matched = true;
                            if seen_ids.insert(def.id) {
                                matched_ids.push(def.id);
                            }
                        }
                    }
                    if !wildcard_matched {
                        let folded = fold_definition_name(&normalized);
                        if seen_unknown.insert(folded) {
                            unknown_names.push(bounded_name_preview(&normalized));
                        }
                    }
                } else {
                    let folded = fold_definition_name(&normalized);
                    if seen_unknown.insert(folded) {
                        unknown_names.push(bounded_name_preview(&normalized));
                    }
                }
            }

            if !unknown_names.is_empty() {
                self.last_request_id = correlation.request_id;
                let diagnostic = format_bounded_name_list_message(
                    "SelBlockInstanceNamed: unknown block definition(s): ",
                    &unknown_names,
                );
                return Ok(self.retry_with_diagnostic(
                    correlation,
                    ErrorCodeV1::UnknownDefinition,
                    FamilyFieldV1::SuppliedName,
                    diagnostic,
                ));
            }

            self.resolve_definition_ids(correlation, &matched_ids)
        }

        fn resolve_definition_ids(
            &mut self,
            correlation: CorrelationV1,
            def_ids: &[BlockDefinitionId],
        ) -> Result<StepV1, ErrorV1> {
            let mut ordered_def_ids = Vec::new();
            let mut ordered_def_names = Vec::new();
            let mut chosen_def_set = BTreeSet::new();

            for &def_id in def_ids {
                if let Some(def) = self.block_table.definition(def_id) {
                    if chosen_def_set.insert(def.id) {
                        ordered_def_ids.push(def.id);
                        ordered_def_names.push(def.name.clone());
                    }
                }
            }

            if chosen_def_set.is_empty() {
                self.last_request_id = correlation.request_id;
                return Ok(self.retry_with_diagnostic(
                    correlation,
                    ErrorCodeV1::MissingSelection,
                    FamilyFieldV1::Selection,
                    "SelBlockInstanceNamed: select at least one block definition name",
                ));
            }

            let name_refs: Vec<&str> = ordered_def_names.iter().map(String::as_str).collect();
            let matched_instances = self.block_table.select_instances_by_names(&name_refs);

            let mut expected_operands = Vec::new();
            let mut selected_instance_ids = Vec::new();
            let mut selected_transforms = Vec::new();

            for inst in matched_instances {
                if !chosen_def_set.contains(&inst.definition_id) {
                    continue;
                }
                let rev = instance_revision(&self.instance_revisions, inst.id);
                expected_operands.push(OperandRefV1 {
                    object_id: inst.id,
                    revision: rev,
                    component: None,
                });
                selected_instance_ids.push(inst.id);
                selected_transforms.push(inst.transform);
            }

            let mut skipped_hidden = 0usize;
            let mut skipped_locked = 0usize;
            let mut skipped_nested = 0usize;
            for &def_id in &ordered_def_ids {
                for inst in self.block_table.instances_for_definition(def_id) {
                    match inst.state {
                        ObjectState::Hidden => skipped_hidden += 1,
                        ObjectState::Locked => skipped_locked += 1,
                        ObjectState::Normal => {}
                    }
                }
                skipped_nested =
                    skipped_nested.saturating_add(self.block_table.nested_use_count(def_id));
            }

            if selected_instance_ids.is_empty() {
                let outgoing_records = ordered_def_ids
                    .len()
                    .saturating_add(ordered_def_names.len());
                if outgoing_records > MAX_TOTAL_RECORDS {
                    self.last_request_id = correlation.request_id;
                    return Ok(self.retry_with_diagnostic(
                        correlation,
                        ErrorCodeV1::LimitExceeded,
                        FamilyFieldV1::Definitions,
                        format!(
                            "SelBlockInstanceNamed: chosen definition count {} exceeds V1 output record limit",
                            ordered_def_ids.len()
                        ),
                    ));
                }
                let message = format_bounded_name_list_message(
                    "SelBlockInstanceNamed: no visible, unlocked top-level instances for ",
                    &ordered_def_names,
                );
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Closed;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::NoChange {
                        reason: FamilyNoChangeV1::NoSelectableInstances {
                            definition_ids: ordered_def_ids,
                            definition_names: ordered_def_names,
                            skipped_hidden,
                            skipped_locked,
                            skipped_nested,
                            message,
                        },
                    },
                });
            }

            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                expected_operands,
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::NoNewRecord,
                family: FamilyPlanV1::SelectBlockInstances {
                    definition_ids: ordered_def_ids,
                    definition_names: ordered_def_names,
                    selected_instance_ids,
                    selected_transforms,
                    skipped_hidden,
                    skipped_locked,
                    skipped_nested,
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

    fn instance_revision(revisions: &BTreeMap<ObjectId, u64>, object_id: ObjectId) -> u64 {
        revisions
            .get(&object_id)
            .copied()
            .unwrap_or(DEFAULT_INSTANCE_REVISION)
    }

    fn format_bounded_name_list_message(prefix: &str, items: &[String]) -> String {
        const MORE_RESERVE_BYTES: usize = 32;
        let max_body = MAX_TEXT_FIELD_BYTES.saturating_sub(MORE_RESERVE_BYTES);
        let mut out = String::from(prefix);
        for (idx, item) in items.iter().enumerate() {
            let sep = if idx == 0 { "" } else { ", " };
            let candidate_len = out
                .len()
                .saturating_add(sep.len())
                .saturating_add(item.len());
            if candidate_len > max_body {
                let omitted = items.len().saturating_sub(idx);
                if idx == 0 {
                    let limit = max_body.saturating_sub(3).max(prefix.len());
                    for ch in item.chars() {
                        if out.len() + ch.len_utf8() > limit {
                            break;
                        }
                        out.push(ch);
                    }
                    out.push_str("...");
                    if omitted > 1 {
                        out.push_str(&format!(" (+{} more)", omitted - 1));
                    }
                } else {
                    out.push_str(&format!(" (+{omitted} more)"));
                }
                return out;
            }
            out.push_str(sep);
            out.push_str(item);
        }
        out
    }

    const fn is_nil_document_id(id: [u8; 16]) -> bool {
        matches!(id, NIL_DOCUMENT_ID)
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

    fn validate_correlation_identity(
        correlation: &CorrelationV1,
        report_corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || is_nil_document_id(correlation.document_id)
        {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                report_corr,
                FamilyFieldV1::Correlation,
                "correlation requires nonzero session_id, nonzero request_id, and non-nil document_id",
                false,
            ));
        }
        Ok(())
    }

    fn validate_frame(
        frame: &CPlaneFrameV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let finite = frame
            .origin
            .iter()
            .chain(&frame.x_axis)
            .chain(&frame.y_axis)
            .chain(&frame.z_axis)
            .all(|v| v.is_finite());
        if !finite {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::Frame,
                "construction plane frame contains non-finite coordinates",
                false,
            ));
        }
        Ok(())
    }

    fn count_operand_records(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut records = 0usize;
        for op in operands {
            records = records.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Operands,
                    "operand record count overflow",
                    false,
                )
            })?;
            if op.component.is_some() {
                records = records.checked_add(1).ok_or_else(|| {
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
        Ok(records)
    }

    fn checked_sum(
        parts: &[usize],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<usize, ErrorV1> {
        let mut sum = 0usize;
        for &part in parts {
            sum = sum.checked_add(part).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    field,
                    "record count overflow",
                    false,
                )
            })?;
        }
        Ok(sum)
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
                    "operand object_id must be non-nil",
                    false,
                ));
            }
            if let Some(component) = &op.component {
                if component.owner_id == NIL_ID {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::Operands,
                        "operand component owner_id must be non-nil",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_text_field(
        text: &str,
        aggregate_bytes: &mut usize,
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
        *aggregate_bytes = aggregate_bytes.checked_add(text.len()).ok_or_else(|| {
            make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                "aggregate text payload byte count overflow",
                false,
            )
        })?;
        if *aggregate_bytes > MAX_AGGREGATE_PAYLOAD_BYTES {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                format!(
                    "aggregate payload bytes {} exceeds V1 limit {MAX_AGGREGATE_PAYLOAD_BYTES}",
                    *aggregate_bytes
                ),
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
                ParsedInputV1::Point(point) => {
                    if !point.iter().all(|v| v.is_finite()) {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Input,
                            "point input contains non-finite coordinates",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Scalar(scalar) => {
                    if !scalar.is_finite() {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Input,
                            "scalar input is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Text(text) | ParsedInputV1::ToggleDefinition(text) => {
                    let mut aggregate = 0usize;
                    validate_text_field(
                        text,
                        &mut aggregate,
                        correlation,
                        FamilyFieldV1::SuppliedName,
                    )?;
                }
                ParsedInputV1::ChooseNames(names) => {
                    if names.len() > MAX_TOTAL_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::SuppliedName,
                            format!(
                                "chosen name count {} exceeds V1 limit {MAX_TOTAL_RECORDS}",
                                names.len()
                            ),
                            false,
                        ));
                    }
                    let mut aggregate = 0usize;
                    for name in names {
                        validate_text_field(
                            name,
                            &mut aggregate,
                            correlation,
                            FamilyFieldV1::SuppliedName,
                        )?;
                    }
                }
                ParsedInputV1::Select(operands) => {
                    let count = count_operand_records(operands, correlation)?;
                    if count > MAX_TOTAL_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Operands,
                            format!(
                                "selection operand count {count} exceeds V1 limit {MAX_TOTAL_RECORDS}"
                            ),
                            false,
                        ));
                    }
                    validate_operands(operands, correlation)?;
                }
                ParsedInputV1::Enter | ParsedInputV1::Cancel | ParsedInputV1::ConfirmSelection => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION_V1 {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedVersion,
                        correlation,
                        FamilyFieldV1::SchemaVersion,
                        format!(
                            "unsupported ServiceReplyV1 schema_version {}; expected {}",
                            reply.schema_version, SCHEMA_VERSION_V1
                        ),
                        false,
                    ));
                }
                let FamilyServiceResultV1::NamedRefusal { error } = &reply.result;
                let mut aggregate = 0usize;
                validate_text_field(
                    &error.diagnostic,
                    &mut aggregate,
                    correlation,
                    FamilyFieldV1::ServiceReply,
                )?;
            }
        }
        Ok(())
    }

    fn bounded_name_preview(name: &str) -> String {
        const MAX_PREVIEW_CHARS: usize = 64;
        let mut out = String::new();
        for (idx, ch) in name.chars().enumerate() {
            if idx >= MAX_PREVIEW_CHARS {
                out.push_str("...");
                break;
            }
            out.push(ch);
        }
        format!("{out:?}")
    }
}
