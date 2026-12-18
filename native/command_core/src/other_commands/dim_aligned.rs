//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `DimAligned` command-state and request planning (#953).
//!
//! Computes aligned linear dimensions whose dimension line is parallel to the
//! CPlane-projected segment between two extension-line origins (`p1`, `p2`).
//! All CPlane projection, measurement, and `unitformat` display-text formatting
//! live in [`narwhal_pure_core::dim_aligned`].
//!
//! This module is an offline Rust V1 library contract. It is not a C ABI
//! export, a production `CommandId`, or a document mutation executor; `NATIVE`
//! catalog registration remains deferred until `DimAligned` is added to the
//! host command registry and UI content.
//!
//! # State machine
//!
//! ```text
//! FirstPoint -> SecondPoint -> DimensionLineLocation -> Ready (Single mode)
//!    |                                                -> NextChainPoint (Continue / Baseline)
//!    +-> SelectObject -> AwaitService -> DimensionLineLocation
//! ```
//!
//! - `Continue`: chains each subsequent dimension from the previous second point.
//! - `Baseline`: starts each subsequent dimension from the original first point,
//!   offsetting the dimension line by `style.baseline_spacing`.
//! - `Undo`: removes only the last chained dimension inside the command.
//! - `Cancel` at any prompt leaves the document unchanged (`Cancelled`).
//! - All created dimensions in a completed run are emitted as separate output
//!   object specifications in one [`v1::PlanV1`] with
//!   `HistoryIntentV1::ExistingSingleRecordOnApply` (one Undo step).

pub mod v1 {
    use narwhal_pure_core::dim_aligned::{
        build_dimension_record, compute_aligned_dimension, compute_offset_aligned_dimension,
        AnnotationStyle, AnnotationStyleTable, CPlaneFrame, DimAlignedError, DimAlignedRecord,
        MAX_STYLES,
    };

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/result/action/plan lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output dimension instances in one command run.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate text/blob/token payload bytes.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// A world point in model units.
    pub type Point3 = [f64; 3];

    /// A stable 16-byte object identity. The all-zero value is never an identity.
    pub type ObjectIdV1 = [u8; 16];

    /// Which sub-object of an owner a component reference names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// A typed sub-object reference: owner identity, kind, occurrence and revision.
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

    /// Geometry authority backing a resolved curve/edge endpoint query.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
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
        /// The default construction plane used when the host reports none.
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

        fn to_pure(self) -> CPlaneFrame {
            CPlaneFrame {
                origin: self.origin,
                x_axis: self.x_axis,
                y_axis: self.y_axis,
                z_axis: self.z_axis,
            }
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

    /// Typed error codes for `DimAligned`.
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
        CoincidentPoints,
        DegenerateFrame,
        InvalidStyle,
        InvalidSelection,
        NothingToUndo,
        InexactGeometry,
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
        FirstPoint,
        SecondPoint,
        DimensionLineLocation,
        NextPoint,
        Point,
        Scalar,
        CPlane,
        AnnotationStyle,
        Options,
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

        /// Structural validation of a received error record.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "DimAligned: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "DimAligned: the error diagnostic exceeds the text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// The one operation this family implements.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimAlignedOperationV1 {
        DimAligned,
    }

