// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline V1 command-state and selection-planning foundation for `SelBlockInstance` (#1000).
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library contract** under
//! `other_commands::sel_block_instance::v1`. It does **not** allocate a production
//! `CommandId`, set `Executor::Native` in `catalog.rs`, add C ABI exports, or mutate
//! any host document directly. Catalog/menubar/toolbar registration remains deferred
//! until `SelBlockInstance` is added to the host registry and separately qualified.
//!
//! # Behaviour
//!
//! - Selects every top-level visible (`visible == true`), unlocked (`locked == false`)
//!   block instance (`ObjectKindV1::BlockInstance`, `owner_id.is_none()`) in
//!   deterministic document order via [`narwhal_document_core::blocks::BlockTable`].
//! - Skips hidden block instances, locked block instances, nested block members, and
//!   all non-instance objects, while validating nested definition cycles through
//!   [`narwhal_document_core::blocks::BlockTable::would_create_cycle`].
//! - Uses additive selection semantics cleanly: preserves `existing_selection` IDs in
//!   order and appends newly selected block instance IDs without duplicates.
//! - Never creates or modifies geometry, never touches analytic masters, and creates
//!   zero Undo records (`HistoryIntentV1::NoNewRecord` on `Ready`, no record on
//!   `NoChange` or `Cancelled`).

/// Version 1 offline Rust contract for `SelBlockInstance`.
pub mod v1 {
    use crate::protocol::{Descriptor, StepKind};
    use narwhal_document_core::blocks::{
        AffineTransform4x4, BlockDefinition, BlockDefinitionId, BlockError, BlockInstance,
        BlockLinkMode, BlockMember, BlockMemberKind, BlockTable, LayerId, MemberGeometryKind,
        NonInstanceObject, ObjectId, ObjectState, NIL_ID, SINGULAR_TOLERANCE,
    };
    use std::collections::{BTreeMap, BTreeSet};

    /// Supported V1 schema version for all inputs, events, service messages, steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS: maximum total records across nested operand, component, object, selection, and action lists.
    pub const MAX_RECORDS_V1: usize = 65_536;

    /// OURS: maximum planned output selection instances in one [`PlanV1`].
    pub const MAX_OUTPUT_INSTANCES_V1: usize = 65_536;

    /// OURS: maximum selectable block instances that fit in one [`PlanV1`] when
    /// `expected_operands`, `added_ids`, and `resulting_selection_ids` share [`MAX_RECORDS_V1`].
    pub const MAX_SELECTABLE_INSTANCES_V1: usize = MAX_RECORDS_V1 / 3;

    /// OURS: maximum UTF-8 byte length for any individual text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;

    /// OURS: maximum aggregate UTF-8/blob payload bytes across one envelope.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// Canonical command name.
    pub const COMMAND_NAME: &str = "SelBlockInstance";

    /// OURS: confirmation prompt wording when run in interactive prompt mode.
    pub const CONFIRM_PROMPT_TEXT: &str =
        "Select all visible unlocked block instances? (Confirm/Cancel):";

    /// OURS: report message when no block instances are added to selection.
    pub const MSG_NO_BLOCK_INSTANCES_ADDED: &str = "No block instances added to selection.";

    /// Stable 64-bit object identifier (`0` is nil and rejected).
    pub type ObjectIdV1 = ObjectId;

    /// Stable 64-bit block definition identifier (`0` is nil and rejected).
    pub type BlockIdV1 = BlockDefinitionId;

    /// Stable 64-bit layer identifier (`0` is nil and rejected).
    pub type LayerIdV1 = LayerId;

    /// Three-dimensional point or axis vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    const NIL_DOCUMENT_ID: [u8; 16] = [0u8; 16];

    /// Returns `true` when an object is a selectable (top-level, visible, and unlocked) block instance.
    pub const fn is_selectable_block_instance(obj: &ModelObjectFactV1) -> bool {
        matches!(obj.kind, ObjectKindV1::BlockInstance)
            && obj.owner_id.is_none()
            && obj.visible
            && !obj.locked
    }

    /// Session-local request correlation envelope.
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

    /// Stable sub-object component reference.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Immutable operand reference preserving stable object ID and revision.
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

    impl CPlaneFrameV1 {
        /// The default World Top construction plane.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        /// Returns `true` when all frame vectors contain only finite values.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }
    }

