//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `Hatch` command-state and request planning (#962).
//!
//! This module is a family-local, Rust-only V1 library contract in
//! `other_commands::hatch::v1`. It is not a runtime ABI, C export, catalog
//! `CommandId`, geometry store, or effect acknowledgement. It never touches
//! Python, host pointers, or the live document: curve facts and exact
//! hatch-build results cross the service boundary as owned values.
//!
//! # State machine
//!
//! ```text
//! SelectCurves <-> ConfirmCurveSelection -> (if Boundary && !AllRegions: PickRegions)
//!   -> ConfigureOptions -> AwaitService (BuildHatch) -> Ready (single Undo record)
//! ```
//!
//! # OURS choices
//!
//! - The V1 record envelopes, consecutive request watermark, service
//!   correlation binding, and resource caps are project policy.
//! - Options (`Boundary`, `CombineRegions`, `AllRegions`, `PatternName`,
//!   `FillKind`, `PatternScale`, `PatternRotation`, `BasePoint`,
//!   `ShowBoundary`) can be updated at any interactive prompt and persist
//!   across the session and onto the resulting `PlanV1`.
//! - When `Boundary` is false, open or non-planar curves are refused with a
//!   retryable diagnostic (`OpenCurve`, `NonPlanarCurve`). When `Boundary` is
//!   true, open planar curves are accepted as boundary cutters and non-planar
//!   curves are refused.
//! - Invalid `pattern_scale` (<= 0.0) returns a retryable
//!   `InvalidPatternScale` diagnostic; non-finite numbers/points are rejected
//!   (`NonFinite`) without advancing the request watermark.
//! - `Cancel` is accepted at every live stage (including `AwaitService`) and
//!   leaves the document unchanged. Empty `Enter` at `SelectCurves` or empty
//!   `PickRegions` (when `!AllRegions`) also cancels cleanly.
//! - `PlanV1.consume_ids` is always empty and `history_intent` is
//!   `ExistingSingleRecordOnApply` (single Undo transaction on commit).

pub mod v1 {
    /// Schema version accepted and emitted by every V1 record in this module.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/result lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output hatch instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in any single UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate text/token payload bytes.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;
    /// OURS: coplanarity tolerance forwarded to the exact hatch service.
    pub const ABSOLUTE_TOLERANCE: f64 = 1e-7;

    /// A world point in model units.
    pub type Point3 = [f64; 3];
    /// A stable 16-byte object identity. All-zero is nil and rejected.
    pub type ObjectIdV1 = [u8; 16];

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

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

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: ObjectIdV1,
        pub document_revision: u64,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
        Hatch,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct CurveFactV1 {
        pub operand: OperandRefV1,
        pub geometry_ref: ExactRefV1,
        pub is_curve: bool,
        pub is_closed: bool,
        pub is_planar: bool,
        pub component: Option<ComponentRefV1>,
    }

