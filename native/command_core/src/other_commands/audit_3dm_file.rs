//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `Audit3dmFile` command-state and read-only report planning (#965).
//!
//! This module is a pure-Rust V1 library contract local to `command_core`.
//! It delegates binary `.3dm` chunk inspection to `narwhal_pure_core::audit_3dm`,
//! never opens or mutates a document (`HistoryIntentV1::NoNewRecord`), never
//! allocates a production `CommandId`, and never performs host filesystem I/O.
//!
//! # State machine
//!
//! `Session::begin` validates the initial snapshot and enters `File`:
//!
//! ```text
//! File (AwaitInput) --[Option / invalid retry]--> File (options preserved)
//!                   --[FilePath]----------------> AwaitService (Read3dmBytes) --> Ready
//!                   --[FileBytes]---------------> Ready
//!                   --[Enter / Cancel]----------> Cancelled
//! AwaitService      --[Cancel]------------------> Cancelled
//!                   --[FileBytes]---------------> Ready
//!                   --[NamedRefusal]------------> Refused (terminal)
//! ```
//!
//! # OURS choices
//!
//! - Prompt text is `"3dm file to audit:"`.
//! - Three audit options (`verify_crc`, `include_empty_tables`,
//!   `include_object_breakdown`) default to `true`, persist in session state across
//!   option toggles and retries, and flow into the formatted report in `PlanV1`.
//! - `Enter` at the `File` prompt cancels cleanly; `Cancel` is accepted at every
//!   live stage including while a file-read service reply is pending.
//! - Both service-mediated file reads (`ParsedInputV1::FilePath` ->
//!   `AwaitService::Read3dmBytes`) and direct byte payloads
//!   (`ParsedInputV1::FileBytes`) are accepted so host adapters and offline
//!   callers share the same validated audit pipeline.

pub mod v1 {
    use narwhal_pure_core::audit_3dm::{
        audit_3dm_bytes_with_options, Audit3dmReport, AuditOptions, MAX_ARCHIVE_BYTES,
    };

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/consume lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances (`Audit3dmFile` emits 0).
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field (paths, diagnostics).
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate byte payload for `.3dm` archive bytes in an event.
    pub const MAX_PAYLOAD_BYTES: usize = MAX_ARCHIVE_BYTES;
    /// OURS: maximum formatted report bytes stored in `PlanV1`.
    pub const MAX_REPORT_BYTES: usize = 1_048_576;

    /// OURS: prompt text shown while waiting for the `.3dm` file path/input.
    pub const FILE_PROMPT: &str = "3dm file to audit:";

    /// A world point in model units.
    pub type Point3 = [f64; 3];
    /// A stable 16-byte object identity.
    pub type ObjectIdV1 = [u8; 16];

    /// Which sub-object of an owner a component reference names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// A typed sub-object reference.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// An object (or component) at an exact revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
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

