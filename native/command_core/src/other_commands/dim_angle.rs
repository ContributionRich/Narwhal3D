//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `DimAngle` command-state and request planning (#954).
//!
//! This module is a Rust-only V1 library contract following the
//! `other_commands/tube.rs` offline pattern. It is not a runtime ABI, a C
//! export, or a direct document mutator: curve/edge resolution requests go out
//! through `AwaitService` (`ResolveCurve`), exact geometry calculations and
//! unit formatting delegate to `narwhal_pure_core::dim_angle` (which uses
//! `unitformat.rs`), and completion emits an immutable `PlanV1` with
//! `HistoryIntentV1::ExistingSingleRecordOnApply`.
//!
//! # State machine
//!
//! ```text
//! SelectArcOrFirstLine
//!   |-- (Arc resolved) ----------> PickDimensionLocation --> Ready
//!   |-- (Linear resolved) -------> SelectSecondLine --(Linear resolved)--> PickDimensionLocation --> Ready
//!   |-- (Option: Points) --------> PickApex -> PickFirstPoint -> PickSecondPoint -> PickDimensionLocation --> Ready
//! ```
//!
//! Cancel (`Cancel` or `Enter`) at any prompt closes the session with
//! `StepOutcomeV1::Cancelled`, leaving the document unchanged (`NoNewRecord`),
//! while preserving option changes in `Session::options()`.

pub mod v1 {
    use narwhal_pure_core::dim_angle::{
        compute_dim_angle, format_angle, AnalyticLine, AngleFormat, AngularDimensionRecord,
        AnnotationStyle, AnnotationStyleTable, DimAngleError, DimAngleMeasureInput,
        ExactCurveGeometry, ExactCurveInput, MAX_ANGLE_PRECISION,
    };

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/result lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;

    /// Three-dimensional point in model units.
    pub type Point3 = [f64; 3];
    /// Stable 16-byte object identity. All-zero is nil.
    pub type ObjectIdV1 = [u8; 16];

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Sub-object reference (e.g. a master solid B-rep edge).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Object or component operand reference at a specific revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction plane frame.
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