    impl CurveFactV1 {
        pub fn effective_component(&self) -> Option<ComponentRefV1> {
            self.component.or(self.operand.component)
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GradientKindV1 {
        Linear,
        Radial,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct GradientStopV1 {
        pub position: f64,
        pub rgba: [f32; 4],
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum HatchFillKindV1 {
        Solid,
        Pattern,
        Gradient {
            kind: GradientKindV1,
            stops: Vec<GradientStopV1>,
            start_point: [f64; 2],
            end_point: [f64; 2],
            repeat: f64,
        },
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct HatchOptionsV1 {
        pub boundary: bool,
        pub combine_regions: bool,
        pub all_regions: bool,
        pub pattern_name: String,
        pub fill_kind: HatchFillKindV1,
        pub pattern_scale: f64,
        pub pattern_rotation: f64,
        pub base_point: Point3,
        pub show_boundary: bool,
    }

    impl Default for HatchOptionsV1 {
        fn default() -> Self {
            Self {
                boundary: false,
                combine_regions: false,
                all_regions: false,
                pattern_name: "Solid".to_owned(),
                fill_kind: HatchFillKindV1::Solid,
                pattern_scale: 1.0,
                pattern_rotation: 0.0,
                base_point: [0.0, 0.0, 0.0],
                show_boundary: false,
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HatchOperationV1 {
        Hatch,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: HatchOperationV1,
        pub cplane: CPlaneFrameV1,
        pub curves: Vec<CurveFactV1>,
        pub options: HatchOptionsV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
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
        OpenCurve,
        NonPlanarCurve,
        NoUsableCurves,
        InvalidPatternScale,
        InvalidPattern,
        NoRegionSelected,
        ExactBuildRefused,
    }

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
        Curves,
        PickPoints,
        Option,
        PatternName,
        PatternScale,
        PatternRotation,
        BasePoint,
        FillKind,
        Point,
        Scalar,
        Text,
        Selection,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Plan,
        ConsumeIds,
        Family,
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
                    "Hatch: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "Hatch: diagnostic exceeds text limit",
                    false,
                ));
            }
            if let Some(c) = self.correlation {
                validate_identity(&c)?;
            }
            Ok(())
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum HatchOptionChangeV1 {
        Boundary(bool),
        CombineRegions(bool),
        AllRegions(bool),
        PatternName(String),
        PatternScale(f64),
        PatternRotation(f64),
        BasePoint(Point3),
        ShowBoundary(bool),
        FillKind(HatchFillKindV1),
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        CurveSelection(Vec<CurveFactV1>),
        PickRegionPoint(Point3),
        ConfirmSelection,
        ConfirmRegions,
        ConfirmOptions,
        SetOption(HatchOptionChangeV1),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        BuildHatch,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: ObjectIdV1,
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        BuildHatch {
            curves: Vec<CurveFactV1>,
            pick_points: Vec<Point3>,
            options: HatchOptionsV1,
            cplane: CPlaneFrameV1,
            absolute_tolerance: f64,
        },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::BuildHatch { .. } => FamilyServiceKindV1::BuildHatch,
            }
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        HatchBuilt {
            results: Vec<ExactRefV1>,
            areas: Vec<f64>,
        },
        NamedRefusal(NamedRefusal),
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        CurveSelection,
        ConfirmSelection,
        PickRegionPoint,
        ConfirmRegions,
        ConfirmOptions,
        SetOption,
        Cancel,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectCurves,
        ConfirmCurveSelection,
        PickRegions,
        ConfigureOptions,
    }

    impl FamilyPromptV1 {
        pub fn text(self, boundary: bool) -> &'static str {
            match self {
                Self::SelectCurves => {
                    if boundary {
                        "Select curves:"
                    } else {
                        "Select closed planar curves:"
                    }
                }
                Self::ConfirmCurveSelection => {
                    if boundary {
                        "Select curves. Press Enter when done:"
                    } else {
                        "Select closed planar curves. Press Enter when done:"
                    }
                }
                Self::PickRegions => "Select regions to hatch:",
                Self::ConfigureOptions => {
                    "Hatch options (Pattern, Scale, Rotation, BasePoint, ShowBoundary, CombineRegions):"
                }
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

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

    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HatchProducerV1 {
        ExactPlanarHatch,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Hatch {
            results: Vec<ExactRefV1>,
            areas: Vec<f64>,
            options: HatchOptionsV1,
            retained_boundary_ids: Vec<ObjectIdV1>,
            producer: HatchProducerV1,
        },
    }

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
                    "Hatch: unsupported plan schema version",
                    false,
                ));
            }
            let correlation = Some(self.correlation);
            validate_identity(&self.correlation)?;
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "Hatch: input boundary curves must not be consumed",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Hatch: commit must use a single undo record",
                    false,
                ));
            }
            for op in &self.expected_operands {
                validate_operand(op)?;
            }
            match &self.family {
                FamilyPlanV1::Hatch {
                    results,
                    areas,
                    options,
                    retained_boundary_ids,
                    producer: _,
                } => {
                    if results.is_empty() || results.len() != areas.len() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            correlation,
                            FamilyFieldV1::ServiceReply,
                            "Hatch: results and areas must be non-empty and equal length",
                            false,
                        ));
                    }
                    if results.len() > MAX_OUTPUT_INSTANCES
                        || self
                            .expected_operands
                            .len()
                            .saturating_add(self.consume_ids.len())
                            .saturating_add(results.len())
                            .saturating_add(retained_boundary_ids.len())
                            > MAX_RECORDS
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Plan,
                            "Hatch: output count exceeds limit",
                            false,
                        ));
                    }
                    if payload_bytes_of_refs(results)
                        .saturating_add(payload_bytes_of_options(options))
                        > MAX_PAYLOAD_BYTES
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Plan,
                            "Hatch: plan payload exceeds byte limit",
                            false,
                        ));
                    }
                    for r in results {
                        validate_exact_hatch_ref(r, correlation)?;
                    }
                    for &a in areas {
                        if !a.is_finite() || a <= 0.0 {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                correlation,
                                FamilyFieldV1::ServiceReply,
                                "Hatch: resolved area must be finite and positive",
                                false,
                            ));
                        }
                    }
                    for id in retained_boundary_ids {
                        if *id == [0; 16] {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                correlation,
                                FamilyFieldV1::Curves,
                                "Hatch: retained boundary identity is nil",
                                false,
                            ));
                        }
                    }
                    validate_options(options, correlation)?;
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        SelectCurves,
        ConfirmCurveSelection,
        PickRegions,
        ConfigureOptions,
        Service,
        Closed,
    }

    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: ObjectIdV1,
        correlation: CorrelationV1,
        revision: u64,
        cplane: CPlaneFrameV1,
        curves: Vec<CurveFactV1>,
        pick_points: Vec<Point3>,
        options: HatchOptionsV1,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate initial snapshot and begin the Hatch command session.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let mut curves = input.family.curves;
            normalize_curve_components(&mut curves);
            let options = input.family.options;

            let (stage, diagnostic) = if curves.is_empty() {
                (StageV1::SelectCurves, None)
            } else {
                match validate_curve_set(&curves, options.boundary, Some(correlation)) {
                    Ok(()) => (StageV1::ConfirmCurveSelection, None),
                    Err(err) => (StageV1::SelectCurves, Some(err)),
                }
            };

            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                cplane: input.family.cplane,
                curves,
                pick_points: Vec::new(),
                options,
                stage,
                pending: None,
                next_service_id: 1,
            };
            let prompt = session.prompt().unwrap_or(FamilyPromptV1::SelectCurves);
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic,
                    actions: actions_for_stage(stage),
                },
            };
            Ok((session, step))
        }

        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectCurves => Some(FamilyPromptV1::SelectCurves),
                StageV1::ConfirmCurveSelection => Some(FamilyPromptV1::ConfirmCurveSelection),
                StageV1::PickRegions => Some(FamilyPromptV1::PickRegions),
                StageV1::ConfigureOptions => Some(FamilyPromptV1::ConfigureOptions),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        pub fn options(&self) -> &HatchOptionsV1 {
            &self.options
        }

        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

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
                    "Hatch: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Hatch: unsupported event schema version",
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
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
            correlation: CorrelationV1,
        ) -> StepOutcomeV1 {
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::SelectCurves);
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

        fn await_current(&self, diagnostic: Option<ErrorV1>) -> StepOutcomeV1 {
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::SelectCurves);
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic,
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
                    "Hatch: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "Hatch: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Hatch: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Hatch: the request was already accepted",
                ));
            }
            if self
                .correlation
                .request_id
                .checked_add(1)
                .is_none_or(|n| n != correlation.request_id)
            {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Hatch: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn feed_parsed(
            &mut self,
            input: ParsedInputV1,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::Service {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(correlation),
                        FamilyFieldV1::ServiceReply,
                        "Hatch: a service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => self.handle_enter(correlation),
                ParsedInputV1::ConfirmSelection => self.confirm_curves(correlation),
                ParsedInputV1::ConfirmRegions => self.confirm_regions(correlation),
                ParsedInputV1::ConfirmOptions => self.emit_service_request(correlation),
                ParsedInputV1::CurveSelection(curves) => self.accept_curves(curves, correlation),
                ParsedInputV1::PickRegionPoint(pt) => self.accept_pick_point(pt, correlation),
                ParsedInputV1::Point(pt) => {
                    if self.stage == StageV1::PickRegions {
                        self.accept_pick_point(pt, correlation)
                    } else {
                        Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Point,
                            "Hatch: a point is only accepted while picking regions",
                            correlation,
                        ))
                    }
                }
                ParsedInputV1::Scalar(val) => {
                    if self.stage == StageV1::ConfigureOptions {
                        self.apply_option(HatchOptionChangeV1::PatternScale(val), correlation)
                    } else {
                        Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Scalar,
                            "Hatch: a bare scalar is only accepted for PatternScale in options",
                            correlation,
                        ))
                    }
                }
                ParsedInputV1::Text(text) => self.apply_text_option(&text, correlation),
                ParsedInputV1::Select(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "Hatch: use CurveSelection with resolved curve facts",
                    correlation,
                )),
                ParsedInputV1::SetOption(change) => self.apply_option(change, correlation),
            }
        }

        fn handle_enter(&mut self, correlation: CorrelationV1) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::SelectCurves => {
                    if self.curves.is_empty() {
                        Ok(StepOutcomeV1::Cancelled)
                    } else {
                        self.confirm_curves(correlation)
                    }
                }
                StageV1::ConfirmCurveSelection => self.confirm_curves(correlation),
                StageV1::PickRegions => self.confirm_regions(correlation),
                StageV1::ConfigureOptions => self.emit_service_request(correlation),
                StageV1::Service | StageV1::Closed => Ok(StepOutcomeV1::Cancelled),
            }
        }

        fn accept_curves(
            &mut self,
            mut curves: Vec<CurveFactV1>,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::SelectCurves && self.stage != StageV1::ConfirmCurveSelection {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Curves,
                    "Hatch: curve selection is not active at this prompt",
                    correlation,
                ));
            }
            for c in &curves {
                validate_curve_fact(c, Some(correlation))?;
            }
            normalize_curve_components(&mut curves);
            if curves.is_empty() {
                self.curves.clear();
                self.pick_points.clear();
                self.stage = StageV1::SelectCurves;
                return Ok(self.await_current(None));
            }
            if let Err(err) = validate_curve_set(&curves, self.options.boundary, Some(correlation))
            {
                return Ok(self.await_current(Some(err)));
            }
            self.curves = curves;
            self.pick_points.clear();
            self.stage = StageV1::ConfirmCurveSelection;
            Ok(self.await_current(None))
        }

        fn confirm_curves(&mut self, correlation: CorrelationV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.curves.is_empty() {
                return Ok(StepOutcomeV1::Cancelled);
            }
            if let Err(err) =
                validate_curve_set(&self.curves, self.options.boundary, Some(correlation))
            {
                self.stage = StageV1::SelectCurves;
                return Ok(self.await_current(Some(err)));
            }
            if self.options.boundary && !self.options.all_regions {
                self.stage = StageV1::PickRegions;
            } else {
                self.stage = StageV1::ConfigureOptions;
            }
            Ok(self.await_current(None))
        }

        fn accept_pick_point(
            &mut self,
            pt: Point3,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::PickRegions {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::PickPoints,
                    "Hatch: region picking is only active when Boundary=Yes and AllRegions=No",
                    correlation,
                ));
            }
            if self.pick_points.len() >= MAX_RECORDS
                || self.curves.len().saturating_add(self.pick_points.len()) >= MAX_RECORDS
            {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::PickPoints,
                    "Hatch: pick point limit exceeded",
                ));
            }
            self.pick_points.push(pt);
            Ok(self.await_current(None))
        }

        fn confirm_regions(
            &mut self,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::PickRegions {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::PickPoints,
                    "Hatch: not at region picking prompt",
                    correlation,
                ));
            }
            if !self.options.all_regions && self.pick_points.is_empty() {
                return Ok(StepOutcomeV1::Cancelled);
            }
            self.stage = StageV1::ConfigureOptions;
            Ok(self.await_current(None))
        }

        fn apply_text_option(
            &mut self,
            text: &str,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Text,
                    "Hatch: empty option text",
                    correlation,
                ));
            }
            let lower = trimmed.to_ascii_lowercase();
            match lower.as_str() {
                "boundary" | "boundary=yes" => {
                    self.apply_option(HatchOptionChangeV1::Boundary(true), correlation)
                }
                "boundary=no" => {
                    self.apply_option(HatchOptionChangeV1::Boundary(false), correlation)
                }
                "combineregions" | "combineregions=yes" => {
                    self.apply_option(HatchOptionChangeV1::CombineRegions(true), correlation)
                }
                "combineregions=no" => {
                    self.apply_option(HatchOptionChangeV1::CombineRegions(false), correlation)
                }
                "allregions" | "allregions=yes" => {
                    self.apply_option(HatchOptionChangeV1::AllRegions(true), correlation)
                }
                "allregions=no" => {
                    self.apply_option(HatchOptionChangeV1::AllRegions(false), correlation)
                }
                "showboundary" | "showboundary=yes" => {
                    self.apply_option(HatchOptionChangeV1::ShowBoundary(true), correlation)
                }
                "showboundary=no" => {
                    self.apply_option(HatchOptionChangeV1::ShowBoundary(false), correlation)
                }
                "solid" => self.apply_option(
                    HatchOptionChangeV1::FillKind(HatchFillKindV1::Solid),
                    correlation,
                ),
                _ => {
                    if let Some(rest) = trimmed
                        .strip_prefix("Pattern=")
                        .or_else(|| trimmed.strip_prefix("pattern="))
                    {
                        self.apply_option(
                            HatchOptionChangeV1::PatternName(rest.to_owned()),
                            correlation,
                        )
                    } else {
                        Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Text,
                            "Hatch: unrecognized option text",
                            correlation,
                        ))
                    }
                }
            }
        }

        fn apply_option(
            &mut self,
            change: HatchOptionChangeV1,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match change {
                HatchOptionChangeV1::Boundary(val) => {
                    self.options.boundary = val;
                    if self.stage == StageV1::PickRegions && (!val || self.options.all_regions) {
                        self.stage = StageV1::ConfigureOptions;
                    }
                }
                HatchOptionChangeV1::CombineRegions(val) => {
                    self.options.combine_regions = val;
                }
                HatchOptionChangeV1::AllRegions(val) => {
                    self.options.all_regions = val;
                    if self.stage == StageV1::PickRegions && val {
                        self.stage = StageV1::ConfigureOptions;
                    }
                }
                HatchOptionChangeV1::PatternName(name) => {
                    let trimmed = name.trim();
                    if trimmed.is_empty() {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidPattern,
                            FamilyFieldV1::PatternName,
                            "Hatch: pattern name must not be empty",
                            correlation,
                        ));
                    }
                    self.options.fill_kind = if trimmed.eq_ignore_ascii_case("Solid") {
                        HatchFillKindV1::Solid
                    } else {
                        HatchFillKindV1::Pattern
                    };
                    self.options.pattern_name = name;
                }
                HatchOptionChangeV1::PatternScale(scale) => {
                    if !scale.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::PatternScale,
                            "Hatch: pattern scale must be finite",
                        ));
                    }
                    if scale <= 0.0 {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidPatternScale,
                            FamilyFieldV1::PatternScale,
                            "Hatch: pattern scale must be positive",
                            correlation,
                        ));
                    }
                    self.options.pattern_scale = scale;
                }
                HatchOptionChangeV1::PatternRotation(rot) => {
                    if !rot.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::PatternRotation,
                            "Hatch: pattern rotation must be finite",
                        ));
                    }
                    self.options.pattern_rotation = rot;
                }
                HatchOptionChangeV1::BasePoint(pt) => {
                    if !pt.iter().all(|v| v.is_finite()) {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::BasePoint,
                            "Hatch: base point must be finite",
                        ));
                    }
                    self.options.base_point = pt;
                }
                HatchOptionChangeV1::ShowBoundary(val) => {
                    self.options.show_boundary = val;
                }
                HatchOptionChangeV1::FillKind(kind) => {
                    if let Err(err) = validate_fill_kind(&kind, Some(correlation)) {
                        return Ok(self.await_current(Some(err)));
                    }
                    self.options.fill_kind = kind;
                }
            }
            Ok(self.await_current(None))
        }

        fn emit_service_request(
            &mut self,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.curves.is_empty() {
                return Ok(StepOutcomeV1::Cancelled);
            }
            if self.curves.len().saturating_add(self.pick_points.len()) > MAX_RECORDS {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Curves,
                    "Hatch: service request record count exceeds limit",
                ));
            }
            if payload_bytes_of_curves(&self.curves)
                .saturating_add(payload_bytes_of_options(&self.options))
                > MAX_PAYLOAD_BYTES
            {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Curves,
                    "Hatch: service request payload exceeds byte limit",
                ));
            }
            validate_options(&self.options, Some(correlation))?;
            if let Err(err) =
                validate_curve_set(&self.curves, self.options.boundary, Some(correlation))
            {
                self.stage = StageV1::SelectCurves;
                return Ok(self.await_current(Some(err)));
            }
            if self.options.boundary && !self.options.all_regions && self.pick_points.is_empty() {
                self.stage = StageV1::PickRegions;
                return Ok(self.await_current(Some(ErrorV1::new(
                    ErrorCodeV1::NoRegionSelected,
                    Some(correlation),
                    FamilyFieldV1::PickPoints,
                    "Hatch: pick at least one region or enable AllRegions",
                    true,
                ))));
            }
            let service_request_id = self.next_service_id;
            let next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "Hatch: service request counter exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: correlation.document_revision,
                    kind: FamilyServiceKindV1::BuildHatch,
                },
                request: FamilyServiceRequestV1::BuildHatch {
                    curves: self.curves.clone(),
                    pick_points: self.pick_points.clone(),
                    options: self.options.clone(),
                    cplane: self.cplane,
                    absolute_tolerance: ABSOLUTE_TOLERANCE,
                },
            };
            self.next_service_id = next_service_id;
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn feed_reply(
            &mut self,
            reply: ServiceReplyV1,
            event: &CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(request) = self.pending.as_ref() else {
                return Err(self.error(
                    ErrorCodeV1::UnexpectedService,
                    Some(*event),
                    FamilyFieldV1::ServiceReply,
                    "Hatch: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "Hatch: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "Hatch: service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "Hatch: service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "Hatch: service reply request ID mismatch",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "Hatch: service reply kind mismatch",
                ));
            }
            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::HatchBuilt { results, areas } => {
                    let expected_operands: Vec<OperandRefV1> =
                        self.curves.iter().map(|c| c.operand).collect();
                    let retained_boundary_ids: Vec<ObjectIdV1> =
                        self.curves.iter().map(|c| c.operand.object_id).collect();
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: *event,
                        expected_operands,
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::Hatch {
                            results,
                            areas,
                            options: self.options.clone(),
                            retained_boundary_ids,
                            producer: HatchProducerV1::ExactPlanarHatch,
                        },
                    };
                    plan.validate()?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
            }
        }
    }

    fn actions_for_stage(stage: StageV1) -> Vec<ActionV1> {
        match stage {
            StageV1::SelectCurves | StageV1::ConfirmCurveSelection => vec![
                ActionV1::CurveSelection,
                ActionV1::ConfirmSelection,
                ActionV1::SetOption,
                ActionV1::Cancel,
            ],
            StageV1::PickRegions => vec![
                ActionV1::PickRegionPoint,
                ActionV1::ConfirmRegions,
                ActionV1::SetOption,
                ActionV1::Cancel,
            ],
            StageV1::ConfigureOptions => vec![
                ActionV1::SetOption,
                ActionV1::ConfirmOptions,
                ActionV1::Cancel,
            ],
            StageV1::Service | StageV1::Closed => Vec::new(),
        }
    }

    fn validate_identity(c: &CorrelationV1) -> Result<(), ErrorV1> {
        if c.session_id == 0 || c.request_id == 0 || c.document_id == [0; 16] {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(*c),
                FamilyFieldV1::Correlation,
                "Hatch: correlation identity is nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(op: &OperandRefV1) -> Result<(), ErrorV1> {
        if op.object_id == [0; 16] {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                None,
                FamilyFieldV1::Operand,
                "Hatch: operand object identity is nil",
                false,
            ));
        }
        if let Some(comp) = &op.component {
            if comp.owner_id == [0; 16] || comp.owner_id != op.object_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "Hatch: component owner identity mismatch or nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_exact_curve_ref(
        r: &ExactRefV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if r.token.is_empty() || r.token.len() > MAX_TEXT_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::Curves,
                "Hatch: invalid exact curve token length",
                false,
            ));
        }
        if r.geometry_kind != GeometryKindV1::Curve || !r.recipe_valid {
            return Err(ErrorV1::new(
                ErrorCodeV1::NoUsableCurves,
                correlation,
                FamilyFieldV1::Curves,
                "Hatch: boundary reference must be a valid exact curve",
                false,
            ));
        }
        Ok(())
    }

    fn validate_exact_hatch_ref(
        r: &ExactRefV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if r.token.is_empty() || r.token.len() > MAX_TEXT_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::ServiceReply,
                "Hatch: invalid exact hatch token length",
                false,
            ));
        }
        if r.geometry_kind != GeometryKindV1::Hatch || !r.recipe_valid {
            return Err(ErrorV1::new(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::ServiceReply,
                "Hatch: service result must be a valid exact Hatch object",
                false,
            ));
        }
        Ok(())
    }

    fn validate_curve_set(
        curves: &[CurveFactV1],
        boundary: bool,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if curves.is_empty() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NoUsableCurves,
                correlation,
                FamilyFieldV1::Curves,
                "Hatch: no curves selected",
                true,
            ));
        }
        for c in curves {
            if !c.is_curve {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NoUsableCurves,
                    correlation,
                    FamilyFieldV1::Curves,
                    "Hatch: selected object is not a curve",
                    true,
                ));
            }
            if !c.is_planar {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonPlanarCurve,
                    correlation,
                    FamilyFieldV1::Curves,
                    "Hatch: curves must be planar",
                    true,
                ));
            }
            if !boundary && !c.is_closed {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OpenCurve,
                    correlation,
                    FamilyFieldV1::Curves,
                    "Hatch: closed curves are required when Boundary=No",
                    true,
                ));
            }
        }
        Ok(())
    }

    fn validate_fill_kind(
        kind: &HatchFillKindV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if let HatchFillKindV1::Gradient {
            stops,
            start_point,
            end_point,
            repeat,
            ..
        } = kind
        {
            if stops.len() < 2 || stops.len() > 256 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidPattern,
                    correlation,
                    FamilyFieldV1::FillKind,
                    "Hatch: gradient requires 2..=256 stops",
                    true,
                ));
            }
            if !start_point.iter().all(|v| v.is_finite())
                || !end_point.iter().all(|v| v.is_finite())
                || !repeat.is_finite()
                || *repeat <= 0.0
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    correlation,
                    FamilyFieldV1::FillKind,
                    "Hatch: gradient geometry/repeat must be finite and positive",
                    false,
                ));
            }
            let mut prev = -1.0;
            for s in stops {
                if !s.position.is_finite()
                    || !(0.0..=1.0).contains(&s.position)
                    || s.position < prev
                    || !s.rgba.iter().all(|c| c.is_finite())
                {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidPattern,
                        correlation,
                        FamilyFieldV1::FillKind,
                        "Hatch: invalid gradient stop",
                        true,
                    ));
                }
                prev = s.position;
            }
        }
        Ok(())
    }

    fn validate_options(
        options: &HatchOptionsV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if options.pattern_name.len() > MAX_TEXT_BYTES || options.pattern_name.trim().is_empty() {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidPattern,
                correlation,
                FamilyFieldV1::PatternName,
                "Hatch: pattern name must be non-empty and bounded",
                false,
            ));
        }
        if !options.pattern_scale.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::PatternScale,
                "Hatch: pattern scale must be finite",
                false,
            ));
        }
        if options.pattern_scale <= 0.0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidPatternScale,
                correlation,
                FamilyFieldV1::PatternScale,
                "Hatch: pattern scale must be positive",
                false,
            ));
        }
        if !options.pattern_rotation.is_finite()
            || !options.base_point.iter().all(|v| v.is_finite())
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::Option,
                "Hatch: rotation and base point must be finite",
                false,
            ));
        }
        validate_fill_kind(&options.fill_kind, correlation)
    }

    fn validate_curve_fact(
        c: &CurveFactV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        validate_operand(&c.operand)?;
        if let Some(comp) = c.component {
            if comp.owner_id == [0; 16] || comp.owner_id != c.operand.object_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Curves,
                    "Hatch: curve component owner identity mismatch or nil",
                    false,
                ));
            }
        }
        if let (Some(a), Some(b)) = (c.operand.component, c.component) {
            if a != b {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Curves,
                    "Hatch: curve component disagrees with operand component",
                    false,
                ));
            }
        }
        validate_exact_curve_ref(&c.geometry_ref, correlation)
    }

    fn normalize_curve_components(curves: &mut [CurveFactV1]) {
        for c in curves {
            if let Some(comp) = c.effective_component() {
                c.operand.component = Some(comp);
                c.component = Some(comp);
            }
        }
    }

    fn payload_bytes_of_options(options: &HatchOptionsV1) -> usize {
        options.pattern_name.len()
    }

    fn payload_bytes_of_curves(curves: &[CurveFactV1]) -> usize {
        curves.iter().fold(0usize, |acc, c| {
            acc.saturating_add(c.geometry_ref.token.len())
        })
    }

    fn payload_bytes_of_refs(refs: &[ExactRefV1]) -> usize {
        refs.iter()
            .fold(0usize, |acc, r| acc.saturating_add(r.token.len()))
    }

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "Hatch: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "Hatch: begin uses request 1",
                false,
            ));
        }
        if input.operands.len() > MAX_RECORDS
            || input.family.curves.len() > MAX_RECORDS
            || input
                .operands
                .len()
                .saturating_add(input.family.curves.len())
                > MAX_RECORDS
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::Curves,
                "Hatch: input exceeds record limit",
                false,
            ));
        }
        if payload_bytes_of_curves(&input.family.curves)
            .saturating_add(payload_bytes_of_options(&input.family.options))
            > MAX_PAYLOAD_BYTES
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::Curves,
                "Hatch: input payload exceeds byte limit",
                false,
            ));
        }
        for op in &input.operands {
            validate_operand(op)?;
        }
        for c in &input.family.curves {
            validate_curve_fact(c, Some(input.correlation))?;
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Hatch: input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Hatch: input frame disagrees with family cplane",
                    false,
                ));
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "Hatch: family cplane is not finite",
                false,
            ));
        }
        match input.family.operation {
            HatchOperationV1::Hatch => {}
        }
        validate_options(&input.family.options, Some(input.correlation))
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = event.correlation;
        match &event.value {
            EventValueV1::Parsed(input) => match input {
                ParsedInputV1::Text(t) => {
                    if t.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Text,
                            "Hatch: text exceeds limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(ops) => {
                    if ops.len() > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Selection,
                            "Hatch: selection exceeds record limit",
                            false,
                        ));
                    }
                    for op in ops {
                        validate_operand(op)?;
                    }
                }
                ParsedInputV1::CurveSelection(curves) => {
                    if curves.len() > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Curves,
                            "Hatch: curve selection exceeds record limit",
                            false,
                        ));
                    }
                    if payload_bytes_of_curves(curves) > MAX_PAYLOAD_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Curves,
                            "Hatch: curve selection exceeds payload byte limit",
                            false,
                        ));
                    }
                    for c in curves {
                        validate_curve_fact(c, Some(correlation))?;
                    }
                }
                ParsedInputV1::Point(pt) | ParsedInputV1::PickRegionPoint(pt) => {
                    if !pt.iter().all(|v| v.is_finite()) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::Point,
                            "Hatch: point is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Scalar(val) => {
                    if !val.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::Scalar,
                            "Hatch: scalar is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::SetOption(change) => match change {
                    HatchOptionChangeV1::PatternName(name) => {
                        if name.len() > MAX_TEXT_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                Some(correlation),
                                FamilyFieldV1::PatternName,
                                "Hatch: pattern name exceeds text limit",
                                false,
                            ));
                        }
                    }
                    HatchOptionChangeV1::PatternScale(v)
                    | HatchOptionChangeV1::PatternRotation(v) => {
                        if !v.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(correlation),
                                FamilyFieldV1::Option,
                                "Hatch: option scalar is not finite",
                                false,
                            ));
                        }
                    }
                    HatchOptionChangeV1::BasePoint(pt) => {
                        if !pt.iter().all(|v| v.is_finite()) {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(correlation),
                                FamilyFieldV1::BasePoint,
                                "Hatch: base point is not finite",
                                false,
                            ));
                        }
                    }
                    HatchOptionChangeV1::FillKind(k) => {
                        validate_fill_kind(k, Some(correlation))?;
                    }
                    HatchOptionChangeV1::Boundary(_)
                    | HatchOptionChangeV1::CombineRegions(_)
                    | HatchOptionChangeV1::AllRegions(_)
                    | HatchOptionChangeV1::ShowBoundary(_) => {}
                },
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::ConfirmSelection
                | ParsedInputV1::ConfirmRegions
                | ParsedInputV1::ConfirmOptions => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "Hatch: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::HatchBuilt { results, areas } = &reply.result {
                    if results.len() > MAX_OUTPUT_INSTANCES
                        || areas.len() > MAX_OUTPUT_INSTANCES
                        || payload_bytes_of_refs(results) > MAX_PAYLOAD_BYTES
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "Hatch: output count or payload exceeds limit",
                            false,
                        ));
                    }
                    for r in results {
                        validate_exact_hatch_ref(r, Some(correlation))?;
                    }
                    for &a in areas {
                        if !a.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "Hatch: area in service reply is not finite",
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
