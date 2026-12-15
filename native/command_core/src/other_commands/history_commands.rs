//! Offline V1 command admission and consent for `Undo`, `Redo`, and `ClearUndo` (#731).
//!
//! Public source authority: `narwhal3d/commands.py` (`UndoCmd`, `RedoCmd`, `ClearUndoCmd`).
//! Compatibility choices not documented by the reference are explicitly marked `OURS:`.
//!
//! This module is a pure-Rust, offline command-state and planning foundation local to
//! `command_core`. It does not depend on `application_core`, does not store geometry
//! snapshots or a parallel history stack, and does not execute host restoration or
//! history clearing. Production activation and Python retirement remain deferred.

pub mod v1 {
    use crate::protocol::strip;

    /// Required V1 schema version for all inputs, events, service messages, steps, plans and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS: maximum total records across nested operand/component/result/name/action lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;

    /// OURS: maximum planned output instances (history commands emit 0).
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS: maximum UTF-8 byte length for any individual text field.
    pub const MAX_TEXT_FIELD_BYTES: usize = 16_384;

    /// OURS: maximum aggregate byte length across text/blob/token payloads in one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// OURS: ClearUndo confirmation prompt wording (`narwhal3d/commands.py:ClearUndoCmd`).
    pub const CLEAR_UNDO_PROMPT: &str =
        "Clear all undo and redo history? This cannot be undone. (Yes/No) <No>:";

    /// MEASURED: Undo empty-history message (`narwhal3d/commands.py:UndoCmd`).
    pub const MSG_NOTHING_TO_UNDO: &str = "Nothing to undo";

    /// MEASURED: Redo empty-history message including trailing period (`narwhal3d/commands.py:RedoCmd`).
    pub const MSG_NOTHING_TO_REDO: &str = "Nothing to redo.";

    /// OURS: ClearUndo empty-history message (`narwhal3d/commands.py:ClearUndoCmd`).
    pub const MSG_NO_HISTORY_TO_CLEAR: &str = "No undo history to clear.";

    /// OURS: ClearUndo declined/Enter-default message (`narwhal3d/commands.py:ClearUndoCmd`).
    pub const MSG_UNDO_HISTORY_KEPT: &str = "Undo history kept.";

    /// OURS: ClearUndo invalid confirmation diagnostic (`narwhal3d/commands.py:ClearUndoCmd`).
    pub const MSG_INVALID_CONFIRMATION: &str = "ClearUndo: answer Yes or No";

    /// Three-dimensional point or vector in model coordinates.
    pub type Point3 = [f64; 3];

    /// Non-nil stable object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil stable group identifier.
    pub type GroupIdV1 = [u8; 16];

    /// Non-nil stable layer identifier.
    pub type LayerIdV1 = [u8; 16];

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
        pub owner_id: [u8; 16],
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable operand reference preserving object identity and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: [u8; 16],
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