    /// Chaining mode for subsequent dimension picks.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ChainModeV1 {
        Single,
        Continue,
        Baseline,
    }

    /// Persisted session options for `DimAligned`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct DimAlignedOptionsV1 {
        pub annotation_style: String,
        pub chain_mode: ChainModeV1,
        pub text_override: Option<String>,
    }

    impl Default for DimAlignedOptionsV1 {
        fn default() -> Self {
            Self {
                annotation_style: "Default".to_owned(),
                chain_mode: ChainModeV1::Single,
                text_override: None,
            }
        }
    }

    /// The family half of the initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: DimAlignedOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: DimAlignedOptionsV1,
        pub styles: Vec<AnnotationStyle>,
    }

    impl FamilyInputV1 {
        /// Convenience constructor using the default style table.
        pub fn with_defaults(cplane: CPlaneFrameV1) -> Self {
            Self {
                operation: DimAlignedOperationV1::DimAligned,
                cplane,
                options: DimAlignedOptionsV1::default(),
                styles: vec![AnnotationStyle::default()],
            }
        }
    }

    /// The complete initial snapshot. Validated before a session exists.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Command options accepted during a `DimAligned` session.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum DimAlignedOptionV1 {
        AnnotationStyle(String),
        Object,
        Continue,
        Baseline,
        Single,
        Undo,
    }

    /// A parsed answer.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        FirstPoint(Point3),
        SecondPoint(Point3),
        DimensionLineLocation(Point3),
        NextPoint(Point3),
        Option(DimAlignedOptionV1),
    }

    /// A typed service refusal.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Exact-geometry service requests emitted by `DimAligned`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        /// Query exact endpoints of a selected curve or master brep edge from `geometry_core`.
        ResolveObjectEndpoints {
            operand: OperandRefV1,
            cplane: CPlaneFrameV1,
        },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveObjectEndpoints { .. } => FamilyServiceKindV1::ResolveObjectEndpoints,
            }
        }
    }

    /// Typed service reply payload for `DimAligned`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        ObjectEndpointsResolved {
            p1: Point3,
            p2: Point3,
            authority: ExactAuthorityV1,
            recipe_valid: bool,
        },
        NamedRefusal(NamedRefusal),
    }

    /// Which service a correlation names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveObjectEndpoints,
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

    /// The value of one event: a parsed answer or a service reply.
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

    /// Declared source-compatible session actions.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

    /// The prompt an `AwaitInput` step is waiting on.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        FirstPoint,
        SecondPoint,
        DimensionLineLocation,
        NextChainPoint,
        SelectObject,
    }

    impl FamilyPromptV1 {
        /// Prompt label shown to the caller.
        pub fn text(self) -> &'static str {
            match self {
                Self::FirstPoint => "First extension line origin:",
                Self::SecondPoint => "Second extension line origin:",
                Self::DimensionLineLocation => "Dimension line location:",
                Self::NextChainPoint => "Next extension line origin (press Enter when done):",
                Self::SelectObject => "Select curve or edge to dimension:",
            }
        }
    }

    /// Why an accepted event produced no change. `DimAligned` never produces one.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// The typed outcome of one step.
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

    /// One reply step. Always schema version 1.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// The Undo intent of a plan.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// How each aligned dimension object is produced.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimAlignedProducerV1 {
        ExactAlignedAnnotation,
    }

    /// One planned aligned linear dimension object (each is its own document object).
    #[derive(Clone, Debug, PartialEq)]
    pub struct DimAlignedObjectSpecV1 {
        pub source_p1: Point3,
        pub source_p2: Point3,
        pub record: DimAlignedRecord,
        pub style: AnnotationStyle,
    }

    /// Operation-specific plan data.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        DimAligned {
            cplane: CPlaneFrameV1,
            dimensions: Vec<DimAlignedObjectSpecV1>,
            producer: DimAlignedProducerV1,
        },
    }

    /// An immutable intent for the host to materialize the planned dimensions
    /// as distinct annotation objects within a single Undo record.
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
        /// Structural, version, identity, bound, and family invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "DimAligned: unsupported plan schema version",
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
                    "DimAligned: the plan record count overflows",
                    false,
                )
            })?;
            let dim_count = match &self.family {
                FamilyPlanV1::DimAligned { dimensions, .. } => dimensions.len(),
            };
            let records = operands
                .checked_add(self.consume_ids.len())
                .and_then(|n| n.checked_add(dim_count))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DimAligned: the plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimAligned: the plan exceeds the record limit",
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
                    "DimAligned: dimension creation consumes no existing objects",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::HistoryIntent,
                    "DimAligned: the command run must commit as one Undo step",
                    false,
                ));
            }
            match &self.family {
                FamilyPlanV1::DimAligned {
                    cplane,
                    dimensions,
                    producer: DimAlignedProducerV1::ExactAlignedAnnotation,
                } => {
                    if !cplane.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::CPlane,
                            "DimAligned: the plan construction plane is not finite",
                            false,
                        ));
                    }
                    if cplane.to_pure().validated().is_err() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::DegenerateFrame,
                            correlation,
                            FamilyFieldV1::CPlane,
                            "DimAligned: the plan construction plane is degenerate",
                            false,
                        ));
                    }
                    if dimensions.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimAligned: a ready plan must contain at least one dimension",
                            false,
                        ));
                    }
                    if dimensions.len() > MAX_OUTPUT_INSTANCES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimAligned: the plan exceeds the output-instance limit",
                            false,
                        ));
                    }
                    let mut total_payload = 0usize;
                    for spec in dimensions {
                        validate_finite_point(
                            spec.source_p1,
                            correlation,
                            FamilyFieldV1::FirstPoint,
                            "DimAligned: dimension source_p1 is not finite",
                        )?;
                        validate_finite_point(
                            spec.source_p2,
                            correlation,
                            FamilyFieldV1::SecondPoint,
                            "DimAligned: dimension source_p2 is not finite",
                        )?;
                        let geom = &spec.record.geometry;
                        for (field, pt) in [
                            (FamilyFieldV1::Plan, geom.ext1_origin),
                            (FamilyFieldV1::Plan, geom.ext2_origin),
                            (FamilyFieldV1::Plan, geom.dim_line_start),
                            (FamilyFieldV1::Plan, geom.dim_line_end),
                            (FamilyFieldV1::Plan, geom.text_position),
                            (FamilyFieldV1::Plan, geom.direction),
                            (FamilyFieldV1::Plan, geom.in_plane_normal),
                        ] {
                            validate_finite_point(
                                pt,
                                correlation,
                                field,
                                "DimAligned: dimension geometry point is not finite",
                            )?;
                        }
                        if !geom.uv1[0].is_finite()
                            || !geom.uv1[1].is_finite()
                            || !geom.uv2[0].is_finite()
                            || !geom.uv2[1].is_finite()
                            || !geom.signed_offset.is_finite()
                        {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                correlation,
                                FamilyFieldV1::Plan,
                                "DimAligned: dimension geometry scalar is not finite",
                                false,
                            ));
                        }
                        if !geom.measurement.is_finite() || geom.measurement <= 0.0 {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::CoincidentPoints,
                                correlation,
                                FamilyFieldV1::Plan,
                                "DimAligned: dimension measurement must be finite and positive",
                                false,
                            ));
                        }
                        spec.style.validate().map_err(|_| {
                            ErrorV1::new(
                                ErrorCodeV1::InvalidStyle,
                                correlation,
                                FamilyFieldV1::AnnotationStyle,
                                "DimAligned: invalid style in plan",
                                false,
                            )
                        })?;
                        if spec.record.formatted_text.len() > MAX_TEXT_BYTES
                            || spec.record.style_name.len() > MAX_TEXT_BYTES
                            || spec
                                .record
                                .text_override
                                .as_ref()
                                .is_some_and(|s| s.len() > MAX_TEXT_BYTES)
                        {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::Plan,
                                "DimAligned: dimension text exceeds text limit",
                                false,
                            ));
                        }
                        let spec_bytes = spec_payload_bytes(spec).ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::Plan,
                                "DimAligned: plan payload size overflows",
                                false,
                            )
                        })?;
                        total_payload = total_payload.checked_add(spec_bytes).ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::Plan,
                                "DimAligned: plan payload size overflows",
                                false,
                            )
                        })?;
                        if total_payload > MAX_PAYLOAD_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::Plan,
                                "DimAligned: plan payload exceeds limit",
                                false,
                            ));
                        }
                    }
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        FirstPoint,
        SecondPoint,
        DimensionLineLocation,
        NextChainPoint,
        SelectObject,
        Service,
        Closed,
    }

    /// One independent `DimAligned` session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        cplane: CPlaneFrameV1,
        options: DimAlignedOptionsV1,
        style_table: AnnotationStyleTable,
        expected_operands: Vec<OperandRefV1>,
        original_first_point: Option<Point3>,
        first_point: Option<Point3>,
        second_point: Option<Point3>,
        dimensions: Vec<DimAlignedObjectSpecV1>,
        staged_payload_bytes: usize,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate the initial snapshot and start at `FirstPoint`.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let style_table = validate_input(&input)?;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                cplane: input.family.cplane,
                options: input.family.options,
                style_table,
                expected_operands: input.operands,
                original_first_point: None,
                first_point: None,
                second_point: None,
                dimensions: Vec::new(),
                staged_payload_bytes: 0,
                stage: StageV1::FirstPoint,
                pending: None,
                next_service_id: 1,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::FirstPoint,
                    diagnostic: None,
                    actions: Vec::new(),
                },
            };
            Ok((session, step))
        }

        /// The prompt the session is currently waiting on, if any.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::FirstPoint => Some(FamilyPromptV1::FirstPoint),
                StageV1::SecondPoint => Some(FamilyPromptV1::SecondPoint),
                StageV1::DimensionLineLocation => Some(FamilyPromptV1::DimensionLineLocation),
                StageV1::NextChainPoint => Some(FamilyPromptV1::NextChainPoint),
                StageV1::SelectObject => Some(FamilyPromptV1::SelectObject),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// True once the session is complete or cancelled.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// The outstanding service request, if the session is awaiting one.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// The last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Current persisted options in this session.
        pub fn options(&self) -> &DimAlignedOptionsV1 {
            &self.options
        }

        /// Snapshot of persisted options suitable for seeding the next session.
        pub fn remembered_options(&self) -> DimAlignedOptionsV1 {
            self.options.clone()
        }

        /// Dimensions currently staged in this session (before final apply or undo).
        pub fn staged_dimensions(&self) -> &[DimAlignedObjectSpecV1] {
            &self.dimensions
        }

        /// Progress the session by one event. On `Err` the session is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "DimAligned: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "DimAligned: unsupported event schema version",
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;
            let correlation = event.correlation;
            let outcome = match event.value {
                EventValueV1::Parsed(input) => self.feed_parsed(input, correlation)?,
                EventValueV1::ServiceReply(reply) => self.feed_reply(reply, &correlation)?,
            };
            self.correlation = correlation;
            self.revision = correlation.document_revision;
            match &outcome {
                StepOutcomeV1::Ready { .. }
                | StepOutcomeV1::NoChange { .. }
                | StepOutcomeV1::Cancelled
                | StepOutcomeV1::Refused { terminal: true, .. } => {
                    self.stage = StageV1::Closed;
                    self.pending = None;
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
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::FirstPoint);
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: Vec::new(),
            }
        }

        fn await_current(&self) -> StepOutcomeV1 {
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::FirstPoint);
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: None,
                actions: Vec::new(),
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
                    "DimAligned: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "DimAligned: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimAligned: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimAligned: the request was already accepted",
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
                    "DimAligned: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn active_style(&self, correlation: CorrelationV1) -> Result<AnnotationStyle, ErrorV1> {
            self.style_table
                .get(&self.options.annotation_style)
                .cloned()
                .ok_or_else(|| {
                    self.error(
                        ErrorCodeV1::InvalidStyle,
                        Some(correlation),
                        FamilyFieldV1::AnnotationStyle,
                        "DimAligned: active annotation style is missing",
                    )
                })
        }

        fn feed_parsed(
            &mut self,
            input: ParsedInputV1,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::Service {
                return match input {
                    ParsedInputV1::Cancel => {
                        self.dimensions.clear();
                        self.staged_payload_bytes = 0;
                        Ok(StepOutcomeV1::Cancelled)
                    }
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(correlation),
                        FamilyFieldV1::ServiceReply,
                        "DimAligned: a service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Cancel => {
                    self.dimensions.clear();
                    self.staged_payload_bytes = 0;
                    Ok(StepOutcomeV1::Cancelled)
                }
                ParsedInputV1::Enter => self.handle_enter(correlation),
                ParsedInputV1::Option(option) => self.handle_option(option, correlation),
                ParsedInputV1::Text(text) => self.handle_text(&text, correlation),
                ParsedInputV1::Select(operands) => self.handle_select(operands, correlation),
                ParsedInputV1::Scalar(_) => Ok(self.retry(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Scalar,
                    "DimAligned: a point or option is expected at this prompt",
                )),
                ParsedInputV1::Point(point) => self.handle_point(point, correlation),
                ParsedInputV1::FirstPoint(point) => {
                    if self.stage == StageV1::FirstPoint {
                        self.handle_point(point, correlation)
                    } else {
                        Ok(self.retry(
                            correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::FirstPoint,
                            "DimAligned: the first point is not the current prompt",
                        ))
                    }
                }
                ParsedInputV1::SecondPoint(point) => {
                    if self.stage == StageV1::SecondPoint {
                        self.handle_point(point, correlation)
                    } else {
                        Ok(self.retry(
                            correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::SecondPoint,
                            "DimAligned: the second point is not the current prompt",
                        ))
                    }
                }
                ParsedInputV1::DimensionLineLocation(point) => {
                    if self.stage == StageV1::DimensionLineLocation {
                        self.handle_point(point, correlation)
                    } else {
                        Ok(self.retry(
                            correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::DimensionLineLocation,
                            "DimAligned: the dimension-line location is not the current prompt",
                        ))
                    }
                }
                ParsedInputV1::NextPoint(point) => {
                    if self.stage == StageV1::NextChainPoint {
                        self.handle_point(point, correlation)
                    } else {
                        Ok(self.retry(
                            correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::NextPoint,
                            "DimAligned: a chained point is not expected at the current prompt",
                        ))
                    }
                }
            }
        }

        fn handle_enter(&mut self, correlation: CorrelationV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::NextChainPoint && !self.dimensions.is_empty() {
                let plan = self.build_plan(correlation)?;
                return Ok(StepOutcomeV1::Ready { plan });
            }
            self.dimensions.clear();
            self.staged_payload_bytes = 0;
            Ok(StepOutcomeV1::Cancelled)
        }

        fn handle_option(
            &mut self,
            option: DimAlignedOptionV1,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match option {
                DimAlignedOptionV1::AnnotationStyle(name) => {
                    if self.style_table.set_current(&name).is_err() {
                        return Ok(self.retry(
                            correlation,
                            ErrorCodeV1::InvalidStyle,
                            FamilyFieldV1::AnnotationStyle,
                            "DimAligned: unknown annotation style",
                        ));
                    }
                    self.options.annotation_style = self.style_table.current_name().to_owned();
                    Ok(self.await_current())
                }
                DimAlignedOptionV1::Object => {
                    if matches!(self.stage, StageV1::FirstPoint | StageV1::SelectObject) {
                        self.stage = StageV1::SelectObject;
                        Ok(self.await_current())
                    } else {
                        Ok(self.retry(
                            correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Option,
                            "DimAligned: Object selection is only available at the first prompt",
                        ))
                    }
                }
                DimAlignedOptionV1::Continue => {
                    self.options.chain_mode = ChainModeV1::Continue;
                    if self.stage == StageV1::NextChainPoint {
                        if let Some(last) = self.dimensions.last() {
                            self.first_point = Some(last.source_p2);
                        }
                    }
                    Ok(self.await_current())
                }
                DimAlignedOptionV1::Baseline => {
                    self.options.chain_mode = ChainModeV1::Baseline;
                    if self.stage == StageV1::NextChainPoint {
                        if let Some(orig) = self.original_first_point {
                            self.first_point = Some(orig);
                        }
                    }
                    Ok(self.await_current())
                }
                DimAlignedOptionV1::Single => {
                    if self.stage == StageV1::NextChainPoint && !self.dimensions.is_empty() {
                        let plan = self.build_plan(correlation)?;
                        self.options.chain_mode = ChainModeV1::Single;
                        return Ok(StepOutcomeV1::Ready { plan });
                    }
                    self.options.chain_mode = ChainModeV1::Single;
                    Ok(self.await_current())
                }
                DimAlignedOptionV1::Undo => Ok(self.handle_undo(correlation)),
            }
        }

        fn handle_undo(&mut self, correlation: CorrelationV1) -> StepOutcomeV1 {
            let Some(removed) = self.dimensions.pop() else {
                return self.retry(
                    correlation,
                    ErrorCodeV1::NothingToUndo,
                    FamilyFieldV1::Option,
                    "DimAligned: nothing to undo",
                );
            };
            if let Some(bytes) = spec_payload_bytes(&removed) {
                self.staged_payload_bytes = self.staged_payload_bytes.saturating_sub(bytes);
            }
            if let Some(last) = self.dimensions.last() {
                self.first_point = match self.options.chain_mode {
                    ChainModeV1::Baseline => self.original_first_point,
                    ChainModeV1::Continue | ChainModeV1::Single => Some(last.source_p2),
                };
                self.second_point = None;
                self.stage = StageV1::NextChainPoint;
            } else {
                self.first_point = Some(removed.source_p1);
                self.second_point = Some(removed.source_p2);
                self.stage = StageV1::DimensionLineLocation;
            }
            self.await_current()
        }

        fn handle_text(
            &mut self,
            text: &str,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let word = text.trim();
            if word.eq_ignore_ascii_case("Continue") {
                return self.handle_option(DimAlignedOptionV1::Continue, correlation);
            }
            if word.eq_ignore_ascii_case("Baseline") {
                return self.handle_option(DimAlignedOptionV1::Baseline, correlation);
            }
            if word.eq_ignore_ascii_case("Single") {
                return self.handle_option(DimAlignedOptionV1::Single, correlation);
            }
            if word.eq_ignore_ascii_case("Object") {
                return self.handle_option(DimAlignedOptionV1::Object, correlation);
            }
            if word.eq_ignore_ascii_case("Undo") {
                return self.handle_option(DimAlignedOptionV1::Undo, correlation);
            }
            if let Some((key, value)) = word.split_once('=') {
                if key.trim().eq_ignore_ascii_case("AnnotationStyle") {
                    return self.handle_option(
                        DimAlignedOptionV1::AnnotationStyle(value.trim().to_owned()),
                        correlation,
                    );
                }
            }
            Ok(self.retry(
                correlation,
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "DimAligned: text input is not supported at this prompt",
            ))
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
                    "DimAligned: select the Object option before picking a curve or edge",
                ));
            }
            if operands.len() != 1 {
                return Ok(self.retry(
                    correlation,
                    ErrorCodeV1::InvalidSelection,
                    FamilyFieldV1::Selection,
                    "DimAligned: select exactly one curve or edge",
                ));
            }
            let operand = operands.into_iter().next().ok_or_else(|| {
                self.error(
                    ErrorCodeV1::InvalidSelection,
                    Some(correlation),
                    FamilyFieldV1::Selection,
                    "DimAligned: missing operand",
                )
            })?;
            if let Some(comp) = &operand.component {
                if comp.kind != ComponentKindV1::Edge {
                    return Ok(self.retry(
                        correlation,
                        ErrorCodeV1::InvalidSelection,
                        FamilyFieldV1::Selection,
                        "DimAligned: sub-object selection must be a master edge",
                    ));
                }
            }
            let existing_records = operand_records(&self.expected_operands).unwrap_or(MAX_RECORDS);
            let new_records = if operand.component.is_some() { 2 } else { 1 };
            let combined = existing_records
                .checked_add(new_records)
                .and_then(|n| n.checked_add(self.dimensions.len()))
                .ok_or_else(|| {
                    self.error(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Operand,
                        "DimAligned: combined operand record count overflows",
                    )
                })?;
            if combined > MAX_RECORDS {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Operand,
                    "DimAligned: selecting this object would exceed the record limit",
                ));
            }
            let service_request_id = self.next_service_id;
            let next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "DimAligned: service request counter exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: correlation.document_revision,
                    kind: FamilyServiceKindV1::ResolveObjectEndpoints,
                },
                request: FamilyServiceRequestV1::ResolveObjectEndpoints {
                    operand: operand.clone(),
                    cplane: self.cplane,
                },
            };
            self.next_service_id = next_service_id;
            self.expected_operands.push(operand);
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn check_prospective_budget(
            &self,
            extra_spec: &DimAlignedObjectSpecV1,
            correlation: CorrelationV1,
        ) -> Result<usize, ErrorV1> {
            let next_dim_count = self.dimensions.len().checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Plan,
                    "DimAligned: output dimension count overflows",
                )
            })?;
            if next_dim_count > MAX_OUTPUT_INSTANCES {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Plan,
                    "DimAligned: output dimension limit exceeded",
                ));
            }
            let existing_operands = operand_records(&self.expected_operands).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Plan,
                    "DimAligned: operand record count overflows",
                )
            })?;
            let total_records = existing_operands
                .checked_add(next_dim_count)
                .ok_or_else(|| {
                    self.error(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Plan,
                        "DimAligned: total record count overflows",
                    )
                })?;
            if total_records > MAX_RECORDS {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Plan,
                    "DimAligned: plan record limit exceeded",
                ));
            }
            let extra_bytes = spec_payload_bytes(extra_spec).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Plan,
                    "DimAligned: dimension payload size overflows",
                )
            })?;
            let total_payload = self
                .staged_payload_bytes
                .checked_add(extra_bytes)
                .ok_or_else(|| {
                    self.error(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Plan,
                        "DimAligned: plan payload size overflows",
                    )
                })?;
            if total_payload > MAX_PAYLOAD_BYTES {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Plan,
                    "DimAligned: plan payload limit exceeded",
                ));
            }
            Ok(extra_bytes)
        }

        fn handle_point(
            &mut self,
            point: Point3,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let field = match self.stage {
                StageV1::FirstPoint => FamilyFieldV1::FirstPoint,
                StageV1::SecondPoint => FamilyFieldV1::SecondPoint,
                StageV1::DimensionLineLocation => FamilyFieldV1::DimensionLineLocation,
                StageV1::NextChainPoint => FamilyFieldV1::NextPoint,
                StageV1::SelectObject => FamilyFieldV1::Selection,
                StageV1::Service | StageV1::Closed => unreachable!("handled in feed_parsed"),
            };
            validate_finite_point(
                point,
                Some(correlation),
                field,
                "DimAligned: the point is not finite",
            )?;
            match self.stage {
                StageV1::SelectObject => Ok(self.retry(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DimAligned: a curve or edge selection is expected",
                )),
                StageV1::FirstPoint => {
                    self.original_first_point = Some(point);
                    self.first_point = Some(point);
                    self.stage = StageV1::SecondPoint;
                    Ok(self.await_current())
                }
                StageV1::SecondPoint => {
                    let Some(p1) = self.first_point else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(correlation),
                            FamilyFieldV1::FirstPoint,
                            "DimAligned: first point is missing",
                        ));
                    };
                    if let Err(err) = self.compute_record(p1, point, point, None) {
                        return self.map_compute_error(
                            err,
                            FamilyFieldV1::SecondPoint,
                            correlation,
                        );
                    }
                    self.second_point = Some(point);
                    self.stage = StageV1::DimensionLineLocation;
                    Ok(self.await_current())
                }
                StageV1::DimensionLineLocation => {
                    let (Some(p1), Some(p2)) = (self.first_point, self.second_point) else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(correlation),
                            FamilyFieldV1::Family,
                            "DimAligned: extension origins are incomplete",
                        ));
                    };
                    let spec = match self.compute_record(p1, p2, point, None) {
                        Ok(spec) => spec,
                        Err(err) => {
                            return self.map_compute_error(
                                err,
                                FamilyFieldV1::DimensionLineLocation,
                                correlation,
                            )
                        }
                    };
                    let extra_bytes = self.check_prospective_budget(&spec, correlation)?;
                    if self.options.chain_mode == ChainModeV1::Single {
                        let plan = PlanV1 {
                            schema_version: SCHEMA_VERSION,
                            correlation,
                            expected_operands: self.expected_operands.clone(),
                            consume_ids: Vec::new(),
                            history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                            family: FamilyPlanV1::DimAligned {
                                cplane: self.cplane,
                                dimensions: vec![spec.clone()],
                                producer: DimAlignedProducerV1::ExactAlignedAnnotation,
                            },
                        };
                        plan.validate()?;
                        self.dimensions.push(spec);
                        self.staged_payload_bytes += extra_bytes;
                        return Ok(StepOutcomeV1::Ready { plan });
                    }
                    self.dimensions.push(spec);
                    self.staged_payload_bytes += extra_bytes;
                    match self.options.chain_mode {
                        ChainModeV1::Single => unreachable!("handled above"),
                        ChainModeV1::Continue => {
                            self.first_point = Some(p2);
                            self.second_point = None;
                            self.stage = StageV1::NextChainPoint;
                            Ok(self.await_current())
                        }
                        ChainModeV1::Baseline => {
                            self.first_point = self.original_first_point;
                            self.second_point = None;
                            self.stage = StageV1::NextChainPoint;
                            Ok(self.await_current())
                        }
                    }
                }
                StageV1::NextChainPoint => {
                    let Some(prev) = self.dimensions.last() else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(correlation),
                            FamilyFieldV1::Family,
                            "DimAligned: no previous dimension to chain from",
                        ));
                    };
                    let style = self.active_style(correlation)?;
                    let (anchor_p1, spec_res) = match self.options.chain_mode {
                        ChainModeV1::Baseline => {
                            let anchor = self.original_first_point.ok_or_else(|| {
                                self.error(
                                    ErrorCodeV1::OutOfOrderRequest,
                                    Some(correlation),
                                    FamilyFieldV1::FirstPoint,
                                    "DimAligned: original first point is missing",
                                )
                            })?;
                            let next_offset = match compute_aligned_dimension(
                                self.cplane.to_pure(),
                                anchor,
                                point,
                                point,
                            ) {
                                Ok(new_basis) => {
                                    let prev_side_sign =
                                        if prev.record.geometry.signed_offset >= 0.0 {
                                            1.0
                                        } else {
                                            -1.0
                                        };
                                    let pn = prev.record.geometry.in_plane_normal;
                                    let nn = new_basis.in_plane_normal;
                                    let align = prev_side_sign
                                        * (pn[0] * nn[0] + pn[1] * nn[1] + pn[2] * nn[2]);
                                    let new_sign = if align >= 0.0 { 1.0 } else { -1.0 };
                                    new_sign
                                        * (prev.record.geometry.signed_offset.abs()
                                            + style.baseline_spacing)
                                }
                                Err(err) => {
                                    return self.map_compute_error(
                                        err,
                                        FamilyFieldV1::NextPoint,
                                        correlation,
                                    )
                                }
                            };
                            (
                                anchor,
                                self.compute_record(anchor, point, point, Some(next_offset)),
                            )
                        }
                        ChainModeV1::Continue | ChainModeV1::Single => {
                            let anchor = prev.source_p2;
                            let res = self.compute_record(
                                anchor,
                                point,
                                prev.record.geometry.dim_line_end,
                                None,
                            );
                            (anchor, res)
                        }
                    };
                    let spec = match spec_res {
                        Ok(spec) => spec,
                        Err(err) => {
                            return self.map_compute_error(
                                err,
                                FamilyFieldV1::NextPoint,
                                correlation,
                            )
                        }
                    };
                    let extra_bytes = self.check_prospective_budget(&spec, correlation)?;
                    self.first_point = Some(anchor_p1);
                    self.dimensions.push(spec);
                    self.staged_payload_bytes += extra_bytes;
                    Ok(self.await_current())
                }
                StageV1::Service | StageV1::Closed => unreachable!("handled above"),
            }
        }

        fn compute_record(
            &self,
            p1: Point3,
            p2: Point3,
            loc: Point3,
            explicit_offset: Option<f64>,
        ) -> Result<DimAlignedObjectSpecV1, DimAlignedError> {
            let pure_frame = self.cplane.to_pure();
            let geom = match explicit_offset {
                Some(offset) => compute_offset_aligned_dimension(pure_frame, p1, p2, offset)?,
                None => compute_aligned_dimension(pure_frame, p1, p2, loc)?,
            };
            let style = self
                .style_table
                .get(&self.options.annotation_style)
                .cloned()
                .ok_or_else(|| {
                    DimAlignedError::StyleNotFound(self.options.annotation_style.clone())
                })?;
            let record: DimAlignedRecord =
                build_dimension_record(geom, &style, self.options.text_override.as_deref())?;
            Ok(DimAlignedObjectSpecV1 {
                source_p1: p1,
                source_p2: p2,
                record,
                style,
            })
        }

        fn map_compute_error(
            &self,
            err: DimAlignedError,
            field: FamilyFieldV1,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match err {
                DimAlignedError::NonFinite => Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    field,
                    "DimAligned: calculation overflowed to non-finite",
                )),
                DimAlignedError::CoincidentPoints => Ok(self.retry(
                    correlation,
                    ErrorCodeV1::CoincidentPoints,
                    field,
                    "DimAligned: the two extension origins project to the same CPlane point",
                )),
                DimAlignedError::DegenerateFrame | DimAlignedError::NonOrthogonalFrame => Err(self
                    .error(
                        ErrorCodeV1::DegenerateFrame,
                        Some(correlation),
                        FamilyFieldV1::CPlane,
                        "DimAligned: construction plane is degenerate",
                    )),
                other => Err(self.error(
                    ErrorCodeV1::InvalidStyle,
                    Some(correlation),
                    FamilyFieldV1::AnnotationStyle,
                    &format!("DimAligned: dimension formatting error: {other:?}"),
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
                    "DimAligned: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "DimAligned: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "DimAligned: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "DimAligned: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "DimAligned: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "DimAligned: the service reply has the wrong kind",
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
                                "DimAligned: the service refusal belongs to another session or document",
                            ));
                        }
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::ObjectEndpointsResolved {
                    p1,
                    p2,
                    authority: _,
                    recipe_valid,
                } => {
                    if !recipe_valid {
                        return Err(self.error(
                            ErrorCodeV1::InexactGeometry,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            "DimAligned: exact curve or master edge recipe is required (mesh proxy refused)",
                        ));
                    }
                    if let Err(err) = self.compute_record(p1, p2, p2, None) {
                        return match err {
                            DimAlignedError::CoincidentPoints => Ok(StepOutcomeV1::Refused {
                                error: ErrorV1::new(
                                    ErrorCodeV1::CoincidentPoints,
                                    Some(*event),
                                    FamilyFieldV1::ServiceReply,
                                    "DimAligned: selected object endpoints project to the same CPlane point",
                                    false,
                                ),
                                terminal: true,
                            }),
                            other => self.map_compute_error(other, FamilyFieldV1::ServiceReply, *event),
                        };
                    }
                    self.pending = None;
                    self.original_first_point = Some(p1);
                    self.first_point = Some(p1);
                    self.second_point = Some(p2);
                    self.stage = StageV1::DimensionLineLocation;
                    Ok(self.await_current())
                }
            }
        }

        fn build_plan(&self, correlation: CorrelationV1) -> Result<PlanV1, ErrorV1> {
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                expected_operands: self.expected_operands.clone(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::DimAligned {
                    cplane: self.cplane,
                    dimensions: self.dimensions.clone(),
                    producer: DimAlignedProducerV1::ExactAlignedAnnotation,
                },
            };
            plan.validate()?;
            Ok(plan)
        }
    }

    fn spec_payload_bytes(spec: &DimAlignedObjectSpecV1) -> Option<usize> {
        spec.record
            .formatted_text
            .len()
            .checked_add(spec.record.style_name.len())
            .and_then(|n| n.checked_add(spec.style.name.len()))
            .and_then(|n| n.checked_add(spec.style.prefix.len()))
            .and_then(|n| n.checked_add(spec.style.suffix.len()))
            .and_then(|n| n.checked_add(spec.record.text_override.as_ref().map_or(0, String::len)))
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
                "DimAligned: the correlation identity is nil",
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
                "DimAligned: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "DimAligned: a component owner identity is nil",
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

    fn validate_finite_point(
        point: Point3,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        if !point.iter().all(|v| v.is_finite()) {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                diagnostic,
                false,
            ));
        }
        Ok(())
    }

    fn validate_finite_scalar(
        value: f64,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        if !value.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                diagnostic,
                false,
            ));
        }
        Ok(())
    }

    fn validate_input(input: &InputV1) -> Result<AnnotationStyleTable, ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "DimAligned: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "DimAligned: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "DimAligned: the operand list exceeds the record limit",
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
                    "DimAligned: the input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DimAligned: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "DimAligned: the construction plane is not finite",
                false,
            ));
        }
        if input.family.cplane.to_pure().validated().is_err() {
            return Err(ErrorV1::new(
                ErrorCodeV1::DegenerateFrame,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "DimAligned: the construction plane is degenerate",
                false,
            ));
        }
        if input.family.options.annotation_style.len() > MAX_TEXT_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::AnnotationStyle,
                "DimAligned: annotation style name exceeds text limit",
                false,
            ));
        }
        if let Some(ovr) = &input.family.options.text_override {
            if ovr.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(input.correlation),
                    FamilyFieldV1::Options,
                    "DimAligned: text override exceeds text limit",
                    false,
                ));
            }
        }
        if input.family.styles.len() > MAX_STYLES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::AnnotationStyle,
                "DimAligned: style table exceeds maximum style count",
                false,
            ));
        }
        let default_fallback;
        let styles: &[AnnotationStyle] = if input.family.styles.is_empty() {
            default_fallback = [AnnotationStyle::default()];
            &default_fallback
        } else {
            &input.family.styles
        };
        let mut iter = styles.iter();
        let first = iter.next().ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::InvalidStyle,
                Some(input.correlation),
                FamilyFieldV1::AnnotationStyle,
                "DimAligned: annotation style table is empty",
                false,
            )
        })?;
        let mut table = AnnotationStyleTable::with_default(first.clone()).map_err(|_| {
            ErrorV1::new(
                ErrorCodeV1::InvalidStyle,
                Some(input.correlation),
                FamilyFieldV1::AnnotationStyle,
                "DimAligned: invalid default annotation style",
                false,
            )
        })?;
        for style in iter {
            table.insert(style.clone()).map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::InvalidStyle,
                    Some(input.correlation),
                    FamilyFieldV1::AnnotationStyle,
                    "DimAligned: invalid annotation style",
                    false,
                )
            })?;
        }
        table
            .set_current(&input.family.options.annotation_style)
            .map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::InvalidStyle,
                    Some(input.correlation),
                    FamilyFieldV1::AnnotationStyle,
                    "DimAligned: unknown active annotation style",
                    false,
                )
            })?;
        match input.family.operation {
            DimAlignedOperationV1::DimAligned => {}
        }
        Ok(table)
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
                            "DimAligned: the text exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Option(DimAlignedOptionV1::AnnotationStyle(name)) => {
                    if name.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::AnnotationStyle,
                            "DimAligned: the style name exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "DimAligned: the selection exceeds the record limit",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::Point(point) => validate_finite_point(
                    *point,
                    Some(correlation),
                    FamilyFieldV1::Point,
                    "DimAligned: the point is not finite",
                )?,
                ParsedInputV1::FirstPoint(point) => validate_finite_point(
                    *point,
                    Some(correlation),
                    FamilyFieldV1::FirstPoint,
                    "DimAligned: the first point is not finite",
                )?,
                ParsedInputV1::SecondPoint(point) => validate_finite_point(
                    *point,
                    Some(correlation),
                    FamilyFieldV1::SecondPoint,
                    "DimAligned: the second point is not finite",
                )?,
                ParsedInputV1::DimensionLineLocation(point) => validate_finite_point(
                    *point,
                    Some(correlation),
                    FamilyFieldV1::DimensionLineLocation,
                    "DimAligned: the dimension-line location is not finite",
                )?,
                ParsedInputV1::NextPoint(point) => validate_finite_point(
                    *point,
                    Some(correlation),
                    FamilyFieldV1::NextPoint,
                    "DimAligned: the next point is not finite",
                )?,
                ParsedInputV1::Scalar(value) => validate_finite_scalar(
                    *value,
                    Some(correlation),
                    FamilyFieldV1::Scalar,
                    "DimAligned: the scalar is not finite",
                )?,
                ParsedInputV1::Enter | ParsedInputV1::Cancel | ParsedInputV1::Option(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "DimAligned: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::ObjectEndpointsResolved { p1, p2, .. } = &reply.result
                {
                    validate_finite_point(
                        *p1,
                        Some(correlation),
                        FamilyFieldV1::ServiceReply,
                        "DimAligned: resolved endpoint p1 is not finite",
                    )?;
                    validate_finite_point(
                        *p2,
                        Some(correlation),
                        FamilyFieldV1::ServiceReply,
                        "DimAligned: resolved endpoint p2 is not finite",
                    )?;
                }
            }
        }
        Ok(())
    }
}
