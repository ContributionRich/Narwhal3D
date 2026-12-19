//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `DimRotated` command-state and planning foundation (Issue #961).
//!
//! This module is a Rust-only V1 library contract following the `other_commands`
//! session pattern (`Session::begin` / `Session::feed`). It is not a runtime C
//! ABI export, production `CommandId`, or document mutation owner. Exact
//! construction-plane projection, angle/two-point direction math, `Continue` /
//! `Baseline` chaining, and `unitformat`-backed display formatting are delegated
//! to [`narwhal_pure_core::dim_rotated`].
//!
//! # State machine
//!
//! ```text
//! RotationAngle
//!   |-- Scalar(angle_deg) | RotationAngle(angle_deg) | DirectionPoints(a, b)
//!   |     -> FirstOrigin (or SelectObject if Object mode is enabled)
//!   |-- Point(p1) -> DirectionSecondPoint -- Point(p2) -> FirstOrigin / SelectObject
//!
//! FirstOrigin
//!   |-- Point(p1) | FirstOrigin(p1) -> SecondOrigin
//!   |-- Option(Object) -> SelectObject
//!   |-- ExactEdge(edge) -> DimensionLineLocation
//!
//! SelectObject
//!   |-- Select([operand]) -> AwaitService(ResolveExactEdge) -> DimensionLineLocation
//!   |-- ExactEdge(edge) -> DimensionLineLocation
//!
//! SecondOrigin
//!   |-- Point(p2) | SecondOrigin(p2) -> DimensionLineLocation
//!   |-- Option(Object) -> SelectObject
//!
//! DimensionLineLocation
//!   |-- Point(loc) | DimensionLineLocation(loc)
//!   |     -> Ready (when ChainModeV1::Single)
//!   |     -> ChainNextPoint (when Continue or Baseline)
//!
//! ChainNextPoint
//!   |-- Point(next_p) -> ChainNextPoint (appends Continue or Baseline dimension)
//!   |-- Enter -> Ready (commits all staged dimensions in one Undo step)
//! ```
//!
//! `AnnotationStyle`, `Object`, `Continue`, `Baseline`, and `Single` options
//! persist in session state across prompts. `Cancel` at any live prompt closes
//! the session with `StepOutcomeV1::Cancelled` and `HistoryIntentV1::NoNewRecord`,
//! leaving the document unchanged.

pub mod v1 {
    use narwhal_pure_core::dim_rotated::{
        compute_baseline_dim_rotated_at_offset, compute_continue_dim_rotated,
        compute_dim_rotated_with_resolved, resolve_direction, validate_exact_edge_endpoints,
        AnnotationStyle, CPlane, DimRotatedError, DimRotatedMeasurement, DirectionInput,
        ExactEdgeEndpoints, ResolvedDirection,
    };

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/dimension lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output dimension instances in one plan.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;

    /// A world point in model units.
    pub type Point3 = [f64; 3];

    /// A stable 16-byte object identity. The all-zero value is never valid.
    pub type ObjectIdV1 = [u8; 16];

    /// Which sub-object of a master object a component reference names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// A typed sub-object reference: master identity, kind, occurrence, and revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// An object (or one component of it) at an exact revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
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
        /// The default World Top construction plane.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        /// True when every supplied coordinate is finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }

        /// Validate `(origin, x_axis, y_axis, z_axis)` and return the canonical
        /// right-handed orthonormal frame alongside [`CPlane`].
        pub fn canonicalize(&self) -> Result<(Self, CPlane), DimRotatedError> {
            if !self.is_finite() {
                return Err(DimRotatedError::NonFinite);
            }
            let pure = CPlane::new(self.origin, self.x_axis, self.y_axis)?;
            let expected_z = pure.zaxis()?;
            let z_len = (self.z_axis[0] * self.z_axis[0]
                + self.z_axis[1] * self.z_axis[1]
                + self.z_axis[2] * self.z_axis[2])
                .sqrt();
            if !z_len.is_finite() || z_len <= 1.0e-9 {
                return Err(DimRotatedError::InvalidCPlane);
            }
            let z_unit = [
                self.z_axis[0] / z_len,
                self.z_axis[1] / z_len,
                self.z_axis[2] / z_len,
            ];
            let dot_z =
                z_unit[0] * expected_z[0] + z_unit[1] * expected_z[1] + z_unit[2] * expected_z[2];
            if !dot_z.is_finite() || (dot_z - 1.0).abs() > 1.0e-6 {
                return Err(DimRotatedError::InvalidCPlane);
            }
            let canonical = Self {
                origin: pure.origin,
                x_axis: pure.xaxis,
                y_axis: pure.yaxis,
                z_axis: expected_z,
            };
            Ok((canonical, pure))
        }

        /// Convert into a validated [`narwhal_pure_core::dim_rotated::CPlane`],
        /// verifying `z_axis` matches `x_axis × y_axis`.
        pub fn to_pure_cplane(&self) -> Result<CPlane, DimRotatedError> {
            self.canonicalize().map(|(_, pure)| pure)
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

    /// Typed error alternatives for `DimRotated`.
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
        DegenerateDirection,
        InvalidCPlane,
        InvalidAnnotationStyle,
        ValueOutOfRange,
        ExactGeometryRequired,
        EmptySelection,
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
        RotationAngle,
        DirectionPoint,
        FirstOrigin,
        SecondOrigin,
        DimensionLineLocation,
        ChainNextPoint,
        Point,
        Scalar,
        CPlane,
        AnnotationStyle,
        Operand,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Option,
        Text,
        Selection,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Family,
    }

