//! Offline V1 command-state and planning session for `SetDocumentUserText` and
//! `GetDocumentUserText` (#724).
//!
//! Public source authority: `narwhal3d/commands.py` (`SetDocumentUserTextCmd`,
//! `GetDocumentUserTextCmd`), `narwhal3d/model.py` (`NarwhalModel.set_document_user_text`),
//! and `native/command_core/src/protocol.rs` (`Descriptor`, `Protocol`).
//! Compatibility choices not documented by the reference are explicitly marked `OURS:`.
//!
//! Production activation is deferred: this module defines only the offline Rust
//! library contract under [`v1`] (`other_commands::document_usertext::v1`). It does
//! not allocate a production `CommandId`, set `Executor::Native`, add a C ABI export,
//! maintain a second authoritative metadata table, or mutate any document.

/// Version 1 offline Rust contract for `SetDocumentUserText` and `GetDocumentUserText`.
pub mod v1 {
    use crate::protocol::{strip, Arg, Context, Descriptor, Next, Protocol, StepKind};
    use std::sync::Arc;

    /// Required V1 schema version for all inputs, events, service messages, steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS: maximum total records across nested operand, component, entry, result, and action lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;

    /// OURS: maximum planned output instances (document user text emits 0 geometry instances).
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS: maximum UTF-8 byte length for any individual text field.
    pub const MAX_TEXT_FIELD_BYTES: usize = 16_384;

    /// OURS: maximum aggregate byte length across text payloads in one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// MEASURED (`narwhal3d/commands.py:SetDocumentUserTextCmd`): key prompt text.
    pub const SET_KEY_PROMPT: &str = "Document text key:";

    /// MEASURED (`narwhal3d/commands.py:SetDocumentUserTextCmd`): value prompt text.
    pub const SET_VALUE_PROMPT: &str = "Document text:";

    /// MEASURED (`narwhal3d/commands.py:GetDocumentUserTextCmd`): key prompt text.
    pub const GET_KEY_PROMPT: &str = "Document text key <All document keys>:";

    /// MEASURED (`narwhal3d/commands.py:SetDocumentUserTextCmd`): literal two-quote removal marker.
    pub const REMOVE_VALUE_MARKER: &str = "\"\"";

    /// MEASURED (`narwhal3d/commands.py:SetDocumentUserTextCmd`): empty set-key refusal diagnostic.
    pub const MSG_SET_KEY_REQUIRED: &str = "SetDocumentUserText: a key is required";

    /// MEASURED (`narwhal3d/commands.py:GetDocumentUserTextCmd`): empty-table query message.
    pub const MSG_GET_EMPTY_TABLE: &str = "GetDocumentUserText: document has no user text";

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
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable operand reference preserving object identity and revision.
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