    /// Provenance authority of resolved curve/edge geometry.
    ///
    /// Display meshes (`DisplayMeshProxy`) are explicitly rejected to enforce
    /// the exact-geometry invariant.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterEdge,
        ExactNurbsCurve,
        ExactAnalyticCurve,
        DisplayMeshProxy,
    }

    /// Typed errors for the `DimAngle` session contract.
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
        ParallelLines,
        SkewLines,
        DegenerateGeometry,
        DegenerateLocation,
        UnsupportedCurveKind,
        MeshProxyRefused,
        InvalidStyle,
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
        FirstCurve,
        SecondCurve,
        Apex,
        FirstPoint,
        SecondPoint,
        Location,
        Point,
        CPlane,
        Operand,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Option,
        Text,
        Selection,
        Style,
        Plan,
        ConsumeIds,
        Family,
    }

    /// Bounded diagnostic error record.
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
                    "DimAngle: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "DimAngle: diagnostic exceeds text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// The command operation this module implements.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimAngleOperationV1 {
        DimAngle,
    }

    /// Active input mode for `DimAngle`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimAngleInputModeV1 {
        Curves,
        Points,
    }

    /// Persisted `DimAngle` command options.
    #[derive(Clone, Debug, PartialEq)]
    pub struct DimAngleOptionsV1 {
        pub input_mode: DimAngleInputModeV1,
        pub style_name: String,
        pub angle_format_override: Option<AngleFormat>,
        pub angle_precision_override: Option<u8>,
    }

    impl Default for DimAngleOptionsV1 {
        fn default() -> Self {
            Self {
                input_mode: DimAngleInputModeV1::Curves,
                style_name: "Default".to_owned(),
                angle_format_override: None,
                angle_precision_override: None,
            }
        }
    }

    /// Family-specific initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: DimAngleOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: DimAngleOptionsV1,
        pub style_table: AnnotationStyleTable,
    }

    impl Default for FamilyInputV1 {
        fn default() -> Self {
            Self {
                operation: DimAngleOperationV1::DimAngle,
                cplane: CPlaneFrameV1::WORLD_TOP,
                options: DimAngleOptionsV1::default(),
                style_table: AnnotationStyleTable::default(),
            }
        }
    }

    /// Complete initial snapshot validated before starting a session.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Option actions accepted during a live `DimAngle` session.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum DimAngleOptionV1 {
        Points,
        AnnotationStyle(String),
        AngleFormat(AngleFormat),
        AnglePrecision(u8),
    }

    /// Parsed user input events.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Text(String),
        Select(Vec<OperandRefV1>),
        Option(DimAngleOptionV1),
    }

    /// Typed service refusal from the exact geometry service.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Which service a correlation names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveCurve,
    }

    /// Service request emitted to query exact curve or master edge geometry.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveCurve {
            operand: OperandRefV1,
            role: CurveSelectionRoleV1,
        },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveCurve { .. } => FamilyServiceKindV1::ResolveCurve,
            }
        }
    }

    /// Which curve selection prompt triggered the service query.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum CurveSelectionRoleV1 {
        ArcOrFirstLine,
        SecondLine,
    }

    /// Service reply returned by the exact geometry host service.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        CurveResolved {
            operand: OperandRefV1,
            authority: ExactAuthorityV1,
            geometry: ExactCurveInput,
        },
        NamedRefusal(NamedRefusal),
    }

    /// Correlation envelope for an outstanding service exchange.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Versioned service request.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Versioned service reply.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Event payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// Versioned event envelope.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Session prompt stages.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectArcOrFirstLine,
        SelectSecondLine,
        PickApex,
        PickFirstPoint,
        PickSecondPoint,
        PickDimensionLocation,
    }

    impl FamilyPromptV1 {
        pub const fn text(self) -> &'static str {
            match self {
                Self::SelectArcOrFirstLine => "Select arc or first line:",
                Self::SelectSecondLine => "Select second line:",
                Self::PickApex => "Apex of angle:",
                Self::PickFirstPoint => "First angle point:",
                Self::PickSecondPoint => "Second angle point:",
                Self::PickDimensionLocation => "Dimension line location:",
            }
        }
    }

    /// Declared actions surfaced alongside a prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        Points,
        AnnotationStyle,
    }

    /// Typed outcome of a single session step.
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
        Refused {
            error: ErrorV1,
            terminal: bool,
        },
        Cancelled,
    }

    /// Versioned step response.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Undo record intent.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Producer tag for the planned annotation object.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimAngleProducerV1 {
        ExactAngularDimension,
    }

    /// Family-specific plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        DimAngle {
            record: AngularDimensionRecord,
            formatted_text: String,
            style: AnnotationStyle,
            input_mode: DimAngleInputModeV1,
            producer: DimAngleProducerV1,
        },
    }

    /// Immutable plan emitted when `DimAngle` completes.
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
        /// Validate structural, identity, bound, and exact measurement invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "DimAngle: unsupported plan schema version",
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
                    "DimAngle: plan record count overflows",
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
                        "DimAngle: plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimAngle: plan exceeds record limit",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "DimAngle: dimensioning must not consume source objects",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimAngle: apply plan must use ExistingSingleRecordOnApply",
                    false,
                ));
            }
            for op in &self.expected_operands {
                validate_operand(op)?;
            }
            match &self.family {
                FamilyPlanV1::DimAngle {
                    record,
                    formatted_text,
                    style,
                    input_mode,
                    producer: _,
                } => {
                    style.validate().map_err(|_| {
                        ErrorV1::new(
                            ErrorCodeV1::InvalidStyle,
                            correlation,
                            FamilyFieldV1::Style,
                            "DimAngle: invalid annotation style in plan",
                            false,
                        )
                    })?;
                    if formatted_text.is_empty() || formatted_text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidStyle,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimAngle: invalid formatted dimension text",
                            false,
                        ));
                    }
                    if !record.measurement.is_finite()
                        || record.measurement.angle_rad <= 0.0
                        || !record.location.iter().all(|v| v.is_finite())
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimAngle: non-finite or non-positive measurement in plan",
                            false,
                        ));
                    }
                    match input_mode {
                        DimAngleInputModeV1::Points => {
                            if !self.expected_operands.is_empty() {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::InvalidIdentity,
                                    correlation,
                                    FamilyFieldV1::Operand,
                                    "DimAngle: Points mode plan cannot require curve operands",
                                    false,
                                ));
                            }
                        }
                        DimAngleInputModeV1::Curves => {
                            if !matches!(self.expected_operands.len(), 1 | 2) {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::InvalidIdentity,
                                    correlation,
                                    FamilyFieldV1::Operand,
                                    "DimAngle: curve mode plan requires one arc or two line operands",
                                    false,
                                ));
                            }
                        }
                    }
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    enum StageV1 {
        SelectArcOrFirstLine,
        SelectSecondLine,
        PickApex,
        PickFirstPoint,
        PickSecondPoint,
        PickDimensionLocation,
        AwaitService(CurveSelectionRoleV1),
        Closed,
    }

    /// One independent `DimAngle` session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        cplane: CPlaneFrameV1,
        options: DimAngleOptionsV1,
        style_table: AnnotationStyleTable,
        first_operand: Option<(OperandRefV1, ExactCurveInput)>,
        second_operand: Option<(OperandRefV1, ExactCurveInput)>,
        apex: Option<Point3>,
        point1: Option<Point3>,
        point2: Option<Point3>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate initial snapshot and begin at the first prompt.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let (initial_stage, prompt) = match input.family.options.input_mode {
                DimAngleInputModeV1::Curves => (
                    StageV1::SelectArcOrFirstLine,
                    FamilyPromptV1::SelectArcOrFirstLine,
                ),
                DimAngleInputModeV1::Points => (StageV1::PickApex, FamilyPromptV1::PickApex),
            };
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                cplane: input.family.cplane,
                options: input.family.options,
                style_table: input.family.style_table,
                first_operand: None,
                second_operand: None,
                apex: None,
                point1: None,
                point2: None,
                stage: initial_stage,
                pending: None,
                next_service_id: 1,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic: None,
                    actions: session.actions_for_prompt(prompt),
                },
            };
            Ok((session, step))
        }

        /// Active prompt, if waiting for user input.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectArcOrFirstLine => Some(FamilyPromptV1::SelectArcOrFirstLine),
                StageV1::SelectSecondLine => Some(FamilyPromptV1::SelectSecondLine),
                StageV1::PickApex => Some(FamilyPromptV1::PickApex),
                StageV1::PickFirstPoint => Some(FamilyPromptV1::PickFirstPoint),
                StageV1::PickSecondPoint => Some(FamilyPromptV1::PickSecondPoint),
                StageV1::PickDimensionLocation => Some(FamilyPromptV1::PickDimensionLocation),
                StageV1::AwaitService(_) | StageV1::Closed => None,
            }
        }

        /// True once the session has finished (`Ready`, `Cancelled`, or terminal `Refused`).
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Current persisted command options (style, format overrides, input mode).
        pub fn options(&self) -> &DimAngleOptionsV1 {
            &self.options
        }

        /// History intent associated with cancellation (`NoNewRecord`).
        pub fn cancel_history_intent() -> HistoryIntentV1 {
            HistoryIntentV1::NoNewRecord
        }

        /// Active construction plane frame.
        pub fn cplane(&self) -> CPlaneFrameV1 {
            self.cplane
        }

        /// Last accepted correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Outstanding service request, if any.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Advance the session by one event. On `Err`, session state is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "DimAngle: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "DimAngle: unsupported event schema version",
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;
            let correlation = event.correlation;
            let mut next = self.clone();
            next.correlation = correlation;
            next.revision = correlation.document_revision;

            let outcome = match event.value {
                EventValueV1::Parsed(parsed) => next.feed_parsed(parsed)?,
                EventValueV1::ServiceReply(reply) => next.feed_reply(reply, &correlation)?,
            };

            match &outcome {
                StepOutcomeV1::Ready { .. }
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

        fn actions_for_prompt(&self, prompt: FamilyPromptV1) -> Vec<ActionV1> {
            match prompt {
                FamilyPromptV1::SelectArcOrFirstLine => {
                    vec![ActionV1::Points, ActionV1::AnnotationStyle]
                }
                FamilyPromptV1::SelectSecondLine
                | FamilyPromptV1::PickApex
                | FamilyPromptV1::PickFirstPoint
                | FamilyPromptV1::PickSecondPoint
                | FamilyPromptV1::PickDimensionLocation => vec![ActionV1::AnnotationStyle],
            }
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
            let prompt = self
                .prompt()
                .unwrap_or(FamilyPromptV1::SelectArcOrFirstLine);
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: self.actions_for_prompt(prompt),
            }
        }

        fn await_current(&self) -> StepOutcomeV1 {
            let prompt = self
                .prompt()
                .unwrap_or(FamilyPromptV1::SelectArcOrFirstLine);
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: None,
                actions: self.actions_for_prompt(prompt),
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
                    "DimAngle: event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision
                || ((self.first_operand.is_some() || self.second_operand.is_some())
                    && correlation.document_revision != self.revision)
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "DimAngle: document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimAngle: request id is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimAngle: request id was already accepted",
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
                    "DimAngle: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if matches!(self.stage, StageV1::AwaitService(_)) {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "DimAngle: a service reply is required",
                    )),
                };
            }

            match input {
                ParsedInputV1::Enter | ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Option(opt) => self.apply_option(opt),
                ParsedInputV1::Text(text) => self.handle_text(&text),
                ParsedInputV1::Select(operands) => self.handle_select(operands),
                ParsedInputV1::Point(pt) => self.handle_point(pt),
            }
        }

        fn handle_text(&mut self, text: &str) -> Result<StepOutcomeV1, ErrorV1> {
            let trimmed = text.trim();
            if trimmed.eq_ignore_ascii_case("Points") {
                return self.apply_option(DimAngleOptionV1::Points);
            }
            if let Some(style_name) = trimmed
                .strip_prefix("AnnotationStyle=")
                .or_else(|| trimmed.strip_prefix("annotationstyle="))
            {
                return self.apply_option(DimAngleOptionV1::AnnotationStyle(
                    style_name.trim().to_owned(),
                ));
            }
            let snippet = truncate_utf8(trimmed, 256);
            Ok(self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                &format!("DimAngle: `{snippet}` option is not implemented yet"),
            ))
        }

        fn apply_option(&mut self, opt: DimAngleOptionV1) -> Result<StepOutcomeV1, ErrorV1> {
            match opt {
                DimAngleOptionV1::Points => {
                    if self.stage != StageV1::SelectArcOrFirstLine {
                        return Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Option,
                            "DimAngle: Points option must be chosen before selecting curves",
                        ));
                    }
                    self.options.input_mode = DimAngleInputModeV1::Points;
                    self.stage = StageV1::PickApex;
                    Ok(self.await_current())
                }
                DimAngleOptionV1::AnnotationStyle(name) => {
                    let Some(found) = self.style_table.get(&name) else {
                        let snippet = truncate_utf8(name.trim(), 256);
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidStyle,
                            FamilyFieldV1::Style,
                            &format!("DimAngle: annotation style `{snippet}` not found"),
                        ));
                    };
                    self.options.style_name = found.name.clone();
                    Ok(self.await_current())
                }
                DimAngleOptionV1::AngleFormat(fmt) => {
                    self.options.angle_format_override = Some(fmt);
                    Ok(self.await_current())
                }
                DimAngleOptionV1::AnglePrecision(prec) => {
                    if prec > MAX_ANGLE_PRECISION {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidStyle,
                            FamilyFieldV1::Style,
                            "DimAngle: angle precision out of range",
                        ));
                    }
                    self.options.angle_precision_override = Some(prec);
                    Ok(self.await_current())
                }
            }
        }

        fn handle_select(&mut self, operands: Vec<OperandRefV1>) -> Result<StepOutcomeV1, ErrorV1> {
            let role = match self.stage {
                StageV1::SelectArcOrFirstLine => CurveSelectionRoleV1::ArcOrFirstLine,
                StageV1::SelectSecondLine => CurveSelectionRoleV1::SecondLine,
                _ => {
                    return Ok(self.retry(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Selection,
                        "DimAngle: selection is not valid at this prompt",
                    ));
                }
            };
            if operands.len() != 1 {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DimAngle: select exactly one curve or edge",
                ));
            }
            let operand = operands[0].clone();
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "DimAngle: service request counter exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ResolveCurve,
                },
                request: FamilyServiceRequestV1::ResolveCurve { operand, role },
            };
            self.stage = StageV1::AwaitService(role);
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn handle_point(&mut self, pt: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::SelectArcOrFirstLine | StageV1::SelectSecondLine => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DimAngle: select a curve or edge, or choose Points",
                )),
                StageV1::PickApex => {
                    self.apex = Some(pt);
                    self.stage = StageV1::PickFirstPoint;
                    Ok(self.await_current())
                }
                StageV1::PickFirstPoint => {
                    let Some(apex) = self.apex else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(self.correlation),
                            FamilyFieldV1::Apex,
                            "DimAngle: apex must be picked first",
                        ));
                    };
                    if dist_sq(apex, pt) <= 1e-24 {
                        return Ok(self.retry(
                            ErrorCodeV1::DegenerateGeometry,
                            FamilyFieldV1::FirstPoint,
                            "DimAngle: first point must differ from apex",
                        ));
                    }
                    self.point1 = Some(pt);
                    self.stage = StageV1::PickSecondPoint;
                    Ok(self.await_current())
                }
                StageV1::PickSecondPoint => {
                    let (Some(apex), Some(p1)) = (self.apex, self.point1) else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(self.correlation),
                            FamilyFieldV1::FirstPoint,
                            "DimAngle: apex and first point must be picked first",
                        ));
                    };
                    if dist_sq(apex, pt) <= 1e-24 {
                        return Ok(self.retry(
                            ErrorCodeV1::DegenerateGeometry,
                            FamilyFieldV1::SecondPoint,
                            "DimAngle: second point must differ from apex",
                        ));
                    }
                    // Validate non-zero angle between rays early.
                    if let Err(err) = compute_dim_angle(&DimAngleMeasureInput::Points {
                        apex,
                        point1: p1,
                        point2: pt,
                        location: p1,
                    }) {
                        if err == DimAngleError::DegenerateGeometry {
                            return Ok(self.retry(
                                ErrorCodeV1::DegenerateGeometry,
                                FamilyFieldV1::SecondPoint,
                                "DimAngle: second ray coincides with first ray",
                            ));
                        }
                    }
                    self.point2 = Some(pt);
                    self.stage = StageV1::PickDimensionLocation;
                    Ok(self.await_current())
                }
                StageV1::PickDimensionLocation => self.finalize_at_location(pt),
                StageV1::AwaitService(_) | StageV1::Closed => {
                    unreachable!("handled in feed_parsed")
                }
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
                    "DimAngle: no service request is pending",
                ));
            };
            let StageV1::AwaitService(role) = self.stage else {
                return Err(self.error(
                    ErrorCodeV1::UnexpectedService,
                    Some(*event),
                    FamilyFieldV1::ServiceReply,
                    "DimAngle: session is not awaiting a service reply",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "DimAngle: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "DimAngle: service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "DimAngle: service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id
                || reply.correlation.kind != request.correlation.kind
            {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "DimAngle: service reply does not match pending request",
                ));
            }

            let FamilyServiceRequestV1::ResolveCurve {
                operand: req_operand,
                ..
            } = &request.request;

            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                    self.pending = None;
                    self.stage = match role {
                        CurveSelectionRoleV1::ArcOrFirstLine => StageV1::SelectArcOrFirstLine,
                        CurveSelectionRoleV1::SecondLine => StageV1::SelectSecondLine,
                    };
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: false,
                    })
                }
                FamilyServiceResultV1::CurveResolved {
                    operand,
                    authority,
                    geometry,
                } => {
                    if &operand != req_operand {
                        return Err(self.error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(*event),
                            FamilyFieldV1::Operand,
                            "DimAngle: resolved operand does not match requested operand",
                        ));
                    }
                    self.pending = None;
                    if authority == ExactAuthorityV1::DisplayMeshProxy {
                        self.stage = match role {
                            CurveSelectionRoleV1::ArcOrFirstLine => StageV1::SelectArcOrFirstLine,
                            CurveSelectionRoleV1::SecondLine => StageV1::SelectSecondLine,
                        };
                        return Ok(self.retry(
                            ErrorCodeV1::MeshProxyRefused,
                            FamilyFieldV1::ServiceReply,
                            "DimAngle: display mesh proxy cannot be used for exact dimensioning",
                        ));
                    }
                    let classified = match geometry.resolve() {
                        Ok(g) => g,
                        Err(err) => {
                            self.stage = match role {
                                CurveSelectionRoleV1::ArcOrFirstLine => {
                                    StageV1::SelectArcOrFirstLine
                                }
                                CurveSelectionRoleV1::SecondLine => StageV1::SelectSecondLine,
                            };
                            let (code, msg) = map_dim_error(&err);
                            return Ok(self.retry(code, FamilyFieldV1::ServiceReply, msg));
                        }
                    };

                    match role {
                        CurveSelectionRoleV1::ArcOrFirstLine => match classified {
                            ExactCurveGeometry::Arc(_) => {
                                self.first_operand = Some((operand, geometry));
                                self.stage = StageV1::PickDimensionLocation;
                                Ok(self.await_current())
                            }
                            ExactCurveGeometry::Line(_) => {
                                self.first_operand = Some((operand, geometry));
                                self.stage = StageV1::SelectSecondLine;
                                Ok(self.await_current())
                            }
                        },
                        CurveSelectionRoleV1::SecondLine => {
                            let ExactCurveGeometry::Line(line2) = classified else {
                                self.stage = StageV1::SelectSecondLine;
                                return Ok(self.retry(
                                    ErrorCodeV1::UnsupportedCurveKind,
                                    FamilyFieldV1::SecondCurve,
                                    "DimAngle: second selection must be a linear curve or edge",
                                ));
                            };
                            let Some((_, first_geom)) = &self.first_operand else {
                                return Err(self.error(
                                    ErrorCodeV1::OutOfOrderRequest,
                                    Some(*event),
                                    FamilyFieldV1::FirstCurve,
                                    "DimAngle: first curve missing",
                                ));
                            };
                            // Check coplanarity & non-parallelism immediately using a probe
                            // offset perpendicular to line2's start.
                            let probe_loc = [
                                line2.start[0] + 1.0,
                                line2.start[1] + 2.0,
                                line2.start[2] + 3.0,
                            ];
                            match compute_dim_angle(&DimAngleMeasureInput::TwoLines {
                                first: first_geom.clone(),
                                second: ExactCurveInput::Line(AnalyticLine {
                                    start: line2.start,
                                    end: line2.end,
                                }),
                                location: probe_loc,
                            }) {
                                Ok(_) | Err(DimAngleError::DegenerateLocation) => {
                                    self.second_operand = Some((operand, geometry));
                                    self.stage = StageV1::PickDimensionLocation;
                                    Ok(self.await_current())
                                }
                                Err(err) => {
                                    self.stage = StageV1::SelectSecondLine;
                                    let (code, msg) = map_dim_error(&err);
                                    Ok(self.retry(code, FamilyFieldV1::SecondCurve, msg))
                                }
                            }
                        }
                    }
                }
            }
        }

        fn active_style(&self) -> Result<AnnotationStyle, ErrorV1> {
            let base = self
                .style_table
                .get(&self.options.style_name)
                .cloned()
                .ok_or_else(|| {
                    self.error(
                        ErrorCodeV1::InvalidStyle,
                        Some(self.correlation),
                        FamilyFieldV1::Style,
                        "DimAngle: active annotation style not found",
                    )
                })?;
            let mut resolved = base;
            if let Some(fmt) = self.options.angle_format_override {
                resolved.angle_format = fmt;
            }
            if let Some(prec) = self.options.angle_precision_override {
                resolved.angle_precision = prec;
            }
            resolved.validate().map_err(|_| {
                self.error(
                    ErrorCodeV1::InvalidStyle,
                    Some(self.correlation),
                    FamilyFieldV1::Style,
                    "DimAngle: invalid resolved annotation style",
                )
            })?;
            Ok(resolved)
        }

        fn finalize_at_location(&self, location: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            let (measure_input, expected_operands) = match self.options.input_mode {
                DimAngleInputModeV1::Points => {
                    let (Some(apex), Some(point1), Some(point2)) =
                        (self.apex, self.point1, self.point2)
                    else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(self.correlation),
                            FamilyFieldV1::Family,
                            "DimAngle: angle points are incomplete",
                        ));
                    };
                    (
                        DimAngleMeasureInput::Points {
                            apex,
                            point1,
                            point2,
                            location,
                        },
                        Vec::new(),
                    )
                }
                DimAngleInputModeV1::Curves => {
                    let Some((op1, geom1)) = &self.first_operand else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(self.correlation),
                            FamilyFieldV1::FirstCurve,
                            "DimAngle: first curve is missing",
                        ));
                    };
                    if let Some((op2, geom2)) = &self.second_operand {
                        (
                            DimAngleMeasureInput::TwoLines {
                                first: geom1.clone(),
                                second: geom2.clone(),
                                location,
                            },
                            vec![op1.clone(), op2.clone()],
                        )
                    } else {
                        (
                            DimAngleMeasureInput::Arc {
                                arc: geom1.clone(),
                                location,
                            },
                            vec![op1.clone()],
                        )
                    }
                }
            };

            let measurement = match compute_dim_angle(&measure_input) {
                Ok(m) => m,
                Err(err) => {
                    let (code, msg) = map_dim_error(&err);
                    return Ok(self.retry(code, FamilyFieldV1::Location, msg));
                }
            };

            let style = self.active_style()?;
            let formatted_text = format_angle(measurement.angle_rad, &style).map_err(|_| {
                self.error(
                    ErrorCodeV1::InvalidStyle,
                    Some(self.correlation),
                    FamilyFieldV1::Style,
                    "DimAngle: failed to format measured angle",
                )
            })?;

            let record = AngularDimensionRecord {
                style_name: style.name.clone(),
                measurement,
                location,
                text_override: None,
            };
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands,
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::DimAngle {
                    record,
                    formatted_text,
                    style,
                    input_mode: self.options.input_mode,
                    producer: DimAngleProducerV1::ExactAngularDimension,
                },
            };
            plan.validate()?;
            Ok(StepOutcomeV1::Ready { plan })
        }
    }

    fn map_dim_error(err: &DimAngleError) -> (ErrorCodeV1, &'static str) {
        match err {
            DimAngleError::NonFinite => (ErrorCodeV1::NonFinite, "DimAngle: non-finite geometry"),
            DimAngleError::DegenerateGeometry => (
                ErrorCodeV1::DegenerateGeometry,
                "DimAngle: degenerate curve or zero-length segment",
            ),
            DimAngleError::ParallelLines => (
                ErrorCodeV1::ParallelLines,
                "DimAngle: selected lines are parallel or collinear",
            ),
            DimAngleError::SkewLines => (
                ErrorCodeV1::SkewLines,
                "DimAngle: selected lines do not intersect in a common plane",
            ),
            DimAngleError::DegenerateLocation => (
                ErrorCodeV1::DegenerateLocation,
                "DimAngle: dimension location coincides with apex or axis",
            ),
            DimAngleError::InvalidNurbs(_) | DimAngleError::NotACircularArc => (
                ErrorCodeV1::UnsupportedCurveKind,
                "DimAngle: curve is neither linear nor an exact circular arc",
            ),
            DimAngleError::UnsupportedCurveKind => (
                ErrorCodeV1::UnsupportedCurveKind,
                "DimAngle: unsupported curve kind for this prompt",
            ),
            DimAngleError::InvalidStyle(_) | DimAngleError::FormatError(_) => (
                ErrorCodeV1::InvalidStyle,
                "DimAngle: invalid annotation style or angle format",
            ),
        }
    }

    fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
        if s.len() <= max_bytes {
            return s;
        }
        let mut end = max_bytes;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        &s[..end]
    }

    fn dist_sq(a: Point3, b: Point3) -> f64 {
        let dx = a[0] - b[0];
        let dy = a[1] - b[1];
        let dz = a[2] - b[2];
        dx * dx + dy * dy + dz * dz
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
                "DimAngle: correlation identity is nil",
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
                "DimAngle: operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "DimAngle: component owner identity is nil",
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
    ) -> Result<(), ErrorV1> {
        let records = operand_records(operands).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                FamilyFieldV1::Operand,
                "DimAngle: operand record count overflows",
                false,
            )
        })?;
        if records > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                FamilyFieldV1::Operand,
                "DimAngle: operand list exceeds record limit",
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
                "DimAngle: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "DimAngle: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(&input.operands, input.correlation)?;
        for op in &input.operands {
            validate_operand(op)?;
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "DimAngle: construction plane is not finite",
                false,
            ));
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() || frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DimAngle: input frame must match finite family cplane",
                    false,
                ));
            }
        }
        let Some(active_style) = input
            .family
            .style_table
            .get(&input.family.options.style_name)
        else {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidStyle,
                Some(input.correlation),
                FamilyFieldV1::Style,
                "DimAngle: initial annotation style not found in table",
                false,
            ));
        };
        if active_style.validate().is_err() {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidStyle,
                Some(input.correlation),
                FamilyFieldV1::Style,
                "DimAngle: invalid annotation style",
                false,
            ));
        }
        if let Some(prec) = input.family.options.angle_precision_override {
            if prec > MAX_ANGLE_PRECISION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidStyle,
                    Some(input.correlation),
                    FamilyFieldV1::Style,
                    "DimAngle: angle precision override out of range",
                    false,
                ));
            }
        }
        match input.family.operation {
            DimAngleOperationV1::DimAngle => {}
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = event.correlation;
        match &event.value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Text(text) => {
                    if text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Text,
                            "DimAngle: text exceeds limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(operands, correlation)?;
                    for op in operands {
                        validate_operand(op)?;
                    }
                }
                ParsedInputV1::Point(pt) => {
                    if !pt.iter().all(|v| v.is_finite()) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::Point,
                            "DimAngle: point is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Option(DimAngleOptionV1::AnnotationStyle(name)) => {
                    if name.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Style,
                            "DimAngle: style name exceeds text limit",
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
                        "DimAngle: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::CurveResolved { operand, .. } = &reply.result {
                    validate_operand(operand)?;
                }
            }
        }
        Ok(())
    }
}
