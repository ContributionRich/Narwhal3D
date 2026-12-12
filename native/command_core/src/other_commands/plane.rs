//! Plane (#713): family-local V1 session state in `v1`.
//!
//! This module is an offline Rust planning foundation only. It is not a
//! production command ID, C ABI export, host dispatch route or document
//! effect acknowledgement, and it must never be registered as Rectangle or
//! publish only a boundary curve: a completed session emits a `PlanV1`
//! whose family payload is a planar-surface request tagged
//! `PlaneProducerV1::ExactPlanarFace` (the Python `bridge.make_planar_srf`
//! route in `PlaneCmd.execute`). Production activation, the real corner
//! resolution service and Python retirement stay gated elsewhere; the
//! Python `PlaneCmd` remains the production route.

/// Version 1 offline contract for the Plane family.
///
/// MEASURED from `narwhal3d/commands.py` (`PlaneCmd`, `_LengthWidthMixin`,
/// `_VerticalRectMixin`): the default branch is two opposite corners or a
/// typed length along the CPlane x axis followed by "Width. Press Enter to
/// use length:"; `3Point` takes three corner points; `Vertical` takes a
/// start and end of edge, a height (Enter uses the edge length, its
/// measured "width"), and a side pick. Mode options are chosen before the
/// first point; EdgeMidpoint, Center and AroundCurve refuse by name as
/// "not implemented yet" and are not implemented here.
///
/// OURS (deliberate offline choices, not reference behaviour): the typed
/// `v1` records, correlation and request ordering, resource limits, the
/// `ResolvePlaneCorners` service shape (a Vertical height rides in
/// `typed_width`, the only other scalar field), width Enter using
/// `abs(typed_length)` when `width_default_from_length` is set (no cursor
/// fact exists in V1; Python multiplies by the cursor side), a missing
/// frame falling back to World Top, and the mapping of wrong-kind input at
/// a prompt to a retryable `UnsupportedRoute` diagnostic.
pub mod v1 {
    use crate::protocol::CPlane;

    /// Schema version of every V1 record in this module.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS V1 limit: total nested records across operand/component lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;
    /// OURS V1 limit: planned output instances in one plan.
    pub const MAX_PLANNED_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS V1 limit: bytes in any single UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS V1 limit: aggregate text/blob/token payload bytes.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;
    /// OURS tighter family limit: points carried by one corner request.
    pub const MAX_SERVICE_POINTS: usize = 4;

    const ZERO_TOLERANCE: f64 = 1e-12;
    const AREA_TOLERANCE: f64 = 1e-9;

    /// A world point supplied by an existing parsing/picking service.
    pub type Point3 = [f64; 3];

    /// Session/document binding for caller events. `session_id` is a
    /// nonzero caller-supplied session-local ID, not a production handle.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// A stable source component reference; labels are never looked up.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: [u8; 16],
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// A stable source object reference with its revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: [u8; 16],
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Construction-plane axes captured by an existing frame service.
    /// Axes are assumed to be the unit axes that service validated;
    /// this module checks finiteness and non-degeneracy only.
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

        /// The existing generic-protocol frame for the same axes.
        pub fn to_cplane(self) -> CPlane {
            CPlane {
                origin: self.origin,
                x: self.x_axis,
                y: self.y_axis,
                z: self.z_axis,
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// An owned bounded exact-service token plus its typed facts. Plane V1
    /// plans carry corner facts and a producer tag, not an `ExactRefV1`;
    /// accepting one here never proves host qualification.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    impl ExactRefV1 {
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.token.is_empty() {
                return Err(bare_error(
                    ErrorCodeV1::InvalidIdentity,
                    FamilyFieldV1::Result,
                    "exact reference token must not be empty",
                    false,
                ));
            }
            if self.token.len() > MAX_AGGREGATE_PAYLOAD_BYTES {
                return Err(bare_error(
                    ErrorCodeV1::LimitExceeded,
                    FamilyFieldV1::Result,
                    "exact reference token exceeds the V1 payload bound",
                    false,
                ));
            }
            if !self.recipe_valid {
                return Err(bare_error(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Result,
                    "exact reference requires a valid recipe",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Already-resolved curve facts. No curve solver lives in this module
    /// and Plane branches never consume these.
    #[derive(Clone, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    impl CurveFrameFactsV1 {
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if !self
                .point
                .iter()
                .chain(self.tangent.iter())
                .all(|v| v.is_finite())
            {
                return Err(bare_error(
                    ErrorCodeV1::NonFinite,
                    FamilyFieldV1::Point,
                    "curve fact point and tangent must be finite",
                    false,
                ));
            }
            if norm(self.tangent) <= ZERO_TOLERANCE {
                return Err(bare_error(
                    ErrorCodeV1::InvalidIdentity,
                    FamilyFieldV1::Point,
                    "curve fact tangent must not be zero",
                    false,
                ));
            }
            validate_operand(&self.curve, None, FamilyFieldV1::Operands)
        }
    }

    /// Construction routes. `EdgeMidpoint`, `Center` and `AroundCurve`
    /// are documented Python options that refuse by name; they are kept
    /// out of the supported branch set (active PRs own the first and
    /// third) so a request naming one is refused, never silently drawn
    /// as the default.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ConstructionMode {
        Default,
        ThreePoint,
        Vertical,
        EdgeMidpoint,
        Center,
        AroundCurve,
    }

    impl ConstructionMode {
        pub fn name(self) -> &'static str {
            match self {
                Self::Default => "Default",
                Self::ThreePoint => "3Point",
                Self::Vertical => "Vertical",
                Self::EdgeMidpoint => "EdgeMidpoint",
                Self::Center => "Center",
                Self::AroundCurve => "AroundCurve",
            }
        }

        pub fn supported(self) -> bool {
            matches!(self, Self::Default | Self::ThreePoint | Self::Vertical)
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyOperationV1 {
        Plane,
    }

    /// Family snapshot carried by `InputV1`. `operation` is always Plane.
    /// `width_default_from_length` records the measured Width Enter rule:
    /// Enter at Width uses the typed length (a square).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: FamilyOperationV1,
        pub cplane: Option<CPlaneFrameV1>,
        pub construction: ConstructionMode,
        pub width_default_from_length: bool,
    }

    /// Complete initial snapshot validated by `Session::begin` before any
    /// session is constructed. Begin uses request 1.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// The corner answer at the default branch's second prompt.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum OtherCornerOrLengthV1 {
        Point(Point3),
        Length(f64),
    }

    /// The answer at Width (default) or, by stage, at Vertical height.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum WidthOrEnterV1 {
        Enter,
        Scalar(f64),
        Point(Point3),
    }