    /// Owned document user-text entry snapshot row.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct TextEntryV1 {
        pub key: String,
        pub value: String,
    }

    /// Document user-text command admitted by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DocumentTextOperationV1 {
        SetDocumentUserText,
        GetDocumentUserText,
    }

    impl DocumentTextOperationV1 {
        /// Canonical command name (`narwhal3d/commands.py`).
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::SetDocumentUserText => "SetDocumentUserText",
                Self::GetDocumentUserText => "GetDocumentUserText",
            }
        }

        /// Builds the `protocol::Descriptor` for this operation so prompt text and
        /// standard text-step collection reuse the existing `Protocol` contract.
        ///
        /// Family-local exceptional transitions (such as `GetDocumentUserText`
        /// bare Enter querying all keys instead of cancelling) are handled by
        /// [`Session::feed`].
        pub fn descriptor(self) -> Descriptor {
            let steps = match self {
                Self::SetDocumentUserText => vec![
                    (SET_KEY_PROMPT.to_owned(), StepKind::Text),
                    (SET_VALUE_PROMPT.to_owned(), StepKind::Text),
                ],
                Self::GetDocumentUserText => vec![(GET_KEY_PROMPT.to_owned(), StepKind::Text)],
            };
            Descriptor {
                name: self.command_name().to_owned(),
                steps,
                variable_points: false,
                options: Vec::new(),
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Family-specific initial snapshot for `SetDocumentUserText` or `GetDocumentUserText`.
    ///
    /// Carries an owned snapshot of existing `(key, value)` entries for no-op
    /// comparison during `SetDocumentUserText`; this module owns no authoritative
    /// metadata table. Object selection is disallowed (`operands` must be empty).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: DocumentTextOperationV1,
        pub existing_entries: Vec<TextEntryV1>,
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

    /// Family-typed user events and options for document user text.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyEventV1 {
        /// Explicit key input; an empty/whitespace-only key in `SetDocumentUserText`
        /// refuses with [`ErrorCodeV1::EmptySetKey`].
        Key(String),
        /// Explicit value input for `SetDocumentUserText`; literal `""` requests
        /// removal (`DocumentTextActionV1::Remove`), whereas empty input cancels.
        Value(String),
        /// Explicit request in `GetDocumentUserText` to query all document keys.
        EnterQueryAll,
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
        Family(FamilyEventV1),
    }

    /// Service kind discriminator for [`ServiceCorrelationV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        QueryDocumentText,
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

    /// Read-only metadata-owner query emitted by `GetDocumentUserText`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        QueryDocumentText { key: Option<String> },
    }

    /// Versioned service request emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Typed service reply payload for metadata-owner queries.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        DocumentTextRows { entries: Vec<TextEntryV1> },
        NamedRefusal { error: ErrorV1 },
    }

    /// Versioned service reply fed back into [`Session::feed`].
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

    /// Versioned event fed to [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Prompt emitted while awaiting key or value input.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        DocumentTextKey { text: String },
        DocumentTextValue { key: String, text: String },
        QueryDocumentTextKey { text: String },
    }

    /// Source-compatible session actions offered at a prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        EnterKey,
        EnterValue,
        EnterQueryAll,
        Cancel,
    }

    /// Reasons a document user-text session completes with no metadata mutation or plan.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        UnchangedKey { key: String, message: String },
        MissingRemoveKey { key: String, message: String },
        NoUserText { message: String },
    }

    /// Document history-record intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Typed metadata-owner intent action emitted by [`FamilyPlanV1::DocumentText`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum DocumentTextActionV1 {
        Set { key: String, value: String },
        Remove { key: String },
        QueryOne { key: String },
        QueryAll,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        DocumentText {
            action: DocumentTextActionV1,
            expected_old: Option<String>,
        },
    }

    /// Immutable, versioned metadata-owner intent plan emitted on [`StepOutcomeV1::Ready`].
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
        EmptySetKey,
        MissingTextKey,
    }

    /// Field discriminator identifying which part of an envelope or state triggered an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Session,
        Correlation,
        Operands,
        Frame,
        ExistingEntries,
        Key,
        Value,
        EventValue,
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

    /// Versioned step returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Debug)]
    enum Phase {
        SetKey,
        SetValue {
            key: String,
        },
        GetKey,
        AwaitQueryService {
            query_key: Option<String>,
            pending: ServiceRequestV1,
        },
        Closed,
    }

    /// Offline V1 state machine for `SetDocumentUserText` and `GetDocumentUserText`.
    ///
    /// Each [`Session`] owns its own `Protocol` state, request watermark, and
    /// service-request counter; independent sessions share no mutable state and
    /// cannot be cloned into conflicting service-correlation forks.
    #[derive(Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        existing_entries: Vec<TextEntryV1>,
        protocol: Protocol,
        phase: Phase,
    }

    impl PlanV1 {
        /// Validates all V1 structural, version, identity, bounds, and family invariants.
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

            let mut records = 0usize;
            let mut payload_bytes = 0usize;
            validate_operands(&self.expected_operands, &mut records, corr)?;
            if !self.expected_operands.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Operands,
                    "document user text plans must not carry object operands",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "document user text plans must have empty consume_ids",
                    false,
                ));
            }

            let FamilyPlanV1::DocumentText {
                action,
                expected_old,
            } = &self.family;

            if let Some(old_value) = expected_old {
                validate_text_field(old_value, &mut payload_bytes, corr, FamilyFieldV1::Value)?;
            }

            match action {
                DocumentTextActionV1::Set { key, value } => {
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Set plan must use HistoryIntentV1::ExistingSingleRecordOnApply",
                            false,
                        ));
                    }
                    if strip(key).is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::EmptySetKey,
                            corr,
                            FamilyFieldV1::Key,
                            MSG_SET_KEY_REQUIRED,
                            false,
                        ));
                    }
                    if value.is_empty() || is_remove_marker(value) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Value,
                            "Set plan value must not be empty or the literal two-quote removal marker",
                            false,
                        ));
                    }
                    add_record_count(&mut records, 1, corr, FamilyFieldV1::Plan)?;
                    validate_text_field(key, &mut payload_bytes, corr, FamilyFieldV1::Key)?;
                    validate_text_field(value, &mut payload_bytes, corr, FamilyFieldV1::Value)?;
                }
                DocumentTextActionV1::Remove { key } => {
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Remove plan must use HistoryIntentV1::ExistingSingleRecordOnApply",
                            false,
                        ));
                    }
                    if strip(key).is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::EmptySetKey,
                            corr,
                            FamilyFieldV1::Key,
                            MSG_SET_KEY_REQUIRED,
                            false,
                        ));
                    }
                    if expected_old.is_none() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Remove plan requires expected_old from existing snapshot",
                            false,
                        ));
                    }
                    add_record_count(&mut records, 1, corr, FamilyFieldV1::Plan)?;
                    validate_text_field(key, &mut payload_bytes, corr, FamilyFieldV1::Key)?;
                }
                DocumentTextActionV1::QueryOne { key } => {
                    if self.history_intent != HistoryIntentV1::NoNewRecord {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "QueryOne plan must use HistoryIntentV1::NoNewRecord",
                            false,
                        ));
                    }
                    if key.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::MissingTextKey,
                            corr,
                            FamilyFieldV1::Key,
                            "QueryOne plan requires a non-empty key",
                            false,
                        ));
                    }
                    add_record_count(&mut records, 1, corr, FamilyFieldV1::Plan)?;
                    validate_text_field(key, &mut payload_bytes, corr, FamilyFieldV1::Key)?;
                }
                DocumentTextActionV1::QueryAll => {
                    if self.history_intent != HistoryIntentV1::NoNewRecord {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "QueryAll plan must use HistoryIntentV1::NoNewRecord",
                            false,
                        ));
                    }
                    if expected_old.is_some() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "QueryAll plan must not carry expected_old",
                            false,
                        ));
                    }
                    add_record_count(&mut records, 1, corr, FamilyFieldV1::Plan)?;
                }
            }

            // Document user text emits 0 geometry output instances; check shared bound explicitly.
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

            Ok(())
        }
    }

    impl Session {
        /// Validates the complete V1 initial snapshot and begins a `SetDocumentUserText`
        /// or `GetDocumentUserText` session.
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

            // Validate envelope bounds and finiteness before identity/sequence and family transition.
            let mut records = 0usize;
            let mut payload_bytes = 0usize;
            if let Some(frame) = &input.frame {
                validate_frame(frame, corr)?;
            }
            validate_operands(&input.operands, &mut records, corr)?;
            validate_entries(
                &input.family.existing_entries,
                &mut records,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::ExistingEntries,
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

            if !input.operands.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Operands,
                    "document user text commands do not accept object selection",
                    false,
                ));
            }

            let descriptor = input.family.operation.descriptor();
            if descriptor.validate().is_err() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "internal descriptor validation failed",
                    false,
                ));
            }
            let mut protocol = Protocol::new(Arc::new(descriptor));
            let _ = protocol.begin(&Context::default());
            let prompt_text = protocol.prompt();

            let (phase, prompt, actions) = match input.family.operation {
                DocumentTextOperationV1::SetDocumentUserText => (
                    Phase::SetKey,
                    FamilyPromptV1::DocumentTextKey { text: prompt_text },
                    vec![ActionV1::EnterKey, ActionV1::Cancel],
                ),
                DocumentTextOperationV1::GetDocumentUserText => (
                    Phase::GetKey,
                    FamilyPromptV1::QueryDocumentTextKey { text: prompt_text },
                    vec![
                        ActionV1::EnterKey,
                        ActionV1::EnterQueryAll,
                        ActionV1::Cancel,
                    ],
                ),
            };

            let session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                existing_entries: input.family.existing_entries,
                protocol,
                phase,
            };

            Ok((
                session,
                StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt,
                        diagnostic: None,
                        actions,
                    },
                },
            ))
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
                Phase::SetKey => self.feed_set_key(event),
                Phase::SetValue { key } => self.feed_set_value(event, key),
                Phase::GetKey => self.feed_get_key(event),
                Phase::AwaitQueryService { query_key, pending } => {
                    self.feed_query_service(event, query_key, pending)
                }
            }
        }

        fn feed_set_key(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let parsed = match event.value {
                EventValueV1::ServiceReply(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "unexpected service reply while awaiting SetDocumentUserText key",
                        false,
                    ));
                }
                EventValueV1::Parsed(parsed) => parsed,
            };

            match parsed {
                ParsedInputV1::Cancel | ParsedInputV1::Enter => {
                    Ok(self.close_cancelled(event.correlation))
                }
                ParsedInputV1::Text(raw) => {
                    let mut next_protocol = self.protocol.clone();
                    let step = next_protocol.feed_text(&raw, &Context::default());
                    if step.next == Next::Finish {
                        self.protocol = next_protocol;
                        return Ok(self.close_cancelled(event.correlation));
                    }
                    let key = next_protocol
                        .args
                        .first()
                        .and_then(|arg| match arg {
                            Arg::Text(text) => Some(text.clone()),
                            _ => None,
                        })
                        .ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::UnsupportedRoute,
                                corr,
                                FamilyFieldV1::Key,
                                "protocol did not stage SetDocumentUserText key",
                                false,
                            )
                        })?;
                    self.protocol = next_protocol;
                    self.advance_to_set_value(event.correlation, key)
                }
                ParsedInputV1::Family(FamilyEventV1::Key(raw)) => {
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        self.last_request_id = event.correlation.request_id;
                        self.phase = Phase::Closed;
                        let error = ErrorV1::new(
                            ErrorCodeV1::EmptySetKey,
                            corr,
                            FamilyFieldV1::Key,
                            MSG_SET_KEY_REQUIRED,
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
                    let mut next_protocol = self.protocol.clone();
                    let step = next_protocol.feed_text(trimmed, &Context::default());
                    if step.next != Next::Continue {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Key,
                            "protocol failed to advance SetDocumentUserText key step",
                            false,
                        ));
                    }
                    self.protocol = next_protocol;
                    self.advance_to_set_value(event.correlation, trimmed.to_owned())
                }
                ParsedInputV1::Family(FamilyEventV1::Value(_) | FamilyEventV1::EnterQueryAll)
                | ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Select(_) => Ok(self.retry_current_prompt(
                    event.correlation,
                    FamilyPromptV1::DocumentTextKey {
                        text: self.protocol.prompt(),
                    },
                    vec![ActionV1::EnterKey, ActionV1::Cancel],
                    FamilyFieldV1::Key,
                    "expected a document user-text key or Cancel",
                )),
            }
        }

        fn advance_to_set_value(
            &mut self,
            correlation: CorrelationV1,
            key: String,
        ) -> Result<StepV1, ErrorV1> {
            let prompt_text = self.protocol.prompt();
            self.last_request_id = correlation.request_id;
            self.phase = Phase::SetValue { key: key.clone() };
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::DocumentTextValue {
                        key,
                        text: prompt_text,
                    },
                    diagnostic: None,
                    actions: vec![ActionV1::EnterValue, ActionV1::Cancel],
                },
            })
        }

        fn feed_set_value(&mut self, event: EventV1, key: String) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let parsed = match event.value {
                EventValueV1::ServiceReply(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "unexpected service reply while awaiting SetDocumentUserText value",
                        false,
                    ));
                }
                EventValueV1::Parsed(parsed) => parsed,
            };

            match parsed {
                ParsedInputV1::Cancel | ParsedInputV1::Enter => {
                    Ok(self.close_cancelled(event.correlation))
                }
                ParsedInputV1::Text(raw) | ParsedInputV1::Family(FamilyEventV1::Value(raw)) => {
                    let mut next_protocol = self.protocol.clone();
                    let step = next_protocol.feed_text(&raw, &Context::default());
                    if step.next == Next::Finish {
                        self.protocol = next_protocol;
                        return Ok(self.close_cancelled(event.correlation));
                    }
                    let value = next_protocol
                        .args
                        .get(1)
                        .and_then(|arg| match arg {
                            Arg::Text(text) => Some(text.clone()),
                            _ => None,
                        })
                        .ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::UnsupportedRoute,
                                corr,
                                FamilyFieldV1::Value,
                                "protocol did not stage SetDocumentUserText value",
                                false,
                            )
                        })?;
                    self.protocol = next_protocol;
                    self.finalize_set_or_remove(event.correlation, key, value)
                }
                ParsedInputV1::Family(FamilyEventV1::Key(_) | FamilyEventV1::EnterQueryAll)
                | ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Select(_) => Ok(self.retry_current_prompt(
                    event.correlation,
                    FamilyPromptV1::DocumentTextValue {
                        key,
                        text: self.protocol.prompt(),
                    },
                    vec![ActionV1::EnterValue, ActionV1::Cancel],
                    FamilyFieldV1::Value,
                    "expected a document user-text value, \"\" to remove, or Cancel",
                )),
            }
        }

        fn finalize_set_or_remove(
            &mut self,
            correlation: CorrelationV1,
            key: String,
            value: String,
        ) -> Result<StepV1, ErrorV1> {
            let existing = find_snapshot_entry_for_set(&self.existing_entries, &key);
            if is_remove_marker(&value) {
                let Some(old_entry) = existing else {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::NoChange {
                            reason: FamilyNoChangeV1::MissingRemoveKey {
                                message: format_unchanged_message(&key),
                                key,
                            },
                        },
                    });
                };
                let plan = PlanV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    expected_operands: Vec::new(),
                    consume_ids: Vec::new(),
                    history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                    family: FamilyPlanV1::DocumentText {
                        action: DocumentTextActionV1::Remove { key },
                        expected_old: Some(old_entry.value.clone()),
                    },
                };
                plan.validate()?;
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Closed;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::Ready { plan },
                });
            }

            if let Some(old_entry) = existing {
                if old_entry.value == value {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::NoChange {
                            reason: FamilyNoChangeV1::UnchangedKey {
                                message: format_unchanged_message(&key),
                                key,
                            },
                        },
                    });
                }
            }

            let expected_old = existing.map(|entry| entry.value.clone());
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                expected_operands: Vec::new(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::DocumentText {
                    action: DocumentTextActionV1::Set { key, value },
                    expected_old,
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

        fn feed_get_key(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let parsed = match event.value {
                EventValueV1::ServiceReply(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "unexpected service reply while awaiting GetDocumentUserText key",
                        false,
                    ));
                }
                EventValueV1::Parsed(parsed) => parsed,
            };

            match parsed {
                ParsedInputV1::Cancel => Ok(self.close_cancelled(event.correlation)),
                ParsedInputV1::Enter | ParsedInputV1::Family(FamilyEventV1::EnterQueryAll) => {
                    // MEASURED (`GetDocumentUserTextCmd._feed`): Enter at the query key prompt
                    // requests all document user-text keys rather than cancelling.
                    self.issue_query_service(event.correlation, None)
                }
                ParsedInputV1::Text(raw) | ParsedInputV1::Family(FamilyEventV1::Key(raw)) => {
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        self.issue_query_service(event.correlation, None)
                    } else {
                        let mut next_protocol = self.protocol.clone();
                        let step = next_protocol.feed_text(trimmed, &Context::default());
                        if step.next != Next::Execute {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::UnsupportedRoute,
                                corr,
                                FamilyFieldV1::Key,
                                "protocol failed to stage GetDocumentUserText key",
                                false,
                            ));
                        }
                        self.protocol = next_protocol;
                        self.issue_query_service(event.correlation, Some(trimmed.to_owned()))
                    }
                }
                ParsedInputV1::Family(FamilyEventV1::Value(_))
                | ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Select(_) => Ok(self.retry_current_prompt(
                    event.correlation,
                    FamilyPromptV1::QueryDocumentTextKey {
                        text: self.protocol.prompt(),
                    },
                    vec![
                        ActionV1::EnterKey,
                        ActionV1::EnterQueryAll,
                        ActionV1::Cancel,
                    ],
                    FamilyFieldV1::Key,
                    "expected a document user-text key, Enter for all keys, or Cancel",
                )),
            }
        }

        fn issue_query_service(
            &mut self,
            correlation: CorrelationV1,
            query_key: Option<String>,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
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
                    kind: FamilyServiceKindV1::QueryDocumentText,
                },
                request: FamilyServiceRequestV1::QueryDocumentText {
                    key: query_key.clone(),
                },
            };
            self.last_request_id = correlation.request_id;
            self.next_service_request_id = next_service_id;
            self.phase = Phase::AwaitQueryService {
                query_key,
                pending: request.clone(),
            };
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitService { request },
            })
        }

        fn feed_query_service(
            &mut self,
            event: EventV1,
            query_key: Option<String>,
            pending: ServiceRequestV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let reply = match event.value {
                EventValueV1::Parsed(ParsedInputV1::Cancel) => {
                    return Ok(self.close_cancelled(event.correlation));
                }
                EventValueV1::Parsed(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::OutOfOrderRequest,
                        corr,
                        FamilyFieldV1::EventValue,
                        "session is awaiting QueryDocumentText service reply",
                        false,
                    ));
                }
                EventValueV1::ServiceReply(reply) => reply,
            };

            if reply.correlation.base_revision != pending.correlation.base_revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    format!(
                        "service reply base_revision {} does not match pending revision {}",
                        reply.correlation.base_revision, pending.correlation.base_revision
                    ),
                    false,
                ));
            }
            if reply.correlation != pending.correlation {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    "service reply correlation does not match pending QueryDocumentText request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { error } => {
                    if let Some(err_corr) = error.correlation {
                        if err_corr.session_id != self.session_id
                            || err_corr.document_id != self.document_id
                        {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "nested refusal error correlation does not match session",
                                false,
                            ));
                        }
                    }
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
                FamilyServiceResultV1::DocumentTextRows { entries } => match query_key {
                    Some(key) => {
                        // MEASURED (`model.py:document_user_text`): named Get uses exact key lookup.
                        let Some(found) = entries.iter().find(|entry| entry.key == key) else {
                            self.last_request_id = event.correlation.request_id;
                            self.phase = Phase::Closed;
                            let error = ErrorV1::new(
                                ErrorCodeV1::MissingTextKey,
                                corr,
                                FamilyFieldV1::Key,
                                format_missing_key_message(&key),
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
                        };
                        let plan = PlanV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            expected_operands: Vec::new(),
                            consume_ids: Vec::new(),
                            history_intent: HistoryIntentV1::NoNewRecord,
                            family: FamilyPlanV1::DocumentText {
                                action: DocumentTextActionV1::QueryOne { key },
                                expected_old: Some(found.value.clone()),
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
                    None => {
                        if entries.is_empty() {
                            self.last_request_id = event.correlation.request_id;
                            self.phase = Phase::Closed;
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation: event.correlation,
                                outcome: StepOutcomeV1::NoChange {
                                    reason: FamilyNoChangeV1::NoUserText {
                                        message: MSG_GET_EMPTY_TABLE.to_owned(),
                                    },
                                },
                            });
                        }
                        let plan = PlanV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            expected_operands: Vec::new(),
                            consume_ids: Vec::new(),
                            history_intent: HistoryIntentV1::NoNewRecord,
                            family: FamilyPlanV1::DocumentText {
                                action: DocumentTextActionV1::QueryAll,
                                expected_old: None,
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
                },
            }
        }

        fn close_cancelled(&mut self, correlation: CorrelationV1) -> StepV1 {
            self.last_request_id = correlation.request_id;
            self.phase = Phase::Closed;
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::Cancelled,
            }
        }

        fn retry_current_prompt(
            &mut self,
            correlation: CorrelationV1,
            prompt: FamilyPromptV1,
            actions: Vec<ActionV1>,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepV1 {
            self.last_request_id = correlation.request_id;
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic: Some(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        field,
                        diagnostic,
                        true,
                    )),
                    actions,
                },
            }
        }

        /// Returns `true` when the session has reached a terminal outcome.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Session-local caller-supplied identifier.
        pub const fn session_id(&self) -> u64 {
            self.session_id
        }

        /// Bound non-nil document identifier.
        pub const fn document_id(&self) -> [u8; 16] {
            self.document_id
        }

        /// Bound document revision.
        pub const fn document_revision(&self) -> u64 {
            self.document_revision
        }

        /// Last accepted request identifier watermark.
        pub const fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Currently pending service request, if any.
        pub fn pending_service_request(&self) -> Option<&ServiceRequestV1> {
            match &self.phase {
                Phase::AwaitQueryService { pending, .. } => Some(pending),
                Phase::SetKey | Phase::SetValue { .. } | Phase::GetKey | Phase::Closed => None,
            }
        }
    }

    fn is_remove_marker(value: &str) -> bool {
        value == REMOVE_VALUE_MARKER
    }

    const MAX_DIAGNOSTIC_KEY_PREVIEW_BYTES: usize = 256;

    fn bounded_key_preview(key: &str) -> String {
        if key.len() <= MAX_DIAGNOSTIC_KEY_PREVIEW_BYTES {
            return key.to_owned();
        }
        let mut end = 0usize;
        for (idx, ch) in key.char_indices() {
            let next = idx + ch.len_utf8();
            if next > MAX_DIAGNOSTIC_KEY_PREVIEW_BYTES {
                break;
            }
            end = next;
        }
        let preview = key.get(..end).unwrap_or_default();
        format!("{preview}...")
    }

    fn format_unchanged_message(key: &str) -> String {
        let preview = bounded_key_preview(key);
        format!("SetDocumentUserText: {preview:?} is unchanged")
    }

    fn format_missing_key_message(key: &str) -> String {
        let preview = bounded_key_preview(key);
        format!("GetDocumentUserText: {preview} not found")
    }

    /// OURS: snapshot comparison for `SetDocumentUserText` matches exact keys first
    /// and falls back to ASCII case-insensitive matching so ASCII case variants
    /// match the metadata-owner ordinal table without duplicating its full map.
    fn find_snapshot_entry_for_set<'a>(
        entries: &'a [TextEntryV1],
        key: &str,
    ) -> Option<&'a TextEntryV1> {
        entries.iter().find(|entry| entry.key == key).or_else(|| {
            entries
                .iter()
                .find(|entry| entry.key.eq_ignore_ascii_case(key))
        })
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

    fn validate_entries(
        entries: &[TextEntryV1],
        total_records: &mut usize,
        aggregate_bytes: &mut usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        add_record_count(total_records, entries.len(), corr, field)?;
        for entry in entries {
            validate_text_field(&entry.key, aggregate_bytes, corr, FamilyFieldV1::Key)?;
            validate_text_field(&entry.value, aggregate_bytes, corr, FamilyFieldV1::Value)?;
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
                ParsedInputV1::Family(FamilyEventV1::Key(key)) => {
                    validate_text_field(key, &mut payload_bytes, corr, FamilyFieldV1::Key)?;
                }
                ParsedInputV1::Family(FamilyEventV1::Value(value)) => {
                    validate_text_field(value, &mut payload_bytes, corr, FamilyFieldV1::Value)?;
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Family(FamilyEventV1::EnterQueryAll) => {}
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
                    FamilyServiceResultV1::DocumentTextRows { entries } => {
                        validate_entries(
                            entries,
                            &mut records,
                            &mut payload_bytes,
                            corr,
                            FamilyFieldV1::ServiceReply,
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
}