    /// Document object classification.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ObjectKindV1 {
        BlockInstance,
        Curve,
        Surface,
        Polysurface,
        Point,
        Mesh,
        Extrusion,
        Other,
    }

    impl ObjectKindV1 {
        /// Maps a non-instance object kind to [`MemberGeometryKind`].
        pub const fn to_member_geometry_kind(self) -> MemberGeometryKind {
            match self {
                Self::Point => MemberGeometryKind::Point,
                Self::Curve => MemberGeometryKind::Curve,
                Self::Surface => MemberGeometryKind::Surface,
                Self::Polysurface => MemberGeometryKind::Polysurface,
                Self::Mesh => MemberGeometryKind::Mesh,
                Self::BlockInstance | Self::Extrusion | Self::Other => MemberGeometryKind::Other,
            }
        }

        /// Maps a [`MemberGeometryKind`] to [`ObjectKindV1`].
        pub const fn from_member_geometry_kind(kind: MemberGeometryKind) -> Self {
            match kind {
                MemberGeometryKind::Point => Self::Point,
                MemberGeometryKind::Curve => Self::Curve,
                MemberGeometryKind::Surface => Self::Surface,
                MemberGeometryKind::Polysurface => Self::Polysurface,
                MemberGeometryKind::Mesh => Self::Mesh,
                MemberGeometryKind::Solid
                | MemberGeometryKind::SubD
                | MemberGeometryKind::Annotation
                | MemberGeometryKind::Other => Self::Other,
            }
        }
    }

    /// Immutable document object fact supplied in the initial snapshot or service reply.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ModelObjectFactV1 {
        pub id: ObjectId,
        pub kind: ObjectKindV1,
        pub visible: bool,
        pub locked: bool,
        pub block_definition_id: Option<BlockDefinitionId>,
        pub layer_id: Option<LayerId>,
        pub owner_id: Option<BlockDefinitionId>,
        pub transform: Option<AffineTransform4x4>,
        pub revision: u64,
        pub display_name: String,
    }

    impl ModelObjectFactV1 {
        /// Projects a top-level [`BlockInstance`] into a [`ModelObjectFactV1`].
        pub fn from_block_instance(
            instance: &BlockInstance,
            revision: u64,
            display_name: impl Into<String>,
        ) -> Self {
            Self {
                id: instance.id,
                kind: ObjectKindV1::BlockInstance,
                visible: !matches!(instance.state, ObjectState::Hidden),
                locked: matches!(instance.state, ObjectState::Locked),
                block_definition_id: Some(instance.definition_id),
                layer_id: Some(instance.layer_id),
                owner_id: None,
                transform: Some(instance.transform),
                revision,
                display_name: display_name.into(),
            }
        }

        /// Projects a top-level [`NonInstanceObject`] into a [`ModelObjectFactV1`].
        pub fn from_non_instance(
            obj: &NonInstanceObject,
            revision: u64,
            display_name: impl Into<String>,
        ) -> Self {
            Self {
                id: obj.id,
                kind: ObjectKindV1::from_member_geometry_kind(obj.kind),
                visible: !matches!(obj.state, ObjectState::Hidden),
                locked: matches!(obj.state, ObjectState::Locked),
                block_definition_id: None,
                layer_id: Some(obj.layer_id),
                owner_id: None,
                transform: None,
                revision,
                display_name: display_name.into(),
            }
        }
    }

    /// Projects all top-level instances from a [`BlockTable`] into [`ModelObjectFactV1`] records.
    pub fn facts_from_block_table(table: &BlockTable, revision: u64) -> Vec<ModelObjectFactV1> {
        table
            .instances()
            .map(|inst| {
                let name = table
                    .definition(inst.definition_id)
                    .map(|def| def.name.clone())
                    .unwrap_or_else(|| format!("BlockInstance-{}", inst.id));
                ModelObjectFactV1::from_block_instance(inst, revision, name)
            })
            .collect()
    }

    /// Command execution posture for `SelBlockInstance`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExecutionModeV1 {
        /// Zero-prompt immediate selection on `Session::begin` (standard CAD behaviour).
        Immediate,
        /// Prompts once for confirmation, then computes the selection plan locally.
        ConfirmPrompt,
        /// Prompts once for confirmation, then queries the document owner service.
        PromptThenService,
    }

    /// Operation admitted by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SelBlockOperationV1 {
        SelBlockInstance,
    }

    impl SelBlockOperationV1 {
        /// Canonical command name.
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::SelBlockInstance => COMMAND_NAME,
            }
        }

        /// Builds the `protocol::Descriptor` for this command.
        pub fn descriptor(self, mode: ExecutionModeV1) -> Descriptor {
            let steps = match mode {
                ExecutionModeV1::Immediate => Vec::new(),
                ExecutionModeV1::ConfirmPrompt | ExecutionModeV1::PromptThenService => {
                    vec![(CONFIRM_PROMPT_TEXT.to_owned(), StepKind::Text)]
                }
            };
            Descriptor {
                name: self.command_name().to_owned(),
                steps,
                variable_points: false,
                options: Vec::new(),
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: true,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Family-specific initial snapshot for `SelBlockInstance`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: SelBlockOperationV1,
        pub execution_mode: ExecutionModeV1,
        pub objects: Vec<ModelObjectFactV1>,
        pub existing_selection: Vec<ObjectIdV1>,
    }

    /// Versioned session-begin input envelope.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Family-typed interactive actions.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyActionInputV1 {
        Confirm,
        Cancel,
    }

    /// Parsed user input variants accepted by [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        Family(FamilyActionInputV1),
    }

    /// Service kind discriminator for [`ServiceCorrelationV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveBlockInstances,
        /// OURS: distinct service-kind discriminator for wrong-kind refusal testing.
        UnexpectedKindControl,
    }

    /// Correlation header binding one outstanding service request to its exact reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Read-only document query emitted when running in [`ExecutionModeV1::PromptThenService`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ResolveBlockInstances { existing_selection: Vec<ObjectIdV1> },
    }

    /// Versioned service request emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Typed service reply payload for block-instance queries.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        BlockInstancesResolved { objects: Vec<ModelObjectFactV1> },
        NamedRefusal { error: ErrorV1 },
    }

    /// Versioned service reply fed back into [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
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

    /// Prompt state while waiting for confirmation.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyPromptV1 {
        pub operation: SelBlockOperationV1,
        pub text: String,
    }

    /// Declared session actions offered at the confirmation prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        Confirm,
        Cancel,
    }

    /// Explicit no-change completion reasons (0 objects added, no Undo record).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoBlockInstancesSelected {
            selected_count: usize,
            message: String,
        },
        AllBlockInstancesAlreadySelected {
            matching_count: usize,
            selected_count: usize,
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
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        SelectBlockInstances {
            added_ids: Vec<ObjectIdV1>,
            resulting_selection_ids: Vec<ObjectIdV1>,
            added_count: usize,
            matching_instance_count: usize,
            total_selection_count: usize,
            report: String,
        },
    }

    /// Immutable versioned execution intent. Never mutates geometry or creates Undo records.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectIdV1>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        /// Validates schema version, identity, resource bounds, history intent,
        /// non-consumption invariant, and selection invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "SelBlockInstance: unsupported plan schema_version {} (expected {})",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_identity(&self.correlation)?;
            if self.correlation.request_id == 0 {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    "SelBlockInstance: plan request_id must be at least 1",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::NoNewRecord {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "SelBlockInstance: selection plans must use HistoryIntentV1::NoNewRecord",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "SelBlockInstance: selection plans must not consume objects",
                    false,
                ));
            }
            let operand_records = count_operand_records(&self.expected_operands, corr)?;
            let FamilyPlanV1::SelectBlockInstances {
                added_ids,
                resulting_selection_ids,
                added_count,
                matching_instance_count,
                total_selection_count,
                report,
            } = &self.family;

            if report.len() > MAX_TEXT_BYTES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "SelBlockInstance: report exceeds text limit",
                    false,
                ));
            }
            let total_records = checked_sum(
                &[
                    operand_records,
                    added_ids.len(),
                    resulting_selection_ids.len(),
                ],
                corr,
                FamilyFieldV1::Plan,
            )?;
            if total_records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "SelBlockInstance: plan record count exceeds limit",
                    false,
                ));
            }
            if resulting_selection_ids.len() > MAX_OUTPUT_INSTANCES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "SelBlockInstance: resulting selection count exceeds output limit",
                    false,
                ));
            }
            validate_operands(&self.expected_operands, corr)?;
            if added_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::EmptySelection,
                    corr,
                    FamilyFieldV1::Plan,
                    "SelBlockInstance: Ready plan must add at least one block instance",
                    false,
                ));
            }
            if *added_count != added_ids.len()
                || *total_selection_count != resulting_selection_ids.len()
                || *matching_instance_count < *added_count
                || *matching_instance_count > *total_selection_count
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidSelectionPlan,
                    corr,
                    FamilyFieldV1::Plan,
                    "SelBlockInstance: plan selection counts are inconsistent",
                    false,
                ));
            }
            let added_set = validate_unique_ids(added_ids, corr, FamilyFieldV1::Plan)?;
            let result_set =
                validate_unique_ids(resulting_selection_ids, corr, FamilyFieldV1::Plan)?;
            if !added_set.is_subset(&result_set) {
                return Err(make_error(
                    ErrorCodeV1::InvalidSelectionPlan,
                    corr,
                    FamilyFieldV1::Plan,
                    "SelBlockInstance: added_ids must be a subset of resulting_selection_ids",
                    false,
                ));
            }
            if !resulting_selection_ids.ends_with(added_ids) {
                return Err(make_error(
                    ErrorCodeV1::InvalidSelectionPlan,
                    corr,
                    FamilyFieldV1::Plan,
                    "SelBlockInstance: added_ids must form the ordered suffix of resulting_selection_ids",
                    false,
                ));
            }
            let mut operand_set = BTreeSet::new();
            for op in &self.expected_operands {
                if !operand_set.insert(op.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "SelBlockInstance: duplicate object_id in expected_operands",
                        false,
                    ));
                }
            }
            if !added_set.is_subset(&operand_set) {
                return Err(make_error(
                    ErrorCodeV1::InvalidSelectionPlan,
                    corr,
                    FamilyFieldV1::Operands,
                    "SelBlockInstance: expected_operands must cover every added block instance",
                    false,
                ));
            }
            Ok(())
        }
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
        LimitExceeded,
        UnsupportedRoute,
        AlreadyComplete,
        InvalidObjectFact,
        EmptySelection,
        InvalidSelectionPlan,
    }

    /// Typed diagnostic field locator.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        Objects,
        ExistingSelection,
        Input,
        ServiceReply,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Session,
    }

    /// Versioned structured error payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ErrorV1 {
        pub schema_version: u32,
        pub code: ErrorCodeV1,
        pub correlation: Option<CorrelationV1>,
        pub field: FamilyFieldV1,
        pub diagnostic: String,
        pub retryable: bool,
    }

    impl ErrorV1 {
        /// Structural validation of a received error record.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "SelBlockInstance: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Session,
                    "SelBlockInstance: error diagnostic exceeds text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// Outcome of one [`Session::begin`] or [`Session::feed`] transition.
    #[derive(Clone, Debug, PartialEq, Eq)]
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
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct PendingService {
        correlation: ServiceCorrelationV1,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitConfirm,
        AwaitService(PendingService),
        Closed,
    }

    /// Independent offline state machine for `SelBlockInstance`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        operation: SelBlockOperationV1,
        execution_mode: ExecutionModeV1,
        objects: Vec<ModelObjectFactV1>,
        existing_selection: Vec<ObjectIdV1>,
        phase: Phase,
    }

    impl Session {
        /// Validates the complete initial snapshot and starts a `SelBlockInstance` session.
        ///
        /// In [`ExecutionModeV1::Immediate`], evaluates selectable block instances at once
        /// and closes in `Ready` or `NoChange`. In prompt modes, enters `AwaitInput`.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "SelBlockInstance: unsupported InputV1 schema_version {} (expected {})",
                        input.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_identity(&input.correlation)?;
            if input.correlation.request_id != 1 {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "SelBlockInstance: begin requires request_id 1, got {}",
                        input.correlation.request_id
                    ),
                    false,
                ));
            }
            if let Some(frame) = &input.frame {
                if !frame.is_finite() {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Frame,
                        "SelBlockInstance: construction plane frame is not finite",
                        false,
                    ));
                }
            }

            let operand_records = count_operand_records(&input.operands, corr)?;
            let total_records = checked_sum(
                &[
                    operand_records,
                    input.family.objects.len(),
                    input.family.existing_selection.len(),
                ],
                corr,
                FamilyFieldV1::Input,
            )?;
            if total_records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Input,
                    format!(
                        "SelBlockInstance: input record count {total_records} exceeds V1 limit {MAX_RECORDS_V1}"
                    ),
                    false,
                ));
            }

            validate_operands(&input.operands, corr)?;
            let mut payload_bytes = 0usize;
            let table =
                build_validated_block_table(&input.family.objects, &mut payload_bytes, corr)?;
            let existing_selection = validate_existing_selection(
                &input.family.existing_selection,
                corr,
                FamilyFieldV1::ExistingSelection,
            )?;

            let descriptor = input
                .family
                .operation
                .descriptor(input.family.execution_mode);
            if descriptor.validate().is_err() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "SelBlockInstance: internal descriptor validation failed",
                    false,
                ));
            }

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                operation: input.family.operation,
                execution_mode: input.family.execution_mode,
                objects: input.family.objects,
                existing_selection,
                phase: Phase::Closed,
            };

            match session.execution_mode {
                ExecutionModeV1::Immediate => {
                    let outcome = build_selection_outcome_with_table(
                        input.correlation,
                        &session.objects,
                        &table,
                        &session.existing_selection,
                    )?;
                    Ok((
                        session,
                        StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: input.correlation,
                            outcome,
                        },
                    ))
                }
                ExecutionModeV1::ConfirmPrompt => {
                    validate_plan_budget(
                        input.correlation,
                        &session.objects,
                        &session.existing_selection,
                    )?;
                    session.phase = Phase::AwaitConfirm;
                    Ok((
                        session,
                        StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: input.correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: FamilyPromptV1 {
                                    operation: SelBlockOperationV1::SelBlockInstance,
                                    text: CONFIRM_PROMPT_TEXT.to_owned(),
                                },
                                diagnostic: None,
                                actions: vec![ActionV1::Confirm, ActionV1::Cancel],
                            },
                        },
                    ))
                }
                ExecutionModeV1::PromptThenService => {
                    session.phase = Phase::AwaitConfirm;
                    Ok((
                        session,
                        StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: input.correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: FamilyPromptV1 {
                                    operation: SelBlockOperationV1::SelBlockInstance,
                                    text: CONFIRM_PROMPT_TEXT.to_owned(),
                                },
                                diagnostic: None,
                                actions: vec![ActionV1::Confirm, ActionV1::Cancel],
                            },
                        },
                    ))
                }
            }
        }

        /// Returns `true` once the session has reached a terminal state.
        pub const fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Returns the last accepted request ID watermark.
        pub const fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Advances the session with one parsed user input or one correlated service reply.
        /// Any rejected event (`Err`) leaves session state and request watermarks unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            if matches!(self.phase, Phase::Closed) {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    corr,
                    FamilyFieldV1::Session,
                    "SelBlockInstance: session is already complete",
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "SelBlockInstance: unsupported EventV1 schema_version {} (expected {})",
                        event.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_event_value(&event.value, corr)?;
            validate_identity(&event.correlation)?;
            if event.correlation.session_id != self.session_id
                || event.correlation.document_id != self.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "SelBlockInstance: event session_id or document_id does not match session",
                    false,
                ));
            }
            if event.correlation.document_revision < self.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::Correlation,
                    "SelBlockInstance: event document_revision is stale",
                    false,
                ));
            }
            let is_cancel = is_cancel_event(&event.value);
            if !is_cancel && event.correlation.document_revision != self.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::Correlation,
                    "SelBlockInstance: document revision changed after snapshot; cancel and restart",
                    false,
                ));
            }
            if event.correlation.request_id <= self.last_request_id {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "SelBlockInstance: duplicate request_id {} (last accepted {})",
                        event.correlation.request_id, self.last_request_id
                    ),
                    false,
                ));
            }
            let expected_next = self.last_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Correlation,
                    "SelBlockInstance: request_id counter overflow",
                    false,
                )
            })?;
            if event.correlation.request_id != expected_next {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "SelBlockInstance: out-of-order request_id {} (expected {})",
                        event.correlation.request_id, expected_next
                    ),
                    false,
                ));
            }

            let mut next = self.clone();
            next.last_request_id = event.correlation.request_id;
            let step = match event.value {
                EventValueV1::Parsed(parsed) => next.handle_parsed(event.correlation, parsed)?,
                EventValueV1::ServiceReply(reply) => {
                    next.handle_service_reply(event.correlation, reply)?
                }
            };
            *self = next;
            Ok(step)
        }

        fn handle_parsed(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            match &self.phase {
                Phase::AwaitService(_) => match parsed {
                    ParsedInputV1::Cancel
                    | ParsedInputV1::Family(FamilyActionInputV1::Cancel) => {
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
                        "SelBlockInstance: awaiting service reply; only ServiceReply or Cancel is accepted",
                        false,
                    )),
                },
                Phase::AwaitConfirm => match parsed {
                    ParsedInputV1::Cancel
                    | ParsedInputV1::Family(FamilyActionInputV1::Cancel) => {
                        self.phase = Phase::Closed;
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Cancelled,
                        })
                    }
                    ParsedInputV1::Enter
                    | ParsedInputV1::Family(FamilyActionInputV1::Confirm) => {
                        self.confirm(correlation)
                    }
                    ParsedInputV1::Text(raw) => {
                        let word = raw.trim();
                        if word.eq_ignore_ascii_case("cancel")
                            || word.eq_ignore_ascii_case("esc")
                            || word.eq_ignore_ascii_case("no")
                        {
                            self.phase = Phase::Closed;
                            Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::Cancelled,
                            })
                        } else if word.eq_ignore_ascii_case("confirm")
                            || word.eq_ignore_ascii_case("yes")
                            || word.is_empty()
                        {
                            self.confirm(correlation)
                        } else {
                            Ok(self.retry_confirm(
                                correlation,
                                ErrorCodeV1::UnsupportedRoute,
                                "SelBlockInstance: answer Confirm/Enter or Cancel",
                            ))
                        }
                    }
                    ParsedInputV1::Point(_)
                    | ParsedInputV1::Scalar(_)
                    | ParsedInputV1::Select(_) => Ok(self.retry_confirm(
                        correlation,
                        ErrorCodeV1::UnsupportedRoute,
                        "SelBlockInstance: expected Confirm/Enter or Cancel",
                    )),
                },
                Phase::Closed => Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "SelBlockInstance: session is already complete",
                    false,
                )),
            }
        }

        fn confirm(&mut self, correlation: CorrelationV1) -> Result<StepV1, ErrorV1> {
            match self.execution_mode {
                ExecutionModeV1::PromptThenService => {
                    let request = self.issue_service_request(correlation)?;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitService { request },
                    })
                }
                ExecutionModeV1::Immediate | ExecutionModeV1::ConfirmPrompt => {
                    let outcome = build_selection_outcome(
                        correlation,
                        &self.objects,
                        &self.existing_selection,
                    )?;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome,
                    })
                }
            }
        }

        fn retry_confirm(
            &self,
            correlation: CorrelationV1,
            code: ErrorCodeV1,
            diagnostic: &str,
        ) -> StepV1 {
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1 {
                        operation: self.operation,
                        text: CONFIRM_PROMPT_TEXT.to_owned(),
                    },
                    diagnostic: Some(make_error(
                        code,
                        Some(correlation),
                        FamilyFieldV1::Input,
                        diagnostic,
                        true,
                    )),
                    actions: vec![ActionV1::Confirm, ActionV1::Cancel],
                },
            }
        }

        fn issue_service_request(
            &mut self,
            correlation: CorrelationV1,
        ) -> Result<ServiceRequestV1, ErrorV1> {
            let service_request_id = self.next_service_request_id;
            self.next_service_request_id = service_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "SelBlockInstance: service_request_id counter overflow",
                    false,
                )
            })?;
            let service_corr = ServiceCorrelationV1 {
                session_id: self.session_id,
                service_request_id,
                document_id: self.document_id,
                base_revision: self.document_revision,
                kind: FamilyServiceKindV1::ResolveBlockInstances,
            };
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: service_corr,
                request: FamilyServiceRequestV1::ResolveBlockInstances {
                    existing_selection: self.existing_selection.clone(),
                },
            };
            self.phase = Phase::AwaitService(PendingService {
                correlation: service_corr,
            });
            Ok(request)
        }

        fn handle_service_reply(
            &mut self,
            correlation: CorrelationV1,
            reply: ServiceReplyV1,
        ) -> Result<StepV1, ErrorV1> {
            let pending = match &self.phase {
                Phase::AwaitService(pending) => pending.correlation,
                Phase::AwaitConfirm | Phase::Closed => {
                    return Err(make_error(
                        ErrorCodeV1::UnexpectedService,
                        Some(correlation),
                        FamilyFieldV1::ServiceReply,
                        "SelBlockInstance: no service request is pending",
                        false,
                    ));
                }
            };
            if reply.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(correlation),
                    FamilyFieldV1::SchemaVersion,
                    "SelBlockInstance: unsupported service reply schema version",
                    false,
                ));
            }
            if reply.correlation.session_id != pending.session_id
                || reply.correlation.document_id != pending.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "SelBlockInstance: service reply belongs to another session or document",
                    false,
                ));
            }
            if reply.correlation.base_revision != pending.base_revision
                || correlation.document_revision != pending.base_revision
            {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "SelBlockInstance: service reply base_revision is stale",
                    false,
                ));
            }
            if reply.correlation.service_request_id != pending.service_request_id {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "SelBlockInstance: service_request_id does not match pending request",
                    false,
                ));
            }
            if reply.correlation.kind != pending.kind {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "SelBlockInstance: service reply kind does not match pending request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { error } => {
                    error.validate()?;
                    if let Some(err_corr) = error.correlation {
                        if err_corr.session_id != self.session_id
                            || err_corr.document_id != self.document_id
                        {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "SelBlockInstance: service refusal belongs to another session or document",
                                false,
                            ));
                        }
                    }
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Refused {
                            error,
                            terminal: true,
                        },
                    })
                }
                FamilyServiceResultV1::BlockInstancesResolved { objects } => {
                    let mut payload_bytes = 0usize;
                    let table = build_validated_block_table(
                        &objects,
                        &mut payload_bytes,
                        Some(correlation),
                    )?;
                    let outcome = build_selection_outcome_with_table(
                        correlation,
                        &objects,
                        &table,
                        &self.existing_selection,
                    )?;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome,
                    })
                }
            }
        }
    }

    fn is_cancel_event(value: &EventValueV1) -> bool {
        match value {
            EventValueV1::Parsed(
                ParsedInputV1::Cancel | ParsedInputV1::Family(FamilyActionInputV1::Cancel),
            ) => true,
            EventValueV1::Parsed(ParsedInputV1::Text(raw)) => {
                let word = raw.trim();
                word.eq_ignore_ascii_case("cancel")
                    || word.eq_ignore_ascii_case("esc")
                    || word.eq_ignore_ascii_case("no")
            }
            _ => false,
        }
    }

    fn validate_plan_budget(
        correlation: CorrelationV1,
        objects: &[ModelObjectFactV1],
        existing_selection: &[ObjectIdV1],
    ) -> Result<(), ErrorV1> {
        let mut existing_set = BTreeSet::new();
        for &id in existing_selection {
            existing_set.insert(id);
        }
        let mut added = 0usize;
        for obj in objects {
            if is_selectable_block_instance(obj) && existing_set.insert(obj.id) {
                added = added.saturating_add(1);
            }
        }
        if added == 0 {
            return Ok(());
        }
        let resulting = existing_set.len();
        let plan_records = added
            .checked_mul(2)
            .and_then(|n| n.checked_add(resulting))
            .ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Plan,
                    "SelBlockInstance: plan record count overflows",
                    false,
                )
            })?;
        if plan_records > MAX_RECORDS_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                FamilyFieldV1::Plan,
                "SelBlockInstance: selection exceeds plan record limit",
                false,
            ));
        }
        Ok(())
    }

    fn build_selection_outcome(
        correlation: CorrelationV1,
        objects: &[ModelObjectFactV1],
        existing_selection: &[ObjectIdV1],
    ) -> Result<StepOutcomeV1, ErrorV1> {
        let mut payload_bytes = 0usize;
        let table = build_validated_block_table(objects, &mut payload_bytes, Some(correlation))?;
        build_selection_outcome_with_table(correlation, objects, &table, existing_selection)
    }

    fn build_selection_outcome_with_table(
        correlation: CorrelationV1,
        objects: &[ModelObjectFactV1],
        table: &BlockTable,
        existing_selection: &[ObjectIdV1],
    ) -> Result<StepOutcomeV1, ErrorV1> {
        let selectable_from_table: BTreeSet<ObjectId> =
            table.selectable_instance_ids().into_iter().collect();
        let mut existing_set = BTreeSet::new();
        let mut resulting_selection_ids = Vec::with_capacity(existing_selection.len());
        for &id in existing_selection {
            if existing_set.insert(id) {
                resulting_selection_ids.push(id);
            }
        }

        let mut matching_instance_count = 0usize;
        let mut added_ids = Vec::new();
        let mut expected_operands = Vec::new();

        for obj in objects {
            if !selectable_from_table.contains(&obj.id) {
                continue;
            }
            matching_instance_count = matching_instance_count.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Plan,
                    "SelBlockInstance: matching instance count overflows",
                    false,
                )
            })?;
            if existing_set.insert(obj.id) {
                added_ids.push(obj.id);
                resulting_selection_ids.push(obj.id);
                expected_operands.push(OperandRefV1 {
                    object_id: obj.id,
                    revision: obj.revision,
                    component: None,
                });
            }
        }

        if added_ids.is_empty() {
            let reason = if matching_instance_count == 0 {
                FamilyNoChangeV1::NoBlockInstancesSelected {
                    selected_count: 0,
                    message: MSG_NO_BLOCK_INSTANCES_ADDED.to_owned(),
                }
            } else {
                FamilyNoChangeV1::AllBlockInstancesAlreadySelected {
                    matching_count: matching_instance_count,
                    selected_count: 0,
                    message: MSG_NO_BLOCK_INSTANCES_ADDED.to_owned(),
                }
            };
            return Ok(StepOutcomeV1::NoChange { reason });
        }

        let added_count = added_ids.len();
        let total_selection_count = resulting_selection_ids.len();
        let report = if added_count == 1 {
            "1 block instance added to selection.".to_owned()
        } else {
            format!("{added_count} block instances added to selection.")
        };

        let plan = PlanV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation,
            expected_operands,
            consume_ids: Vec::new(),
            history_intent: HistoryIntentV1::NoNewRecord,
            family: FamilyPlanV1::SelectBlockInstances {
                added_ids,
                resulting_selection_ids,
                added_count,
                matching_instance_count,
                total_selection_count,
                report,
            },
        };
        plan.validate()?;
        Ok(StepOutcomeV1::Ready { plan })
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

    fn validate_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || correlation.document_id == NIL_DOCUMENT_ID
        {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::Correlation,
                "SelBlockInstance: correlation requires nonzero session_id, nonzero request_id, and nonnil document_id",
                false,
            ));
        }
        Ok(())
    }

    fn checked_sum(
        values: &[usize],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<usize, ErrorV1> {
        let mut total = 0usize;
        for &v in values {
            total = total.checked_add(v).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    field,
                    "SelBlockInstance: record count overflow",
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
        let mut total = 0usize;
        for op in operands {
            total = total.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Operands,
                    "SelBlockInstance: operand record count overflow",
                    false,
                )
            })?;
            if op.component.is_some() {
                total = total.checked_add(1).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Operands,
                        "SelBlockInstance: component record count overflow",
                        false,
                    )
                })?;
            }
        }
        if total > MAX_RECORDS_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::Operands,
                "SelBlockInstance: operand record count exceeds limit",
                false,
            ));
        }
        Ok(total)
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let mut revisions = BTreeMap::new();
        for op in operands {
            if op.object_id == NIL_ID {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operands,
                    "SelBlockInstance: operand object_id must be nonnil",
                    false,
                ));
            }
            if let Some(component) = &op.component {
                if component.owner_id == NIL_ID {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::Operands,
                        "SelBlockInstance: component owner_id must be nonnil",
                        false,
                    ));
                }
            }
            if let Some(&prev) = revisions.get(&op.object_id) {
                if prev != op.revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        correlation,
                        FamilyFieldV1::Operands,
                        "SelBlockInstance: conflicting operand revisions for the same object_id",
                        false,
                    ));
                }
            } else {
                revisions.insert(op.object_id, op.revision);
            }
        }
        Ok(())
    }

    fn validate_unique_ids(
        ids: &[ObjectIdV1],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<BTreeSet<ObjectIdV1>, ErrorV1> {
        let mut seen = BTreeSet::new();
        for &id in ids {
            if id == NIL_ID {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    field,
                    "SelBlockInstance: object_id must be nonnil",
                    false,
                ));
            }
            if !seen.insert(id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    field,
                    "SelBlockInstance: duplicate object_id in selection list",
                    false,
                ));
            }
        }
        Ok(seen)
    }

    fn validate_existing_selection(
        ids: &[ObjectIdV1],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<Vec<ObjectIdV1>, ErrorV1> {
        if ids.len() > MAX_RECORDS_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                "SelBlockInstance: existing selection exceeds record limit",
                false,
            ));
        }
        let mut seen = BTreeSet::new();
        let mut deduped = Vec::with_capacity(ids.len());
        for &id in ids {
            if id == NIL_ID {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    field,
                    "SelBlockInstance: existing selection contains nil object_id",
                    false,
                ));
            }
            if seen.insert(id) {
                deduped.push(id);
            }
        }
        Ok(deduped)
    }

    fn validate_text_payload(
        text: &str,
        payload_bytes: &mut usize,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if text.len() > MAX_TEXT_BYTES_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                "SelBlockInstance: text field exceeds byte limit",
                false,
            ));
        }
        *payload_bytes = payload_bytes.checked_add(text.len()).ok_or_else(|| {
            make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                "SelBlockInstance: aggregate payload size overflows",
                false,
            )
        })?;
        if *payload_bytes > MAX_PAYLOAD_BYTES_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                "SelBlockInstance: aggregate payload exceeds limit",
                false,
            ));
        }
        Ok(())
    }

    fn map_block_error(
        err: BlockError,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> ErrorV1 {
        let code = match err {
            BlockError::NilId | BlockError::DuplicateId => ErrorCodeV1::InvalidIdentity,
            BlockError::CapacityExceeded | BlockError::NestingDepthExceeded => {
                ErrorCodeV1::LimitExceeded
            }
            BlockError::InvalidName
            | BlockError::DuplicateName
            | BlockError::DefinitionNotFound
            | BlockError::InstanceNotFound
            | BlockError::DefinitionInUse
            | BlockError::CycleDetected
            | BlockError::InvalidTransform
            | BlockError::SingularTransform
            | BlockError::NonOrthogonalTransform
            | BlockError::InvalidMirrorNormal => ErrorCodeV1::InvalidObjectFact,
        };
        make_error(
            code,
            correlation,
            field,
            format!("SelBlockInstance: {err}"),
            false,
        )
    }

    fn build_validated_block_table(
        objects: &[ModelObjectFactV1],
        payload_bytes: &mut usize,
        correlation: Option<CorrelationV1>,
    ) -> Result<BlockTable, ErrorV1> {
        if objects.len() > MAX_RECORDS_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::Objects,
                "SelBlockInstance: model object count exceeds limit",
                false,
            ));
        }
        let mut seen_ids = BTreeSet::new();
        let mut definition_ids = BTreeSet::new();
        for obj in objects {
            if obj.id == NIL_ID {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Objects,
                    "SelBlockInstance: model object id must be nonnil",
                    false,
                ));
            }
            if !seen_ids.insert(obj.id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Objects,
                    "SelBlockInstance: duplicate model object id",
                    false,
                ));
            }
            if let Some(layer_id) = obj.layer_id {
                if layer_id == NIL_ID {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::Objects,
                        "SelBlockInstance: layer_id must be nonnil when present",
                        false,
                    ));
                }
            }
            if let Some(owner_id) = obj.owner_id {
                if owner_id == NIL_ID {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::Objects,
                        "SelBlockInstance: owner_id must be nonnil when present",
                        false,
                    ));
                }
                definition_ids.insert(owner_id);
            }
            match (obj.kind, obj.block_definition_id) {
                (ObjectKindV1::BlockInstance, Some(def_id)) => {
                    if def_id == NIL_ID {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            correlation,
                            FamilyFieldV1::Objects,
                            "SelBlockInstance: block_definition_id must be nonnil",
                            false,
                        ));
                    }
                    definition_ids.insert(def_id);
                }
                (ObjectKindV1::BlockInstance, None) => {
                    return Err(make_error(
                        ErrorCodeV1::InvalidObjectFact,
                        correlation,
                        FamilyFieldV1::Objects,
                        "SelBlockInstance: block instance must carry block_definition_id",
                        false,
                    ));
                }
                (_, Some(_)) => {
                    return Err(make_error(
                        ErrorCodeV1::InvalidObjectFact,
                        correlation,
                        FamilyFieldV1::Objects,
                        "SelBlockInstance: non-instance object must not carry block_definition_id",
                        false,
                    ));
                }
                (_, None) => {}
            }
            if let Some(matrix) = &obj.transform {
                if matrix.to_row_major().iter().any(|v| !v.is_finite()) {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        correlation,
                        FamilyFieldV1::Objects,
                        "SelBlockInstance: object transform matrix contains non-finite values",
                        false,
                    ));
                }
                if matrix.validate().is_err() {
                    return Err(make_error(
                        ErrorCodeV1::InvalidObjectFact,
                        correlation,
                        FamilyFieldV1::Objects,
                        "SelBlockInstance: object transform matrix must have affine row [0, 0, 0, 1]",
                        false,
                    ));
                }
                if matrix.is_singular(SINGULAR_TOLERANCE) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidObjectFact,
                        correlation,
                        FamilyFieldV1::Objects,
                        "SelBlockInstance: object transform matrix must be invertible",
                        false,
                    ));
                }
            }
            validate_text_payload(
                &obj.display_name,
                payload_bytes,
                correlation,
                FamilyFieldV1::Objects,
            )?;
        }

        let mut table = BlockTable::new();
        for def_id in definition_ids {
            table
                .add_definition(BlockDefinition {
                    id: def_id,
                    name: format!("__sel_block_def_{def_id}"),
                    description: String::new(),
                    url: String::new(),
                    url_description: String::new(),
                    base_point: [0.0; 3],
                    link_mode: BlockLinkMode::Embedded,
                    link_path: None,
                    members: Vec::new(),
                })
                .map_err(|err| map_block_error(err, correlation, FamilyFieldV1::Objects))?;
        }

        let mut nested_members_by_parent: BTreeMap<BlockDefinitionId, Vec<BlockMember>> =
            BTreeMap::new();
        for obj in objects {
            let layer_id = obj.layer_id.unwrap_or(1);
            let state = if !obj.visible {
                ObjectState::Hidden
            } else if obj.locked {
                ObjectState::Locked
            } else {
                ObjectState::Normal
            };
            match (obj.kind, obj.owner_id) {
                (ObjectKindV1::BlockInstance, None) => {
                    let def_id = obj.block_definition_id.ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::InvalidObjectFact,
                            correlation,
                            FamilyFieldV1::Objects,
                            "SelBlockInstance: block instance must carry block_definition_id",
                            false,
                        )
                    })?;
                    let transform = obj.transform.unwrap_or(AffineTransform4x4::IDENTITY);
                    table
                        .add_instance(BlockInstance {
                            id: obj.id,
                            definition_id: def_id,
                            transform,
                            layer_id,
                            state,
                            group_ids: Vec::new(),
                        })
                        .map_err(|err| map_block_error(err, correlation, FamilyFieldV1::Objects))?;
                }
                (ObjectKindV1::BlockInstance, Some(owner_def_id)) => {
                    let def_id = obj.block_definition_id.ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::InvalidObjectFact,
                            correlation,
                            FamilyFieldV1::Objects,
                            "SelBlockInstance: block instance must carry block_definition_id",
                            false,
                        )
                    })?;
                    let transform = obj.transform.unwrap_or(AffineTransform4x4::IDENTITY);
                    nested_members_by_parent
                        .entry(owner_def_id)
                        .or_default()
                        .push(BlockMember {
                            id: obj.id,
                            layer_id,
                            kind: BlockMemberKind::NestedInstance {
                                instance_id: obj.id,
                                definition_id: def_id,
                                transform,
                            },
                        });
                }
                (_, None) => {
                    table
                        .add_non_instance(NonInstanceObject {
                            id: obj.id,
                            layer_id,
                            state,
                            kind: obj.kind.to_member_geometry_kind(),
                        })
                        .map_err(|err| map_block_error(err, correlation, FamilyFieldV1::Objects))?;
                }
                (_, Some(owner_def_id)) => {
                    nested_members_by_parent
                        .entry(owner_def_id)
                        .or_default()
                        .push(BlockMember {
                            id: obj.id,
                            layer_id,
                            kind: BlockMemberKind::Geometry {
                                object_id: obj.id,
                                kind: obj.kind.to_member_geometry_kind(),
                            },
                        });
                }
            }
        }

        for (owner_def_id, members) in nested_members_by_parent {
            for member in &members {
                if let BlockMemberKind::NestedInstance { definition_id, .. } = member.kind {
                    let introduces_cycle = table
                        .would_create_cycle(owner_def_id, definition_id)
                        .map_err(|err| map_block_error(err, correlation, FamilyFieldV1::Objects))?;
                    if introduces_cycle {
                        return Err(make_error(
                            ErrorCodeV1::InvalidObjectFact,
                            correlation,
                            FamilyFieldV1::Objects,
                            "SelBlockInstance: nested block instance introduces a cycle",
                            false,
                        ));
                    }
                }
            }
            table
                .set_definition_members(owner_def_id, members)
                .map_err(|err| map_block_error(err, correlation, FamilyFieldV1::Objects))?;
        }

        Ok(table)
    }

    fn validate_object_facts(
        objects: &[ModelObjectFactV1],
        payload_bytes: &mut usize,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let _ = build_validated_block_table(objects, payload_bytes, correlation)?;
        Ok(())
    }

    fn validate_event_value(
        value: &EventValueV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Text(text) => {
                    let mut payload = 0usize;
                    validate_text_payload(text, &mut payload, correlation, FamilyFieldV1::Input)?;
                }
                ParsedInputV1::Point(pt) => {
                    if !pt.iter().all(|v| v.is_finite()) {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Input,
                            "SelBlockInstance: point input is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Scalar(v) => {
                    if !v.is_finite() {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Input,
                            "SelBlockInstance: scalar input is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    count_operand_records(operands, correlation)?;
                    validate_operands(operands, correlation)?;
                }
                ParsedInputV1::Enter | ParsedInputV1::Cancel | ParsedInputV1::Family(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION_V1 {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedVersion,
                        correlation,
                        FamilyFieldV1::SchemaVersion,
                        "SelBlockInstance: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::BlockInstancesResolved { objects } = &reply.result {
                    let mut payload = 0usize;
                    validate_object_facts(objects, &mut payload, correlation)?;
                }
            }
        }
        Ok(())
    }
}