    /// A typed, bounded error. `retryable` means the command stays at its current prompt.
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

        /// Structural validation of a received error record.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "DimRotated: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "DimRotated: the error diagnostic exceeds the text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// The operation implemented by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimRotatedOperationV1 {
        DimRotated,
    }

    /// Chaining mode persisting in the session options.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ChainModeV1 {
        Single,
        Continue,
        Baseline,
    }

    /// Persistent command options for `DimRotated`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct DimRotatedOptionsV1 {
        pub annotation_style: AnnotationStyle,
        pub chain_mode: ChainModeV1,
        pub object_mode: bool,
    }

    impl Default for DimRotatedOptionsV1 {
        fn default() -> Self {
            Self {
                annotation_style: AnnotationStyle::default(),
                chain_mode: ChainModeV1::Single,
                object_mode: false,
            }
        }
    }

    /// Interactive options supported during a `DimRotated` session.
    #[derive(Clone, Debug, PartialEq)]
    pub enum DimRotatedOptionV1 {
        AnnotationStyle(AnnotationStyle),
        AnnotationStyleName(String),
        Object,
        Continue,
        Baseline,
        Single,
    }

    /// Family-specific initial snapshot for `DimRotated`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: DimRotatedOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: DimRotatedOptionsV1,
        pub available_styles: Vec<AnnotationStyle>,
    }

    /// Complete initial snapshot validated by [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed interactive inputs accepted by [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        RotationAngle(f64),
        DirectionPoints(Point3, Point3),
        FirstOrigin(Point3),
        SecondOrigin(Point3),
        DimensionLineLocation(Point3),
        ExactEdge(ExactEdgeEndpoints),
        Option(DimRotatedOptionV1),
    }

    /// Typed service refusal returned by the host exact-geometry service.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Service request emitted when `Object` selects a line or master edge operand.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveExactEdge {
            operand: OperandRefV1,
            cplane: CPlaneFrameV1,
        },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveExactEdge { .. } => FamilyServiceKindV1::ResolveExactEdge,
            }
        }
    }

    /// Service reply consumed by the session.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        ExactEdgeResolved { edge: ExactEdgeEndpoints },
        NamedRefusal(NamedRefusal),
    }

    /// Kind tag for an outstanding service request.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveExactEdge,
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

    /// A bounded service request whose correlation must be echoed verbatim.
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

    /// An incoming session event: either a parsed user input or a service reply.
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

    /// Interactive actions offered at the current prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        AnnotationStyle,
        Object,
        Continue,
        Baseline,
    }

    /// Prompt stages of `DimRotated`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        RotationAngle,
        DirectionSecondPoint,
        FirstOrigin,
        SelectObject,
        SecondOrigin,
        DimensionLineLocation,
        ChainNextPoint,
    }

    impl FamilyPromptV1 {
        /// Prompt label shown to the user.
        pub fn text(self) -> &'static str {
            match self {
                Self::RotationAngle => "Rotation angle (or first direction point):",
                Self::DirectionSecondPoint => "Second direction point:",
                Self::FirstOrigin => "First dimension point:",
                Self::SelectObject => "Select line or edge to dimension:",
                Self::SecondOrigin => "Second dimension point:",
                Self::DimensionLineLocation => "Dimension line location:",
                Self::ChainNextPoint => "Next dimension point (Press Enter when done):",
            }
        }
    }

    /// Typed reason when an accepted event produces no document change.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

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
        NoChange {
            reason: FamilyNoChangeV1,
        },
        Refused {
            error: ErrorV1,
            terminal: bool,
        },
        Cancelled,
    }

    /// One step reply. Always schema version 1.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Undo boundary intent.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Producer tag for the planned dimension annotation record(s).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimRotatedProducerV1 {
        ExactCPlaneLinearDimension,
    }

    /// One planned rotated linear dimension ready for document annotation insertion,
    /// carrying the exact style snapshot active when it was staged.
    #[derive(Clone, Debug, PartialEq)]
    pub struct DimRotatedRecordV1 {
        pub measurement: DimRotatedMeasurement,
        pub annotation_style: AnnotationStyle,
        pub chain_mode: ChainModeV1,
        pub source_operand: Option<OperandRefV1>,
    }

    /// Operation-specific plan payload for `DimRotated`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        DimRotated {
            cplane: CPlaneFrameV1,
            direction: ResolvedDirection,
            options: DimRotatedOptionsV1,
            dimensions: Vec<DimRotatedRecordV1>,
            producer: DimRotatedProducerV1,
        },
    }

    /// Immutable execution plan emitted when `DimRotated` completes.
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
        /// Structural, version, identity, bound, and measurement invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "DimRotated: unsupported plan schema version",
                    false,
                ));
            }
            let correlation = Some(self.correlation);
            validate_identity(&self.correlation)?;
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::HistoryIntent,
                    "DimRotated: non-empty plans must use ExistingSingleRecordOnApply",
                    false,
                ));
            }
            let operands = operand_records(&self.expected_operands).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimRotated: the plan record count overflows",
                    false,
                )
            })?;
            let FamilyPlanV1::DimRotated {
                cplane,
                direction,
                options,
                dimensions,
                producer: _,
            } = &self.family;
            if dimensions.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::EmptySelection,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimRotated: the plan contains no dimensions",
                    false,
                ));
            }
            if dimensions.len() > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimRotated: the plan exceeds the output-instance limit",
                    false,
                ));
            }
            let records = operands
                .checked_add(self.consume_ids.len())
                .and_then(|n| n.checked_add(dimensions.len()))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DimRotated: the plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimRotated: the plan exceeds the record limit",
                    false,
                ));
            }
            for operand in &self.expected_operands {
                validate_operand(operand)?;
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "DimRotated: dimensions must not consume source objects",
                    false,
                ));
            }
            let pure_cplane = cplane.to_pure_cplane().map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::InvalidCPlane,
                    correlation,
                    FamilyFieldV1::CPlane,
                    "DimRotated: the plan CPlane is invalid",
                    false,
                )
            })?;
            if !direction.is_consistent_with_cplane(&pure_cplane) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::DegenerateDirection,
                    correlation,
                    FamilyFieldV1::RotationAngle,
                    "DimRotated: the plan direction is inconsistent with the CPlane",
                    false,
                ));
            }
            options.annotation_style.validate().map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::InvalidAnnotationStyle,
                    correlation,
                    FamilyFieldV1::AnnotationStyle,
                    "DimRotated: the plan annotation style is invalid",
                    false,
                )
            })?;
            for record in dimensions {
                record.annotation_style.validate().map_err(|_| {
                    ErrorV1::new(
                        ErrorCodeV1::InvalidAnnotationStyle,
                        correlation,
                        FamilyFieldV1::AnnotationStyle,
                        "DimRotated: a record annotation style is invalid",
                        false,
                    )
                })?;
                if !record.measurement.value.is_finite()
                    || !record.measurement.signed_projection.is_finite()
                    || !record
                        .measurement
                        .direction
                        .is_consistent_with_cplane(&pure_cplane)
                    || !record
                        .measurement
                        .p1_cplane_world
                        .iter()
                        .chain(&record.measurement.p2_cplane_world)
                        .chain(&record.measurement.dim_line_start)
                        .chain(&record.measurement.dim_line_end)
                        .chain(&record.measurement.text_position)
                        .all(|v| v.is_finite())
                {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DimRotated: a planned dimension measurement is invalid",
                        false,
                    ));
                }
                if let Some(op) = &record.source_operand {
                    validate_operand(op)?;
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        RotationAngle,
        DirectionSecondPoint,
        FirstOrigin,
        SelectObject,
        SecondOrigin,
        DimensionLineLocation,
        ChainNextPoint,
        Service,
        Closed,
    }

    /// One independent `DimRotated` session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        frame: CPlaneFrameV1,
        pure_cplane: CPlane,
        options: DimRotatedOptionsV1,
        available_styles: Vec<AnnotationStyle>,
        direction: Option<ResolvedDirection>,
        dir_first_point: Option<Point3>,
        first_origin: Option<Point3>,
        second_origin: Option<Point3>,
        prev_second_origin: Option<Point3>,
        base_dim_line_loc: Option<Point3>,
        baseline_offset_distance: f64,
        selected_operand: Option<OperandRefV1>,
        selected_operand_revision: Option<u64>,
        staged_dimensions: Vec<DimRotatedRecordV1>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        pending_operand: Option<OperandRefV1>,
        next_service_id: u64,
        committed: bool,
    }

    impl Session {
        /// Validate the initial snapshot and begin at `RotationAngle`.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let (canonical_frame, pure_cplane) = validate_input(&input)?;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                frame: canonical_frame,
                pure_cplane,
                options: input.family.options,
                available_styles: input.family.available_styles,
                direction: None,
                dir_first_point: None,
                first_origin: None,
                second_origin: None,
                prev_second_origin: None,
                base_dim_line_loc: None,
                baseline_offset_distance: 0.0,
                selected_operand: None,
                selected_operand_revision: None,
                staged_dimensions: Vec::new(),
                stage: StageV1::RotationAngle,
                pending: None,
                pending_operand: None,
                next_service_id: 1,
                committed: false,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::RotationAngle,
                    diagnostic: None,
                    actions: actions_for_stage(StageV1::RotationAngle),
                },
            };
            Ok((session, step))
        }

        /// The prompt the session is waiting on, if any.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::RotationAngle => Some(FamilyPromptV1::RotationAngle),
                StageV1::DirectionSecondPoint => Some(FamilyPromptV1::DirectionSecondPoint),
                StageV1::FirstOrigin => Some(FamilyPromptV1::FirstOrigin),
                StageV1::SelectObject => Some(FamilyPromptV1::SelectObject),
                StageV1::SecondOrigin => Some(FamilyPromptV1::SecondOrigin),
                StageV1::DimensionLineLocation => Some(FamilyPromptV1::DimensionLineLocation),
                StageV1::ChainNextPoint => Some(FamilyPromptV1::ChainNextPoint),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// True once the session can no longer advance.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Current persistent session options.
        pub fn options(&self) -> &DimRotatedOptionsV1 {
            &self.options
        }

        /// Number of dimensions staged in the session (0 if cancelled or incomplete).
        pub fn staged_count(&self) -> usize {
            self.staged_dimensions.len()
        }

        /// Undo intent reflecting whether the session produced a committed plan.
        pub fn history_intent(&self) -> HistoryIntentV1 {
            if self.committed {
                HistoryIntentV1::ExistingSingleRecordOnApply
            } else {
                HistoryIntentV1::NoNewRecord
            }
        }

        /// Outstanding service request, if any.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Progress the session by one event. On `Err`, the session is unchanged
        /// without cloning the staged dimension chain.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "DimRotated: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "DimRotated: unsupported event schema version",
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;
            let correlation = event.correlation;
            let outcome = match event.value {
                EventValueV1::Parsed(input) => self.feed_parsed(input, &correlation)?,
                EventValueV1::ServiceReply(reply) => self.feed_reply(reply, &correlation)?,
            };
            self.correlation = correlation;
            self.revision = correlation.document_revision;
            match &outcome {
                StepOutcomeV1::Ready { .. } => {
                    self.committed = true;
                    self.stage = StageV1::Closed;
                    self.pending = None;
                    self.pending_operand = None;
                }
                StepOutcomeV1::Cancelled => {
                    self.committed = false;
                    self.staged_dimensions.clear();
                    self.stage = StageV1::Closed;
                    self.pending = None;
                    self.pending_operand = None;
                }
                StepOutcomeV1::NoChange { .. } | StepOutcomeV1::Refused { terminal: true, .. } => {
                    self.committed = false;
                    self.stage = StageV1::Closed;
                    self.pending = None;
                    self.pending_operand = None;
                }
                StepOutcomeV1::AwaitInput { .. }
                | StepOutcomeV1::AwaitService { .. }
                | StepOutcomeV1::Refused {
                    terminal: false, ..
                } => {}
            }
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
            correlation: CorrelationV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            let Some(prompt) = self.prompt() else {
                return StepOutcomeV1::Refused {
                    error: self.error(code, Some(correlation), field, diagnostic),
                    terminal: true,
                };
            };
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: actions_for_stage(self.stage),
            }
        }

        fn await_current(&self) -> StepOutcomeV1 {
            let Some(prompt) = self.prompt() else {
                return StepOutcomeV1::Cancelled;
            };
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: None,
                actions: actions_for_stage(self.stage),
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
                    "DimRotated: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "DimRotated: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimRotated: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimRotated: the request was already accepted",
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
                    "DimRotated: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn feed_parsed(
            &mut self,
            input: ParsedInputV1,
            correlation: &CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::Service {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(*correlation),
                        FamilyFieldV1::ServiceReply,
                        "DimRotated: an exact-edge service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => self.handle_enter(*correlation),
                ParsedInputV1::Option(option) => Ok(self.apply_option(option, *correlation)),
                ParsedInputV1::Text(text) => Ok(self.handle_text(&text, *correlation)),
                ParsedInputV1::Select(operands) => self.handle_select(operands, *correlation),
                ParsedInputV1::Scalar(value) => self.handle_scalar(value, *correlation),
                ParsedInputV1::RotationAngle(angle_deg) => {
                    self.accept_angle(angle_deg, *correlation)
                }
                ParsedInputV1::DirectionPoints(a, b) => {
                    self.accept_direction_pair(a, b, *correlation)
                }
                ParsedInputV1::Point(point) => self.handle_point(point, *correlation),
                ParsedInputV1::FirstOrigin(point) => self.accept_first_origin(point, *correlation),
                ParsedInputV1::SecondOrigin(point) => {
                    self.accept_second_origin(point, *correlation)
                }
                ParsedInputV1::DimensionLineLocation(point) => {
                    self.accept_dim_location(point, *correlation)
                }
                ParsedInputV1::ExactEdge(edge) => self.accept_exact_edge(edge, None, *correlation),
            }
        }

        fn handle_enter(&mut self, correlation: CorrelationV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::ChainNextPoint && !self.staged_dimensions.is_empty() {
                let plan = self.build_plan(correlation)?;
                return Ok(StepOutcomeV1::Ready { plan });
            }
            Ok(StepOutcomeV1::Cancelled)
        }

        fn apply_option(
            &mut self,
            option: DimRotatedOptionV1,
            correlation: CorrelationV1,
        ) -> StepOutcomeV1 {
            match option {
                DimRotatedOptionV1::AnnotationStyle(style) => {
                    if style.validate().is_err() {
                        return self.retry(
                            correlation,
                            ErrorCodeV1::InvalidAnnotationStyle,
                            FamilyFieldV1::AnnotationStyle,
                            "DimRotated: invalid annotation style parameters",
                        );
                    }
                    self.options.annotation_style = style;
                    self.await_current()
                }
                DimRotatedOptionV1::AnnotationStyleName(name) => {
                    let trimmed = name.trim();
                    if let Some(found) = self
                        .available_styles
                        .iter()
                        .find(|s| s.name.eq_ignore_ascii_case(trimmed))
                        .cloned()
                    {
                        self.options.annotation_style = found;
                        self.await_current()
                    } else {
                        self.retry(
                            correlation,
                            ErrorCodeV1::InvalidAnnotationStyle,
                            FamilyFieldV1::AnnotationStyle,
                            "DimRotated: annotation style name was not found",
                        )
                    }
                }
                DimRotatedOptionV1::Continue => {
                    self.options.chain_mode = ChainModeV1::Continue;
                    self.await_current()
                }
                DimRotatedOptionV1::Baseline => {
                    self.options.chain_mode = ChainModeV1::Baseline;
                    self.await_current()
                }
                DimRotatedOptionV1::Single => {
                    self.options.chain_mode = ChainModeV1::Single;
                    self.await_current()
                }
                DimRotatedOptionV1::Object => {
                    if self.stage == StageV1::ChainNextPoint {
                        return self.retry(
                            correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Option,
                            "DimRotated: Object selection is not supported while chaining points",
                        );
                    }
                    self.options.object_mode = true;
                    if matches!(
                        self.stage,
                        StageV1::FirstOrigin
                            | StageV1::SecondOrigin
                            | StageV1::DimensionLineLocation
                    ) {
                        self.stage = StageV1::SelectObject;
                    }
                    self.await_current()
                }
            }
        }

        fn handle_text(&mut self, text: &str, correlation: CorrelationV1) -> StepOutcomeV1 {
            let word = text.trim();
            if word.eq_ignore_ascii_case("Continue") {
                return self.apply_option(DimRotatedOptionV1::Continue, correlation);
            }
            if word.eq_ignore_ascii_case("Baseline") {
                return self.apply_option(DimRotatedOptionV1::Baseline, correlation);
            }
            if word.eq_ignore_ascii_case("Single") {
                return self.apply_option(DimRotatedOptionV1::Single, correlation);
            }
            if word.eq_ignore_ascii_case("Object") {
                return self.apply_option(DimRotatedOptionV1::Object, correlation);
            }
            self.retry(
                correlation,
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "DimRotated: unrecognized text input at this prompt",
            )
        }

        fn handle_select(
            &mut self,
            operands: Vec<OperandRefV1>,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::SelectObject {
                return Ok(self.retry(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DimRotated: selection is only active in Object mode",
                ));
            }
            let Some(first) = operands.first().cloned() else {
                return Ok(self.retry(
                    correlation,
                    ErrorCodeV1::EmptySelection,
                    FamilyFieldV1::Selection,
                    "DimRotated: select one line or edge",
                ));
            };
            if operands.len() > 1 {
                return Ok(self.retry(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DimRotated: select a single line or edge",
                ));
            }
            let service_request_id = self.next_service_id;
            let next_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "DimRotated: the service request counter is exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: correlation.document_revision,
                    kind: FamilyServiceKindV1::ResolveExactEdge,
                },
                request: FamilyServiceRequestV1::ResolveExactEdge {
                    operand: first.clone(),
                    cplane: self.frame,
                },
            };
            self.next_service_id = next_id;
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            self.pending_operand = Some(first);
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn handle_scalar(
            &mut self,
            value: f64,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::RotationAngle => self.accept_angle(value, correlation),
                _ => Ok(self.retry(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Scalar,
                    "DimRotated: a number is only accepted at the rotation angle prompt",
                )),
            }
        }

        fn handle_point(
            &mut self,
            point: Point3,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::RotationAngle => {
                    self.dir_first_point = Some(point);
                    self.stage = StageV1::DirectionSecondPoint;
                    Ok(self.await_current())
                }
                StageV1::DirectionSecondPoint => {
                    let Some(start) = self.dir_first_point else {
                        return Ok(self.retry(
                            correlation,
                            ErrorCodeV1::OutOfOrderRequest,
                            FamilyFieldV1::DirectionPoint,
                            "DimRotated: pick the first direction point first",
                        ));
                    };
                    self.accept_direction_pair(start, point, correlation)
                }
                StageV1::FirstOrigin => self.accept_first_origin(point, correlation),
                StageV1::SecondOrigin => self.accept_second_origin(point, correlation),
                StageV1::DimensionLineLocation => self.accept_dim_location(point, correlation),
                StageV1::ChainNextPoint => self.accept_chain_next_point(point, correlation),
                StageV1::SelectObject => Ok(self.retry(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DimRotated: select a line or edge object",
                )),
                StageV1::Service | StageV1::Closed => Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(correlation),
                    FamilyFieldV1::Family,
                    "DimRotated: invalid stage for point input",
                )),
            }
        }

        fn accept_angle(
            &mut self,
            angle_deg: f64,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::RotationAngle {
                return Ok(self.retry(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::RotationAngle,
                    "DimRotated: rotation angle was already specified",
                ));
            }
            match resolve_direction(&self.pure_cplane, DirectionInput::AngleDeg(angle_deg)) {
                Ok(resolved) => {
                    self.direction = Some(resolved);
                    self.dir_first_point = None;
                    self.stage = if self.options.object_mode {
                        StageV1::SelectObject
                    } else {
                        StageV1::FirstOrigin
                    };
                    Ok(self.await_current())
                }
                Err(DimRotatedError::NonFinite) => Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::RotationAngle,
                    "DimRotated: the rotation angle is not finite",
                )),
                Err(_) => Ok(self.retry(
                    correlation,
                    ErrorCodeV1::DegenerateDirection,
                    FamilyFieldV1::RotationAngle,
                    "DimRotated: invalid rotation angle",
                )),
            }
        }

        fn accept_direction_pair(
            &mut self,
            start: Point3,
            end: Point3,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if !matches!(
                self.stage,
                StageV1::RotationAngle | StageV1::DirectionSecondPoint
            ) {
                return Ok(self.retry(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::DirectionPoint,
                    "DimRotated: direction was already specified",
                ));
            }
            match resolve_direction(&self.pure_cplane, DirectionInput::TwoPoints { start, end }) {
                Ok(resolved) => {
                    self.direction = Some(resolved);
                    self.dir_first_point = None;
                    self.stage = if self.options.object_mode {
                        StageV1::SelectObject
                    } else {
                        StageV1::FirstOrigin
                    };
                    Ok(self.await_current())
                }
                Err(DimRotatedError::DegenerateDirection) => Ok(self.retry(
                    correlation,
                    ErrorCodeV1::DegenerateDirection,
                    FamilyFieldV1::DirectionPoint,
                    "DimRotated: direction points coincide in the construction plane",
                )),
                Err(DimRotatedError::NonFinite) => Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::DirectionPoint,
                    "DimRotated: direction points are not finite",
                )),
                Err(_) => Ok(self.retry(
                    correlation,
                    ErrorCodeV1::InvalidCPlane,
                    FamilyFieldV1::CPlane,
                    "DimRotated: invalid construction plane",
                )),
            }
        }

        fn accept_first_origin(
            &mut self,
            point: Point3,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::FirstOrigin {
                return Ok(self.retry(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::FirstOrigin,
                    "DimRotated: first dimension point is not expected now",
                ));
            }
            self.first_origin = Some(point);
            self.selected_operand = None;
            self.selected_operand_revision = None;
            self.stage = StageV1::SecondOrigin;
            Ok(self.await_current())
        }

        fn accept_second_origin(
            &mut self,
            point: Point3,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::SecondOrigin {
                return Ok(self.retry(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::SecondOrigin,
                    "DimRotated: second dimension point is not expected now",
                ));
            }
            self.second_origin = Some(point);
            self.selected_operand = None;
            self.selected_operand_revision = None;
            self.stage = StageV1::DimensionLineLocation;
            Ok(self.await_current())
        }

        fn accept_exact_edge(
            &mut self,
            edge: ExactEdgeEndpoints,
            operand: Option<OperandRefV1>,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if !matches!(
                self.stage,
                StageV1::FirstOrigin
                    | StageV1::SelectObject
                    | StageV1::SecondOrigin
                    | StageV1::Service
            ) {
                return Ok(self.retry(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DimRotated: object edge input is not valid at this prompt",
                ));
            }
            match validate_exact_edge_endpoints(edge) {
                Ok((start, end)) => {
                    self.first_origin = Some(start);
                    self.second_origin = Some(end);
                    self.selected_operand = operand;
                    self.selected_operand_revision = Some(correlation.document_revision);
                    self.stage = StageV1::DimensionLineLocation;
                    Ok(self.await_current())
                }
                Err(DimRotatedError::DisplayMeshProxyRefused) => Ok(StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::ExactGeometryRequired,
                        Some(correlation),
                        FamilyFieldV1::Operand,
                        "DimRotated: exact curve or master edge required; display proxy mesh refused",
                        false,
                    ),
                    terminal: self.stage == StageV1::Service,
                }),
                Err(_) => Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::Operand,
                    "DimRotated: exact edge endpoints are not finite",
                )),
            }
        }

        fn can_stage_additional_record(&self, extra_operand: Option<&OperandRefV1>) -> bool {
            if self.staged_dimensions.len() >= MAX_OUTPUT_INSTANCES {
                return false;
            }
            let mut operands = self.collect_expected_operands();
            if let Some(op) = extra_operand {
                if !operands.contains(op) {
                    operands.push(op.clone());
                }
            }
            let Some(op_count) = operand_records(&operands) else {
                return false;
            };
            op_count
                .checked_add(self.staged_dimensions.len() + 1)
                .is_some_and(|total| total <= MAX_RECORDS)
        }

        fn accept_dim_location(
            &mut self,
            loc: Point3,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::DimensionLineLocation {
                return Ok(self.retry(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::DimensionLineLocation,
                    "DimRotated: dimension line location is not expected now",
                ));
            }
            if let Some(edge_rev) = self.selected_operand_revision {
                if correlation.document_revision != edge_rev {
                    self.first_origin = None;
                    self.second_origin = None;
                    self.selected_operand = None;
                    self.selected_operand_revision = None;
                    self.stage = StageV1::SelectObject;
                    return Ok(self.retry(
                        correlation,
                        ErrorCodeV1::StaleRevision,
                        FamilyFieldV1::Operand,
                        "DimRotated: document changed since edge was resolved; re-select edge",
                    ));
                }
            }
            let (Some(direction), Some(p1), Some(p2)) =
                (self.direction, self.first_origin, self.second_origin)
            else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(correlation),
                    FamilyFieldV1::Family,
                    "DimRotated: direction and origins must be set before dimension line location",
                ));
            };
            if !self.can_stage_additional_record(self.selected_operand.as_ref()) {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Plan,
                    "DimRotated: plan record limit reached",
                ));
            }
            let style = self.options.annotation_style.clone();
            let measurement = compute_dim_rotated_with_resolved(
                &self.pure_cplane,
                direction,
                p1,
                p2,
                loc,
                &style,
            )
            .map_err(|err| {
                self.map_pure_error(err, correlation, FamilyFieldV1::DimensionLineLocation)
            })?;

            let record = DimRotatedRecordV1 {
                measurement,
                annotation_style: style,
                chain_mode: self.options.chain_mode,
                source_operand: self.selected_operand.clone(),
            };
            self.staged_dimensions.push(record);
            self.prev_second_origin = Some(p2);
            self.base_dim_line_loc = Some(loc);
            self.baseline_offset_distance = 0.0;

            match self.options.chain_mode {
                ChainModeV1::Single => {
                    let plan = self.build_plan(correlation)?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
                ChainModeV1::Continue | ChainModeV1::Baseline => {
                    self.stage = StageV1::ChainNextPoint;
                    Ok(self.await_current())
                }
            }
        }

        fn accept_chain_next_point(
            &mut self,
            next_p: Point3,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::ChainNextPoint {
                return Ok(self.retry(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::ChainNextPoint,
                    "DimRotated: chained point is not expected now",
                ));
            }
            let (Some(direction), Some(base_p1), Some(prev_p2), Some(base_loc)) = (
                self.direction,
                self.first_origin,
                self.prev_second_origin,
                self.base_dim_line_loc,
            ) else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(correlation),
                    FamilyFieldV1::Family,
                    "DimRotated: initial dimension is incomplete",
                ));
            };
            if self.options.chain_mode == ChainModeV1::Single {
                let plan = self.build_plan(correlation)?;
                return Ok(StepOutcomeV1::Ready { plan });
            }
            if !self.can_stage_additional_record(None) {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Plan,
                    "DimRotated: maximum plan record count reached",
                ));
            }

            let style = self.options.annotation_style.clone();
            let (measurement, next_baseline_offset) = match self.options.chain_mode {
                ChainModeV1::Continue => {
                    let prev_loc = self
                        .staged_dimensions
                        .last()
                        .map_or(base_loc, |last| last.measurement.dim_line_end);
                    let m = compute_continue_dim_rotated(
                        &self.pure_cplane,
                        direction,
                        prev_p2,
                        next_p,
                        prev_loc,
                        &style,
                    )
                    .map_err(|err| {
                        self.map_pure_error(err, correlation, FamilyFieldV1::ChainNextPoint)
                    })?;
                    (m, self.baseline_offset_distance)
                }
                ChainModeV1::Baseline => {
                    let next_offset = self.baseline_offset_distance + style.baseline_spacing;
                    if !next_offset.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::ChainNextPoint,
                            "DimRotated: baseline offset overflow",
                        ));
                    }
                    let m = compute_baseline_dim_rotated_at_offset(
                        &self.pure_cplane,
                        direction,
                        base_p1,
                        next_p,
                        base_loc,
                        next_offset,
                        &style,
                    )
                    .map_err(|err| {
                        self.map_pure_error(err, correlation, FamilyFieldV1::ChainNextPoint)
                    })?;
                    (m, next_offset)
                }
                ChainModeV1::Single => {
                    let plan = self.build_plan(correlation)?;
                    return Ok(StepOutcomeV1::Ready { plan });
                }
            };

            self.baseline_offset_distance = next_baseline_offset;
            self.staged_dimensions.push(DimRotatedRecordV1 {
                measurement,
                annotation_style: style,
                chain_mode: self.options.chain_mode,
                source_operand: None,
            });
            self.prev_second_origin = Some(next_p);
            Ok(self.await_current())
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
                    "DimRotated: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "DimRotated: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "DimRotated: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision < request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "DimRotated: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "DimRotated: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "DimRotated: the service reply has the wrong kind",
                ));
            }
            if event.document_revision > request.correlation.base_revision {
                self.pending = None;
                self.pending_operand = None;
                self.stage = StageV1::SelectObject;
                return Ok(self.retry(
                    *event,
                    ErrorCodeV1::StaleRevision,
                    FamilyFieldV1::DocumentRevision,
                    "DimRotated: document changed while resolving edge; re-select edge",
                ));
            }
            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                    if let Some(err_corr) = refusal.error.correlation {
                        if err_corr.session_id != self.session_id
                            || err_corr.document_id != self.document_id
                        {
                            return Err(self.error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "DimRotated: the service refusal belongs to another session or document",
                            ));
                        }
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::ExactEdgeResolved { edge } => {
                    let operand = self.pending_operand.take();
                    self.pending = None;
                    self.accept_exact_edge(edge, operand, *event)
                }
            }
        }

        fn collect_expected_operands(&self) -> Vec<OperandRefV1> {
            let mut operands = Vec::new();
            for record in &self.staged_dimensions {
                if let Some(op) = &record.source_operand {
                    if !operands.contains(op) {
                        operands.push(op.clone());
                    }
                }
            }
            operands
        }

        fn build_plan(&self, correlation: CorrelationV1) -> Result<PlanV1, ErrorV1> {
            let Some(direction) = self.direction else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(correlation),
                    FamilyFieldV1::RotationAngle,
                    "DimRotated: direction is missing",
                ));
            };
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                expected_operands: self.collect_expected_operands(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::DimRotated {
                    cplane: self.frame,
                    direction,
                    options: self.options.clone(),
                    dimensions: self.staged_dimensions.clone(),
                    producer: DimRotatedProducerV1::ExactCPlaneLinearDimension,
                },
            };
            plan.validate()?;
            Ok(plan)
        }

        fn map_pure_error(
            &self,
            err: DimRotatedError,
            correlation: CorrelationV1,
            field: FamilyFieldV1,
        ) -> ErrorV1 {
            match err {
                DimRotatedError::NonFinite => self.error(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    field,
                    "DimRotated: non-finite numeric value",
                ),
                DimRotatedError::InvalidCPlane => self.error(
                    ErrorCodeV1::InvalidCPlane,
                    Some(correlation),
                    FamilyFieldV1::CPlane,
                    "DimRotated: invalid construction plane",
                ),
                DimRotatedError::DegenerateDirection => self.error(
                    ErrorCodeV1::DegenerateDirection,
                    Some(correlation),
                    FamilyFieldV1::RotationAngle,
                    "DimRotated: degenerate direction",
                ),
                DimRotatedError::InvalidAnnotationStyle => self.error(
                    ErrorCodeV1::InvalidAnnotationStyle,
                    Some(correlation),
                    FamilyFieldV1::AnnotationStyle,
                    "DimRotated: invalid annotation style",
                ),
                DimRotatedError::FormatError(_) => self.error(
                    ErrorCodeV1::ValueOutOfRange,
                    Some(correlation),
                    field,
                    "DimRotated: measurement value cannot be formatted in the style range",
                ),
                DimRotatedError::DisplayMeshProxyRefused => self.error(
                    ErrorCodeV1::ExactGeometryRequired,
                    Some(correlation),
                    FamilyFieldV1::Operand,
                    "DimRotated: display proxy mesh refused; exact geometry required",
                ),
            }
        }
    }

    fn actions_for_stage(stage: StageV1) -> Vec<ActionV1> {
        match stage {
            StageV1::ChainNextPoint => vec![
                ActionV1::AnnotationStyle,
                ActionV1::Continue,
                ActionV1::Baseline,
            ],
            StageV1::SelectObject => vec![
                ActionV1::AnnotationStyle,
                ActionV1::Continue,
                ActionV1::Baseline,
            ],
            StageV1::RotationAngle
            | StageV1::DirectionSecondPoint
            | StageV1::FirstOrigin
            | StageV1::SecondOrigin
            | StageV1::DimensionLineLocation => vec![
                ActionV1::AnnotationStyle,
                ActionV1::Object,
                ActionV1::Continue,
                ActionV1::Baseline,
            ],
            StageV1::Service | StageV1::Closed => Vec::new(),
        }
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
                "DimRotated: the correlation identity is nil",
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
                "DimRotated: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "DimRotated: a component owner identity is nil",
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

    fn validate_finite_scalar(
        value: f64,
        correlation: CorrelationV1,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        if !value.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(correlation),
                field,
                diagnostic,
                false,
            ));
        }
        Ok(())
    }

    fn validate_finite_point(
        point: Point3,
        correlation: CorrelationV1,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        if !point.iter().all(|v| v.is_finite()) {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(correlation),
                field,
                diagnostic,
                false,
            ));
        }
        Ok(())
    }

    fn validate_input(input: &InputV1) -> Result<(CPlaneFrameV1, CPlane), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "DimRotated: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "DimRotated: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "DimRotated: the operand list exceeds the record limit",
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
                    "DimRotated: the input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DimRotated: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        let canonical = input.family.cplane.canonicalize().map_err(|err| {
            let code = match err {
                DimRotatedError::NonFinite => ErrorCodeV1::NonFinite,
                _ => ErrorCodeV1::InvalidCPlane,
            };
            ErrorV1::new(
                code,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "DimRotated: the construction plane is invalid",
                false,
            )
        })?;
        input
            .family
            .options
            .annotation_style
            .validate()
            .map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::InvalidAnnotationStyle,
                    Some(input.correlation),
                    FamilyFieldV1::AnnotationStyle,
                    "DimRotated: the initial annotation style is invalid",
                    false,
                )
            })?;
        if input.family.available_styles.len() > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::AnnotationStyle,
                "DimRotated: the style table exceeds the record limit",
                false,
            ));
        }
        for style in &input.family.available_styles {
            style.validate().map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::InvalidAnnotationStyle,
                    Some(input.correlation),
                    FamilyFieldV1::AnnotationStyle,
                    "DimRotated: an available annotation style is invalid",
                    false,
                )
            })?;
        }
        match input.family.operation {
            DimRotatedOperationV1::DimRotated => {}
        }
        Ok(canonical)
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
                            "DimRotated: the text exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "DimRotated: the selection exceeds the record limit",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::Point(p) => validate_finite_point(
                    *p,
                    correlation,
                    FamilyFieldV1::Point,
                    "DimRotated: the point is not finite",
                )?,
                ParsedInputV1::Scalar(v) => validate_finite_scalar(
                    *v,
                    correlation,
                    FamilyFieldV1::Scalar,
                    "DimRotated: the scalar is not finite",
                )?,
                ParsedInputV1::RotationAngle(v) => validate_finite_scalar(
                    *v,
                    correlation,
                    FamilyFieldV1::RotationAngle,
                    "DimRotated: the rotation angle is not finite",
                )?,
                ParsedInputV1::DirectionPoints(a, b) => {
                    validate_finite_point(
                        *a,
                        correlation,
                        FamilyFieldV1::DirectionPoint,
                        "DimRotated: the first direction point is not finite",
                    )?;
                    validate_finite_point(
                        *b,
                        correlation,
                        FamilyFieldV1::DirectionPoint,
                        "DimRotated: the second direction point is not finite",
                    )?;
                }
                ParsedInputV1::FirstOrigin(p) => validate_finite_point(
                    *p,
                    correlation,
                    FamilyFieldV1::FirstOrigin,
                    "DimRotated: the first origin is not finite",
                )?,
                ParsedInputV1::SecondOrigin(p) => validate_finite_point(
                    *p,
                    correlation,
                    FamilyFieldV1::SecondOrigin,
                    "DimRotated: the second origin is not finite",
                )?,
                ParsedInputV1::DimensionLineLocation(p) => validate_finite_point(
                    *p,
                    correlation,
                    FamilyFieldV1::DimensionLineLocation,
                    "DimRotated: the dimension line location is not finite",
                )?,
                ParsedInputV1::ExactEdge(edge) => {
                    validate_finite_point(
                        edge.start,
                        correlation,
                        FamilyFieldV1::Operand,
                        "DimRotated: the edge start is not finite",
                    )?;
                    validate_finite_point(
                        edge.end,
                        correlation,
                        FamilyFieldV1::Operand,
                        "DimRotated: the edge end is not finite",
                    )?;
                }
                ParsedInputV1::Option(DimRotatedOptionV1::AnnotationStyleName(name)) => {
                    if name.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::AnnotationStyle,
                            "DimRotated: the style name exceeds the text limit",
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
                        "DimRotated: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::ExactEdgeResolved { edge } = &reply.result {
                    validate_finite_point(
                        edge.start,
                        correlation,
                        FamilyFieldV1::ServiceReply,
                        "DimRotated: resolved edge start is not finite",
                    )?;
                    validate_finite_point(
                        edge.end,
                        correlation,
                        FamilyFieldV1::ServiceReply,
                        "DimRotated: resolved edge end is not finite",
                    )?;
                }
            }
        }
        Ok(())
    }
}