        /// True when every coordinate is finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }
    }

    /// Session-local correlation header for one request/reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error alternatives for `Audit3dmFile`.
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
        EmptyFilePath,
        InvalidFilePath,
    }

    /// Typed field identifying what an error concerns.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        CPlane,
        Operand,
        FilePath,
        FileBytes,
        Option,
        Text,
        Point,
        Scalar,
        Selection,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Family,
    }

    /// A bounded, typed diagnostic or refusal error.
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
            diagnostic: &str,
            retryable: bool,
        ) -> Self {
            Self {
                schema_version: SCHEMA_VERSION,
                code,
                correlation: correlation.filter(correlation_is_valid),
                field,
                diagnostic: diagnostic.to_owned(),
                retryable,
            }
        }

        /// Structural validation of a received error record.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "Audit3dmFile: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "Audit3dmFile: the error diagnostic exceeds the text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// The operation admitted by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum AuditOperationV1 {
        Audit3dmFile,
    }

    /// Persistent session options for `Audit3dmFile`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct AuditOptionsV1 {
        pub verify_crc: bool,
        pub include_empty_tables: bool,
        pub include_object_breakdown: bool,
    }

    impl Default for AuditOptionsV1 {
        fn default() -> Self {
            Self {
                verify_crc: true,
                include_empty_tables: true,
                include_object_breakdown: true,
            }
        }
    }

    impl From<AuditOptionsV1> for AuditOptions {
        fn from(value: AuditOptionsV1) -> Self {
            Self {
                verify_crc: value.verify_crc,
                include_empty_tables: value.include_empty_tables,
                include_object_breakdown: value.include_object_breakdown,
            }
        }
    }

    /// Option update events accepted while awaiting the file prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum AuditOptionV1 {
        VerifyCrc(bool),
        ToggleVerifyCrc,
        IncludeEmptyTables(bool),
        ToggleIncludeEmptyTables,
        ObjectBreakdown(bool),
        ToggleObjectBreakdown,
    }

    /// Family-specific initial snapshot.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: AuditOperationV1,
        pub options: AuditOptionsV1,
    }

    impl Default for FamilyInputV1 {
        fn default() -> Self {
            Self {
                operation: AuditOperationV1::Audit3dmFile,
                options: AuditOptionsV1::default(),
            }
        }
    }

    /// Complete initial snapshot validated by `Session::begin`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed user input events accepted by `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        FilePath(String),
        FileBytes { path: String, bytes: Vec<u8> },
        Option(AuditOptionV1),
    }

    /// Service kind discriminator for `ServiceCorrelationV1`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        Read3dmBytes,
    }

    /// Correlation header binding one outstanding service request to its reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Read-only host service request to load raw `.3dm` file bytes without opening it.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        Read3dmBytes { path: String },
    }

    /// Versioned service request emitted via `StepOutcomeV1::AwaitService`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Typed service refusal wrapper.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Typed service reply payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        FileBytes { bytes: Vec<u8> },
        NamedRefusal(NamedRefusal),
    }

    /// Versioned service reply fed back into `Session::feed`.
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

    /// Versioned event fed to `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Declared actions available at the `File` prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        ChooseFile,
        ToggleVerifyCrc,
        ToggleIncludeEmptyTables,
        ToggleObjectBreakdown,
        Cancel,
    }

    /// Prompt emitted while awaiting user input.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        File,
    }

    impl FamilyPromptV1 {
        /// Prompt label shown to the user.
        pub fn text(self) -> &'static str {
            match self {
                Self::File => FILE_PROMPT,
            }
        }
    }

    /// Why an accepted event produced no change. Unused here (read-only plan uses `Ready`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Outcome of one accepted step.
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

    /// One versioned reply step.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Undo intent. `Audit3dmFile` is strictly read-only (`NoNewRecord`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Operation-specific plan payload carrying the read-only audit report.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        AuditReport {
            path: String,
            options: AuditOptionsV1,
            report: Audit3dmReport,
            summary: String,
        },
    }

    /// Immutable, validated read-only plan. Never mutates document state.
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
        /// Validate version, identity, read-only history intent, and bounds.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "Audit3dmFile: unsupported plan schema version",
                    false,
                ));
            }
            let corr = Some(self.correlation);
            validate_identity(&self.correlation)?;
            if self.history_intent != HistoryIntentV1::NoNewRecord {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "Audit3dmFile: audit is read-only and must use HistoryIntentV1::NoNewRecord",
                    false,
                ));
            }
            if !self.expected_operands.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Operand,
                    "Audit3dmFile: audit plan must carry no expected_operands",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "Audit3dmFile: audit plan must carry no consume_ids",
                    false,
                ));
            }
            match &self.family {
                FamilyPlanV1::AuditReport {
                    path,
                    options: _,
                    report: _,
                    summary,
                } => {
                    if path.trim().is_empty() || path.contains('\0') {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidFilePath,
                            corr,
                            FamilyFieldV1::FilePath,
                            "Audit3dmFile: plan file path is invalid",
                            false,
                        ));
                    }
                    if path.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::FilePath,
                            "Audit3dmFile: plan file path exceeds text limit",
                            false,
                        ));
                    }
                    if summary.len() > MAX_REPORT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            "Audit3dmFile: formatted summary exceeds report limit",
                            false,
                        ));
                    }
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        File,
        Service,
        Closed,
    }

    /// One independent `Audit3dmFile` session owning its prompt stage and persistent options.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        options: AuditOptionsV1,
        pending_path: Option<String>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate the initial snapshot and emit the `File` prompt.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                options: input.family.options,
                pending_path: None,
                stage: StageV1::File,
                pending: None,
                next_service_id: 1,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::File,
                    diagnostic: None,
                    actions: default_actions(),
                },
            };
            Ok((session, step))
        }

        /// Prompt the session is currently waiting on, if any.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::File => Some(FamilyPromptV1::File),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// Current persistent audit options in session state.
        pub fn options(&self) -> AuditOptionsV1 {
            self.options
        }

        /// True once the session has completed, refused terminally, or cancelled.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Outstanding service request, if awaiting file bytes from the host.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Last accepted correlation header.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Advance the session by one event. On `Err`, session state is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "Audit3dmFile: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Audit3dmFile: unsupported event schema version",
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;
            let correlation = event.correlation;
            let mut next = self.clone();
            next.correlation = correlation;
            next.revision = correlation.document_revision;
            let outcome = match event.value {
                EventValueV1::Parsed(input) => next.feed_parsed(input)?,
                EventValueV1::ServiceReply(reply) => next.feed_reply(reply, &correlation)?,
            };
            match &outcome {
                StepOutcomeV1::Ready { .. }
                | StepOutcomeV1::NoChange { .. }
                | StepOutcomeV1::Cancelled
                | StepOutcomeV1::Refused { terminal: true, .. } => {
                    next.stage = StageV1::Closed;
                    next.pending = None;
                }
                StepOutcomeV1::AwaitInput { .. }
                | StepOutcomeV1::AwaitService { .. }
                | StepOutcomeV1::Refused {
                    terminal: false, ..
                } => {}
            }
            *self = next;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome,
            })
        }

        fn error(
            &self,
            code: ErrorCodeV1,
            correlation: Option<CorrelationV1>,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> ErrorV1 {
            ErrorV1::new(code, correlation, field, diagnostic, false)
        }

        fn retry(
            &self,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::File,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: default_actions(),
            }
        }

        fn admit(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "Audit3dmFile: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "Audit3dmFile: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Audit3dmFile: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Audit3dmFile: the request was already accepted",
                ));
            }
            if self
                .correlation
                .request_id
                .checked_add(1)
                .is_none_or(|next| next != correlation.request_id)
            {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Audit3dmFile: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn apply_option(&mut self, option: AuditOptionV1) -> StepOutcomeV1 {
            match option {
                AuditOptionV1::VerifyCrc(v) => self.options.verify_crc = v,
                AuditOptionV1::ToggleVerifyCrc => {
                    self.options.verify_crc = !self.options.verify_crc;
                }
                AuditOptionV1::IncludeEmptyTables(v) => self.options.include_empty_tables = v,
                AuditOptionV1::ToggleIncludeEmptyTables => {
                    self.options.include_empty_tables = !self.options.include_empty_tables;
                }
                AuditOptionV1::ObjectBreakdown(v) => self.options.include_object_breakdown = v,
                AuditOptionV1::ToggleObjectBreakdown => {
                    self.options.include_object_breakdown = !self.options.include_object_breakdown;
                }
            }
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::File,
                diagnostic: None,
                actions: default_actions(),
            }
        }

        fn accept_file_path(&mut self, raw_path: &str) -> Result<StepOutcomeV1, ErrorV1> {
            if raw_path.trim().is_empty() {
                return Ok(self.retry(
                    ErrorCodeV1::EmptyFilePath,
                    FamilyFieldV1::FilePath,
                    "Audit3dmFile: a .3dm file path is required",
                ));
            }
            if raw_path.contains('\0') {
                return Ok(self.retry(
                    ErrorCodeV1::InvalidFilePath,
                    FamilyFieldV1::FilePath,
                    "Audit3dmFile: file path cannot contain NUL bytes",
                ));
            }
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "Audit3dmFile: the service request counter is exhausted",
                )
            })?;
            let path = raw_path.to_owned();
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::Read3dmBytes,
                },
                request: FamilyServiceRequestV1::Read3dmBytes { path: path.clone() },
            };
            self.pending_path = Some(path);
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn build_audit_outcome(
            &self,
            path: String,
            bytes: &[u8],
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let pure_opts: AuditOptions = self.options.into();
            let report = audit_3dm_bytes_with_options(bytes, pure_opts);
            let mut summary = report.format_summary(pure_opts);
            if summary.len() > MAX_REPORT_BYTES {
                summary.truncate(MAX_REPORT_BYTES);
            }
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands: Vec::new(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::NoNewRecord,
                family: FamilyPlanV1::AuditReport {
                    path,
                    options: self.options,
                    report,
                    summary,
                },
            };
            plan.validate()?;
            Ok(StepOutcomeV1::Ready { plan })
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::Service {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "Audit3dmFile: a file-read service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Enter | ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Option(option) => Ok(self.apply_option(option)),
                ParsedInputV1::FilePath(path) => self.accept_file_path(&path),
                ParsedInputV1::FileBytes { path, bytes } => {
                    if path.trim().is_empty() {
                        return Ok(self.retry(
                            ErrorCodeV1::EmptyFilePath,
                            FamilyFieldV1::FilePath,
                            "Audit3dmFile: a .3dm file path is required",
                        ));
                    }
                    if path.contains('\0') {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidFilePath,
                            FamilyFieldV1::FilePath,
                            "Audit3dmFile: file path cannot contain NUL bytes",
                        ));
                    }
                    self.build_audit_outcome(path, &bytes)
                }
                ParsedInputV1::Text(raw) => match parse_option_text(&raw) {
                    OptionTextParse::Option(opt) => Ok(self.apply_option(opt)),
                    OptionTextParse::InvalidOption(msg) => {
                        Ok(self.retry(ErrorCodeV1::UnsupportedRoute, FamilyFieldV1::Option, &msg))
                    }
                    OptionTextParse::NotAnOption => self.accept_file_path(&raw),
                },
                ParsedInputV1::Point(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Point,
                    "Audit3dmFile: a 3D point cannot answer the file prompt",
                )),
                ParsedInputV1::Scalar(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Scalar,
                    "Audit3dmFile: a number cannot answer the file prompt",
                )),
                ParsedInputV1::Select(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "Audit3dmFile: object selection is not accepted at the file prompt",
                )),
            }
        }

        fn feed_reply(
            &mut self,
            reply: ServiceReplyV1,
            event: &CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(request) = self.pending.clone() else {
                return Err(self.error(
                    ErrorCodeV1::UnexpectedService,
                    Some(*event),
                    FamilyFieldV1::ServiceReply,
                    "Audit3dmFile: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "Audit3dmFile: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "Audit3dmFile: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "Audit3dmFile: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "Audit3dmFile: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "Audit3dmFile: the service reply has the wrong kind",
                ));
            }
            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                    if let Some(error_correlation) = refusal.error.correlation {
                        if error_correlation.session_id != self.session_id
                            || error_correlation.document_id != self.document_id
                        {
                            return Err(self.error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "Audit3dmFile: the service refusal belongs to another session or document",
                            ));
                        }
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::FileBytes { bytes } => {
                    let path = self.pending_path.clone().unwrap_or_default();
                    self.build_audit_outcome(path, &bytes)
                }
            }
        }
    }

    enum OptionTextParse {
        Option(AuditOptionV1),
        InvalidOption(String),
        NotAnOption,
    }

    fn parse_bool_word(raw: &str) -> Option<bool> {
        let word = raw.trim();
        if word.eq_ignore_ascii_case("yes")
            || word.eq_ignore_ascii_case("true")
            || word.eq_ignore_ascii_case("on")
            || word == "1"
        {
            Some(true)
        } else if word.eq_ignore_ascii_case("no")
            || word.eq_ignore_ascii_case("false")
            || word.eq_ignore_ascii_case("off")
            || word == "0"
        {
            Some(false)
        } else {
            None
        }
    }

    fn parse_option_text(raw: &str) -> OptionTextParse {
        let trimmed = raw.trim();
        if trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed.to_ascii_lowercase().ends_with(".3dm")
        {
            return OptionTextParse::NotAnOption;
        }
        if trimmed.eq_ignore_ascii_case("VerifyCrc") {
            return OptionTextParse::Option(AuditOptionV1::ToggleVerifyCrc);
        }
        if trimmed.eq_ignore_ascii_case("IncludeEmptyTables") {
            return OptionTextParse::Option(AuditOptionV1::ToggleIncludeEmptyTables);
        }
        if trimmed.eq_ignore_ascii_case("ObjectBreakdown") {
            return OptionTextParse::Option(AuditOptionV1::ToggleObjectBreakdown);
        }
        if let Some((key, val)) = trimmed.split_once('=') {
            let key = key.trim();
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return OptionTextParse::NotAnOption;
            }
            if key.eq_ignore_ascii_case("VerifyCrc") {
                return match parse_bool_word(val) {
                    Some(v) => OptionTextParse::Option(AuditOptionV1::VerifyCrc(v)),
                    None => OptionTextParse::InvalidOption(
                        "Audit3dmFile: VerifyCrc expects Yes or No".to_owned(),
                    ),
                };
            }
            if key.eq_ignore_ascii_case("IncludeEmptyTables") {
                return match parse_bool_word(val) {
                    Some(v) => OptionTextParse::Option(AuditOptionV1::IncludeEmptyTables(v)),
                    None => OptionTextParse::InvalidOption(
                        "Audit3dmFile: IncludeEmptyTables expects Yes or No".to_owned(),
                    ),
                };
            }
            if key.eq_ignore_ascii_case("ObjectBreakdown") {
                return match parse_bool_word(val) {
                    Some(v) => OptionTextParse::Option(AuditOptionV1::ObjectBreakdown(v)),
                    None => OptionTextParse::InvalidOption(
                        "Audit3dmFile: ObjectBreakdown expects Yes or No".to_owned(),
                    ),
                };
            }
            let excerpt: String = key.chars().take(64).collect();
            let suffix = if key.chars().count() > 64 { "..." } else { "" };
            return OptionTextParse::InvalidOption(format!(
                "Audit3dmFile: option {excerpt}{suffix} is not supported"
            ));
        }
        OptionTextParse::NotAnOption
    }

    fn correlation_is_valid(correlation: &CorrelationV1) -> bool {
        correlation.session_id != 0
            && correlation.request_id != 0
            && correlation.document_id != [0; 16]
    }

    fn default_actions() -> Vec<ActionV1> {
        vec![
            ActionV1::ChooseFile,
            ActionV1::ToggleVerifyCrc,
            ActionV1::ToggleIncludeEmptyTables,
            ActionV1::ToggleObjectBreakdown,
            ActionV1::Cancel,
        ]
    }

    fn validate_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || correlation.document_id == [0; 16]
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::Correlation,
                "Audit3dmFile: the correlation identity is nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(operand: &OperandRefV1) -> Result<(), ErrorV1> {
        if operand.object_id == [0; 16] {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                None,
                FamilyFieldV1::Operand,
                "Audit3dmFile: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "Audit3dmFile: a component owner identity is nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn operand_records(operands: &[OperandRefV1]) -> Option<usize> {
        let mut records = 0usize;
        for operand in operands {
            records = records.checked_add(1)?;
            if operand.component.is_some() {
                records = records.checked_add(1)?;
            }
        }
        Some(records)
    }

    fn validate_operand_budget(
        operands: &[OperandRefV1],
        correlation: CorrelationV1,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        let records = operand_records(operands).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                field,
                diagnostic,
                false,
            )
        })?;
        if records > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                field,
                diagnostic,
                false,
            ));
        }
        Ok(())
    }

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "Audit3dmFile: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "Audit3dmFile: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "Audit3dmFile: the operand list exceeds the record limit",
        )?;
        for operand in &input.operands {
            validate_operand(operand)?;
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Audit3dmFile: the input frame is not finite",
                    false,
                ));
            }
        }
        match input.family.operation {
            AuditOperationV1::Audit3dmFile => {}
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = event.correlation;
        match &event.value {
            EventValueV1::Parsed(input) => match input {
                ParsedInputV1::Text(text) => {
                    if text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Text,
                            "Audit3dmFile: the text exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::FilePath(path) => {
                    if path.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::FilePath,
                            "Audit3dmFile: the file path exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::FileBytes { path, bytes } => {
                    if path.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::FilePath,
                            "Audit3dmFile: the file path exceeds the text limit",
                            false,
                        ));
                    }
                    if bytes.len() > MAX_PAYLOAD_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::FileBytes,
                            "Audit3dmFile: archive bytes exceed payload limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "Audit3dmFile: the selection exceeds the record limit",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::Point(point) => {
                    if !point.iter().all(|v| v.is_finite()) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::Point,
                            "Audit3dmFile: the point is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Scalar(value) => {
                    if !value.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::Scalar,
                            "Audit3dmFile: the scalar is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Enter | ParsedInputV1::Cancel | ParsedInputV1::Option(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "Audit3dmFile: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::FileBytes { bytes } = &reply.result {
                    if bytes.len() > MAX_PAYLOAD_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::FileBytes,
                            "Audit3dmFile: archive bytes exceed payload limit",
                            false,
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}
