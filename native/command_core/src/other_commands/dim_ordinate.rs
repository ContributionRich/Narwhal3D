//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `DimOrdinate` command-state and request planning (Issue #959).
//!
//! # Behaviour contract
//!
//! - Repeat loop: prompt dimension point (world point, exact analytic circle
//!   edge, exact analytic cylinder master, or exact geometry operand via
//!   `ResolveExactFeatureCenter`) -> prompt leader end -> append ordinate
//!   dimension and loop back to dimension point until `Enter`.
//! - Axis selection (`Auto`): leader mostly vertical (`|dv| >= |du|`) picks X
//!   ordinate; mostly horizontal (`|du| > |dv|`) picks Y ordinate.
//! - Options:
//!   - `XDatum` / `YDatum` / `Auto`: forces or restores axis selection (persists).
//!   - `KinkOffset`: leader dogleg kink spacing `>= 0.0` (persists).
//!   - `AnnotationStyle`: annotation formatting style (persists).
//!   - `Basepoint`: overrides the ordinate datum basepoint for **this run only**;
//!     any new session reverts to the active CPlane origin.
//! - Values are always absolute (`>= 0.0`, never negative), stored as exact
//!   unrounded `f64`, and formatted via `narwhal_pure_core::unitformat`.
//! - Cancel at any prompt leaves the document unchanged (`NoNewRecord`); pressing
//!   `Enter` at `DimensionPoint` after placing one or more dimensions emits one
//!   `PlanV1` with `HistoryIntentV1::ExistingSingleRecordOnApply` (single Undo step).
//!
//! # OURS choices
//!
//! - This module is an offline Rust V1 library contract under
//!   `other_commands::dim_ordinate::v1`; `NATIVE` catalog registration and host
//!   UI wiring remain deferred until `DimOrdinate` is added to the host
//!   command registry and UI content.
//! - Pressing `Enter` on `LeaderEnd` (mid-dimension) cancels without partial
//!   document changes; pressing `Enter` on `DimensionPoint` with zero placed
//!   dimensions emits `StepOutcomeV1::NoChange { reason: NoDimensionsPlaced }`.
//! - Pressing `Enter` inside an option sub-prompt (`Basepoint`, `KinkOffset`,
//!   `AnnotationStyle`) returns to the prompt that opened it.

pub mod v1 {
    use narwhal_pure_core::dim_ordinate::{
        compute_ordinate_dimension, resolve_exact_feature_center, AnnotationStyle, CPlaneFrame,
        DimOrdinateError, ExactFeatureTarget, ExactGeometrySource, OrdinateAxis, OrdinateDatumMode,
        OrdinateDimensionSpec,
    };
    use narwhal_pure_core::unitformat::DisplayMode;

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/result/action/plan lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate text/blob/token payload bytes.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// A world point in model units.
    pub type Point3 = [f64; 3];
    /// A CPlane `(u, v)` point.
    pub type Point2 = [f64; 2];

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

        /// Convert to the pure-core `CPlaneFrame`.
        pub fn to_pure_frame(self) -> CPlaneFrame {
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

    /// Typed error alternatives for the `DimOrdinate` V1 contract.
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
        InvalidKinkOffset,
        InvalidAnnotationStyle,
        InvalidCPlane,
        DisplayProxyNotExact,
        InvalidExactGeometry,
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
        DimensionPoint,
        LeaderEnd,
        Basepoint,
        KinkOffset,
        AnnotationStyle,
        DatumMode,
        Point,
        Scalar,
        CPlane,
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

    /// A typed, bounded error. `retryable` means the command can continue at its
    /// current prompt; a rejected event is never retryable.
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
                    "DimOrdinate: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "DimOrdinate: the error diagnostic exceeds the text limit",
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
    pub enum DimOrdinateOperationV1 {
        DimOrdinate,
    }

    /// Resolved ordinate direction.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum OrdinateAxisV1 {
        X,
        Y,
    }

    impl From<OrdinateAxis> for OrdinateAxisV1 {
        fn from(value: OrdinateAxis) -> Self {
            match value {
                OrdinateAxis::X => Self::X,
                OrdinateAxis::Y => Self::Y,
            }
        }
    }

