//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `DimCurveLength` command-state and request planning (Issue #956).
//!
//! Annotates the exact arc length of a selected curve or solid edge as a live
//! field in text (`Type=Text`) or a leader (`Type=Leader`), computing the exact
//! unrounded `f64` length through `narwhal_pure_core::dim_curve_length`
//! (which reuses `arclength.rs` quadrature and ignores any attached display
//! proxy polyline).
//!
//! This module is a Rust-only V1 library contract following the offline
//! `other_commands/tube.rs` pattern. It is not a runtime C ABI export,
//! production `CommandId`, or host document mutation route.
//!
//! # State machine
//!
//! ```text
//! SelectCurveOrEdge -> [AwaitService(ResolveCurveGeometry)] ->
//!   TextPoint -> Ready
//!   LeaderArrowPoint -> LeaderNextPoint (1..* points) -> Enter -> Ready
//! ```
//!
//! - Options (`Type=Leader|Text`, `AnnotationStyle`) persist in session state.
//! - `Cancel` at any prompt (or `Enter` before committing) returns `Cancelled`
//!   with no document changes (`HistoryIntentV1::NoNewRecord` / no plan).
//! - Completion emits one `PlanV1` with `HistoryIntentV1::ExistingSingleRecordOnApply`
//!   containing the resolved `CurveLengthField` (one live-field annotation in
//!   one Undo step).

pub mod v1 {
    use narwhal_pure_core::dim_curve_length::{
        exact_target_length, validate_target_match, AnnotationPlacement, AnnotationStyleSpec,
        CurveLengthField, CurveTarget, CurveTargetRef, DimCurveLengthType, MAX_LEADER_POINTS,
    };

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// Maximum total records across nested operand/plan lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// Maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// Maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;

    /// A world point in model units.
    pub type Point3 = [f64; 3];
    /// A stable 16-byte object identity. All-zero is nil and invalid.
    pub type ObjectIdV1 = [u8; 16];

