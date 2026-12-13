//! Offline native whole-document mode-swap planning foundation for `HideSwap`
//! and `LockSwap` (Issue `#729`).
//!
//! This module implements the Rust-only `v1` session and immutable plan
//! contract for zero-step whole-document `ObjectMode` swaps:
//!
//! - `HideSwap`: simultaneously maps `Normal -> Hidden` and `Hidden -> Normal`,
//!   leaving `Locked` objects untouched.
//! - `LockSwap`: simultaneously maps `Normal -> Locked` and `Locked -> Normal`,
//!   leaving `Hidden` objects untouched.
//!
//! All decisions are evaluated against one immutable snapshot of
//! `(ObjectIdV1, ObjectModeV1)` records in input order. Display names are
//! non-authoritative annotations only and are never used for object lookup or
//! matching. Non-`Mode` attributes, geometry, layers, groups, and selection are
//! untouched, and `consume_ids` is always empty.
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation**, not a C ABI export,
//! production `CommandId`, document store, or runtime activation. Production
//! host dispatch remains in Python until separately qualified activation.
//!
//! # OURS Compatibility Choices
//!
//! - The V1 resource limits (`MAX_RECORDS`, `MAX_OUTPUT_INSTANCES`,
//!   `MAX_TEXT_BYTES`, `MAX_AGGREGATE_PAYLOAD_BYTES`) are OURS bounds, not
//!   reference CAD application limits.
//! - The empty-swap diagnostic messages on [`v1::FamilyNoChangeV1::message`]
//!   are OURS wording carried from `narwhal3d/commands.py`.

pub mod v1 {
    use std::collections::BTreeSet;

    /// Version 1 of the offline mode-swap Rust API contract.
    pub const SCHEMA_VERSION: u32 = 1;

    /// OURS V1 bound: maximum total records across nested operand, component,
    /// object, consume, and patch lists.
    pub const MAX_RECORDS: usize = 65_536;

    /// OURS V1 bound: maximum planned output patch instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS V1 bound: maximum UTF-8 byte length of any single text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;

    /// OURS V1 bound: maximum aggregate text/blob/token payload bytes.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// Fixed 3D coordinate triple.
    pub type Point3 = [f64; 3];

    /// Non-nil 16-byte stable object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil 16-byte stable document identifier.
    pub type DocumentIdV1 = [u8; 16];

    const NIL_ID: [u8; 16] = [0u8; 16];

