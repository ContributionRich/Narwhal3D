//! Offline native state-filtered visibility sessions for `ShowSelected` and
//! `UnlockSelected` (#730).
//!
//! Public source authority: `narwhal3d/commands.py` (`_VisibilityCmd`,
//! `_SelectedStateCmd`, `ShowSelectedCmd`, `UnlockSelectedCmd`) and
//! `native/command_core/src/protocol.rs` (`Descriptor` / `Descriptor::validate`).
//!
//! Production activation is deferred: this module defines only the offline
//! Rust library contract under [`v1`]. It does not allocate a production
//! `CommandId`, set `Executor::Native`, or mutate any document directly.

/// Version 1 offline Rust contract for `ShowSelected` / `UnlockSelected`.
pub mod v1 {
    use crate::protocol::{Descriptor, StepKind};
    use std::collections::{BTreeMap, BTreeSet};

    /// Supported V1 schema version for all envelopes, requests, replies, steps,
    /// plans, and errors in this module.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum total
    /// records across nested operand, component, document-fact, selection,
    /// result, patch, and action lists.
    pub const MAX_RECORDS_V1: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum planned
    /// output instances (mode patches) emitted by a single [`PlanV1`].
    pub const MAX_OUTPUT_INSTANCES_V1: usize = 65_536;

    /// OURS V1 derived target bound: each resolved target occupies 2 records
    /// in `StateSelectionResolved` (`ordered_ids` + `observed_modes`) and 2
    /// records in `PlanV1` (`expected_operands` + `patches`), so at most
    /// `MAX_RECORDS_V1 / 2` (32,768) targets can fit in a complete reply/plan.
    pub const MAX_SELECTED_TARGETS_V1: usize = MAX_RECORDS_V1 / 2;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum UTF-8 byte
    /// length for any single text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum aggregate
    /// text/blob/token payload bytes across a single envelope.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// MEASURED (`narwhal3d/commands.py` `NO_HIDDEN_MESSAGE`, Research13 #160,
    /// #161, #181): exact message emitted when `ShowSelected` begins with no
    /// hidden objects in the document.
    pub const NO_HIDDEN_MESSAGE: &str = "No objects are hidden.";

    /// Fixed 16-byte object identifier (must be non-nil).
    pub type ObjectIdV1 = [u8; 16];

    /// Three-dimensional point or axis vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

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

    /// Sub-object component reference.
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