    /// History command operation admitted by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryOperationV1 {
        Undo,
        Redo,
        ClearUndo,
    }

    impl HistoryOperationV1 {
        fn label(self) -> &'static str {
            match self {
                Self::Undo => "Undo",
                Self::Redo => "Redo",
                Self::ClearUndo => "ClearUndo",
            }
        }
    }

    /// Authoritative history capability and record-name facts supplied at `Session::begin`.
    ///
    /// Carries no geometry snapshots and no private `application_core` history types.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: HistoryOperationV1,
        pub history_token: u64,
        pub history_epoch: u64,
        pub can_undo: bool,
        pub can_redo: bool,
        pub record_open: bool,
        pub undo_names: Vec<String>,
        pub redo_names: Vec<String>,
    }

    /// Complete versioned initial snapshot for `Session::begin`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Explicit consent answer for `ClearUndo`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ClearConsentV1 {
        Yes,
        No,
    }

    /// Parsed user input variants accepted by `EventV1`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        ClearConsent(ClearConsentV1),
        EnterDefaultNo,
    }

    /// Service kind discriminator for `ServiceCorrelationV1`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ReadHistoryInfo,
        /// OURS: distinct service-kind discriminator for wrong-kind refusal control testing.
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

    /// Read-only history owner query emitted before finalizing destructive `ClearUndo`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryOwnerRequestV1 {
        ReadInfo {
            history_token: u64,
            history_epoch: u64,
        },
    }

    /// Family service request alias matching the V1 contract.
    pub type FamilyServiceRequestV1 = HistoryOwnerRequestV1;

    /// Versioned service request emitted via `StepOutcomeV1::AwaitService`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Authoritative history owner info returned for `HistoryOwnerRequestV1::ReadInfo`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct HistoryOwnerInfoV1 {
        pub history_token: u64,
        pub history_epoch: u64,
        pub can_undo: bool,
        pub can_redo: bool,
        pub record_open: bool,
        pub undo_names: Vec<String>,
        pub redo_names: Vec<String>,
    }

    /// Typed service reply payload for history owner queries.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        HistoryOwnerInfo(HistoryOwnerInfoV1),
        NamedRefusal { error: ErrorV1 },
    }

    /// Versioned service reply fed back into `Session::feed`.
    #[derive(Clone, Debug, PartialEq, Eq)]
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

    /// Versioned event fed to `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Prompt emitted while awaiting user confirmation for `ClearUndo`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        ConfirmClearUndo {
            text: String,
            undo_count: u32,
            redo_count: u32,
        },
    }

    /// Session-local actions declared by this family (none for history commands).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

    /// Reasons a history command completes with no owner request and no document change.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoHistoryToClear { message: String },
        UndoHistoryKept { message: String },
    }

    /// Document history-record intent carried by `PlanV1`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Owner history action requested by `FamilyPlanV1::HistoryCommand`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryActionV1 {
        Undo,
        Redo,
        Clear,
    }

    /// Proof of explicit user consent recorded in a `Clear` plan.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ClearConsentRecordV1 {
        Yes { event_request_id: u64 },
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        HistoryCommand {
            history_token: u64,
            history_epoch: u64,
            action: HistoryActionV1,
            expected_top_name: Option<String>,
            expected_undo_count: u32,
            expected_redo_count: u32,
            clear_consent: Option<ClearConsentRecordV1>,
        },
    }

    /// Immutable, versioned owner-intent plan emitted on `StepOutcomeV1::Ready`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<[u8; 16]>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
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
        HistoryBusy,
        NothingToUndo,
        NothingToRedo,
        InvalidConfirmation,
    }

    /// Field discriminator identifying which part of an envelope or state triggered an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Session,
        Correlation,
        Operands,
        Frame,
        HistoryToken,
        HistoryEpoch,
        HistoryState,
        UndoNames,
        RedoNames,
        EventValue,
        ClearConsent,
        ServiceReply,
        Plan,
    }

    /// Versioned structured error returned on rejection or non-success refusal outcomes.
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
        fn new(
            code: ErrorCodeV1,
            correlation: Option<CorrelationV1>,
            field: FamilyFieldV1,
            diagnostic: impl Into<String>,
            retryable: bool,
        ) -> Self {
            Self {
                schema_version: SCHEMA_VERSION_V1,
                code,
                correlation,
                field,
                diagnostic: diagnostic.into(),
                retryable,
            }
        }
    }

    /// Outcome of one `Session::begin` or `Session::feed` transition.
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

    /// Versioned step returned by `Session::begin` and `Session::feed`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitClearConsent {
            undo_count: u32,
            redo_count: u32,
        },
        AwaitOwnerInfo {
            consent_request_id: u64,
            pending: ServiceRequestV1,
        },
        Closed,
    }

    /// Offline V1 state machine for `Undo`, `Redo`, and `ClearUndo` command admission.
    ///
    /// Each `Session` owns its own request watermark and service-request counter;
    /// independent sessions share no mutable state.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        history_token: u64,
        history_epoch: u64,
        operands: Vec<OperandRefV1>,
        phase: Phase,
    }

    impl PlanV1 {
        /// Validates all V1 structural, version, identity, bounds, and consent invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported plan schema_version {} (expected {})",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_identity(&self.correlation)?;
            if self.correlation.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    "plan request_id must be at least 1",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::NoNewRecord {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "history commands must use HistoryIntentV1::NoNewRecord",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "history commands must not consume document objects",
                    false,
                ));
            }
            let mut records = 0usize;
            validate_operands(&self.expected_operands, &mut records, corr)?;

            let FamilyPlanV1::HistoryCommand {
                history_token,
                action,
                expected_top_name,
                expected_undo_count,
                expected_redo_count,
                clear_consent,
                ..
            } = &self.family;

            if *history_token == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::HistoryToken,
                    "history_token must be nonzero",
                    false,
                ));
            }

            let mut payload_bytes = 0usize;
            if let Some(name) = expected_top_name {
                add_record_count(&mut records, 1, corr, FamilyFieldV1::Plan)?;
                validate_text_field(name, &mut payload_bytes, corr, FamilyFieldV1::Plan)?;
            }

            let total_history_counts = (*expected_undo_count as usize)
                .checked_add(*expected_redo_count as usize)
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Plan,
                        "history record counts overflowed",
                        false,
                    )
                })?;
            if total_history_counts > MAX_TOTAL_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!(
                        "history record count {} exceeds MAX_TOTAL_RECORDS ({})",
                        total_history_counts, MAX_TOTAL_RECORDS
                    ),
                    false,
                ));
            }

            // History commands emit 0 new output instances; enforce the shared constant explicitly.
            let planned_outputs = 0usize;
            if planned_outputs > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "planned output instances exceed limit",
                    false,
                ));
            }

            match (action, clear_consent) {
                (HistoryActionV1::Clear, Some(ClearConsentRecordV1::Yes { event_request_id })) => {
                    if *event_request_id < 2 || *event_request_id > self.correlation.request_id {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidConfirmation,
                            corr,
                            FamilyFieldV1::ClearConsent,
                            "Clear plan consent event_request_id is out of valid range",
                            false,
                        ));
                    }
                }
                (HistoryActionV1::Clear, None) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidConfirmation,
                        corr,
                        FamilyFieldV1::ClearConsent,
                        "Clear plan requires explicit Yes consent",
                        false,
                    ));
                }
                (HistoryActionV1::Undo | HistoryActionV1::Redo, Some(_)) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidConfirmation,
                        corr,
                        FamilyFieldV1::ClearConsent,
                        "Undo/Redo plans must not carry clear_consent",
                        false,
                    ));
                }
                (HistoryActionV1::Undo | HistoryActionV1::Redo, None) => {}
            }

            Ok(())
        }
    }

    impl Session {
        /// Validates the complete V1 initial snapshot and starts a session.
        ///
        /// `Undo` and `Redo` are zero-step commands that complete immediately in `begin`.
        /// `ClearUndo` completes immediately when busy or empty, and otherwise prompts
        /// for explicit Yes/No confirmation with Enter defaulting to No.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported input schema_version {} (expected {})",
                        input.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }

            // Validate envelope bounds and finiteness before identity/sequence and family logic.
            let mut records = 0usize;
            let mut payload_bytes = 0usize;
            if let Some(frame) = &input.frame {
                validate_frame(frame, corr)?;
            }
            validate_operands(&input.operands, &mut records, corr)?;
            validate_name_list(
                &input.family.undo_names,
                &mut records,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::UndoNames,
            )?;
            validate_name_list(
                &input.family.redo_names,
                &mut records,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::RedoNames,
            )?;

            validate_identity(&input.correlation)?;
            if input.correlation.request_id != 1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "begin requires request_id 1 (got {})",
                        input.correlation.request_id
                    ),
                    false,
                ));
            }
            if input.family.history_token == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::HistoryToken,
                    "history_token must be nonzero",
                    false,
                ));
            }

            let undo_count = to_u32_count(
                input.family.undo_names.len(),
                corr,
                FamilyFieldV1::UndoNames,
            )?;
            let redo_count = to_u32_count(
                input.family.redo_names.len(),
                corr,
                FamilyFieldV1::RedoNames,
            )?;

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                history_token: input.family.history_token,
                history_epoch: input.family.history_epoch,
                operands: input.operands,
                phase: Phase::Closed,
            };

            if input.family.record_open {
                let error = ErrorV1::new(
                    ErrorCodeV1::HistoryBusy,
                    corr,
                    FamilyFieldV1::HistoryState,
                    format!(
                        "{}: history record is currently open",
                        input.family.operation.label()
                    ),
                    false,
                );
                return Ok((
                    session,
                    StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: input.correlation,
                        outcome: StepOutcomeV1::Refused {
                            error,
                            terminal: true,
                        },
                    },
                ));
            }

            match input.family.operation {
                HistoryOperationV1::Undo => {
                    if !input.family.can_undo {
                        let error = ErrorV1::new(
                            ErrorCodeV1::NothingToUndo,
                            corr,
                            FamilyFieldV1::HistoryState,
                            MSG_NOTHING_TO_UNDO,
                            false,
                        );
                        return Ok((
                            session,
                            StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation: input.correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error,
                                    terminal: true,
                                },
                            },
                        ));
                    }
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: input.correlation,
                        expected_operands: session.operands.clone(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::NoNewRecord,
                        family: FamilyPlanV1::HistoryCommand {
                            history_token: session.history_token,
                            history_epoch: session.history_epoch,
                            action: HistoryActionV1::Undo,
                            expected_top_name: input.family.undo_names.first().cloned(),
                            expected_undo_count: undo_count,
                            expected_redo_count: redo_count,
                            clear_consent: None,
                        },
                    };
                    plan.validate()?;
                    Ok((
                        session,
                        StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: input.correlation,
                            outcome: StepOutcomeV1::Ready { plan },
                        },
                    ))
                }
                HistoryOperationV1::Redo => {
                    if !input.family.can_redo {
                        let error = ErrorV1::new(
                            ErrorCodeV1::NothingToRedo,
                            corr,
                            FamilyFieldV1::HistoryState,
                            MSG_NOTHING_TO_REDO,
                            false,
                        );
                        return Ok((
                            session,
                            StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation: input.correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error,
                                    terminal: true,
                                },
                            },
                        ));
                    }
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: input.correlation,
                        expected_operands: session.operands.clone(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::NoNewRecord,
                        family: FamilyPlanV1::HistoryCommand {
                            history_token: session.history_token,
                            history_epoch: session.history_epoch,
                            action: HistoryActionV1::Redo,
                            expected_top_name: input.family.redo_names.first().cloned(),
                            expected_undo_count: undo_count,
                            expected_redo_count: redo_count,
                            clear_consent: None,
                        },
                    };
                    plan.validate()?;
                    Ok((
                        session,
                        StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: input.correlation,
                            outcome: StepOutcomeV1::Ready { plan },
                        },
                    ))
                }
                HistoryOperationV1::ClearUndo => {
                    if !input.family.can_undo && !input.family.can_redo {
                        return Ok((
                            session,
                            StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation: input.correlation,
                                outcome: StepOutcomeV1::NoChange {
                                    reason: FamilyNoChangeV1::NoHistoryToClear {
                                        message: MSG_NO_HISTORY_TO_CLEAR.to_owned(),
                                    },
                                },
                            },
                        ));
                    }
                    session.phase = Phase::AwaitClearConsent {
                        undo_count,
                        redo_count,
                    };
                    Ok((
                        session,
                        StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: input.correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: clear_undo_prompt(undo_count, redo_count),
                                diagnostic: None,
                                actions: Vec::new(),
                            },
                        },
                    ))
                }
            }
        }

        /// Advances a live session with one versioned event.
        ///
        /// A closed session is checked first. On any rejection (`Err`), neither session
        /// state nor the accepted-request watermark is modified.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);

            // 1. Closed session is always checked first.
            if matches!(self.phase, Phase::Closed) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    corr,
                    FamilyFieldV1::Session,
                    "session is already complete",
                    false,
                ));
            }

            // 2. Validate event envelope version, bounds, and finiteness before identity/sequence.
            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported event schema_version {} (expected {})",
                        event.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_event_value_envelope(&event.value, corr)?;

            // 3. Validate identity, document revision, and strictly consecutive request_id.
            validate_identity(&event.correlation)?;
            if event.correlation.session_id != self.session_id
                || event.correlation.document_id != self.document_id
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "event session_id or document_id does not match session",
                    false,
                ));
            }
            if event.correlation.document_revision != self.document_revision {
                return Err(ErrorV1::new(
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
            if event.correlation.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    "request_id must be at least 1",
                    false,
                ));
            }
            if event.correlation.request_id <= self.last_request_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::DuplicateRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "duplicate request_id {} (last accepted {})",
                        event.correlation.request_id, self.last_request_id
                    ),
                    false,
                ));
            }
            let expected_next = self.last_request_id.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Correlation,
                    "request_id counter overflow",
                    false,
                )
            })?;
            if event.correlation.request_id != expected_next {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "out-of-order request_id {} (expected {})",
                        event.correlation.request_id, expected_next
                    ),
                    false,
                ));
            }

            // 4. Dispatch by current phase. Mutate self only after all checks succeed.
            match self.phase.clone() {
                Phase::Closed => Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    corr,
                    FamilyFieldV1::Session,
                    "session is already complete",
                    false,
                )),
                Phase::AwaitClearConsent {
                    undo_count,
                    redo_count,
                } => self.feed_clear_consent(event, undo_count, redo_count),
                Phase::AwaitOwnerInfo {
                    consent_request_id,
                    pending,
                } => self.feed_owner_info(event, consent_request_id, pending),
            }
        }

        fn feed_clear_consent(
            &mut self,
            event: EventV1,
            undo_count: u32,
            redo_count: u32,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let parsed = match event.value {
                EventValueV1::ServiceReply(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "unexpected service reply while awaiting ClearUndo confirmation",
                        false,
                    ));
                }
                EventValueV1::Parsed(parsed) => parsed,
            };

            match parsed {
                ParsedInputV1::Cancel => {
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::Enter | ParsedInputV1::EnterDefaultNo => {
                    // OURS: Enter defaults to No so destructive ClearUndo is never assumed.
                    self.apply_clear_consent(
                        event.correlation,
                        Some(ClearConsentV1::No),
                        undo_count,
                        redo_count,
                    )
                }
                ParsedInputV1::ClearConsent(choice) => self.apply_clear_consent(
                    event.correlation,
                    Some(choice),
                    undo_count,
                    redo_count,
                ),
                ParsedInputV1::Text(raw) => {
                    let trimmed = strip(&raw);
                    let choice = if trimmed.is_empty() {
                        // OURS: empty text behaves like Enter (defaults to No).
                        Some(ClearConsentV1::No)
                    } else {
                        parse_yes_no(trimmed)
                    };
                    self.apply_clear_consent(event.correlation, choice, undo_count, redo_count)
                }
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Select(_) => {
                    self.apply_clear_consent(event.correlation, None, undo_count, redo_count)
                }
            }
        }

        fn apply_clear_consent(
            &mut self,
            correlation: CorrelationV1,
            choice: Option<ClearConsentV1>,
            undo_count: u32,
            redo_count: u32,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            match choice {
                None => {
                    self.last_request_id = correlation.request_id;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: clear_undo_prompt(undo_count, redo_count),
                            diagnostic: Some(ErrorV1::new(
                                ErrorCodeV1::InvalidConfirmation,
                                corr,
                                FamilyFieldV1::ClearConsent,
                                MSG_INVALID_CONFIRMATION,
                                true,
                            )),
                            actions: Vec::new(),
                        },
                    })
                }
                Some(ClearConsentV1::No) => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::NoChange {
                            reason: FamilyNoChangeV1::UndoHistoryKept {
                                message: MSG_UNDO_HISTORY_KEPT.to_owned(),
                            },
                        },
                    })
                }
                Some(ClearConsentV1::Yes) => {
                    let service_request_id = self.next_service_request_id;
                    let next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                        ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::ServiceReply,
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
                            kind: FamilyServiceKindV1::ReadHistoryInfo,
                        },
                        request: HistoryOwnerRequestV1::ReadInfo {
                            history_token: self.history_token,
                            history_epoch: self.history_epoch,
                        },
                    };
                    self.last_request_id = correlation.request_id;
                    self.next_service_request_id = next_service_id;
                    self.phase = Phase::AwaitOwnerInfo {
                        consent_request_id: correlation.request_id,
                        pending: request,
                    };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitService { request },
                    })
                }
            }
        }

        fn feed_owner_info(
            &mut self,
            event: EventV1,
            consent_request_id: u64,
            pending: ServiceRequestV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let reply = match event.value {
                EventValueV1::Parsed(ParsedInputV1::Cancel) => {
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    });
                }
                EventValueV1::Parsed(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::OutOfOrderRequest,
                        corr,
                        FamilyFieldV1::EventValue,
                        "session is awaiting history owner ReadInfo reply",
                        false,
                    ));
                }
                EventValueV1::ServiceReply(reply) => reply,
            };

            if reply.correlation != pending.correlation {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    "service reply correlation does not match pending ReadInfo request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { error } => {
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Refused {
                            error,
                            terminal: true,
                        },
                    })
                }
                FamilyServiceResultV1::HistoryOwnerInfo(info) => {
                    if info.history_token != self.history_token {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::HistoryToken,
                            "service reply history_token does not match session",
                            false,
                        ));
                    }
                    if info.history_epoch != self.history_epoch {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::HistoryEpoch,
                            format!(
                                "service reply history_epoch {} does not match session epoch {}",
                                info.history_epoch, self.history_epoch
                            ),
                            false,
                        ));
                    }
                    if info.record_open {
                        self.last_request_id = event.correlation.request_id;
                        self.phase = Phase::Closed;
                        let error = ErrorV1::new(
                            ErrorCodeV1::HistoryBusy,
                            corr,
                            FamilyFieldV1::HistoryState,
                            "ClearUndo: history record is currently open",
                            false,
                        );
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            outcome: StepOutcomeV1::Refused {
                                error,
                                terminal: true,
                            },
                        });
                    }
                    if !info.can_undo && !info.can_redo {
                        self.last_request_id = event.correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::NoHistoryToClear {
                                    message: MSG_NO_HISTORY_TO_CLEAR.to_owned(),
                                },
                            },
                        });
                    }
                    let undo_count =
                        to_u32_count(info.undo_names.len(), corr, FamilyFieldV1::UndoNames)?;
                    let redo_count =
                        to_u32_count(info.redo_names.len(), corr, FamilyFieldV1::RedoNames)?;
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        expected_operands: self.operands.clone(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::NoNewRecord,
                        family: FamilyPlanV1::HistoryCommand {
                            history_token: info.history_token,
                            history_epoch: info.history_epoch,
                            action: HistoryActionV1::Clear,
                            expected_top_name: info.undo_names.first().cloned(),
                            expected_undo_count: undo_count,
                            expected_redo_count: redo_count,
                            clear_consent: Some(ClearConsentRecordV1::Yes {
                                event_request_id: consent_request_id,
                            }),
                        },
                    };
                    plan.validate()?;
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Ready { plan },
                    })
                }
            }
        }

        /// Returns `true` when the session has reached a terminal outcome.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Session-local caller-supplied identifier.
        pub fn session_id(&self) -> u64 {
            self.session_id
        }

        /// Bound non-nil document identifier.
        pub fn document_id(&self) -> [u8; 16] {
            self.document_id
        }

        /// Bound document revision.
        pub fn document_revision(&self) -> u64 {
            self.document_revision
        }

        /// Last accepted request identifier watermark.
        pub fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Currently pending service request, if any.
        pub fn pending_service_request(&self) -> Option<&ServiceRequestV1> {
            match &self.phase {
                Phase::AwaitOwnerInfo { pending, .. } => Some(pending),
                Phase::AwaitClearConsent { .. } | Phase::Closed => None,
            }
        }
    }

    fn clear_undo_prompt(undo_count: u32, redo_count: u32) -> FamilyPromptV1 {
        FamilyPromptV1::ConfirmClearUndo {
            text: CLEAR_UNDO_PROMPT.to_owned(),
            undo_count,
            redo_count,
        }
    }

    fn parse_yes_no(trimmed: &str) -> Option<ClearConsentV1> {
        match trimmed.to_ascii_lowercase().as_str() {
            "yes" | "y" | "on" | "true" | "1" => Some(ClearConsentV1::Yes),
            "no" | "n" | "off" | "false" | "0" => Some(ClearConsentV1::No),
            _ => None,
        }
    }

    fn validate_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        let corr = Some(*correlation);
        if correlation.session_id == 0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                corr,
                FamilyFieldV1::Correlation,
                "session_id must be nonzero",
                false,
            ));
        }
        if correlation.document_id == [0u8; 16] {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                corr,
                FamilyFieldV1::Correlation,
                "document_id must be non-nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_point3(
        point: &Point3,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if !point.iter().all(|v| v.is_finite()) {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "point contains non-finite coordinate",
                false,
            ));
        }
        Ok(())
    }

    fn validate_frame(frame: &CPlaneFrameV1, corr: Option<CorrelationV1>) -> Result<(), ErrorV1> {
        validate_point3(&frame.origin, corr, FamilyFieldV1::Frame)?;
        validate_point3(&frame.x_axis, corr, FamilyFieldV1::Frame)?;
        validate_point3(&frame.y_axis, corr, FamilyFieldV1::Frame)?;
        validate_point3(&frame.z_axis, corr, FamilyFieldV1::Frame)?;
        Ok(())
    }

    fn add_record_count(
        total: &mut usize,
        add: usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let next = total.checked_add(add).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                "record count overflowed",
                false,
            )
        })?;
        if next > MAX_TOTAL_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "total records {} exceeds MAX_TOTAL_RECORDS ({})",
                    next, MAX_TOTAL_RECORDS
                ),
                false,
            ));
        }
        *total = next;
        Ok(())
    }

    fn validate_text_field(
        text: &str,
        aggregate_bytes: &mut usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if text.len() > MAX_TEXT_FIELD_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "text field length {} exceeds MAX_TEXT_FIELD_BYTES ({})",
                    text.len(),
                    MAX_TEXT_FIELD_BYTES
                ),
                false,
            ));
        }
        let next = aggregate_bytes.checked_add(text.len()).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                "aggregate payload bytes overflowed",
                false,
            )
        })?;
        if next > MAX_AGGREGATE_PAYLOAD_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "aggregate payload bytes {} exceeds MAX_AGGREGATE_PAYLOAD_BYTES ({})",
                    next, MAX_AGGREGATE_PAYLOAD_BYTES
                ),
                false,
            ));
        }
        *aggregate_bytes = next;
        Ok(())
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        total_records: &mut usize,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        add_record_count(total_records, operands.len(), corr, FamilyFieldV1::Operands)?;
        for operand in operands {
            if operand.object_id == [0u8; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "operand object_id must be non-nil",
                    false,
                ));
            }
            if let Some(component) = &operand.component {
                add_record_count(total_records, 1, corr, FamilyFieldV1::Operands)?;
                if component.owner_id == [0u8; 16] {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "component owner_id must be non-nil",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_name_list(
        names: &[String],
        total_records: &mut usize,
        aggregate_bytes: &mut usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        add_record_count(total_records, names.len(), corr, field)?;
        for name in names {
            validate_text_field(name, aggregate_bytes, corr, field)?;
        }
        Ok(())
    }

    fn validate_event_value_envelope(
        value: &EventValueV1,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let mut records = 0usize;
        let mut payload_bytes = 0usize;
        match value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Point(p) => {
                    validate_point3(p, corr, FamilyFieldV1::EventValue)?;
                }
                ParsedInputV1::Scalar(s) => {
                    if !s.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::EventValue,
                            "scalar value is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Text(text) => {
                    validate_text_field(text, &mut payload_bytes, corr, FamilyFieldV1::EventValue)?;
                }
                ParsedInputV1::Select(operands) => {
                    validate_operands(operands, &mut records, corr)?;
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::ClearConsent(_)
                | ParsedInputV1::EnterDefaultNo => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION_V1 {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        corr,
                        FamilyFieldV1::SchemaVersion,
                        format!(
                            "unsupported service reply schema_version {} (expected {})",
                            reply.schema_version, SCHEMA_VERSION_V1
                        ),
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::HistoryOwnerInfo(info) => {
                        validate_name_list(
                            &info.undo_names,
                            &mut records,
                            &mut payload_bytes,
                            corr,
                            FamilyFieldV1::UndoNames,
                        )?;
                        validate_name_list(
                            &info.redo_names,
                            &mut records,
                            &mut payload_bytes,
                            corr,
                            FamilyFieldV1::RedoNames,
                        )?;
                    }
                    FamilyServiceResultV1::NamedRefusal { error } => {
                        if error.schema_version != SCHEMA_VERSION_V1 {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::UnsupportedVersion,
                                corr,
                                FamilyFieldV1::SchemaVersion,
                                format!(
                                    "unsupported refusal error schema_version {} (expected {})",
                                    error.schema_version, SCHEMA_VERSION_V1
                                ),
                                false,
                            ));
                        }
                        validate_text_field(
                            &error.diagnostic,
                            &mut payload_bytes,
                            corr,
                            FamilyFieldV1::ServiceReply,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    fn to_u32_count(
        len: usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<u32, ErrorV1> {
        u32::try_from(len).map_err(|_| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                "record count exceeds u32 range",
                false,
            )
        })
    }
}