    /// Datum axis selection mode.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub enum OrdinateDatumModeV1 {
        #[default]
        Auto,
        XDatum,
        YDatum,
    }

    impl From<OrdinateDatumModeV1> for OrdinateDatumMode {
        fn from(value: OrdinateDatumModeV1) -> Self {
            match value {
                OrdinateDatumModeV1::Auto => Self::Auto,
                OrdinateDatumModeV1::XDatum => Self::XDatum,
                OrdinateDatumModeV1::YDatum => Self::YDatum,
            }
        }
    }

    /// Annotation style options persisted across runs.
    #[derive(Clone, Debug, PartialEq)]
    pub struct AnnotationStyleV1 {
        pub name: String,
        pub display_mode: DisplayMode,
        pub precision: i64,
        pub text_height: f64,
        pub arrow_size: f64,
    }

    impl Default for AnnotationStyleV1 {
        fn default() -> Self {
            let pure = AnnotationStyle::default();
            Self {
                name: pure.name,
                display_mode: pure.display_mode,
                precision: pure.precision,
                text_height: pure.text_height,
                arrow_size: pure.arrow_size,
            }
        }
    }

    impl AnnotationStyleV1 {
        fn to_pure(&self) -> AnnotationStyle {
            AnnotationStyle {
                name: self.name.clone(),
                display_mode: self.display_mode,
                precision: self.precision,
                text_height: self.text_height,
                arrow_size: self.arrow_size,
            }
        }

        fn validate(&self, correlation: Option<CorrelationV1>) -> Result<(), ErrorV1> {
            if self.name.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::AnnotationStyle,
                    "DimOrdinate: annotation style name exceeds the text limit",
                    false,
                ));
            }
            self.to_pure().validate().map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::InvalidAnnotationStyle,
                    correlation,
                    FamilyFieldV1::AnnotationStyle,
                    "DimOrdinate: annotation style parameters are invalid",
                    false,
                )
            })
        }
    }

    /// Persistent options carried across `DimOrdinate` runs.
    ///
    /// Note: `Basepoint` is intentionally excluded because it is run-local only
    /// and always reverts to the active CPlane origin on a fresh run.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PersistentOptionsV1 {
        pub datum_mode: OrdinateDatumModeV1,
        pub kink_offset: f64,
        pub annotation_style: AnnotationStyleV1,
    }

    impl Default for PersistentOptionsV1 {
        fn default() -> Self {
            Self {
                datum_mode: OrdinateDatumModeV1::Auto,
                kink_offset: 1.0,
                annotation_style: AnnotationStyleV1::default(),
            }
        }
    }

    impl PersistentOptionsV1 {
        fn validate(&self, correlation: Option<CorrelationV1>) -> Result<(), ErrorV1> {
            if !self.kink_offset.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    correlation,
                    FamilyFieldV1::KinkOffset,
                    "DimOrdinate: kink offset is not finite",
                    false,
                ));
            }
            if self.kink_offset < 0.0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidKinkOffset,
                    correlation,
                    FamilyFieldV1::KinkOffset,
                    "DimOrdinate: kink offset must be non-negative",
                    false,
                ));
            }
            self.annotation_style.validate(correlation)?;
            Ok(())
        }
    }

    /// The family half of the initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: DimOrdinateOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: PersistentOptionsV1,
    }

    /// The complete initial snapshot. Validated before a session is constructed.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    impl InputV1 {
        /// Construct a fresh run snapshot carrying persisted options from a prior
        /// run while reverting `Basepoint` to the supplied CPlane origin.
        pub fn for_next_run(
            correlation: CorrelationV1,
            cplane: CPlaneFrameV1,
            persistent: PersistentOptionsV1,
        ) -> Self {
            Self {
                schema_version: SCHEMA_VERSION,
                correlation,
                operands: Vec::new(),
                frame: None,
                family: FamilyInputV1 {
                    operation: DimOrdinateOperationV1::DimOrdinate,
                    cplane,
                    options: persistent,
                },
            }
        }
    }

    /// Exact geometric source used for an ordinate dimension.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactGeometrySourceV1 {
        Point,
        AnalyticCircleEdge,
        AnalyticCylinderMaster,
    }

    impl From<ExactGeometrySource> for ExactGeometrySourceV1 {
        fn from(value: ExactGeometrySource) -> Self {
            match value {
                ExactGeometrySource::Point => Self::Point,
                ExactGeometrySource::AnalyticCircleEdge => Self::AnalyticCircleEdge,
                ExactGeometrySource::AnalyticCylinderMaster => Self::AnalyticCylinderMaster,
            }
        }
    }

    /// Parsed answers accepted by `EventV1`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        Operand(OperandRefV1),
        ExactCircleEdge {
            center: Point3,
            normal: Point3,
            radius: f64,
        },
        ExactCylinderMaster {
            axis_origin: Point3,
            axis_direction: Point3,
            radius: f64,
            axial_offset: Option<f64>,
        },
        DisplayProxyMesh,
        SetDatumMode(OrdinateDatumModeV1),
        SetKinkOffset(f64),
        SetAnnotationStyle(AnnotationStyleV1),
        SetBasepoint(Point3),
        ResetBasepoint,
        BeginBasepointOption,
        BeginKinkOffsetOption,
        BeginAnnotationStyleOption,
    }

    /// A typed service refusal. Its error is validated before acceptance.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Service request kind for exact geometry queries.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveExactFeatureCenter,
    }

    /// Exactness classification returned by the geometry service.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ServiceFeatureKindV1 {
        AnalyticCylinderMaster,
        AnalyticCircleEdge,
        ExactNurbsCurvePoint,
        DisplayProxyMesh,
    }

    /// The service request emitted when picking an exact operand center.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveExactFeatureCenter {
            operand: OperandRefV1,
            cplane: CPlaneFrameV1,
        },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveExactFeatureCenter { .. } => {
                    FamilyServiceKindV1::ResolveExactFeatureCenter
                }
            }
        }
    }

    /// The service result for `ResolveExactFeatureCenter`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        ExactCenterResolved {
            center: Point3,
            source_kind: ServiceFeatureKindV1,
        },
        NamedRefusal(NamedRefusal),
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

    /// A bounded service request. Its correlation must be echoed exactly.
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

    /// Session option actions exposed at prompts.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        XDatum,
        YDatum,
        Auto,
        Basepoint,
        KinkOffset,
        AnnotationStyle,
    }

    /// The prompt an `AwaitInput` step is waiting on.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        DimensionPoint,
        LeaderEnd,
        Basepoint,
        KinkOffset,
        AnnotationStyle,
    }

    impl FamilyPromptV1 {
        /// Prompt label shown to the user.
        pub fn text(self) -> &'static str {
            match self {
                Self::DimensionPoint => "Dimension point (or hole/edge):",
                Self::LeaderEnd => "Leader end:",
                Self::Basepoint => "Base point:",
                Self::KinkOffset => "Kink offset:",
                Self::AnnotationStyle => "Annotation style:",
            }
        }
    }

    /// Why an accepted event produced no document change.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoDimensionsPlaced,
    }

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

    /// The Undo intent of a plan or outcome.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Producer tag for ordinate annotation plans.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimOrdinateProducerV1 {
        ExactOrdinateAnnotation,
    }

    /// One planned ordinate dimension record.
    #[derive(Clone, Debug, PartialEq)]
    pub struct OrdinateDimensionV1 {
        pub axis: OrdinateAxisV1,
        /// Exact unrounded ordinate value (`>= 0.0`, never negative).
        pub value: f64,
        pub formatted_text: String,
        pub feature_world: Point3,
        pub feature_uv: Point2,
        pub basepoint_world: Point3,
        pub basepoint_uv: Point2,
        pub leader_end_uv: Point2,
        pub leader_cplane: Vec<Point2>,
        pub leader_world: Vec<Point3>,
        pub kink_offset: f64,
        pub style: AnnotationStyleV1,
        pub source: ExactGeometrySourceV1,
        pub operand: Option<OperandRefV1>,
    }

    /// Operation-specific plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        DimOrdinate {
            cplane: CPlaneFrameV1,
            basepoint_used: Point3,
            dimensions: Vec<OrdinateDimensionV1>,
            next_persistent: PersistentOptionsV1,
            producer: DimOrdinateProducerV1,
        },
    }

    /// An immutable commit plan representing one Undo record.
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
                    "DimOrdinate: unsupported plan schema version",
                    false,
                ));
            }
            let correlation = Some(self.correlation);
            validate_identity(&self.correlation)?;
            let dim_count = match &self.family {
                FamilyPlanV1::DimOrdinate { dimensions, .. } => dimensions.len(),
            };
            if dim_count > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimOrdinate: the plan exceeds the output-instance limit",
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
                    "DimOrdinate: annotation plans cannot consume source objects",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::HistoryIntent,
                    "DimOrdinate: a ready plan must use ExistingSingleRecordOnApply",
                    false,
                ));
            }
            match &self.family {
                FamilyPlanV1::DimOrdinate {
                    cplane,
                    basepoint_used,
                    dimensions,
                    next_persistent,
                    producer: _,
                } => {
                    cplane.to_pure_frame().validate().map_err(|_| {
                        ErrorV1::new(
                            ErrorCodeV1::InvalidCPlane,
                            correlation,
                            FamilyFieldV1::CPlane,
                            "DimOrdinate: the plan cplane is invalid",
                            false,
                        )
                    })?;
                    validate_finite_point(
                        *basepoint_used,
                        self.correlation,
                        FamilyFieldV1::Basepoint,
                        "DimOrdinate: the plan basepoint is not finite",
                    )?;
                    next_persistent.validate(correlation)?;
                    if dimensions.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimOrdinate: a committed plan requires at least one dimension",
                            false,
                        ));
                    }
                    for dim in dimensions {
                        validate_dimension_record(dim, self.correlation)?;
                    }
                    validate_plan_budgets(
                        &self.expected_operands,
                        &self.consume_ids,
                        dimensions,
                        next_persistent,
                        correlation,
                    )?;
                }
            }
            Ok(())
        }
    }

    fn dim_record_cost(dim: &OrdinateDimensionV1) -> Option<(usize, usize)> {
        let mut records = 1usize;
        if let Some(op) = &dim.operand {
            records = records.checked_add(1)?;
            if op.component.is_some() {
                records = records.checked_add(1)?;
            }
        }
        records = records
            .checked_add(dim.leader_cplane.len())?
            .checked_add(dim.leader_world.len())?;
        let payload_bytes = dim.formatted_text.len().checked_add(dim.style.name.len())?;
        Some((records, payload_bytes))
    }

    fn plan_budgets(
        expected_operands: &[OperandRefV1],
        consume_ids: &[ObjectIdV1],
        dimensions: &[OrdinateDimensionV1],
        next_persistent: &PersistentOptionsV1,
    ) -> Option<(usize, usize)> {
        let mut records = operand_records(expected_operands)?;
        records = records.checked_add(consume_ids.len())?;
        let mut payload_bytes = next_persistent.annotation_style.name.len();
        for dim in dimensions {
            let (dim_recs, dim_bytes) = dim_record_cost(dim)?;
            records = records.checked_add(dim_recs)?;
            payload_bytes = payload_bytes.checked_add(dim_bytes)?;
        }
        Some((records, payload_bytes))
    }

    fn validate_plan_budgets(
        expected_operands: &[OperandRefV1],
        consume_ids: &[ObjectIdV1],
        dimensions: &[OrdinateDimensionV1],
        next_persistent: &PersistentOptionsV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let (records, payload_bytes) =
            plan_budgets(expected_operands, consume_ids, dimensions, next_persistent).ok_or_else(
                || {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DimOrdinate: the plan budget overflows",
                        false,
                    )
                },
            )?;
        if records > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::Plan,
                "DimOrdinate: the plan exceeds the record limit",
                false,
            ));
        }
        if payload_bytes > MAX_PAYLOAD_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::Plan,
                "DimOrdinate: the plan payload exceeds the byte limit",
                false,
            ));
        }
        Ok(())
    }

    fn validate_dimension_record(
        dim: &OrdinateDimensionV1,
        correlation: CorrelationV1,
    ) -> Result<(), ErrorV1> {
        if !dim.value.is_finite() || dim.value < 0.0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(correlation),
                FamilyFieldV1::Plan,
                "DimOrdinate: planned ordinate value must be finite and non-negative",
                false,
            ));
        }
        if dim.formatted_text.is_empty() || dim.formatted_text.len() > MAX_TEXT_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                FamilyFieldV1::Plan,
                "DimOrdinate: formatted text length is invalid",
                false,
            ));
        }
        if !dim.feature_world.iter().all(|v| v.is_finite())
            || !dim.feature_uv.iter().all(|v| v.is_finite())
            || !dim.basepoint_world.iter().all(|v| v.is_finite())
            || !dim.basepoint_uv.iter().all(|v| v.is_finite())
            || !dim.leader_end_uv.iter().all(|v| v.is_finite())
            || !dim.kink_offset.is_finite()
            || dim.kink_offset < 0.0
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(correlation),
                FamilyFieldV1::Plan,
                "DimOrdinate: planned dimension geometry is invalid",
                false,
            ));
        }
        if !(dim.leader_cplane.len() == 2 || dim.leader_cplane.len() == 4)
            || dim.leader_world.len() != dim.leader_cplane.len()
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                Some(correlation),
                FamilyFieldV1::Plan,
                "DimOrdinate: leader polyline must have 2 or 4 vertices",
                false,
            ));
        }
        for uv in &dim.leader_cplane {
            if !uv.iter().all(|v| v.is_finite()) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::Plan,
                    "DimOrdinate: leader CPlane point is not finite",
                    false,
                ));
            }
        }
        for pt in &dim.leader_world {
            if !pt.iter().all(|v| v.is_finite()) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::Plan,
                    "DimOrdinate: leader world point is not finite",
                    false,
                ));
            }
        }
        dim.style.validate(Some(correlation))?;
        if let Some(op) = &dim.operand {
            validate_operand(op)?;
        }
        Ok(())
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
                "DimOrdinate: the correlation identity is nil",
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
                "DimOrdinate: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "DimOrdinate: a component owner identity is nil",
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

    fn actions_for_stage(stage: StageV1) -> Vec<ActionV1> {
        match stage {
            StageV1::DimensionPoint | StageV1::LeaderEnd => vec![
                ActionV1::XDatum,
                ActionV1::YDatum,
                ActionV1::Auto,
                ActionV1::Basepoint,
                ActionV1::KinkOffset,
                ActionV1::AnnotationStyle,
            ],
            StageV1::BasepointOption { .. }
            | StageV1::KinkOffsetOption { .. }
            | StageV1::AnnotationStyleOption { .. }
            | StageV1::ResolveFeatureService
            | StageV1::Closed => Vec::new(),
        }
    }

    #[derive(Clone, Debug)]
    struct PendingFeature {
        target: ExactFeatureTarget,
        operand: Option<OperandRefV1>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        DimensionPoint,
        ResolveFeatureService,
        LeaderEnd,
        BasepointOption { return_to_leader: bool },
        KinkOffsetOption { return_to_leader: bool },
        AnnotationStyleOption { return_to_leader: bool },
        Closed,
    }

    /// One independent `DimOrdinate` session.
    ///
    /// Sessions share no mutable global state. `run_basepoint` always initializes
    /// to `None` (reverting to `cplane.origin`) at `Session::begin`.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        frame: CPlaneFrameV1,
        persistent: PersistentOptionsV1,
        run_basepoint: Option<Point3>,
        pending_feature: Option<PendingFeature>,
        pending_operand: Option<OperandRefV1>,
        placed: Vec<OrdinateDimensionV1>,
        expected_operands: Vec<OperandRefV1>,
        stage: StageV1,
        pending_service: Option<ServiceRequestV1>,
        next_service_id: u64,
        history_intent: HistoryIntentV1,
    }

    impl Session {
        /// Validate the complete initial snapshot and start at `DimensionPoint`.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                frame: input.family.cplane,
                persistent: input.family.options,
                run_basepoint: None,
                pending_feature: None,
                pending_operand: None,
                placed: Vec::new(),
                expected_operands: Vec::new(),
                stage: StageV1::DimensionPoint,
                pending_service: None,
                next_service_id: 1,
                history_intent: HistoryIntentV1::NoNewRecord,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::DimensionPoint,
                    diagnostic: None,
                    actions: actions_for_stage(StageV1::DimensionPoint),
                },
            };
            Ok((session, step))
        }

        /// The prompt the session is currently waiting on, if any.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::DimensionPoint => Some(FamilyPromptV1::DimensionPoint),
                StageV1::LeaderEnd => Some(FamilyPromptV1::LeaderEnd),
                StageV1::BasepointOption { .. } => Some(FamilyPromptV1::Basepoint),
                StageV1::KinkOffsetOption { .. } => Some(FamilyPromptV1::KinkOffset),
                StageV1::AnnotationStyleOption { .. } => Some(FamilyPromptV1::AnnotationStyle),
                StageV1::ResolveFeatureService | StageV1::Closed => None,
            }
        }

        /// True once the session can no longer advance.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// The outstanding service request, if waiting on exact geometry resolution.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending_service.as_ref()
        }

        /// The last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Number of ordinate dimensions staged in the current run.
        pub fn placed_count(&self) -> usize {
            self.placed.len()
        }

        /// Ordinate dimensions staged in the current run.
        pub fn placed(&self) -> &[OrdinateDimensionV1] {
            &self.placed
        }

        /// Current persistent options (`datum_mode`, `kink_offset`, `annotation_style`).
        pub fn persistent_options(&self) -> &PersistentOptionsV1 {
            &self.persistent
        }

        /// Snapshot of options to persist to the next run (excludes run-local `Basepoint`).
        pub fn next_run_options(&self) -> PersistentOptionsV1 {
            self.persistent.clone()
        }

        /// Effective datum basepoint for this run (`run_basepoint` if set, else `cplane.origin`).
        pub fn effective_basepoint(&self) -> Point3 {
            self.run_basepoint.unwrap_or(self.frame.origin)
        }

        /// Current history intent (`ExistingSingleRecordOnApply` once committed, else `NoNewRecord`).
        pub fn history_intent(&self) -> HistoryIntentV1 {
            self.history_intent
        }

        /// Progress the session by one event. On `Err`, the session is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "DimOrdinate: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "DimOrdinate: unsupported event schema version",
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
                StepOutcomeV1::Ready { .. } => {
                    self.stage = StageV1::Closed;
                    self.pending_service = None;
                    self.history_intent = HistoryIntentV1::ExistingSingleRecordOnApply;
                }
                StepOutcomeV1::NoChange { .. }
                | StepOutcomeV1::Cancelled
                | StepOutcomeV1::Refused { terminal: true, .. } => {
                    self.stage = StageV1::Closed;
                    self.pending_service = None;
                    self.pending_feature = None;
                    self.pending_operand = None;
                    self.placed.clear();
                    self.expected_operands.clear();
                    self.history_intent = HistoryIntentV1::NoNewRecord;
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

        fn has_bound_operand_state(&self) -> bool {
            self.pending_service.is_some()
                || self
                    .pending_feature
                    .as_ref()
                    .is_some_and(|f| f.operand.is_some())
                || !self.expected_operands.is_empty()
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
                prompt: self.prompt().unwrap_or(FamilyPromptV1::DimensionPoint),
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: actions_for_stage(self.stage),
            }
        }

        fn await_current(&self) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: self.prompt().unwrap_or(FamilyPromptV1::DimensionPoint),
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
                    "DimOrdinate: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision
                || (self.has_bound_operand_state()
                    && correlation.document_revision != self.revision)
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "DimOrdinate: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimOrdinate: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimOrdinate: the request was already accepted",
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
                    "DimOrdinate: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn feed_parsed(
            &mut self,
            input: ParsedInputV1,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::ResolveFeatureService {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "DimOrdinate: a service reply is required",
                    )),
                };
            }

            if matches!(input, ParsedInputV1::Cancel) {
                return Ok(StepOutcomeV1::Cancelled);
            }

            // Option sub-prompts handle their own expected value or Enter.
            match self.stage {
                StageV1::BasepointOption { return_to_leader } => {
                    return self.feed_basepoint_option(input, return_to_leader);
                }
                StageV1::KinkOffsetOption { return_to_leader } => {
                    return self.feed_kink_offset_option(input, return_to_leader);
                }
                StageV1::AnnotationStyleOption { return_to_leader } => {
                    return self.feed_annotation_style_option(input, return_to_leader);
                }
                StageV1::DimensionPoint
                | StageV1::LeaderEnd
                | StageV1::ResolveFeatureService
                | StageV1::Closed => {}
            }

            // Inline option updates valid at both DimensionPoint and LeaderEnd.
            let return_to_leader = self.stage == StageV1::LeaderEnd;
            match input {
                ParsedInputV1::SetDatumMode(mode) => {
                    self.persistent.datum_mode = mode;
                    return Ok(self.await_current());
                }
                ParsedInputV1::SetKinkOffset(offset) => {
                    return self.apply_kink_offset(offset);
                }
                ParsedInputV1::SetAnnotationStyle(style) => {
                    return self.apply_annotation_style(style);
                }
                ParsedInputV1::SetBasepoint(pt) => {
                    self.run_basepoint = Some(pt);
                    return Ok(self.await_current());
                }
                ParsedInputV1::ResetBasepoint => {
                    self.run_basepoint = None;
                    return Ok(self.await_current());
                }
                ParsedInputV1::BeginBasepointOption => {
                    self.stage = StageV1::BasepointOption { return_to_leader };
                    return Ok(self.await_current());
                }
                ParsedInputV1::BeginKinkOffsetOption => {
                    self.stage = StageV1::KinkOffsetOption { return_to_leader };
                    return Ok(self.await_current());
                }
                ParsedInputV1::BeginAnnotationStyleOption => {
                    self.stage = StageV1::AnnotationStyleOption { return_to_leader };
                    return Ok(self.await_current());
                }
                ParsedInputV1::Text(ref text) => {
                    return self.handle_option_text(text, return_to_leader);
                }
                _ => {}
            }

            match self.stage {
                StageV1::DimensionPoint => self.feed_dimension_point(input, correlation),
                StageV1::LeaderEnd => self.feed_leader_end(input, correlation),
                StageV1::BasepointOption { .. }
                | StageV1::KinkOffsetOption { .. }
                | StageV1::AnnotationStyleOption { .. }
                | StageV1::ResolveFeatureService
                | StageV1::Closed => unreachable!("handled above"),
            }
        }

        fn return_from_option(&mut self, return_to_leader: bool) -> StepOutcomeV1 {
            self.stage = if return_to_leader {
                StageV1::LeaderEnd
            } else {
                StageV1::DimensionPoint
            };
            self.await_current()
        }

        fn feed_basepoint_option(
            &mut self,
            input: ParsedInputV1,
            return_to_leader: bool,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Point(pt) | ParsedInputV1::SetBasepoint(pt) => {
                    self.run_basepoint = Some(pt);
                    Ok(self.return_from_option(return_to_leader))
                }
                ParsedInputV1::ResetBasepoint => {
                    self.run_basepoint = None;
                    Ok(self.return_from_option(return_to_leader))
                }
                ParsedInputV1::Enter => Ok(self.return_from_option(return_to_leader)),
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Basepoint,
                    "DimOrdinate: pick a base point or press Enter",
                )),
            }
        }

        fn feed_kink_offset_option(
            &mut self,
            input: ParsedInputV1,
            return_to_leader: bool,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Scalar(v) | ParsedInputV1::SetKinkOffset(v) => {
                    if v < 0.0 {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidKinkOffset,
                            FamilyFieldV1::KinkOffset,
                            "DimOrdinate: kink offset must be non-negative",
                        ));
                    }
                    self.persistent.kink_offset = v;
                    Ok(self.return_from_option(return_to_leader))
                }
                ParsedInputV1::Enter => Ok(self.return_from_option(return_to_leader)),
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::KinkOffset,
                    "DimOrdinate: enter a non-negative kink offset",
                )),
            }
        }

        fn feed_annotation_style_option(
            &mut self,
            input: ParsedInputV1,
            return_to_leader: bool,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Text(name) => {
                    let trimmed = name.trim();
                    if trimmed.is_empty() {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidAnnotationStyle,
                            FamilyFieldV1::AnnotationStyle,
                            "DimOrdinate: annotation style name cannot be empty",
                        ));
                    }
                    self.persistent.annotation_style.name = trimmed.to_owned();
                    Ok(self.return_from_option(return_to_leader))
                }
                ParsedInputV1::SetAnnotationStyle(style) => {
                    if style.validate(Some(self.correlation)).is_err() {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidAnnotationStyle,
                            FamilyFieldV1::AnnotationStyle,
                            "DimOrdinate: annotation style parameters are invalid",
                        ));
                    }
                    self.persistent.annotation_style = style;
                    Ok(self.return_from_option(return_to_leader))
                }
                ParsedInputV1::Enter => Ok(self.return_from_option(return_to_leader)),
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::AnnotationStyle,
                    "DimOrdinate: enter an annotation style name",
                )),
            }
        }

        fn apply_kink_offset(&mut self, offset: f64) -> Result<StepOutcomeV1, ErrorV1> {
            if offset < 0.0 {
                return Ok(self.retry(
                    ErrorCodeV1::InvalidKinkOffset,
                    FamilyFieldV1::KinkOffset,
                    "DimOrdinate: kink offset must be non-negative",
                ));
            }
            self.persistent.kink_offset = offset;
            Ok(self.await_current())
        }

        fn apply_annotation_style(
            &mut self,
            style: AnnotationStyleV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if style.validate(Some(self.correlation)).is_err() {
                return Ok(self.retry(
                    ErrorCodeV1::InvalidAnnotationStyle,
                    FamilyFieldV1::AnnotationStyle,
                    "DimOrdinate: annotation style parameters are invalid",
                ));
            }
            self.persistent.annotation_style = style;
            Ok(self.await_current())
        }

        fn handle_option_text(
            &mut self,
            text: &str,
            return_to_leader: bool,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let word = text.trim();
            if word.eq_ignore_ascii_case("XDatum") {
                self.persistent.datum_mode = OrdinateDatumModeV1::XDatum;
                return Ok(self.await_current());
            }
            if word.eq_ignore_ascii_case("YDatum") {
                self.persistent.datum_mode = OrdinateDatumModeV1::YDatum;
                return Ok(self.await_current());
            }
            if word.eq_ignore_ascii_case("Auto") {
                self.persistent.datum_mode = OrdinateDatumModeV1::Auto;
                return Ok(self.await_current());
            }
            if word.eq_ignore_ascii_case("Basepoint") {
                self.stage = StageV1::BasepointOption { return_to_leader };
                return Ok(self.await_current());
            }
            if word.eq_ignore_ascii_case("KinkOffset") {
                self.stage = StageV1::KinkOffsetOption { return_to_leader };
                return Ok(self.await_current());
            }
            if word.eq_ignore_ascii_case("AnnotationStyle") {
                self.stage = StageV1::AnnotationStyleOption { return_to_leader };
                return Ok(self.await_current());
            }
            Ok(self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "DimOrdinate: unrecognized option keyword",
            ))
        }

        fn feed_dimension_point(
            &mut self,
            input: ParsedInputV1,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Enter => {
                    if self.placed.is_empty() {
                        return Ok(StepOutcomeV1::NoChange {
                            reason: FamilyNoChangeV1::NoDimensionsPlaced,
                        });
                    }
                    let plan = self.build_plan(correlation)?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
                ParsedInputV1::Point(pt) => {
                    self.pending_feature = Some(PendingFeature {
                        target: ExactFeatureTarget::Point(pt),
                        operand: None,
                    });
                    self.stage = StageV1::LeaderEnd;
                    Ok(self.await_current())
                }
                ParsedInputV1::ExactCircleEdge {
                    center,
                    normal,
                    radius,
                } => {
                    let target = ExactFeatureTarget::ExactCircleEdge {
                        center,
                        normal,
                        radius,
                    };
                    if let Err(err) =
                        resolve_exact_feature_center(&target, &self.frame.to_pure_frame())
                    {
                        return Ok(self.retry_for_pure_error(err, FamilyFieldV1::DimensionPoint));
                    }
                    self.pending_feature = Some(PendingFeature {
                        target,
                        operand: None,
                    });
                    self.stage = StageV1::LeaderEnd;
                    Ok(self.await_current())
                }
                ParsedInputV1::ExactCylinderMaster {
                    axis_origin,
                    axis_direction,
                    radius,
                    axial_offset,
                } => {
                    let target = ExactFeatureTarget::ExactCylinderMaster {
                        axis_origin,
                        axis_direction,
                        radius,
                        axial_offset,
                    };
                    if let Err(err) =
                        resolve_exact_feature_center(&target, &self.frame.to_pure_frame())
                    {
                        return Ok(self.retry_for_pure_error(err, FamilyFieldV1::DimensionPoint));
                    }
                    self.pending_feature = Some(PendingFeature {
                        target,
                        operand: None,
                    });
                    self.stage = StageV1::LeaderEnd;
                    Ok(self.await_current())
                }
                ParsedInputV1::DisplayProxyMesh => Ok(self.retry(
                    ErrorCodeV1::DisplayProxyNotExact,
                    FamilyFieldV1::DimensionPoint,
                    "DimOrdinate: display proxy meshes cannot supply an exact ordinate coordinate",
                )),
                ParsedInputV1::Operand(operand) => self.request_exact_center(operand),
                ParsedInputV1::Select(operands) => {
                    if operands.len() != 1 {
                        return Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Selection,
                            "DimOrdinate: select exactly one exact hole or edge",
                        ));
                    }
                    if let Some(operand) = operands.into_iter().next() {
                        self.request_exact_center(operand)
                    } else {
                        Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Selection,
                            "DimOrdinate: select exactly one exact hole or edge",
                        ))
                    }
                }
                ParsedInputV1::Scalar(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::DimensionPoint,
                    "DimOrdinate: pick a dimension point, hole, or edge",
                )),
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::DimensionPoint,
                    "DimOrdinate: invalid input at dimension point prompt",
                )),
            }
        }

        fn request_exact_center(
            &mut self,
            operand: OperandRefV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "DimOrdinate: the service request counter is exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ResolveExactFeatureCenter,
                },
                request: FamilyServiceRequestV1::ResolveExactFeatureCenter {
                    operand: operand.clone(),
                    cplane: self.frame,
                },
            };
            self.pending_operand = Some(operand);
            self.pending_service = Some(request.clone());
            self.stage = StageV1::ResolveFeatureService;
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn feed_leader_end(
            &mut self,
            input: ParsedInputV1,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Enter => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Point(leader_end) => {
                    let Some(feature) = self.pending_feature.as_ref() else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(correlation),
                            FamilyFieldV1::DimensionPoint,
                            "DimOrdinate: dimension point is missing",
                        ));
                    };
                    let spec = OrdinateDimensionSpec {
                        cplane: self.frame.to_pure_frame(),
                        feature: feature.target,
                        basepoint: Some(self.effective_basepoint()),
                        leader_end,
                        datum_mode: self.persistent.datum_mode.into(),
                        kink_offset: self.persistent.kink_offset,
                        style: self.persistent.annotation_style.to_pure(),
                    };
                    let computed = compute_ordinate_dimension(&spec).map_err(|err| {
                        self.error(
                            map_pure_error_code(&err),
                            Some(correlation),
                            FamilyFieldV1::LeaderEnd,
                            "DimOrdinate: failed to compute ordinate dimension",
                        )
                    })?;
                    let record = OrdinateDimensionV1 {
                        axis: computed.axis.into(),
                        value: computed.value,
                        formatted_text: computed.formatted_text,
                        feature_world: computed.feature_world,
                        feature_uv: computed.feature_uv,
                        basepoint_world: computed.basepoint_world,
                        basepoint_uv: computed.basepoint_uv,
                        leader_end_uv: computed.leader_end_uv,
                        leader_cplane: computed.leader_cplane,
                        leader_world: computed.leader_world,
                        kink_offset: self.persistent.kink_offset,
                        style: self.persistent.annotation_style.clone(),
                        source: computed.source.into(),
                        operand: feature.operand.clone(),
                    };
                    let exceeds_budget = self.placed.len() >= MAX_OUTPUT_INSTANCES
                        || !self.can_fit_dimension(&record);
                    if exceeds_budget {
                        self.pending_feature = None;
                        self.stage = StageV1::DimensionPoint;
                        return Ok(StepOutcomeV1::AwaitInput {
                            prompt: FamilyPromptV1::DimensionPoint,
                            diagnostic: Some(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                Some(correlation),
                                FamilyFieldV1::Plan,
                                "DimOrdinate: placement exceeds plan record or payload budget",
                                true,
                            )),
                            actions: actions_for_stage(StageV1::DimensionPoint),
                        });
                    }
                    let taken = self.pending_feature.take();
                    if let Some(op) = taken.and_then(|f| f.operand) {
                        self.expected_operands.push(op);
                    }
                    self.placed.push(record);
                    self.stage = StageV1::DimensionPoint;
                    Ok(self.await_current())
                }
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::LeaderEnd,
                    "DimOrdinate: pick a leader end point",
                )),
            }
        }

        fn can_fit_dimension(&self, record: &OrdinateDimensionV1) -> bool {
            let Some((base_records, base_bytes)) =
                plan_budgets(&self.expected_operands, &[], &self.placed, &self.persistent)
            else {
                return false;
            };
            let Some((dim_recs, dim_bytes)) = dim_record_cost(record) else {
                return false;
            };
            let op_recs = match &record.operand {
                Some(op) => 1usize + usize::from(op.component.is_some()),
                None => 0,
            };
            let Some(total_records) = base_records
                .checked_add(dim_recs)
                .and_then(|n| n.checked_add(op_recs))
            else {
                return false;
            };
            let Some(total_bytes) = base_bytes.checked_add(dim_bytes) else {
                return false;
            };
            total_records <= MAX_RECORDS && total_bytes <= MAX_PAYLOAD_BYTES
        }

        fn feed_reply(
            &mut self,
            reply: ServiceReplyV1,
            event: &CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(request) = self.pending_service.as_ref().cloned() else {
                return Err(self.error(
                    ErrorCodeV1::UnexpectedService,
                    Some(*event),
                    FamilyFieldV1::ServiceReply,
                    "DimOrdinate: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "DimOrdinate: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "DimOrdinate: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "DimOrdinate: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "DimOrdinate: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "DimOrdinate: the service reply has the wrong kind",
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal(mut refusal) => {
                    refusal.error.validate()?;
                    if let Some(error_correlation) = refusal.error.correlation {
                        if error_correlation.session_id != self.session_id
                            || error_correlation.document_id != self.document_id
                        {
                            return Err(self.error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "DimOrdinate: the service refusal belongs to another session or document",
                            ));
                        }
                    }
                    self.pending_service = None;
                    self.pending_operand = None;
                    refusal.error.retryable = false;
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::ExactCenterResolved {
                    center,
                    source_kind,
                } => {
                    self.pending_service = None;
                    let pending_op = self.pending_operand.take();
                    if source_kind == ServiceFeatureKindV1::DisplayProxyMesh {
                        return Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::DisplayProxyNotExact,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "DimOrdinate: display proxy mesh center cannot be used as exact geometry",
                                false,
                            ),
                            terminal: true,
                        });
                    }
                    let target = match source_kind {
                        ServiceFeatureKindV1::AnalyticCylinderMaster => {
                            ExactFeatureTarget::ExactCylinderMaster {
                                axis_origin: center,
                                axis_direction: self.frame.z_axis,
                                radius: 1.0,
                                axial_offset: Some(0.0),
                            }
                        }
                        ServiceFeatureKindV1::AnalyticCircleEdge => {
                            ExactFeatureTarget::ExactCircleEdge {
                                center,
                                normal: self.frame.z_axis,
                                radius: 1.0,
                            }
                        }
                        ServiceFeatureKindV1::ExactNurbsCurvePoint => {
                            ExactFeatureTarget::Point(center)
                        }
                        ServiceFeatureKindV1::DisplayProxyMesh => {
                            unreachable!("rejected above")
                        }
                    };
                    self.pending_feature = Some(PendingFeature {
                        target,
                        operand: pending_op,
                    });
                    self.stage = StageV1::LeaderEnd;
                    Ok(self.await_current())
                }
            }
        }

        fn retry_for_pure_error(
            &self,
            err: DimOrdinateError,
            field: FamilyFieldV1,
        ) -> StepOutcomeV1 {
            let code = map_pure_error_code(&err);
            let msg = match err {
                DimOrdinateError::DisplayProxyNotExact => {
                    "DimOrdinate: display proxy mesh cannot supply an exact coordinate"
                }
                DimOrdinateError::InvalidRadius | DimOrdinateError::InvalidCylinderAxis => {
                    "DimOrdinate: exact cylinder or circle geometry is degenerate"
                }
                _ => "DimOrdinate: invalid exact geometry input",
            };
            self.retry(code, field, msg)
        }

        fn build_plan(&self, correlation: CorrelationV1) -> Result<PlanV1, ErrorV1> {
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                expected_operands: self.expected_operands.clone(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::DimOrdinate {
                    cplane: self.frame,
                    basepoint_used: self.effective_basepoint(),
                    dimensions: self.placed.clone(),
                    next_persistent: self.persistent.clone(),
                    producer: DimOrdinateProducerV1::ExactOrdinateAnnotation,
                },
            };
            plan.validate()?;
            Ok(plan)
        }
    }

    fn map_pure_error_code(err: &DimOrdinateError) -> ErrorCodeV1 {
        match err {
            DimOrdinateError::NonFiniteInput | DimOrdinateError::NegativeOrdinateValue => {
                ErrorCodeV1::NonFinite
            }
            DimOrdinateError::DegenerateCPlane | DimOrdinateError::CPlaneNotOrthonormal => {
                ErrorCodeV1::InvalidCPlane
            }
            DimOrdinateError::InvalidCylinderAxis | DimOrdinateError::InvalidRadius => {
                ErrorCodeV1::InvalidExactGeometry
            }
            DimOrdinateError::InvalidKinkOffset => ErrorCodeV1::InvalidKinkOffset,
            DimOrdinateError::InvalidAnnotationStyle | DimOrdinateError::FormatError(_) => {
                ErrorCodeV1::InvalidAnnotationStyle
            }
            DimOrdinateError::DisplayProxyNotExact => ErrorCodeV1::DisplayProxyNotExact,
        }
    }

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "DimOrdinate: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "DimOrdinate: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "DimOrdinate: the operand list exceeds the record limit",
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
                    "DimOrdinate: the input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DimOrdinate: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "DimOrdinate: the construction plane is not finite",
                false,
            ));
        }
        input
            .family
            .cplane
            .to_pure_frame()
            .validate()
            .map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::InvalidCPlane,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DimOrdinate: the construction plane is not orthonormal",
                    false,
                )
            })?;
        input.family.options.validate(Some(input.correlation))?;
        match input.family.operation {
            DimOrdinateOperationV1::DimOrdinate => {}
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
                            "DimOrdinate: the text exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "DimOrdinate: the selection exceeds the record limit",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::Operand(operand) => {
                    validate_operand(operand)?;
                }
                ParsedInputV1::Point(pt) => validate_finite_point(
                    *pt,
                    correlation,
                    FamilyFieldV1::Point,
                    "DimOrdinate: the point is not finite",
                )?,
                ParsedInputV1::SetBasepoint(pt) => validate_finite_point(
                    *pt,
                    correlation,
                    FamilyFieldV1::Basepoint,
                    "DimOrdinate: the basepoint is not finite",
                )?,
                ParsedInputV1::Scalar(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::Scalar,
                    "DimOrdinate: the scalar is not finite",
                )?,
                ParsedInputV1::SetKinkOffset(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::KinkOffset,
                    "DimOrdinate: the kink offset is not finite",
                )?,
                ParsedInputV1::SetAnnotationStyle(style) => {
                    if style.name.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::AnnotationStyle,
                            "DimOrdinate: annotation style name exceeds the text limit",
                            false,
                        ));
                    }
                    validate_finite_scalar(
                        style.text_height,
                        correlation,
                        FamilyFieldV1::AnnotationStyle,
                        "DimOrdinate: annotation style text height is not finite",
                    )?;
                    validate_finite_scalar(
                        style.arrow_size,
                        correlation,
                        FamilyFieldV1::AnnotationStyle,
                        "DimOrdinate: annotation style arrow size is not finite",
                    )?;
                }
                ParsedInputV1::ExactCircleEdge {
                    center,
                    normal,
                    radius,
                } => {
                    validate_finite_point(
                        *center,
                        correlation,
                        FamilyFieldV1::DimensionPoint,
                        "DimOrdinate: circle center is not finite",
                    )?;
                    validate_finite_point(
                        *normal,
                        correlation,
                        FamilyFieldV1::DimensionPoint,
                        "DimOrdinate: circle normal is not finite",
                    )?;
                    validate_finite_scalar(
                        *radius,
                        correlation,
                        FamilyFieldV1::DimensionPoint,
                        "DimOrdinate: circle radius is not finite",
                    )?;
                }
                ParsedInputV1::ExactCylinderMaster {
                    axis_origin,
                    axis_direction,
                    radius,
                    axial_offset,
                } => {
                    validate_finite_point(
                        *axis_origin,
                        correlation,
                        FamilyFieldV1::DimensionPoint,
                        "DimOrdinate: cylinder origin is not finite",
                    )?;
                    validate_finite_point(
                        *axis_direction,
                        correlation,
                        FamilyFieldV1::DimensionPoint,
                        "DimOrdinate: cylinder axis is not finite",
                    )?;
                    validate_finite_scalar(
                        *radius,
                        correlation,
                        FamilyFieldV1::DimensionPoint,
                        "DimOrdinate: cylinder radius is not finite",
                    )?;
                    if let Some(offset) = axial_offset {
                        validate_finite_scalar(
                            *offset,
                            correlation,
                            FamilyFieldV1::DimensionPoint,
                            "DimOrdinate: cylinder axial offset is not finite",
                        )?;
                    }
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::DisplayProxyMesh
                | ParsedInputV1::SetDatumMode(_)
                | ParsedInputV1::ResetBasepoint
                | ParsedInputV1::BeginBasepointOption
                | ParsedInputV1::BeginKinkOffsetOption
                | ParsedInputV1::BeginAnnotationStyleOption => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "DimOrdinate: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::ExactCenterResolved { center, .. } = &reply.result {
                    validate_finite_point(
                        *center,
                        correlation,
                        FamilyFieldV1::ServiceReply,
                        "DimOrdinate: resolved center is not finite",
                    )?;
                }
            }
        }
        Ok(())
    }
}