    /// Document object visibility/lock mode.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ObjectModeV1 {
        Normal,
        Hidden,
        Locked,
    }

    /// Selected-state visibility operation.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SelectedModeOperationV1 {
        ShowSelected,
        UnlockSelected,
    }

    impl SelectedModeOperationV1 {
        /// Required source mode (`_from_mode`) for objects eligible for this
        /// operation.
        pub const fn required_source_mode(self) -> ObjectModeV1 {
            match self {
                Self::ShowSelected => ObjectModeV1::Hidden,
                Self::UnlockSelected => ObjectModeV1::Locked,
            }
        }

        /// Canonical command name (MEASURED from `narwhal3d/commands.py`).
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::ShowSelected => "ShowSelected",
                Self::UnlockSelected => "UnlockSelected",
            }
        }

        /// Canonical prompt text (MEASURED from `narwhal3d/commands.py`).
        pub const fn prompt_text(self) -> &'static str {
            match self {
                Self::ShowSelected => "Select objects to show:",
                Self::UnlockSelected => "Select objects to unlock:",
            }
        }

        /// Builds the `protocol::Descriptor` for this operation so prompt text
        /// and empty-set cancellation semantics reuse the existing protocol
        /// descriptor contract.
        pub fn descriptor(self) -> Descriptor {
            Descriptor {
                name: self.command_name().to_string(),
                steps: vec![(self.prompt_text().to_string(), StepKind::ObjectsMulti)],
                variable_points: false,
                options: Vec::new(),
                // OURS: preselection admission is state-filtered in Session::begin
                // rather than unconditionally filling the step in protocol.rs.
                preselect_names: 0,
                cancel_on_empty_set: true,
                silent_empty_cancel: true,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Immutable document object ID and current mode fact.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct DocumentObjectModeFactV1 {
        pub id: ObjectIdV1,
        pub mode: ObjectModeV1,
    }

    /// Family-specific initial snapshot for `ShowSelected` / `UnlockSelected`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: SelectedModeOperationV1,
        pub document_objects: Vec<DocumentObjectModeFactV1>,
        pub preselected_ids: Vec<ObjectIdV1>,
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

    /// Family-typed selection/confirmation/cancellation actions.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyOptionActionV1 {
        TargetSelection(Vec<ObjectIdV1>),
        ConfirmSelection,
        Cancel,
    }

    /// Parsed user input variants.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        Family(FamilyOptionActionV1),
    }

    /// Typed service kind for `selected_modes`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveStateSelection,
    }

    /// Correlation envelope binding a service request and its single reply.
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
        ResolveStateSelection {
            selected_ids: Vec<ObjectIdV1>,
            required_mode: ObjectModeV1,
        },
    }

    /// Versioned service request emitted by a session.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Family-specific service reply payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        StateSelectionResolved {
            ordered_ids: Vec<ObjectIdV1>,
            observed_modes: Vec<ObjectModeV1>,
        },
        NamedRefusal {
            error: ErrorV1,
        },
    }

    /// Versioned service reply fed back into a session.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Discriminated event payload.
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

    /// Prompt state while waiting for target-state selection input.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyPromptV1 {
        pub operation: SelectedModeOperationV1,
        pub required_mode: ObjectModeV1,
        pub prompt: String,
        pub staged_ids: Vec<ObjectIdV1>,
    }

    /// Declared source-compatible session actions offered at the prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        ConfirmSelection,
        Cancel,
    }

    /// Explicit no-change completion reasons (no plan emitted, no history).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoHiddenObjects { message: String },
        EmptyEligibleSelection,
    }

    /// Document history intent for an emitted [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Single object mode transition patch.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ModePatchV1 {
        pub id: ObjectIdV1,
        pub expected_old_mode: ObjectModeV1,
        pub new_mode: ObjectModeV1,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        SelectedModes { patches: Vec<ModePatchV1> },
    }

    /// Immutable versioned execution intent. Never claims host application.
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
        /// Validates schema version, correlation identity, resource bounds,
        /// non-deletion invariant, and mode-patch invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(self.correlation),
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
                    Some(self.correlation),
                    FamilyFieldV1::Correlation,
                    "plan correlation requires nonzero session_id, nonzero request_id, and nonnil document_id",
                    false,
                ));
            }
            let FamilyPlanV1::SelectedModes { patches } = &self.family;
            let operand_records = count_operand_records(&self.expected_operands)?;
            let total_records =
                checked_sum(&[operand_records, self.consume_ids.len(), patches.len()])?;
            if total_records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    format!("plan record count {total_records} exceeds V1 limit {MAX_RECORDS_V1}"),
                    false,
                ));
            }
            if patches.len() > MAX_OUTPUT_INSTANCES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Patches,
                    format!(
                        "plan patch count {} exceeds V1 output limit {MAX_OUTPUT_INSTANCES_V1}",
                        patches.len()
                    ),
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::ConsumeIds,
                    "selected_modes patches are in-place mode updates and must have empty consume_ids",
                    false,
                ));
            }
            validate_operands(&self.expected_operands, Some(self.correlation))?;
            if patches.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::EmptyEligibleSelection,
                    Some(self.correlation),
                    FamilyFieldV1::Patches,
                    "selected_modes plan must contain at least one mode patch",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "selected_modes plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }
            let mut seen_ids = BTreeSet::new();
            let mut expected_group_mode: Option<ObjectModeV1> = None;
            for patch in patches {
                if is_nil_id(patch.id) || !seen_ids.insert(patch.id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        Some(self.correlation),
                        FamilyFieldV1::Patches,
                        "mode patch IDs must be nonnil and unique",
                        false,
                    ));
                }
                if patch.new_mode != ObjectModeV1::Normal {
                    return Err(make_error(
                        ErrorCodeV1::WrongSourceMode,
                        Some(self.correlation),
                        FamilyFieldV1::Patches,
                        "selected_modes patches must transition to ObjectModeV1::Normal",
                        false,
                    ));
                }
                if patch.expected_old_mode == ObjectModeV1::Normal {
                    return Err(make_error(
                        ErrorCodeV1::WrongSourceMode,
                        Some(self.correlation),
                        FamilyFieldV1::Patches,
                        "selected_modes patches require Hidden or Locked expected_old_mode",
                        false,
                    ));
                }
                match expected_group_mode {
                    None => expected_group_mode = Some(patch.expected_old_mode),
                    Some(first) if first != patch.expected_old_mode => {
                        return Err(make_error(
                            ErrorCodeV1::WrongSourceMode,
                            Some(self.correlation),
                            FamilyFieldV1::Patches,
                            "selected_modes patches in one plan must share one required source mode",
                            false,
                        ));
                    }
                    Some(_) => {}
                }
            }
            let mut operand_ids = BTreeSet::new();
            for op in &self.expected_operands {
                if !operand_ids.insert(op.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        Some(self.correlation),
                        FamilyFieldV1::Operands,
                        "expected_operands must not contain duplicate object IDs",
                        false,
                    ));
                }
            }
            if operand_ids != seen_ids {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::Operands,
                    "expected_operands must match the exact set of patched object IDs",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Step outcome enum.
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

    /// Typed error codes for the V1 contract and `selected_modes` family.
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
        WrongSourceMode,
        EmptyEligibleSelection,
    }

    /// Typed diagnostic field locator.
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
        Session,
    }

    /// Versioned error payload.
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
    struct PendingService {
        correlation: ServiceCorrelationV1,
        selected_ids: Vec<ObjectIdV1>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitInput { staged_ids: Vec<ObjectIdV1> },
        AwaitService(PendingService),
        Closed,
    }

    /// Independent offline state machine for `ShowSelected` / `UnlockSelected`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        operation: SelectedModeOperationV1,
        prompt_text: String,
        document_modes: BTreeMap<ObjectIdV1, ObjectModeV1>,
        operand_revisions: BTreeMap<ObjectIdV1, u64>,
        phase: Phase,
    }

    impl Session {
        /// Validates the complete initial snapshot and constructs an
        /// independent `Session` together with its first [`StepV1`].
        ///
        /// Behaviour:
        /// - `ShowSelected` with zero `Hidden` objects in `document_objects`
        ///   ends immediately with `NoChange { NoHiddenObjects("No objects are hidden.") }`
        ///   (MEASURED from `narwhal3d/commands.py:14266-14268`).
        /// - `UnlockSelected` with zero `Locked` objects does not fabricate an
        ///   early-exit message; it proceeds to the prompt
        ///   (MEASURED from `narwhal3d/commands.py:14308`).
        /// - OURS (`narwhal3d/commands.py:14252-14254`): `preselected_ids` is
        ///   filtered by `required_source_mode()`. Visible/unlocked preselection
        ///   never answers a hidden/locked prompt; only a non-empty eligible
        ///   preselection dispatches `ResolveStateSelection` immediately.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(input.correlation),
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
                    Some(input.correlation),
                    FamilyFieldV1::Correlation,
                    "begin requires nonzero session_id and nonnil document_id",
                    false,
                ));
            }
            if input.correlation.request_id != 1 {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(input.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "begin requires request_id 1, got {}",
                        input.correlation.request_id
                    ),
                    false,
                ));
            }
            if let Some(frame) = &input.frame {
                validate_frame(frame, Some(input.correlation))?;
            }
            let operand_records = count_operand_records(&input.operands)?;
            let total_records = checked_sum(&[
                operand_records,
                input.family.document_objects.len(),
                input.family.preselected_ids.len(),
            ])?;
            if total_records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(input.correlation),
                    FamilyFieldV1::Input,
                    format!("input record count {total_records} exceeds V1 limit {MAX_RECORDS_V1}"),
                    false,
                ));
            }
            validate_operands(&input.operands, Some(input.correlation))?;

            let mut document_modes = BTreeMap::new();
            for fact in &input.family.document_objects {
                if is_nil_id(fact.id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        Some(input.correlation),
                        FamilyFieldV1::DocumentObjects,
                        "document object fact ID must be nonnil",
                        false,
                    ));
                }
                if document_modes.insert(fact.id, fact.mode).is_some() {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        Some(input.correlation),
                        FamilyFieldV1::DocumentObjects,
                        "duplicate object ID in document_objects",
                        false,
                    ));
                }
            }
            for &id in &input.family.preselected_ids {
                if is_nil_id(id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        Some(input.correlation),
                        FamilyFieldV1::PreselectedIds,
                        "preselected object ID must be nonnil",
                        false,
                    ));
                }
            }

            let mut operand_revisions = BTreeMap::new();
            for op in &input.operands {
                if let Some(&prev) = operand_revisions.get(&op.object_id) {
                    if prev != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            Some(input.correlation),
                            FamilyFieldV1::Operands,
                            "conflicting revisions for the same object ID in operands",
                            false,
                        ));
                    }
                } else {
                    operand_revisions.insert(op.object_id, op.revision);
                }
            }

            let operation = input.family.operation;
            let descriptor = operation.descriptor();
            if descriptor.validate().is_err() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(input.correlation),
                    FamilyFieldV1::Session,
                    "internal descriptor validation failed",
                    false,
                ));
            }
            let prompt_text = descriptor
                .steps
                .first()
                .map(|(prompt, _)| prompt.clone())
                .unwrap_or_else(|| operation.prompt_text().to_string());

            let required_mode = operation.required_source_mode();

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                operation,
                prompt_text,
                document_modes,
                operand_revisions,
                phase: Phase::Closed,
            };

            if operation == SelectedModeOperationV1::ShowSelected
                && !session
                    .document_modes
                    .values()
                    .any(|&mode| mode == ObjectModeV1::Hidden)
            {
                let step = StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome: StepOutcomeV1::NoChange {
                        reason: FamilyNoChangeV1::NoHiddenObjects {
                            message: NO_HIDDEN_MESSAGE.to_string(),
                        },
                    },
                };
                return Ok((session, step));
            }

            let eligible_preselected = filter_eligible_ids(
                &input.family.preselected_ids,
                &session.document_modes,
                required_mode,
            );
            if eligible_preselected.len() > MAX_SELECTED_TARGETS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(input.correlation),
                    FamilyFieldV1::PreselectedIds,
                    format!(
                        "eligible preselection count {} exceeds V1 target limit {MAX_SELECTED_TARGETS_V1}",
                        eligible_preselected.len()
                    ),
                    false,
                ));
            }
            if !eligible_preselected.is_empty() {
                let request = session.issue_service_request(eligible_preselected)?;
                let step = StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome: StepOutcomeV1::AwaitService { request },
                };
                return Ok((session, step));
            }

            session.phase = Phase::AwaitInput {
                staged_ids: Vec::new(),
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: input.correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: session.prompt_snapshot(&[]),
                    diagnostic: None,
                    actions: default_prompt_actions(),
                },
            };
            Ok((session, step))
        }

        /// Advances the session with one parsed user input or one correlated
        /// service reply. Any rejected event leaves session state and request
        /// watermarks completely unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            // 1. Closed session is always checked first.
            if matches!(self.phase, Phase::Closed) {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "session is already complete",
                    false,
                ));
            }

            // 2. Envelope schema version, payload bounds, and finite checks.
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

            // 3. Identity and document revision checks.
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

            // 4. Request sequence check.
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

            // 5. Pending-service correlation or family transition.
            match event.value {
                EventValueV1::ServiceReply(reply) => {
                    self.handle_service_reply(event.correlation, reply)
                }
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

        fn last_correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: self.last_request_id,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        fn prompt_snapshot(&self, staged_ids: &[ObjectIdV1]) -> FamilyPromptV1 {
            FamilyPromptV1 {
                operation: self.operation,
                required_mode: self.operation.required_source_mode(),
                prompt: self.prompt_text.clone(),
                staged_ids: staged_ids.to_vec(),
            }
        }

        fn issue_service_request(
            &mut self,
            selected_ids: Vec<ObjectIdV1>,
        ) -> Result<ServiceRequestV1, ErrorV1> {
            let service_request_id = self.next_service_request_id;
            let next_id = service_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "service_request_id counter overflow",
                    false,
                )
            })?;
            let correlation = ServiceCorrelationV1 {
                session_id: self.session_id,
                service_request_id,
                document_id: self.document_id,
                base_revision: self.document_revision,
                kind: FamilyServiceKindV1::ResolveStateSelection,
            };
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                request: FamilyServiceRequestV1::ResolveStateSelection {
                    selected_ids: selected_ids.clone(),
                    required_mode: self.operation.required_source_mode(),
                },
            };
            self.next_service_request_id = next_id;
            self.phase = Phase::AwaitService(PendingService {
                correlation,
                selected_ids,
            });
            Ok(request)
        }

        fn handle_parsed_input(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::AwaitService(_)) {
                return match parsed {
                    ParsedInputV1::Cancel
                    | ParsedInputV1::Family(FamilyOptionActionV1::Cancel) => {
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
                        "session is awaiting a service reply; only the pending reply or Cancel is accepted",
                        false,
                    )),
                };
            }

            let mut staged_ids = match &self.phase {
                Phase::AwaitInput { staged_ids } => staged_ids.clone(),
                Phase::AwaitService(_) | Phase::Closed => {
                    return Err(make_error(
                        ErrorCodeV1::AlreadyComplete,
                        Some(correlation),
                        FamilyFieldV1::Session,
                        "session is not awaiting input",
                        false,
                    ));
                }
            };

            let required_mode = self.operation.required_source_mode();

            match parsed {
                ParsedInputV1::Cancel | ParsedInputV1::Family(FamilyOptionActionV1::Cancel) => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection) => {
                    if staged_ids.is_empty() {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::EmptyEligibleSelection,
                            },
                        });
                    }
                    let request = self.issue_service_request(staged_ids)?;
                    self.last_request_id = correlation.request_id;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitService { request },
                    })
                }
                ParsedInputV1::Family(FamilyOptionActionV1::TargetSelection(ids)) => {
                    self.stage_candidate_ids(correlation, &mut staged_ids, &ids, &[], required_mode)
                }
                ParsedInputV1::Select(operands) => {
                    let ids: Vec<ObjectIdV1> = operands.iter().map(|op| op.object_id).collect();
                    self.stage_candidate_ids(
                        correlation,
                        &mut staged_ids,
                        &ids,
                        &operands,
                        required_mode,
                    )
                }
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Text(_) => {
                    self.last_request_id = correlation.request_id;
                    let diagnostic = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Input,
                        "expected target-state object selection, ConfirmSelection/Enter, or Cancel",
                        true,
                    );
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.prompt_snapshot(&staged_ids),
                            diagnostic: Some(diagnostic),
                            actions: default_prompt_actions(),
                        },
                    })
                }
            }
        }

        fn stage_candidate_ids(
            &mut self,
            correlation: CorrelationV1,
            staged_ids: &mut Vec<ObjectIdV1>,
            candidate_ids: &[ObjectIdV1],
            operands: &[OperandRefV1],
            required_mode: ObjectModeV1,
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
                        prompt: self.prompt_snapshot(staged_ids),
                        diagnostic: Some(diagnostic),
                        actions: default_prompt_actions(),
                    },
                });
            }

            let eligible = filter_eligible_ids(candidate_ids, &self.document_modes, required_mode);
            if eligible.is_empty() {
                self.last_request_id = correlation.request_id;
                let diagnostic = make_error(
                    ErrorCodeV1::WrongSourceMode,
                    Some(correlation),
                    FamilyFieldV1::Input,
                    format!(
                        "none of the selected objects are in the required {:?} mode",
                        required_mode
                    ),
                    true,
                );
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt: self.prompt_snapshot(staged_ids),
                        diagnostic: Some(diagnostic),
                        actions: default_prompt_actions(),
                    },
                });
            }

            // Validate operand revisions for conflicts before mutating session state.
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

            let mut existing: BTreeSet<ObjectIdV1> = staged_ids.iter().copied().collect();
            let mut next_staged = staged_ids.clone();
            for id in eligible {
                if existing.insert(id) {
                    next_staged.push(id);
                }
            }
            if next_staged.len() > MAX_SELECTED_TARGETS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Input,
                    format!(
                        "staged selection count {} exceeds V1 target limit {MAX_SELECTED_TARGETS_V1}",
                        next_staged.len()
                    ),
                    false,
                ));
            }

            for (id, rev) in batch_revisions {
                self.operand_revisions.insert(id, rev);
            }
            *staged_ids = next_staged;
            self.last_request_id = correlation.request_id;
            self.phase = Phase::AwaitInput {
                staged_ids: staged_ids.clone(),
            };
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.prompt_snapshot(staged_ids),
                    diagnostic: None,
                    actions: default_prompt_actions(),
                },
            })
        }

        fn handle_service_reply(
            &mut self,
            correlation: CorrelationV1,
            reply: ServiceReplyV1,
        ) -> Result<StepV1, ErrorV1> {
            let pending = match &self.phase {
                Phase::AwaitService(pending) => pending.clone(),
                Phase::AwaitInput { .. } => {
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
                        "session is already complete",
                        false,
                    ));
                }
            };

            if reply.correlation.base_revision != pending.correlation.base_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    format!(
                        "service reply base_revision {} does not match pending revision {}",
                        reply.correlation.base_revision, pending.correlation.base_revision
                    ),
                    false,
                ));
            }
            if reply.correlation != pending.correlation {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "service reply correlation does not match the pending service request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { error } => {
                    self.last_request_id = correlation.request_id;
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
                FamilyServiceResultV1::StateSelectionResolved {
                    ordered_ids,
                    observed_modes,
                } => {
                    if ordered_ids.len() != observed_modes.len() {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "ordered_ids and observed_modes lengths must match",
                            false,
                        ));
                    }
                    let requested_set: BTreeSet<ObjectIdV1> =
                        pending.selected_ids.iter().copied().collect();
                    let mut seen_resolved = BTreeSet::new();
                    for &id in &ordered_ids {
                        if is_nil_id(id) {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "resolved object ID must be nonnil",
                                false,
                            ));
                        }
                        if !seen_resolved.insert(id) || !requested_set.contains(&id) {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "resolved IDs must be unique members of the requested selection",
                                false,
                            ));
                        }
                    }

                    let required_mode = self.operation.required_source_mode();
                    if ordered_ids.is_empty() {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: make_error(
                                    ErrorCodeV1::EmptyEligibleSelection,
                                    Some(correlation),
                                    FamilyFieldV1::ServiceReply,
                                    "service resolution returned no eligible objects",
                                    false,
                                ),
                                terminal: true,
                            },
                        });
                    }

                    let mut patches = Vec::with_capacity(ordered_ids.len());
                    let mut expected_operands = Vec::with_capacity(ordered_ids.len());
                    for (&id, &observed_mode) in ordered_ids.iter().zip(observed_modes.iter()) {
                        let snapshot_mode = self.document_modes.get(&id).copied();
                        if observed_mode != required_mode || snapshot_mode != Some(required_mode) {
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error: make_error(
                                        ErrorCodeV1::StaleRevision,
                                        Some(correlation),
                                        FamilyFieldV1::ServiceReply,
                                        "stale mode facts invalidate the selected-mode patch",
                                        false,
                                    ),
                                    terminal: true,
                                },
                            });
                        }
                        patches.push(ModePatchV1 {
                            id,
                            expected_old_mode: required_mode,
                            new_mode: ObjectModeV1::Normal,
                        });
                        let revision = self
                            .operand_revisions
                            .get(&id)
                            .copied()
                            .unwrap_or(self.document_revision);
                        expected_operands.push(OperandRefV1 {
                            object_id: id,
                            revision,
                            component: None,
                        });
                    }

                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands,
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::SelectedModes { patches },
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

    fn filter_eligible_ids(
        candidate_ids: &[ObjectIdV1],
        document_modes: &BTreeMap<ObjectIdV1, ObjectModeV1>,
        required_mode: ObjectModeV1,
    ) -> Vec<ObjectIdV1> {
        let mut seen = BTreeSet::new();
        let mut eligible = Vec::new();
        for &id in candidate_ids {
            if document_modes.get(&id).copied() == Some(required_mode) && seen.insert(id) {
                eligible.push(id);
            }
        }
        eligible
    }

    fn default_prompt_actions() -> Vec<ActionV1> {
        vec![ActionV1::ConfirmSelection, ActionV1::Cancel]
    }

    fn is_nil_id(id: [u8; 16]) -> bool {
        id == [0u8; 16]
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

    fn checked_sum(parts: &[usize]) -> Result<usize, ErrorV1> {
        let mut total: usize = 0;
        for &part in parts {
            total = total.checked_add(part).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    None,
                    FamilyFieldV1::Input,
                    "record count arithmetic overflow",
                    false,
                )
            })?;
        }
        Ok(total)
    }

    fn count_operand_records(operands: &[OperandRefV1]) -> Result<usize, ErrorV1> {
        let components = operands.iter().filter(|op| op.component.is_some()).count();
        checked_sum(&[operands.len(), components])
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
            if let Some(component) = &op.component {
                if is_nil_id(component.owner_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::Operands,
                        "operand component owner_id must be nonnil",
                        false,
                    ));
                }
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
        if len > MAX_TEXT_BYTES_V1 || len > MAX_PAYLOAD_BYTES_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                format!("text byte length {len} exceeds V1 text limit {MAX_TEXT_BYTES_V1}"),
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
                | ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection)
                | ParsedInputV1::Family(FamilyOptionActionV1::Cancel) => Ok(()),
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
                    let count = count_operand_records(operands)?;
                    if count > MAX_RECORDS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Operands,
                            format!(
                                "select operand record count {count} exceeds V1 limit {MAX_RECORDS_V1}"
                            ),
                            false,
                        ));
                    }
                    validate_operands(operands, correlation)
                }
                ParsedInputV1::Family(FamilyOptionActionV1::TargetSelection(ids)) => {
                    if ids.len() > MAX_RECORDS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Input,
                            format!(
                                "target selection count {} exceeds V1 limit {MAX_RECORDS_V1}",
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
                                "target selection ID must be nonnil",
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
                        "service reply correlation requires nonzero session_id, nonzero service_request_id, and nonnil document_id",
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::StateSelectionResolved {
                        ordered_ids,
                        observed_modes,
                    } => {
                        let total = checked_sum(&[ordered_ids.len(), observed_modes.len()])?;
                        if total > MAX_RECORDS_V1 {
                            return Err(make_error(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::ServiceReply,
                                format!(
                                    "service reply record count {total} exceeds V1 limit {MAX_RECORDS_V1}"
                                ),
                                false,
                            ));
                        }
                        Ok(())
                    }
                    FamilyServiceResultV1::NamedRefusal { error } => {
                        if error.schema_version != SCHEMA_VERSION_V1 {
                            return Err(make_error(
                                ErrorCodeV1::UnsupportedVersion,
                                correlation,
                                FamilyFieldV1::ServiceReply,
                                format!(
                                    "unsupported NamedRefusal ErrorV1 schema_version {}; expected {}",
                                    error.schema_version, SCHEMA_VERSION_V1
                                ),
                                false,
                            ));
                        }
                        validate_text_bounds(
                            &error.diagnostic,
                            correlation,
                            FamilyFieldV1::ServiceReply,
                        )
                    }
                }
            }
        }
    }
}