    /// Which sub-object of an owner a component reference names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// A typed sub-object reference: owner identity, kind, occurrence, and revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// An object (or one edge component of it) at an exact revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    impl OperandRefV1 {
        /// Convert this command operand into the pure-core `CurveTargetRef`.
        pub fn to_target_ref(&self) -> CurveTargetRef {
            match &self.component {
                Some(comp) => CurveTargetRef::master_edge(comp.owner_id, comp.occurrence),
                None => CurveTargetRef::curve(self.object_id),
            }
        }
    }

    /// A captured construction plane.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }
    }

    /// Session-local identity for one event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error codes for `DimCurveLength`.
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
        InvalidSelection,
        InvalidCurveGeometry,
        InvalidPlacement,
        InvalidStyle,
        TargetMismatch,
    }

    /// Which typed field an error concerns.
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
        Selection,
        Point,
        LeaderPoints,
        Option,
        Text,
        AnnotationStyle,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Family,
    }

    /// A typed, bounded error.
    #[derive(Clone, Debug, PartialEq)]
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
                correlation,
                field,
                diagnostic: diagnostic.to_owned(),
                retryable,
            }
        }

        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "DimCurveLength: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "DimCurveLength: the error diagnostic exceeds the text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// The operation this family implements.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimCurveLengthOperationV1 {
        DimCurveLength,
    }

    /// Persistent session options for `DimCurveLength`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct DimCurveLengthOptionsV1 {
        pub placement_type: DimCurveLengthType,
        pub annotation_style: AnnotationStyleSpec,
    }

    impl Default for DimCurveLengthOptionsV1 {
        fn default() -> Self {
            Self {
                placement_type: DimCurveLengthType::Leader,
                annotation_style: AnnotationStyleSpec::default(),
            }
        }
    }

    impl DimCurveLengthOptionsV1 {
        pub fn validate(&self) -> Result<(), ErrorV1> {
            self.annotation_style.validate().map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::InvalidStyle,
                    None,
                    FamilyFieldV1::AnnotationStyle,
                    "DimCurveLength: invalid annotation style",
                    false,
                )
            })
        }
    }

    /// Options that can be changed interactively during the session.
    #[derive(Clone, Debug, PartialEq)]
    pub enum DimCurveLengthOptionV1 {
        Type(DimCurveLengthType),
        AnnotationStyle(String),
        AnnotationStyleSpec(AnnotationStyleSpec),
    }

    /// Family half of the initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: DimCurveLengthOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: DimCurveLengthOptionsV1,
    }

    /// Complete initial snapshot validated before creating a session.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed user input for one step.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Text(String),
        Select(Vec<OperandRefV1>),
        SelectCurve {
            operand: OperandRefV1,
            target: CurveTarget,
        },
        Option(DimCurveLengthOptionV1),
    }

    /// A typed service refusal.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Service request emitted when an operand ID needs its exact curve/edge geometry resolved.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveCurveGeometry { operand: OperandRefV1 },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveCurveGeometry { .. } => FamilyServiceKindV1::ResolveCurveGeometry,
            }
        }
    }

    /// Service result carrying the exact curve/edge target.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        CurveGeometryResolved { target: CurveTarget },
        NamedRefusal(NamedRefusal),
    }

    /// Which service a correlation names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveCurveGeometry,
    }

    /// Identity of one outstanding service exchange.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// A bounded service request.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// A bounded service reply.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Value of one event fed to the session.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// One bounded event.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Session-declared UI option actions.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        SetTypeLeader,
        SetTypeText,
        SetAnnotationStyle,
    }

    /// Prompt the session is waiting on.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectCurveOrEdge,
        TextPoint,
        LeaderArrowPoint,
        LeaderNextPoint,
    }

    impl FamilyPromptV1 {
        pub fn text(self) -> &'static str {
            match self {
                Self::SelectCurveOrEdge => "Select curve or edge to dimension:",
                Self::TextPoint => "Text point:",
                Self::LeaderArrowPoint => "First leader point:",
                Self::LeaderNextPoint => "Next leader point (Enter when done):",
            }
        }
    }

    /// Why an accepted event produced no change.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Typed outcome of one step.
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

    /// One reply step.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Undo intent of a plan.
    /// `ExistingSingleRecordOnApply` commits the live-field annotation in one Undo step;
    /// `NoNewRecord` indicates no Undo record is created.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// How the planned annotation is produced.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimCurveLengthProducerV1 {
        ExactLiveCurveLengthField,
    }

    /// Family-specific plan payload carrying the resolved live-field annotation.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        DimCurveLength {
            field: CurveLengthField,
            style: AnnotationStyleSpec,
            placement_type: DimCurveLengthType,
            producer: DimCurveLengthProducerV1,
        },
    }

    /// Immutable execution plan ready to commit in one Undo step.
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
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "DimCurveLength: unsupported plan schema version",
                    false,
                ));
            }
            let correlation = Some(self.correlation);
            validate_identity(&self.correlation)?;
            let operands = operand_records(&self.expected_operands).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimCurveLength: the plan record count overflows",
                    false,
                )
            })?;
            let records = operands
                .checked_add(self.consume_ids.len())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DimCurveLength: the plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimCurveLength: the plan exceeds the record limit",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "DimCurveLength: linked curve operands must not be consumed",
                    false,
                ));
            }
            if self.expected_operands.len() != 1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidSelection,
                    correlation,
                    FamilyFieldV1::Operand,
                    "DimCurveLength: expected exactly one linked curve or edge operand",
                    false,
                ));
            }
            for operand in &self.expected_operands {
                validate_curve_or_edge_operand(operand, correlation)?;
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::HistoryIntent,
                    "DimCurveLength: creation plan must use ExistingSingleRecordOnApply",
                    false,
                ));
            }
            match &self.family {
                FamilyPlanV1::DimCurveLength {
                    field,
                    style,
                    placement_type,
                    producer: _,
                } => {
                    field.validate().map_err(|_| {
                        ErrorV1::new(
                            ErrorCodeV1::InvalidPlacement,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimCurveLength: invalid live curve-length field in plan",
                            false,
                        )
                    })?;
                    style.validate().map_err(|_| {
                        ErrorV1::new(
                            ErrorCodeV1::InvalidStyle,
                            correlation,
                            FamilyFieldV1::AnnotationStyle,
                            "DimCurveLength: invalid annotation style in plan",
                            false,
                        )
                    })?;
                    if field.style() != style {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidStyle,
                            correlation,
                            FamilyFieldV1::AnnotationStyle,
                            "DimCurveLength: plan style disagrees with field style",
                            false,
                        ));
                    }
                    if field.placement_type() != *placement_type {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidPlacement,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimCurveLength: placement type disagrees with field placement",
                            false,
                        ));
                    }
                    if field.exact_length().is_none() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidCurveGeometry,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimCurveLength: plan field must carry a resolved exact length",
                            false,
                        ));
                    }
                    let Some(op) = self.expected_operands.first() else {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidSelection,
                            correlation,
                            FamilyFieldV1::Operand,
                            "DimCurveLength: missing expected operand",
                            false,
                        ));
                    };
                    if *field.target() != op.to_target_ref() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            correlation,
                            FamilyFieldV1::Operand,
                            "DimCurveLength: field target does not match selected operand",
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
        SelectCurveOrEdge,
        Service,
        TextPoint,
        LeaderArrowPoint,
        LeaderNextPoint,
        Closed,
    }

    /// One independent `DimCurveLength` session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        _frame: CPlaneFrameV1,
        options: DimCurveLengthOptionsV1,
        selected_operand: Option<OperandRefV1>,
        selected_target: Option<CurveTarget>,
        measured_length: Option<f64>,
        resolved_revision: Option<u64>,
        leader_points: Vec<Point3>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate the initial snapshot and begin at Prompt 1 (or resolve a single preselected curve).
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let mut session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                _frame: input.family.cplane,
                options: input.family.options,
                selected_operand: None,
                selected_target: None,
                measured_length: None,
                resolved_revision: None,
                leader_points: Vec::new(),
                stage: StageV1::SelectCurveOrEdge,
                pending: None,
                next_service_id: 1,
            };
            let outcome = if let Some(preselected) = input.operands.first().cloned() {
                session.request_curve_geometry(preselected)?
            } else {
                StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::SelectCurveOrEdge,
                    diagnostic: None,
                    actions: default_actions(),
                }
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome,
            };
            Ok((session, step))
        }

        /// The prompt the session is currently waiting on, if any.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectCurveOrEdge => Some(FamilyPromptV1::SelectCurveOrEdge),
                StageV1::TextPoint => Some(FamilyPromptV1::TextPoint),
                StageV1::LeaderArrowPoint => Some(FamilyPromptV1::LeaderArrowPoint),
                StageV1::LeaderNextPoint => Some(FamilyPromptV1::LeaderNextPoint),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// Persistent session options (`Type` and `AnnotationStyle`).
        pub fn options(&self) -> &DimCurveLengthOptionsV1 {
            &self.options
        }

        /// True once the session has completed, been cancelled, or refused terminally.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Outstanding service request if waiting on geometry resolution.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Selected curve or edge operand, once chosen.
        pub fn selected_operand(&self) -> Option<&OperandRefV1> {
            self.selected_operand.as_ref()
        }

        /// Exact unrounded `f64` arc length computed for the selected curve, once resolved.
        pub fn measured_length(&self) -> Option<f64> {
            self.measured_length
        }

        /// Accumulated leader points so far.
        pub fn leader_points(&self) -> &[Point3] {
            &self.leader_points
        }

        /// Progress the session by one event. On `Err`, session state is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "DimCurveLength: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "DimCurveLength: unsupported event schema version",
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

        fn retry_at(
            &self,
            prompt: FamilyPromptV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt,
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

        fn retry(
            &self,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::SelectCurveOrEdge);
            self.retry_at(prompt, code, field, diagnostic)
        }

        fn await_current(&self) -> StepOutcomeV1 {
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::SelectCurveOrEdge);
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: None,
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
                    "DimCurveLength: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "DimCurveLength: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimCurveLength: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimCurveLength: the request was already accepted",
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
                    "DimCurveLength: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn request_curve_geometry(
            &mut self,
            operand: OperandRefV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "DimCurveLength: the service request counter is exhausted",
                )
            })?;
            self.selected_operand = Some(operand.clone());
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ResolveCurveGeometry,
                },
                request: FamilyServiceRequestV1::ResolveCurveGeometry { operand },
            };
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn clear_resolved_selection(&mut self) {
            self.selected_operand = None;
            self.selected_target = None;
            self.measured_length = None;
            self.resolved_revision = None;
            self.leader_points.clear();
            self.pending = None;
            self.stage = StageV1::SelectCurveOrEdge;
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::Service {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "DimCurveLength: a service reply is required",
                    )),
                };
            }
            if matches!(input, ParsedInputV1::Cancel) {
                return Ok(StepOutcomeV1::Cancelled);
            }
            let is_stale_measurement = matches!(
                self.stage,
                StageV1::TextPoint | StageV1::LeaderArrowPoint | StageV1::LeaderNextPoint
            ) && self
                .resolved_revision
                .is_some_and(|rev| self.revision > rev);
            if let ParsedInputV1::Option(option) = input {
                let outcome = self.apply_option(option);
                if is_stale_measurement {
                    self.clear_resolved_selection();
                    return Ok(self.retry_at(
                        FamilyPromptV1::SelectCurveOrEdge,
                        ErrorCodeV1::StaleRevision,
                        FamilyFieldV1::DocumentRevision,
                        "DimCurveLength: document changed after curve measurement; reselect curve or edge",
                    ));
                }
                return Ok(outcome);
            }
            if let ParsedInputV1::Text(ref text) = input {
                if let Some(option) = parse_text_option(text) {
                    let outcome = self.apply_option(option);
                    if is_stale_measurement {
                        self.clear_resolved_selection();
                        return Ok(self.retry_at(
                            FamilyPromptV1::SelectCurveOrEdge,
                            ErrorCodeV1::StaleRevision,
                            FamilyFieldV1::DocumentRevision,
                            "DimCurveLength: document changed after curve measurement; reselect curve or edge",
                        ));
                    }
                    return Ok(outcome);
                }
            }
            if is_stale_measurement {
                self.clear_resolved_selection();
                return Ok(self.retry_at(
                    FamilyPromptV1::SelectCurveOrEdge,
                    ErrorCodeV1::StaleRevision,
                    FamilyFieldV1::DocumentRevision,
                    "DimCurveLength: document changed after curve measurement; reselect curve or edge",
                ));
            }
            match input {
                ParsedInputV1::Cancel | ParsedInputV1::Option(_) => unreachable!(),
                ParsedInputV1::Enter => self.handle_enter(),
                ParsedInputV1::Text(text) => Ok(self.handle_text(&text)),
                ParsedInputV1::Select(operands) => self.handle_select(operands),
                ParsedInputV1::SelectCurve { operand, target } => {
                    self.handle_select_curve(operand, target)
                }
                ParsedInputV1::Point(point) => self.handle_point(point),
            }
        }

        fn handle_enter(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::SelectCurveOrEdge | StageV1::TextPoint | StageV1::LeaderArrowPoint => {
                    Ok(StepOutcomeV1::Cancelled)
                }
                StageV1::LeaderNextPoint => {
                    if self.leader_points.len() < 2 {
                        return Ok(self.retry_at(
                            FamilyPromptV1::LeaderNextPoint,
                            ErrorCodeV1::InvalidPlacement,
                            FamilyFieldV1::LeaderPoints,
                            "DimCurveLength: pick at least one further leader point before Enter",
                        ));
                    }
                    let placement = AnnotationPlacement::Leader {
                        points: self.leader_points.clone(),
                    };
                    self.build_ready_plan(placement)
                }
                StageV1::Service | StageV1::Closed => Ok(StepOutcomeV1::Cancelled),
            }
        }

        fn apply_option(&mut self, option: DimCurveLengthOptionV1) -> StepOutcomeV1 {
            match option {
                DimCurveLengthOptionV1::Type(placement_type) => {
                    self.options.placement_type = placement_type;
                    match self.stage {
                        StageV1::TextPoint
                        | StageV1::LeaderArrowPoint
                        | StageV1::LeaderNextPoint => match placement_type {
                            DimCurveLengthType::Text => {
                                self.leader_points.clear();
                                self.stage = StageV1::TextPoint;
                            }
                            DimCurveLengthType::Leader => {
                                if self.stage == StageV1::TextPoint {
                                    self.leader_points.clear();
                                    self.stage = StageV1::LeaderArrowPoint;
                                }
                            }
                        },
                        StageV1::SelectCurveOrEdge | StageV1::Service | StageV1::Closed => {}
                    }
                    self.await_current()
                }
                DimCurveLengthOptionV1::AnnotationStyle(name) => {
                    let trimmed = name.trim();
                    if trimmed.is_empty() || trimmed.len() > MAX_TEXT_BYTES {
                        return self.retry(
                            ErrorCodeV1::InvalidStyle,
                            FamilyFieldV1::AnnotationStyle,
                            "DimCurveLength: annotation style name must be non-empty",
                        );
                    }
                    self.options.annotation_style.style_name = trimmed.to_owned();
                    self.await_current()
                }
                DimCurveLengthOptionV1::AnnotationStyleSpec(spec) => {
                    if spec.validate().is_err() {
                        return self.retry(
                            ErrorCodeV1::InvalidStyle,
                            FamilyFieldV1::AnnotationStyle,
                            "DimCurveLength: invalid annotation style specification",
                        );
                    }
                    self.options.annotation_style = spec;
                    self.await_current()
                }
            }
        }

        fn handle_text(&mut self, text: &str) -> StepOutcomeV1 {
            if let Some(option) = parse_text_option(text) {
                return self.apply_option(option);
            }
            self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "DimCurveLength: unrecognized option or text at this prompt",
            )
        }

        fn handle_select(&mut self, operands: Vec<OperandRefV1>) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::SelectCurveOrEdge {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DimCurveLength: curve or edge selection is already complete",
                ));
            }
            if operands.len() != 1 {
                return Ok(self.retry_at(
                    FamilyPromptV1::SelectCurveOrEdge,
                    ErrorCodeV1::InvalidSelection,
                    FamilyFieldV1::Selection,
                    "DimCurveLength: select exactly one curve or edge",
                ));
            }
            let Some(operand) = operands.into_iter().next() else {
                return Ok(self.retry_at(
                    FamilyPromptV1::SelectCurveOrEdge,
                    ErrorCodeV1::InvalidSelection,
                    FamilyFieldV1::Selection,
                    "DimCurveLength: select exactly one curve or edge",
                ));
            };
            validate_curve_or_edge_operand(&operand, Some(self.correlation))?;
            self.request_curve_geometry(operand)
        }

        fn handle_select_curve(
            &mut self,
            operand: OperandRefV1,
            target: CurveTarget,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::SelectCurveOrEdge {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DimCurveLength: curve or edge selection is already complete",
                ));
            }
            validate_curve_or_edge_operand(&operand, Some(self.correlation))?;
            self.accept_resolved_curve(operand, target, ErrorCodeV1::InvalidCurveGeometry)
        }

        fn accept_resolved_curve(
            &mut self,
            operand: OperandRefV1,
            target: CurveTarget,
            mismatch_code: ErrorCodeV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let target_ref = operand.to_target_ref();
            validate_target_match(&target_ref, &target).map_err(|err| {
                self.error(
                    mismatch_code,
                    Some(self.correlation),
                    FamilyFieldV1::Operand,
                    &format!("DimCurveLength: target identity mismatch: {err}"),
                )
            })?;
            let exact_length = exact_target_length(&target).map_err(|err| {
                self.error(
                    ErrorCodeV1::InvalidCurveGeometry,
                    Some(self.correlation),
                    FamilyFieldV1::Operand,
                    &format!("DimCurveLength: invalid curve geometry: {err}"),
                )
            })?;
            self.selected_operand = Some(operand);
            self.selected_target = Some(target);
            self.measured_length = Some(exact_length);
            self.resolved_revision = Some(self.revision);
            self.leader_points.clear();
            self.stage = match self.options.placement_type {
                DimCurveLengthType::Text => StageV1::TextPoint,
                DimCurveLengthType::Leader => StageV1::LeaderArrowPoint,
            };
            Ok(self.await_current())
        }

        fn handle_point(&mut self, point: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            if !point.iter().all(|v| v.is_finite()) {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Point,
                    "DimCurveLength: point coordinates must be finite",
                ));
            }
            match self.stage {
                StageV1::SelectCurveOrEdge => Ok(self.retry_at(
                    FamilyPromptV1::SelectCurveOrEdge,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DimCurveLength: select a curve or edge before picking placement points",
                )),
                StageV1::TextPoint => {
                    let placement = AnnotationPlacement::Text { position: point };
                    self.build_ready_plan(placement)
                }
                StageV1::LeaderArrowPoint => {
                    self.leader_points.clear();
                    self.leader_points.push(point);
                    self.stage = StageV1::LeaderNextPoint;
                    Ok(self.await_current())
                }
                StageV1::LeaderNextPoint => {
                    if self.leader_points.len() >= MAX_LEADER_POINTS {
                        return Err(self.error(
                            ErrorCodeV1::LimitExceeded,
                            Some(self.correlation),
                            FamilyFieldV1::LeaderPoints,
                            "DimCurveLength: leader point count exceeds the limit",
                        ));
                    }
                    if let Some(&prev) = self.leader_points.last() {
                        if narwhal_pure_core::python_norm::dist3(prev, point) <= 1e-12 {
                            return Ok(self.retry_at(
                                FamilyPromptV1::LeaderNextPoint,
                                ErrorCodeV1::InvalidPlacement,
                                FamilyFieldV1::LeaderPoints,
                                "DimCurveLength: leader point coincides with previous point",
                            ));
                        }
                    }
                    self.leader_points.push(point);
                    Ok(self.await_current())
                }
                StageV1::Service | StageV1::Closed => Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "DimCurveLength: session cannot accept points in this stage",
                )),
            }
        }

        fn build_ready_plan(
            &self,
            placement: AnnotationPlacement,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(operand) = self.selected_operand.clone() else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Operand,
                    "DimCurveLength: no curve or edge has been selected",
                ));
            };
            let Some(target) = self.selected_target.as_ref() else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Operand,
                    "DimCurveLength: curve geometry has not been resolved",
                ));
            };
            let field = CurveLengthField::from_target(
                operand.to_target_ref(),
                self.options.annotation_style.clone(),
                placement,
                target,
            )
            .map_err(|err| {
                self.error(
                    ErrorCodeV1::InvalidPlacement,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    &format!("DimCurveLength: failed to construct live field: {err}"),
                )
            })?;
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands: vec![operand],
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::DimCurveLength {
                    field,
                    style: self.options.annotation_style.clone(),
                    placement_type: self.options.placement_type,
                    producer: DimCurveLengthProducerV1::ExactLiveCurveLengthField,
                },
            };
            plan.validate()?;
            Ok(StepOutcomeV1::Ready { plan })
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
                    "DimCurveLength: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "DimCurveLength: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "DimCurveLength: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "DimCurveLength: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "DimCurveLength: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "DimCurveLength: the service reply has the wrong kind",
                ));
            }
            if event.document_revision != request.correlation.base_revision {
                self.clear_resolved_selection();
                return Ok(self.retry_at(
                    FamilyPromptV1::SelectCurveOrEdge,
                    ErrorCodeV1::StaleRevision,
                    FamilyFieldV1::DocumentRevision,
                    "DimCurveLength: document changed during geometry resolution; reselect curve or edge",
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
                                "DimCurveLength: the service refusal belongs to another session or document",
                            ));
                        }
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::CurveGeometryResolved { target } => {
                    let FamilyServiceRequestV1::ResolveCurveGeometry { operand } = request.request;
                    let step =
                        self.accept_resolved_curve(operand, target, ErrorCodeV1::ReplyMismatch)?;
                    self.pending = None;
                    Ok(step)
                }
            }
        }
    }

    fn parse_text_option(text: &str) -> Option<DimCurveLengthOptionV1> {
        let trimmed = text.trim();
        if trimmed.eq_ignore_ascii_case("Type=Text") || trimmed.eq_ignore_ascii_case("Text") {
            return Some(DimCurveLengthOptionV1::Type(DimCurveLengthType::Text));
        }
        if trimmed.eq_ignore_ascii_case("Type=Leader") || trimmed.eq_ignore_ascii_case("Leader") {
            return Some(DimCurveLengthOptionV1::Type(DimCurveLengthType::Leader));
        }
        if let Some((key, value)) = trimmed.split_once('=') {
            if key.trim().eq_ignore_ascii_case("AnnotationStyle") {
                return Some(DimCurveLengthOptionV1::AnnotationStyle(
                    value.trim().to_owned(),
                ));
            }
        }
        None
    }

    fn default_actions() -> Vec<ActionV1> {
        vec![
            ActionV1::SetTypeLeader,
            ActionV1::SetTypeText,
            ActionV1::SetAnnotationStyle,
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
                "DimCurveLength: the correlation identity is nil",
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
                "DimCurveLength: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "DimCurveLength: a component owner identity is nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_curve_or_edge_operand(
        operand: &OperandRefV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        validate_operand(operand)?;
        if let Some(comp) = &operand.component {
            if comp.kind != ComponentKindV1::Edge {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidSelection,
                    correlation,
                    FamilyFieldV1::Selection,
                    "DimCurveLength: sub-object selection must be an edge",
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
                "DimCurveLength: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "DimCurveLength: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "DimCurveLength: the operand list exceeds the record limit",
        )?;
        if input.operands.len() > 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidSelection,
                Some(input.correlation),
                FamilyFieldV1::Selection,
                "DimCurveLength: at most one curve or edge may be preselected",
                false,
            ));
        }
        for operand in &input.operands {
            validate_curve_or_edge_operand(operand, Some(input.correlation))?;
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DimCurveLength: the input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DimCurveLength: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "DimCurveLength: the construction plane is not finite",
                false,
            ));
        }
        match input.family.operation {
            DimCurveLengthOperationV1::DimCurveLength => {}
        }
        input.family.options.validate()?;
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
                            "DimCurveLength: the text exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Option(DimCurveLengthOptionV1::AnnotationStyle(name)) => {
                    if name.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::AnnotationStyle,
                            "DimCurveLength: the annotation style name exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Option(DimCurveLengthOptionV1::AnnotationStyleSpec(spec)) => {
                    spec.validate().map_err(|_| {
                        ErrorV1::new(
                            ErrorCodeV1::InvalidStyle,
                            Some(correlation),
                            FamilyFieldV1::AnnotationStyle,
                            "DimCurveLength: invalid annotation style specification",
                            false,
                        )
                    })?;
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "DimCurveLength: the selection exceeds the record limit",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::SelectCurve { operand, target: _ } => {
                    validate_operand(operand)?;
                }
                ParsedInputV1::Point(point) => {
                    if !point.iter().all(|v| v.is_finite()) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::Point,
                            "DimCurveLength: the point is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Option(DimCurveLengthOptionV1::Type(_)) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "DimCurveLength: unsupported service reply schema version",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }
}