    /// Caller-supplied session-local correlation metadata.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: DocumentIdV1,
        pub document_revision: u64,
    }

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Stable reference to a sub-object component.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable reference to a document operand by ID and revision.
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

    /// Document object display/lock mode.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ObjectModeV1 {
        Normal,
        Hidden,
        Locked,
    }

    /// Which two-state mode swap operation to plan.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ModeSwapOperationV1 {
        HideSwap,
        LockSwap,
    }

    /// Immutable document object fact evaluated during mode-swap planning.
    ///
    /// `display_name` is a non-authoritative annotation only; planning never
    /// resolves or deduplicates objects by display name.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct DocumentObjectFactV1 {
        pub id: ObjectIdV1,
        pub mode: ObjectModeV1,
        pub display_name: String,
    }

    /// Family-specific input payload for `HideSwap` / `LockSwap`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: ModeSwapOperationV1,
        pub objects: Vec<DocumentObjectFactV1>,
    }

    /// Complete initial input snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed interactive input variants for [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
    }

    /// Family service kind (constructible refusal control only; no service
    /// requests are ever issued by mode swaps).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        NoService,
    }

    /// Correlation metadata for a service request or reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: DocumentIdV1,
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Family service request variant (constructible refusal control only).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        NoService,
    }

    /// Family service reply payload (constructible refusal control only).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        Unsolicited,
    }

    /// Versioned service request envelope (never emitted by mode swaps).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Versioned service reply envelope (constructible refusal control only).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Event payload variants for [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// Versioned event delivered to [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Family prompt enum (zero-step commands never prompt).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        None,
    }

    /// Family session action enum (mode swaps declare no session actions).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        None,
    }

    /// Typed reason for a zero-change mode-swap outcome.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoVisibleOrHiddenObjects,
        NoUnlockedOrLockedObjects,
    }

    impl FamilyNoChangeV1 {
        /// OURS empty-swap status text matching `narwhal3d/commands.py`.
        pub const fn message(self) -> &'static str {
            match self {
                Self::NoVisibleOrHiddenObjects => "No visible or hidden objects to swap.",
                Self::NoUnlockedOrLockedObjects => "No unlocked or locked objects to swap.",
            }
        }
    }

    /// History-recording intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Single object `Mode` transition planned from the immutable old snapshot.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ModePatchV1 {
        pub id: ObjectIdV1,
        pub expected_old_mode: ObjectModeV1,
        pub new_mode: ObjectModeV1,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        ModeSwap {
            operation: ModeSwapOperationV1,
            patches: Vec<ModePatchV1>,
        },
    }

    /// Complete immutable mode-swap plan intent.
    ///
    /// Whole-document mode swaps carry their authoritative object IDs and
    /// expected old modes in `family` (`ModePatchV1`), keep `expected_operands`
    /// and `consume_ids` empty (no deletion), and record
    /// `HistoryIntentV1::ExistingSingleRecordOnApply`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectIdV1>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    /// Typed error codes for the V1 contract.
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
        UnexpectedInput,
    }

    /// Typed field locator for [`ErrorV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        Operands,
        Frame,
        Objects,
        DisplayName,
        Event,
        ServiceReply,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Patches,
    }

    /// Structured V1 error value.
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
                schema_version: SCHEMA_VERSION,
                code,
                correlation,
                field,
                diagnostic: diagnostic.into(),
                retryable,
            }
        }
    }

    /// Typed session transition outcome.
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

    /// Callable offline V1 session for `HideSwap` and `LockSwap`.
    ///
    /// Both commands are zero-step and document-driven: [`Session::begin`]
    /// validates the complete input snapshot and finishes immediately with
    /// [`StepOutcomeV1::Ready`] or [`StepOutcomeV1::NoChange`]. Every
    /// subsequent [`Session::feed`] returns [`ErrorCodeV1::AlreadyComplete`]
    /// without re-emitting or withdrawing the immutable plan.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Session {
        correlation: CorrelationV1,
        operation: ModeSwapOperationV1,
        last_accepted_request_id: u64,
        closed: bool,
    }

    impl Session {
        /// Validates the full initial snapshot and computes the simultaneous
        /// whole-document mode-swap plan.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_schema_version(input.schema_version, Some(input.correlation))?;
            validate_begin_correlation(input.correlation)?;

            if let Some(frame) = input.frame {
                validate_frame(frame, input.correlation)?;
            }

            let mut total_records: usize = 0;
            validate_operands(&input.operands, input.correlation, &mut total_records)?;

            total_records = total_records
                .checked_add(input.family.objects.len())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(input.correlation),
                        FamilyFieldV1::Objects,
                        "object record count overflowed",
                        false,
                    )
                })?;
            if total_records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(input.correlation),
                    FamilyFieldV1::Objects,
                    format!("total record count {total_records} exceeds limit {MAX_RECORDS}"),
                    false,
                ));
            }

            let mut seen_ids = BTreeSet::new();
            let mut aggregate_bytes: usize = 0;
            for obj in &input.family.objects {
                if obj.id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        Some(input.correlation),
                        FamilyFieldV1::Objects,
                        "document object id must be non-nil",
                        false,
                    ));
                }
                if obj.display_name.len() > MAX_TEXT_BYTES {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(input.correlation),
                        FamilyFieldV1::DisplayName,
                        format!(
                            "display_name length {} exceeds limit {MAX_TEXT_BYTES}",
                            obj.display_name.len()
                        ),
                        false,
                    ));
                }
                aggregate_bytes = aggregate_bytes
                    .checked_add(obj.display_name.len())
                    .ok_or_else(|| {
                        ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(input.correlation),
                            FamilyFieldV1::DisplayName,
                            "aggregate payload size overflowed",
                            false,
                        )
                    })?;
                if aggregate_bytes > MAX_AGGREGATE_PAYLOAD_BYTES {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(input.correlation),
                        FamilyFieldV1::DisplayName,
                        format!(
                            "aggregate payload size {aggregate_bytes} exceeds limit {MAX_AGGREGATE_PAYLOAD_BYTES}"
                        ),
                        false,
                    ));
                }
                if !seen_ids.insert(obj.id) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        Some(input.correlation),
                        FamilyFieldV1::Objects,
                        "duplicate document object id in snapshot",
                        false,
                    ));
                }
            }

            let operation = input.family.operation;
            let mut patches = Vec::new();
            for obj in &input.family.objects {
                if let Some(new_mode) = target_mode(operation, obj.mode) {
                    patches.push(ModePatchV1 {
                        id: obj.id,
                        expected_old_mode: obj.mode,
                        new_mode,
                    });
                }
            }

            if patches.len() > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(input.correlation),
                    FamilyFieldV1::Patches,
                    format!(
                        "planned patch count {} exceeds limit {MAX_OUTPUT_INSTANCES}",
                        patches.len()
                    ),
                    false,
                ));
            }

            let outcome = if patches.is_empty() {
                let reason = match operation {
                    ModeSwapOperationV1::HideSwap => FamilyNoChangeV1::NoVisibleOrHiddenObjects,
                    ModeSwapOperationV1::LockSwap => FamilyNoChangeV1::NoUnlockedOrLockedObjects,
                };
                StepOutcomeV1::NoChange { reason }
            } else {
                let plan = PlanV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: input.correlation,
                    expected_operands: Vec::new(),
                    consume_ids: Vec::new(),
                    history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                    family: FamilyPlanV1::ModeSwap { operation, patches },
                };
                plan.validate()?;
                StepOutcomeV1::Ready { plan }
            };

            let session = Self {
                correlation: input.correlation,
                operation,
                last_accepted_request_id: input.correlation.request_id,
                closed: true,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation: input.correlation,
                outcome,
            };
            Ok((session, step))
        }

        /// Feeds a subsequent event to the session.
        ///
        /// Closed sessions are checked first: because `HideSwap` and `LockSwap`
        /// finish in [`Session::begin`], every `feed` call returns
        /// [`ErrorCodeV1::AlreadyComplete`] without mutating session state or
        /// advancing the request watermark.
        pub fn feed(&mut self, _event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.closed {
                return Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.correlation),
                    FamilyFieldV1::Event,
                    "mode swap session is already complete",
                    false,
                ));
            }

            // Unreachable for zero-step mode swaps; fail closed without panic.
            Err(ErrorV1::new(
                ErrorCodeV1::AlreadyComplete,
                Some(self.correlation),
                FamilyFieldV1::Event,
                "mode swap session is already complete",
                false,
            ))
        }

        /// Returns `true` when the session has reached a terminal outcome.
        pub const fn is_closed(&self) -> bool {
            self.closed
        }

        /// Returns the session's immutable initial correlation.
        pub const fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Returns the last accepted request ID watermark.
        pub const fn last_accepted_request_id(&self) -> u64 {
            self.last_accepted_request_id
        }

        /// Returns the mode-swap operation owned by this session.
        pub const fn operation(&self) -> ModeSwapOperationV1 {
            self.operation
        }
    }

    impl PlanV1 {
        /// Validates structural, version, identity, and bound invariants of
        /// this immutable plan.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            validate_schema_version(self.schema_version, Some(self.correlation))?;
            validate_identity(self.correlation)?;
            if self.correlation.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::RequestId,
                    "plan request_id must be nonzero",
                    false,
                ));
            }

            let mut total_records: usize = 0;
            validate_operands(
                &self.expected_operands,
                self.correlation,
                &mut total_records,
            )?;

            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::ConsumeIds,
                    "mode swap plans must have empty consume_ids",
                    false,
                ));
            }

            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::HistoryIntent,
                    "non-empty mode swap plan must use ExistingSingleRecordOnApply",
                    false,
                ));
            }

            let FamilyPlanV1::ModeSwap { operation, patches } = &self.family;
            if patches.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::Patches,
                    "mode swap plan must contain at least one patch (empty swaps emit NoChange)",
                    false,
                ));
            }
            if patches.len() > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Patches,
                    format!(
                        "planned patch count {} exceeds limit {MAX_OUTPUT_INSTANCES}",
                        patches.len()
                    ),
                    false,
                ));
            }
            total_records = total_records.checked_add(patches.len()).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Patches,
                    "plan record count overflowed",
                    false,
                )
            })?;
            if total_records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    format!("plan record count {total_records} exceeds limit {MAX_RECORDS}"),
                    false,
                ));
            }

            let mut seen_ids = BTreeSet::new();
            for patch in patches {
                if patch.id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        Some(self.correlation),
                        FamilyFieldV1::Patches,
                        "mode patch id must be non-nil",
                        false,
                    ));
                }
                if !seen_ids.insert(patch.id) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        Some(self.correlation),
                        FamilyFieldV1::Patches,
                        "duplicate object id in mode swap plan patches",
                        false,
                    ));
                }
                if target_mode(*operation, patch.expected_old_mode) != Some(patch.new_mode) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        Some(self.correlation),
                        FamilyFieldV1::Patches,
                        format!(
                            "mode patch {:?} -> {:?} is invalid for {:?}",
                            patch.expected_old_mode, patch.new_mode, operation
                        ),
                        false,
                    ));
                }
            }

            Ok(())
        }
    }

    /// Simultaneous old-state transition rule for `HideSwap` and `LockSwap`.
    fn target_mode(operation: ModeSwapOperationV1, current: ObjectModeV1) -> Option<ObjectModeV1> {
        match (operation, current) {
            (ModeSwapOperationV1::HideSwap, ObjectModeV1::Normal) => Some(ObjectModeV1::Hidden),
            (ModeSwapOperationV1::HideSwap, ObjectModeV1::Hidden) => Some(ObjectModeV1::Normal),
            (ModeSwapOperationV1::HideSwap, ObjectModeV1::Locked) => None,
            (ModeSwapOperationV1::LockSwap, ObjectModeV1::Normal) => Some(ObjectModeV1::Locked),
            (ModeSwapOperationV1::LockSwap, ObjectModeV1::Locked) => Some(ObjectModeV1::Normal),
            (ModeSwapOperationV1::LockSwap, ObjectModeV1::Hidden) => None,
        }
    }

    fn validate_schema_version(
        version: u32,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                correlation,
                FamilyFieldV1::SchemaVersion,
                format!("unsupported schema_version {version}; expected {SCHEMA_VERSION}"),
                false,
            ));
        }
        Ok(())
    }

    fn validate_identity(correlation: CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(correlation),
                FamilyFieldV1::SessionId,
                "session_id must be nonzero",
                false,
            ));
        }
        if correlation.document_id == NIL_ID {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(correlation),
                FamilyFieldV1::DocumentId,
                "document_id must be non-nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_begin_correlation(correlation: CorrelationV1) -> Result<(), ErrorV1> {
        validate_identity(correlation)?;
        if correlation.request_id == 0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(correlation),
                FamilyFieldV1::RequestId,
                "begin request_id must be 1",
                false,
            ));
        }
        if correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(correlation),
                FamilyFieldV1::RequestId,
                format!("begin request_id must be 1, got {}", correlation.request_id),
                false,
            ));
        }
        Ok(())
    }

    fn validate_frame(frame: CPlaneFrameV1, correlation: CorrelationV1) -> Result<(), ErrorV1> {
        let coords = [frame.origin, frame.x_axis, frame.y_axis, frame.z_axis];
        if !coords.iter().flatten().all(|v| v.is_finite()) {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(correlation),
                FamilyFieldV1::Frame,
                "cplane frame contains non-finite coordinate",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        correlation: CorrelationV1,
        total_records: &mut usize,
    ) -> Result<(), ErrorV1> {
        *total_records = total_records.checked_add(operands.len()).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                FamilyFieldV1::Operands,
                "operand record count overflowed",
                false,
            )
        })?;
        if *total_records > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                FamilyFieldV1::Operands,
                format!("total record count {total_records} exceeds limit {MAX_RECORDS}"),
                false,
            ));
        }
        for op in operands {
            if op.object_id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(correlation),
                    FamilyFieldV1::Operands,
                    "operand object_id must be non-nil",
                    false,
                ));
            }
            if let Some(component) = op.component {
                *total_records = total_records.checked_add(1).ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Operands,
                        "component record count overflowed",
                        false,
                    )
                })?;
                if *total_records > MAX_RECORDS {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Operands,
                        format!("total record count {total_records} exceeds limit {MAX_RECORDS}"),
                        false,
                    ));
                }
                if component.owner_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        Some(correlation),
                        FamilyFieldV1::Operands,
                        "component owner_id must be non-nil",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }
}