    /// Family-typed parsed inputs. Generic `Point`/`Scalar`/`Enter`
    /// answers are also accepted where the current prompt takes them;
    /// raw `Text` is never parsed as a point or scalar here (callers
    /// supply parsed answers), except that a bare mode name is routed
    /// to the construction-mode rule, as in the Python option parser.
    #[derive(Clone, Debug, PartialEq)]
    pub enum PlaneParsedInputV1 {
        ConstructionMode(ConstructionMode),
        FirstCorner(Point3),
        OtherCornerOrLength(OtherCornerOrLengthV1),
        WidthOrEnter(WidthOrEnterV1),
    }

    /// Parsed caller input (already-resolved scalar/point answers).
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        Plane(PlaneParsedInputV1),
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// One caller event. Accepted feed requests must be the next
    /// consecutive ID after the begin request / last accepted event.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolvePlaneCorners,
    }

    /// Identity of the one outstanding typed service request. Service
    /// IDs are issued locally and monotonically; a reply must match
    /// session, document, base revision and kind exactly.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Typed request to the existing corner-resolution service. For
    /// Vertical, the gathered height rides in `typed_width` (OURS: the
    /// V1 request shape has no typed-height field). `points` carries
    /// picked points only; typed scalars stay typed so the typed-length
    /// branch remains distinguishable from the corner branch.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolvePlaneCorners {
            construction: ConstructionMode,
            points: Vec<Point3>,
            typed_length: Option<f64>,
            typed_width: Option<f64>,
            cplane: Option<CPlaneFrameV1>,
        },
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        PlaneCornersResolved {
            corners: [Point3; 4],
            nonzero_area: bool,
        },
        NamedRefusal {
            error: ErrorV1,
        },
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Prompt tags. `label` returns the MEASURED Python prompt text.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        FirstCorner,
        OtherCornerOrLength,
        Width,
        Corner1,
        Corner2,
        OppositeSide,
        VerticalStartOfEdge,
        VerticalEndOfEdge,
        VerticalHeight,
        VerticalChooseRectangle,
    }

    impl FamilyPromptV1 {
        pub fn label(self) -> &'static str {
            match self {
                Self::FirstCorner => "First corner of plane:",
                Self::OtherCornerOrLength => "Other corner or length:",
                Self::Width => "Width. Press Enter to use length:",
                Self::Corner1 => "Corner 1:",
                Self::Corner2 => "Corner 2:",
                Self::OppositeSide => "Opposite side:",
                Self::VerticalStartOfEdge => "Start of edge:",
                Self::VerticalEndOfEdge => "End of edge:",
                Self::VerticalHeight => "Height. Press Enter to use width:",
                Self::VerticalChooseRectangle => "Choose rectangle:",
            }
        }
    }

    /// Plane V1 has no no-change completion: every supported route
    /// creates a surface, so this reason type is uninhabited and the
    /// session can never emit `NoChange`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Declared session actions. Plane emits none; the vocabulary exists
    /// for the shared `StepV1` shape (for example Sweep's clear).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        ClearSelection,
    }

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
        ZeroArea,
        UnsupportedConstruction,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        Operands,
        Component,
        Frame,
        Cplane,
        Operation,
        Construction,
        WidthDefaultFromLength,
        TypedLength,
        TypedWidth,
        Width,
        Height,
        Points,
        Corners,
        Text,
        Scalar,
        Point,
        ServiceCorrelation,
        ServiceRequestId,
        ServiceResult,
        Result,
        Producer,
        General,
    }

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
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(bare_error(
                    ErrorCodeV1::UnsupportedVersion,
                    FamilyFieldV1::SchemaVersion,
                    "error schema_version must be 1",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(bare_error(
                    ErrorCodeV1::LimitExceeded,
                    FamilyFieldV1::Text,
                    "error diagnostic exceeds the V1 text bound",
                    false,
                ));
            }
            Ok(())
        }
    }

    fn bare_error(
        code: ErrorCodeV1,
        field: FamilyFieldV1,
        diagnostic: &str,
        retryable: bool,
    ) -> ErrorV1 {
        ErrorV1 {
            schema_version: SCHEMA_VERSION,
            code,
            correlation: None,
            field,
            diagnostic: diagnostic.to_string(),
            retryable,
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Producer tag for a completed plane. `RectangleCurve` is the
    /// boundary-curve outcome this family must never emit; it exists so
    /// the tag is typed and `PlanV1::validate` can refuse it.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PlaneProducerV1 {
        ExactPlanarFace,
        RectangleCurve,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        PlaneSurface {
            corners: [Point3; 4],
            producer: PlaneProducerV1,
        },
    }

    /// Immutable completed intent. Ready is not publication and owns no
    /// Undo record; `consume_ids` here is always empty (creation
    /// deletes nothing).
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<[u8; 16]>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(self.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "plan schema_version must be 1",
                    false,
                ));
            }
            if self.correlation.session_id == 0 {
                return Err(error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::SessionId,
                    "plan session_id must be nonzero",
                    false,
                ));
            }
            if !non_nil(&self.correlation.document_id) {
                return Err(error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::DocumentId,
                    "plan document_id must be nonnil",
                    false,
                ));
            }
            let records = record_total_output(self)?;
            if records > MAX_TOTAL_RECORDS {
                return Err(error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Operands,
                    "plan records exceed the V1 bound",
                    false,
                ));
            }
            for operand in &self.expected_operands {
                validate_operand(operand, Some(self.correlation), FamilyFieldV1::Operands)?;
            }
            if !self.consume_ids.is_empty() {
                return Err(error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::Operands,
                    "Plane creation is non-destructive: consume_ids must be empty",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::General,
                    "Plane creation applies within the existing single Undo record",
                    false,
                ));
            }
            let FamilyPlanV1::PlaneSurface { corners, producer } = &self.family;
            if *producer != PlaneProducerV1::ExactPlanarFace {
                return Err(error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::Producer,
                    "PlaneSurface producer must be ExactPlanarFace, not RectangleCurve",
                    false,
                ));
            }
            if !corners.iter().flatten().all(|v| v.is_finite()) {
                return Err(error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Corners,
                    "plan corners must be finite",
                    false,
                ));
            }
            if polygon_area(corners) <= AREA_TOLERANCE {
                return Err(error(
                    ErrorCodeV1::ZeroArea,
                    Some(self.correlation),
                    FamilyFieldV1::Corners,
                    "Plane: the resolved corners have no area",
                    false,
                ));
            }
            Ok(())
        }
    }

    fn record_total_output(plan: &PlanV1) -> Result<usize, ErrorV1> {
        let mut total = plan.expected_operands.len();
        for operand in &plan.expected_operands {
            if operand.component.is_some() {
                total = total.checked_add(1).ok_or_else(|| limit_error(plan))?;
            }
        }
        total = total
            .checked_add(plan.consume_ids.len())
            .ok_or_else(|| limit_error(plan))?;
        // The planned-output budget is separate from the record budget:
        // this family always plans exactly one output instance.
        let _ = total.checked_add(1).ok_or_else(|| limit_error(plan))?;
        Ok(total)
    }

    fn limit_error(plan: &PlanV1) -> ErrorV1 {
        error(
            ErrorCodeV1::LimitExceeded,
            Some(plan.correlation),
            FamilyFieldV1::Operands,
            "plan record count overflowed the V1 bound",
            false,
        )
    }

    #[derive(Clone, Debug, PartialEq)]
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

    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Stage {
        DefaultFirst,
        DefaultOther,
        Width,
        Corner1,
        Corner2,
        OppositeSide,
        VerticalStart,
        VerticalEnd,
        VerticalHeight,
        VerticalChoose,
        AwaitCorners,
    }

    impl Stage {
        fn first_prompt(construction: ConstructionMode) -> Self {
            match construction {
                ConstructionMode::ThreePoint => Self::Corner1,
                ConstructionMode::Vertical => Self::VerticalStart,
                _ => Self::DefaultFirst,
            }
        }

        fn prompt(self) -> FamilyPromptV1 {
            match self {
                Self::DefaultFirst => FamilyPromptV1::FirstCorner,
                Self::DefaultOther => FamilyPromptV1::OtherCornerOrLength,
                Self::Width => FamilyPromptV1::Width,
                Self::Corner1 => FamilyPromptV1::Corner1,
                Self::Corner2 => FamilyPromptV1::Corner2,
                Self::OppositeSide => FamilyPromptV1::OppositeSide,
                Self::VerticalStart => FamilyPromptV1::VerticalStartOfEdge,
                Self::VerticalEnd => FamilyPromptV1::VerticalEndOfEdge,
                Self::VerticalHeight => FamilyPromptV1::VerticalHeight,
                Self::VerticalChoose => FamilyPromptV1::VerticalChooseRectangle,
                Self::AwaitCorners => FamilyPromptV1::FirstCorner,
            }
        }

        fn is_first(self) -> bool {
            matches!(
                self,
                Self::DefaultFirst | Self::Corner1 | Self::VerticalStart
            )
        }
    }

    /// One Plane session. Independent sessions share no state.
    ///
    /// Progression: `begin` validates the whole snapshot and prompts for
    /// the first corner of the construction; parsed points/scalars (or
    /// family-typed wrappers) advance the branch; the final answer
    /// issues one `ResolvePlaneCorners` service request; its matching
    /// reply either completes a planar-surface `PlanV1`, refuses by
    /// name (retryable service refusals return to the final prompt), or
    /// refuses zero-area corners. Cancel closes without a plan.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        correlation: CorrelationV1,
        last_request_id: u64,
        construction: ConstructionMode,
        width_default_from_length: bool,
        cplane: CPlaneFrameV1,
        operands: Vec<OperandRefV1>,
        closed: bool,
        stage: Stage,
        first: Option<Point3>,
        second: Option<Point3>,
        typed_length: Option<f64>,
        height: Option<f64>,
        next_service_id: u64,
        pending: Option<ServiceRequestV1>,
        resume_stage: Stage,
    }

    impl Session {
        /// Validates `input` completely, then constructs the session and
        /// prompts for its first corner. Begin uses request 1.
        pub fn begin(input: InputV1) -> Result<(Session, StepV1), ErrorV1> {
            let cplane = validate_input(&input)?;
            let begin_corr = input.correlation;
            let stage = Stage::first_prompt(input.family.construction);
            let session = Session {
                correlation: input.correlation,
                last_request_id: input.correlation.request_id,
                construction: input.family.construction,
                width_default_from_length: input.family.width_default_from_length,
                cplane,
                operands: input.operands,
                closed: false,
                stage,
                first: None,
                second: None,
                typed_length: None,
                height: None,
                next_service_id: 1,
                pending: None,
                resume_stage: stage,
            };
            let step = session.await_step(begin_corr, stage.prompt(), None);
            Ok((session, step))
        }

        pub fn is_closed(&self) -> bool {
            self.closed
        }

        pub fn pending_service_request(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        pub fn construction(&self) -> ConstructionMode {
            self.construction
        }

        /// Advances the session. Structural, correlation and reply
        /// rejections return `Err` and change neither state nor the
        /// accepted-request watermark; operation refusals and retryable
        /// diagnostics are `StepV1` outcomes and consume the request.
        /// A closed session is checked before anything else.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.closed {
                return Err(self.err(
                    ErrorCodeV1::AlreadyComplete,
                    Some(event.correlation),
                    FamilyFieldV1::General,
                    "Plane: session is already complete",
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "event schema_version must be 1",
                    false,
                ));
            }
            validate_event_bounds(&event.value, event.correlation)?;
            self.validate_correlation(&event.correlation)?;
            let step = match &event.value {
                EventValueV1::Parsed(parsed) => self.feed_parsed(parsed, event.correlation)?,
                EventValueV1::ServiceReply(reply) => {
                    self.feed_service_reply(reply, event.correlation)?
                }
            };
            self.last_request_id = event.correlation.request_id;
            Ok(step)
        }

        fn err(
            &self,
            code: ErrorCodeV1,
            correlation: Option<CorrelationV1>,
            field: FamilyFieldV1,
            diagnostic: &str,
            retryable: bool,
        ) -> ErrorV1 {
            error(code, correlation, field, diagnostic, retryable)
        }

        fn validate_correlation(&self, corr: &CorrelationV1) -> Result<(), ErrorV1> {
            if corr.session_id != self.correlation.session_id {
                return Err(error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*corr),
                    FamilyFieldV1::SessionId,
                    "event session_id does not match the session",
                    false,
                ));
            }
            if corr.document_id != self.correlation.document_id {
                return Err(error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*corr),
                    FamilyFieldV1::DocumentId,
                    "event document_id does not match the session",
                    false,
                ));
            }
            if corr.document_revision != self.correlation.document_revision {
                return Err(error(
                    ErrorCodeV1::StaleRevision,
                    Some(*corr),
                    FamilyFieldV1::DocumentRevision,
                    "event document_revision does not match the session",
                    false,
                ));
            }
            let expected = self.last_request_id.checked_add(1).ok_or_else(|| {
                error(
                    ErrorCodeV1::LimitExceeded,
                    Some(*corr),
                    FamilyFieldV1::RequestId,
                    "request counter overflowed",
                    false,
                )
            })?;
            if corr.request_id <= self.last_request_id {
                return Err(error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*corr),
                    FamilyFieldV1::RequestId,
                    "request_id was already accepted by this session",
                    false,
                ));
            }
            if corr.request_id != expected {
                return Err(error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(*corr),
                    FamilyFieldV1::RequestId,
                    "request_id must be the next consecutive ID",
                    false,
                ));
            }
            Ok(())
        }

        fn step(&self, corr: CorrelationV1, outcome: StepOutcomeV1) -> StepV1 {
            StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation: corr,
                outcome,
            }
        }

        fn await_step(
            &self,
            corr: CorrelationV1,
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
        ) -> StepV1 {
            self.step(
                corr,
                StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic,
                    actions: Vec::new(),
                },
            )
        }

        fn retry(
            &self,
            corr: CorrelationV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepV1 {
            let prompt = self.stage.prompt();
            let diag = error(code, Some(corr), field, diagnostic, true);
            self.await_step(corr, prompt, Some(diag))
        }

        fn refused(&self, corr: CorrelationV1, err: ErrorV1, terminal: bool) -> StepV1 {
            self.step(
                corr,
                StepOutcomeV1::Refused {
                    error: err,
                    terminal,
                },
            )
        }

        fn feed_parsed(
            &mut self,
            parsed: &ParsedInputV1,
            corr: CorrelationV1,
        ) -> Result<StepV1, ErrorV1> {
            if self.stage == Stage::AwaitCorners {
                return match parsed {
                    ParsedInputV1::Cancel => Ok(self.cancel(corr)),
                    _ => Err(error(
                        ErrorCodeV1::UnexpectedService,
                        Some(corr),
                        FamilyFieldV1::ServiceCorrelation,
                        "Plane: awaiting a service reply; parsed input is not accepted",
                        false,
                    )),
                };
            }
            Ok(match parsed {
                ParsedInputV1::Cancel => self.cancel(corr),
                ParsedInputV1::Enter => self.on_enter(corr),
                ParsedInputV1::Point(p) => self.on_point(corr, *p),
                ParsedInputV1::Scalar(s) => self.on_scalar(corr, *s),
                ParsedInputV1::Text(text) => self.on_text(corr, text),
                ParsedInputV1::Select(_) => self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Operands,
                    "Plane: a selection is not accepted here; a point or typed value is required",
                ),
                ParsedInputV1::Plane(plane) => self.on_plane_parsed(corr, plane),
            })
        }

        fn cancel(&mut self, corr: CorrelationV1) -> StepV1 {
            self.closed = true;
            self.pending = None;
            self.step(corr, StepOutcomeV1::Cancelled)
        }

        fn on_plane_parsed(&mut self, corr: CorrelationV1, plane: &PlaneParsedInputV1) -> StepV1 {
            match plane {
                PlaneParsedInputV1::ConstructionMode(mode) => self.on_construction(corr, *mode),
                PlaneParsedInputV1::FirstCorner(p) => {
                    if self.stage.is_first() {
                        self.on_point(corr, *p)
                    } else {
                        self.retry(
                            corr,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Points,
                            "Plane: FirstCorner is only accepted at the first prompt",
                        )
                    }
                }
                PlaneParsedInputV1::OtherCornerOrLength(other) => {
                    if self.stage != Stage::DefaultOther {
                        return self.retry(
                            corr,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Points,
                            "Plane: OtherCornerOrLength is only accepted at the other-corner prompt",
                        );
                    }
                    match other {
                        OtherCornerOrLengthV1::Point(p) => self.on_point(corr, *p),
                        OtherCornerOrLengthV1::Length(v) => self.on_typed_length(corr, *v),
                    }
                }
                PlaneParsedInputV1::WidthOrEnter(answer) => match answer {
                    WidthOrEnterV1::Enter => self.on_enter(corr),
                    WidthOrEnterV1::Scalar(v) => self.on_scalar(corr, *v),
                    WidthOrEnterV1::Point(p) => self.on_point(corr, *p),
                },
            }
        }

        fn on_text(&mut self, corr: CorrelationV1, text: &str) -> StepV1 {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return self.on_enter(corr);
            }
            for mode in [
                ConstructionMode::ThreePoint,
                ConstructionMode::Vertical,
                ConstructionMode::EdgeMidpoint,
                ConstructionMode::Center,
                ConstructionMode::AroundCurve,
            ] {
                if trimmed.eq_ignore_ascii_case(mode.name()) {
                    return self.on_construction(corr, mode);
                }
            }
            self.retry(
                corr,
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "Plane: expected a point, a typed value, Enter, or a construction option",
            )
        }

        fn on_construction(&mut self, corr: CorrelationV1, mode: ConstructionMode) -> StepV1 {
            if !mode.supported() {
                let diagnostic =
                    format!("Plane: the {} option is not implemented yet", mode.name());
                return self.refused(
                    corr,
                    error(
                        ErrorCodeV1::UnsupportedConstruction,
                        Some(corr),
                        FamilyFieldV1::Construction,
                        &diagnostic,
                        true,
                    ),
                    false,
                );
            }
            if self.has_started() {
                let diagnostic = format!("Plane: {} is chosen before the first point", mode.name());
                return self.refused(
                    corr,
                    error(
                        ErrorCodeV1::UnsupportedConstruction,
                        Some(corr),
                        FamilyFieldV1::Construction,
                        &diagnostic,
                        true,
                    ),
                    false,
                );
            }
            self.construction = mode;
            self.first = None;
            self.second = None;
            self.typed_length = None;
            self.height = None;
            self.stage = Stage::first_prompt(mode);
            self.resume_stage = self.stage;
            let prompt = self.stage.prompt();
            self.await_step(corr, prompt, None)
        }

        fn has_started(&self) -> bool {
            self.first.is_some() || self.second.is_some() || self.typed_length.is_some()
        }

        fn on_enter(&mut self, corr: CorrelationV1) -> StepV1 {
            match self.stage {
                Stage::Width => {
                    if !self.width_default_from_length {
                        return self.retry(
                            corr,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::WidthDefaultFromLength,
                            "Plane: Width Enter is not enabled here; type a width",
                        );
                    }
                    // OURS: no cursor fact exists in V1, so the measured
                    // abs(length) * cursor-sign(y) reduces to abs(length).
                    let Some(length) = self.typed_length else {
                        return self.retry(
                            corr,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::TypedLength,
                            "Plane: the width must not be zero",
                        );
                    };
                    self.issue_service(
                        corr,
                        self.construction,
                        vec![self.first.unwrap()],
                        Some(length),
                        Some(length.abs()),
                    )
                }
                Stage::VerticalHeight => {
                    // MEASURED: Enter uses the width, the edge length.
                    let height = match (self.first, self.second) {
                        (Some(a), Some(b)) => dist(a, b),
                        _ => 0.0,
                    };
                    self.height = Some(height);
                    self.stage = Stage::VerticalChoose;
                    let prompt = self.stage.prompt();
                    self.await_step(corr, prompt, None)
                }
                // MEASURED protocol rule: empty Enter on a fixed step
                // cancels (Width and Vertical Height above are the
                // steps with an Enter default).
                _ => self.cancel(corr),
            }
        }

        fn on_typed_length(&mut self, corr: CorrelationV1, value: f64) -> StepV1 {
            if value.abs() < ZERO_TOLERANCE {
                return self.retry(
                    corr,
                    ErrorCodeV1::ZeroArea,
                    FamilyFieldV1::TypedLength,
                    "Plane: the length must not be zero",
                );
            }
            self.typed_length = Some(value);
            self.stage = Stage::Width;
            self.await_step(corr, FamilyPromptV1::Width, None)
        }

        fn on_scalar(&mut self, corr: CorrelationV1, value: f64) -> StepV1 {
            match self.stage {
                Stage::DefaultOther => self.on_typed_length(corr, value),
                Stage::Width => {
                    if value.abs() < ZERO_TOLERANCE {
                        return self.retry(
                            corr,
                            ErrorCodeV1::ZeroArea,
                            FamilyFieldV1::Width,
                            "Plane: the width must not be zero",
                        );
                    }
                    let first = self.first.unwrap_or([0.0; 3]);
                    let length = self.typed_length;
                    self.issue_service(corr, self.construction, vec![first], length, Some(value))
                }
                Stage::VerticalHeight => {
                    // MEASURED: a zero height is not refused at this
                    // prompt in Python; the boundary check (and here
                    // the resolved-corners reply) refuses it.
                    self.height = Some(value);
                    self.stage = Stage::VerticalChoose;
                    let prompt = self.stage.prompt();
                    self.await_step(corr, prompt, None)
                }
                _ => self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Scalar,
                    "Plane: expected a point here, not a typed scalar",
                ),
            }
        }

        fn on_point(&mut self, corr: CorrelationV1, point: Point3) -> StepV1 {
            match self.stage {
                Stage::DefaultFirst => {
                    self.first = Some(point);
                    self.stage = Stage::DefaultOther;
                    self.await_step(corr, FamilyPromptV1::OtherCornerOrLength, None)
                }
                Stage::DefaultOther => {
                    let first = self.first.unwrap_or(point);
                    if zero_area_default(self.cplane, first, point) {
                        self.closed = true;
                        return self.refused(
                            corr,
                            error(
                                ErrorCodeV1::ZeroArea,
                                Some(corr),
                                FamilyFieldV1::Corners,
                                "Plane: the two corners must differ in both directions -- that rectangle would have no area",
                                false,
                            ),
                            true,
                        );
                    }
                    self.second = Some(point);
                    self.issue_service(
                        corr,
                        ConstructionMode::Default,
                        vec![first, point],
                        None,
                        None,
                    )
                }
                Stage::Width => {
                    let first = self.first.unwrap_or([0.0; 3]);
                    let width = dot(sub(point, first), self.cplane.y_axis);
                    if width.abs() < ZERO_TOLERANCE {
                        return self.retry(
                            corr,
                            ErrorCodeV1::ZeroArea,
                            FamilyFieldV1::Width,
                            "Plane: the width must not be zero",
                        );
                    }
                    let length = self.typed_length;
                    self.issue_service(
                        corr,
                        ConstructionMode::Default,
                        vec![first],
                        length,
                        Some(width),
                    )
                }
                Stage::Corner1 => {
                    self.first = Some(point);
                    self.stage = Stage::Corner2;
                    self.await_step(corr, FamilyPromptV1::Corner2, None)
                }
                Stage::Corner2 => {
                    self.second = Some(point);
                    self.stage = Stage::OppositeSide;
                    self.await_step(corr, FamilyPromptV1::OppositeSide, None)
                }
                Stage::OppositeSide => {
                    let points = vec![
                        self.first.unwrap_or(point),
                        self.second.unwrap_or(point),
                        point,
                    ];
                    self.issue_service(corr, ConstructionMode::ThreePoint, points, None, None)
                }
                Stage::VerticalStart => {
                    self.first = Some(point);
                    self.stage = Stage::VerticalEnd;
                    self.await_step(corr, FamilyPromptV1::VerticalEndOfEdge, None)
                }
                Stage::VerticalEnd => {
                    self.second = Some(point);
                    self.stage = Stage::VerticalHeight;
                    self.await_step(corr, FamilyPromptV1::VerticalHeight, None)
                }
                Stage::VerticalHeight => self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Height,
                    "Plane: Height expects a typed scalar or Enter, not a point",
                ),
                Stage::VerticalChoose => {
                    let points = vec![
                        self.first.unwrap_or(point),
                        self.second.unwrap_or(point),
                        point,
                    ];
                    self.issue_service(corr, ConstructionMode::Vertical, points, None, self.height)
                }
                Stage::AwaitCorners => self.retry(
                    corr,
                    ErrorCodeV1::UnexpectedService,
                    FamilyFieldV1::ServiceCorrelation,
                    "Plane: awaiting a service reply; a point is not accepted",
                ),
            }
        }

        fn issue_service(
            &mut self,
            corr: CorrelationV1,
            construction: ConstructionMode,
            points: Vec<Point3>,
            typed_length: Option<f64>,
            typed_width: Option<f64>,
        ) -> StepV1 {
            let service_request_id = self.next_service_id;
            let Some(next) = self.next_service_id.checked_add(1) else {
                return self.refused(
                    corr,
                    error(
                        ErrorCodeV1::LimitExceeded,
                        Some(corr),
                        FamilyFieldV1::ServiceRequestId,
                        "Plane: service request counter overflowed",
                        false,
                    ),
                    true,
                );
            };
            self.next_service_id = next;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.correlation.session_id,
                    service_request_id,
                    document_id: self.correlation.document_id,
                    base_revision: self.correlation.document_revision,
                    kind: FamilyServiceKindV1::ResolvePlaneCorners,
                },
                request: FamilyServiceRequestV1::ResolvePlaneCorners {
                    construction,
                    points,
                    typed_length,
                    typed_width,
                    cplane: Some(self.cplane),
                },
            };
            self.pending = Some(request.clone());
            self.resume_stage = self.stage;
            self.stage = Stage::AwaitCorners;
            self.step(corr, StepOutcomeV1::AwaitService { request })
        }

        fn feed_service_reply(
            &mut self,
            reply: &ServiceReplyV1,
            corr: CorrelationV1,
        ) -> Result<StepV1, ErrorV1> {
            self.validate_service_reply(reply, corr)?;
            let Some(pending) = self.pending.clone() else {
                return Err(error(
                    ErrorCodeV1::UnexpectedService,
                    Some(corr),
                    FamilyFieldV1::ServiceCorrelation,
                    "Plane: no service request is outstanding",
                    false,
                ));
            };
            let wanted = pending.correlation;
            let got = reply.correlation;
            if got.session_id != wanted.session_id
                || got.document_id != wanted.document_id
                || got.service_request_id != wanted.service_request_id
                || got.kind != wanted.kind
            {
                return Err(error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(corr),
                    FamilyFieldV1::ServiceCorrelation,
                    "service reply does not match the outstanding request",
                    false,
                ));
            }
            if got.base_revision != self.correlation.document_revision {
                return Err(error(
                    ErrorCodeV1::StaleRevision,
                    Some(corr),
                    FamilyFieldV1::DocumentRevision,
                    "service reply base revision does not match the session",
                    false,
                ));
            }
            self.pending = None;
            Ok(match &reply.result {
                FamilyServiceResultV1::NamedRefusal { error } => {
                    let terminal = !error.retryable;
                    if terminal {
                        self.closed = true;
                    } else {
                        self.stage = self.resume_stage;
                    }
                    self.refused(corr, error.clone(), terminal)
                }
                FamilyServiceResultV1::PlaneCornersResolved {
                    corners,
                    nonzero_area,
                } => {
                    if !nonzero_area || polygon_area(corners) <= AREA_TOLERANCE {
                        self.closed = true;
                        let diagnostic = match self.construction {
                            ConstructionMode::Vertical => {
                                "Plane: the edge and the height must not be zero"
                            }
                            _ => "Plane: the resolved corners have no area",
                        };
                        self.refused(
                            corr,
                            error(
                                ErrorCodeV1::ZeroArea,
                                Some(corr),
                                FamilyFieldV1::Corners,
                                diagnostic,
                                false,
                            ),
                            true,
                        )
                    } else {
                        self.closed = true;
                        let plan = PlanV1 {
                            schema_version: SCHEMA_VERSION,
                            correlation: corr,
                            expected_operands: self.operands.clone(),
                            consume_ids: Vec::new(),
                            // The Python command adds one planar face
                            // inside the host's existing Undo boundary.
                            history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                            family: FamilyPlanV1::PlaneSurface {
                                corners: *corners,
                                producer: PlaneProducerV1::ExactPlanarFace,
                            },
                        };
                        self.step(corr, StepOutcomeV1::Ready { plan })
                    }
                }
            })
        }

        fn validate_service_reply(
            &self,
            reply: &ServiceReplyV1,
            corr: CorrelationV1,
        ) -> Result<(), ErrorV1> {
            if reply.schema_version != SCHEMA_VERSION {
                return Err(error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(corr),
                    FamilyFieldV1::SchemaVersion,
                    "service reply schema_version must be 1",
                    false,
                ));
            }
            match &reply.result {
                FamilyServiceResultV1::PlaneCornersResolved { corners, .. } => {
                    if !corners.iter().flatten().all(|v| v.is_finite()) {
                        return Err(error(
                            ErrorCodeV1::NonFinite,
                            Some(corr),
                            FamilyFieldV1::Corners,
                            "resolved corners must be finite",
                            false,
                        ));
                    }
                }
                FamilyServiceResultV1::NamedRefusal { error: refusal } => {
                    refusal.validate().map_err(|mut e| {
                        e.correlation = Some(corr);
                        e
                    })?;
                    if let Some(ec) = refusal.correlation {
                        if ec.session_id != self.correlation.session_id
                            || ec.document_id != self.correlation.document_id
                            || ec.document_revision != self.correlation.document_revision
                        {
                            return Err(error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(corr),
                                FamilyFieldV1::ServiceCorrelation,
                                "named refusal correlation does not match the session",
                                false,
                            ));
                        }
                    }
                }
            }
            Ok(())
        }
    }

    fn error(
        code: ErrorCodeV1,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: &str,
        retryable: bool,
    ) -> ErrorV1 {
        ErrorV1 {
            schema_version: SCHEMA_VERSION,
            code,
            correlation,
            field,
            diagnostic: diagnostic.to_string(),
            retryable,
        }
    }

    fn non_nil(id: &[u8; 16]) -> bool {
        id.iter().any(|&b| b != 0)
    }

    fn validate_operand(
        operand: &OperandRefV1,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if !non_nil(&operand.object_id) {
            return Err(error(
                ErrorCodeV1::InvalidIdentity,
                corr,
                field,
                "operand object_id must be nonnil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if !non_nil(&component.owner_id) {
                return Err(error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Component,
                    "component owner_id must be nonnil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn operand_records(operands: &[OperandRefV1]) -> Result<usize, ErrorV1> {
        let mut total = operands.len();
        for operand in operands {
            if operand.component.is_some() {
                total = total.checked_add(1).ok_or_else(|| {
                    bare_error(
                        ErrorCodeV1::LimitExceeded,
                        FamilyFieldV1::Operands,
                        "operand record count overflowed the V1 bound",
                        false,
                    )
                })?;
            }
        }
        Ok(total)
    }

    fn check_frame(
        frame: &CPlaneFrameV1,
        corr: CorrelationV1,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let axes = [frame.origin, frame.x_axis, frame.y_axis, frame.z_axis];
        if !axes.iter().flatten().all(|v| v.is_finite()) {
            return Err(error(
                ErrorCodeV1::NonFinite,
                Some(corr),
                field,
                "construction frame must be finite",
                false,
            ));
        }
        for axis in [frame.x_axis, frame.y_axis, frame.z_axis] {
            if norm(axis) <= ZERO_TOLERANCE {
                return Err(error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(corr),
                    field,
                    "construction frame axes must not be zero",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_input(input: &InputV1) -> Result<CPlaneFrameV1, ErrorV1> {
        let corr = input.correlation;
        if input.schema_version != SCHEMA_VERSION {
            return Err(error(
                ErrorCodeV1::UnsupportedVersion,
                Some(corr),
                FamilyFieldV1::SchemaVersion,
                "input schema_version must be 1",
                false,
            ));
        }
        if corr.session_id == 0 {
            return Err(error(
                ErrorCodeV1::InvalidIdentity,
                Some(corr),
                FamilyFieldV1::SessionId,
                "session_id must be nonzero",
                false,
            ));
        }
        if !non_nil(&corr.document_id) {
            return Err(error(
                ErrorCodeV1::InvalidIdentity,
                Some(corr),
                FamilyFieldV1::DocumentId,
                "document_id must be nonnil",
                false,
            ));
        }
        if corr.request_id == 0 {
            return Err(error(
                ErrorCodeV1::InvalidIdentity,
                Some(corr),
                FamilyFieldV1::RequestId,
                "begin request_id must be 1",
                false,
            ));
        }
        if corr.request_id != 1 {
            return Err(error(
                ErrorCodeV1::OutOfOrderRequest,
                Some(corr),
                FamilyFieldV1::RequestId,
                "begin request_id must be 1",
                false,
            ));
        }
        let records = operand_records(&input.operands).map_err(|mut e| {
            e.correlation = Some(corr);
            e
        })?;
        if records > MAX_TOTAL_RECORDS {
            return Err(error(
                ErrorCodeV1::LimitExceeded,
                Some(corr),
                FamilyFieldV1::Operands,
                "operand records exceed the V1 bound",
                false,
            ));
        }
        for operand in &input.operands {
            validate_operand(operand, Some(corr), FamilyFieldV1::Operands)?;
        }
        if let Some(frame) = &input.frame {
            check_frame(frame, corr, FamilyFieldV1::Frame)?;
        }
        if let Some(frame) = &input.family.cplane {
            check_frame(frame, corr, FamilyFieldV1::Cplane)?;
        }
        if let (Some(a), Some(b)) = (input.frame, input.family.cplane) {
            if a != b {
                return Err(error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(corr),
                    FamilyFieldV1::Cplane,
                    "frame and family cplane disagree",
                    false,
                ));
            }
        }
        if !input.family.construction.supported() {
            let diagnostic = format!(
                "Plane: the {} option is not implemented yet",
                input.family.construction.name()
            );
            return Err(error(
                ErrorCodeV1::UnsupportedConstruction,
                Some(corr),
                FamilyFieldV1::Construction,
                &diagnostic,
                false,
            ));
        }
        Ok(input
            .family
            .cplane
            .or(input.frame)
            .unwrap_or(CPlaneFrameV1::WORLD_TOP))
    }

    fn validate_event_bounds(value: &EventValueV1, corr: CorrelationV1) -> Result<(), ErrorV1> {
        let parsed = match value {
            EventValueV1::Parsed(parsed) => parsed,
            // Service reply payloads are validated in the reply handler
            // before they are used; the outer event carries no text.
            EventValueV1::ServiceReply(_) => return Ok(()),
        };
        match parsed {
            ParsedInputV1::Point(p) => check_point(*p, corr),
            ParsedInputV1::Scalar(s) => check_scalar(*s, corr, FamilyFieldV1::Scalar),
            ParsedInputV1::Text(text) => {
                if text.len() > MAX_TEXT_BYTES {
                    Err(error(
                        ErrorCodeV1::LimitExceeded,
                        Some(corr),
                        FamilyFieldV1::Text,
                        "text exceeds the V1 text bound",
                        false,
                    ))
                } else {
                    Ok(())
                }
            }
            ParsedInputV1::Select(operands) => {
                let records = operand_records(operands).map_err(|mut e| {
                    e.correlation = Some(corr);
                    e
                })?;
                if records > MAX_TOTAL_RECORDS {
                    return Err(error(
                        ErrorCodeV1::LimitExceeded,
                        Some(corr),
                        FamilyFieldV1::Operands,
                        "selected records exceed the V1 bound",
                        false,
                    ));
                }
                for operand in operands {
                    validate_operand(operand, Some(corr), FamilyFieldV1::Operands)?;
                }
                Ok(())
            }
            ParsedInputV1::Plane(plane) => match plane {
                PlaneParsedInputV1::ConstructionMode(_) => Ok(()),
                PlaneParsedInputV1::FirstCorner(p) => check_point(*p, corr),
                PlaneParsedInputV1::OtherCornerOrLength(OtherCornerOrLengthV1::Point(p)) => {
                    check_point(*p, corr)
                }
                PlaneParsedInputV1::OtherCornerOrLength(OtherCornerOrLengthV1::Length(v)) => {
                    check_scalar(*v, corr, FamilyFieldV1::TypedLength)
                }
                PlaneParsedInputV1::WidthOrEnter(WidthOrEnterV1::Enter) => Ok(()),
                PlaneParsedInputV1::WidthOrEnter(WidthOrEnterV1::Scalar(v)) => {
                    check_scalar(*v, corr, FamilyFieldV1::TypedWidth)
                }
                PlaneParsedInputV1::WidthOrEnter(WidthOrEnterV1::Point(p)) => check_point(*p, corr),
            },
            ParsedInputV1::Enter | ParsedInputV1::Cancel => Ok(()),
        }
    }

    fn check_point(p: Point3, corr: CorrelationV1) -> Result<(), ErrorV1> {
        if p.iter().all(|v| v.is_finite()) {
            Ok(())
        } else {
            Err(error(
                ErrorCodeV1::NonFinite,
                Some(corr),
                FamilyFieldV1::Point,
                "point must be finite",
                false,
            ))
        }
    }

    fn check_scalar(v: f64, corr: CorrelationV1, field: FamilyFieldV1) -> Result<(), ErrorV1> {
        if v.is_finite() {
            Ok(())
        } else {
            Err(error(
                ErrorCodeV1::NonFinite,
                Some(corr),
                field,
                "scalar must be finite",
                false,
            ))
        }
    }

    fn sub(a: Point3, b: Point3) -> Point3 {
        [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
    }

    fn dot(a: Point3, b: Point3) -> f64 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    fn norm(a: Point3) -> f64 {
        dot(a, a).sqrt()
    }

    fn dist(a: Point3, b: Point3) -> f64 {
        norm(sub(b, a))
    }

    fn cross(a: Point3, b: Point3) -> Point3 {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    }

    /// Planar quad area by Newell's method; the service returns corners
    /// in boundary order.
    fn polygon_area(corners: &[Point3; 4]) -> f64 {
        let mut n = [0.0_f64; 3];
        for i in 0..4 {
            let c = cross(corners[i], corners[(i + 1) % 4]);
            n[0] += c[0];
            n[1] += c[1];
            n[2] += c[2];
        }
        0.5 * norm(n)
    }

    /// MEASURED `_LengthWidthMixin._zero_area`: the two corners must
    /// differ in both CPlane directions (tolerance 1e-9).
    fn zero_area_default(frame: CPlaneFrameV1, a: Point3, b: Point3) -> bool {
        let rel_a = sub(a, frame.origin);
        let rel_b = sub(b, frame.origin);
        let (u1, v1) = (dot(rel_a, frame.x_axis), dot(rel_a, frame.y_axis));
        let (u2, v2) = (dot(rel_b, frame.x_axis), dot(rel_b, frame.y_axis));
        (u1 - u2).abs() < AREA_TOLERANCE || (v1 - v2).abs() < AREA_TOLERANCE
    }
}
