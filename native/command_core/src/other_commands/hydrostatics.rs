//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline Hydrostatics command-state and planning session (#980).
//!
//! Compatibility source (MEASURED from Issue #980):
//! - Prompt: select surfaces/polysurfaces.
//! - Options: `WaterLineElevation`, `Symmetric`, `Longitude=X|Y` (persist in session state).
//! - Exact waterline section and hydrostatic integration via
//!   `narwhal_pure_core::hydrostatics::compute_hydrostatics` (no display-mesh clipping).
//! - `HistoryIntentV1::NoNewRecord` (analysis command; leaves document unchanged).
//! - Cancel at any prompt leaves the document unchanged.
//!
//! # Honest Activation Boundary
//!
//! This module is a pure-Rust, offline V1 contract under
//! `other_commands::hydrostatics::v1`. `NATIVE` catalog registration in
//! `catalog.rs` / `command_registry_{base,final}.tsv` / `narwhal3d/commands.py` /
//! `native/ui_core/src/content_data/content.json` is deferred until `Hydrostatics`
//! is added to the host registry/menubar/UI content (0 Python bytes added).
//!
//! # OURS choices
//!
//! - The V1 record envelopes, correlation watermarks, service request/reply shapes,
//!   and resource bounds (`MAX_TOTAL_RECORDS = 65_536`, `MAX_TEXT_BYTES = 16_384`,
//!   `MAX_PAYLOAD_BYTES = 33_554_432`) follow the project's V1 `other_commands` contract.
//! - Both direct typed option events (`SetWaterLineElevation`, `SetSymmetric`,
//!   `SetLongitude`) and interactive option prompt transitions (`Text("WaterLineElevation")`
//!   -> `Scalar`, `Text("Longitude")` -> `Text("X"|"Y")`) are supported, with
//!   `options` persisting in `Session` state across option adjustments and cancellation.
//! - Curves are refused at surface-resolution admission (`UnsupportedGeometryKind`).

pub mod v1 {
    use narwhal_pure_core::hydrostatics::{
        compute_hydrostatics, HydrostaticOptions, HydrostaticResult, HydrostaticsError,
        LongitudeAxis, NurbsSurfaceInput,
    };

    /// Required V1 schema version for all envelopes.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/component/hull/face/action lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances (Hydrostatics emits 0).
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in any single UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate payload bytes across tokens and reports in one envelope.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;
    /// Maximum control points per NURBS surface (matches `pure_core::nurbs_record`).
    pub const MAX_SURFACE_CVS: usize = 1 << 22;

    pub const PROMPT_SELECT_SURFACES: &str = "Select surfaces or polysurfaces:";
    pub const PROMPT_CONFIRM_PRESELECTED: &str =
        "Press Enter to compute hydrostatics, or adjust options:";
    pub const PROMPT_WATERLINE_ELEVATION: &str = "Waterline elevation:";
    pub const PROMPT_LONGITUDE: &str = "Longitude axis (X/Y):";

    pub type Point3 = [f64; 3];
    pub type ObjectIdV1 = [u8; 16];
    const NIL_ID: ObjectIdV1 = [0u8; 16];

    pub type LongitudeAxisV1 = LongitudeAxis;
    pub type HydrostaticResultV1 = HydrostaticResult;
    pub type NurbsSurfaceInputV1 = NurbsSurfaceInput;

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
        pub document_id: [u8; 16],
        pub document_revision: u64,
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

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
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
        EmptySelection,
        UnsupportedGeometryKind,
        InvalidOptionValue,
        EvaluationFailed,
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
        Selection,
        WaterLineElevation,
        Symmetric,
        Longitude,
        Option,
        Text,
        Point,
        Scalar,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Plan,
        ConsumeIds,
        HistoryIntent,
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
                    "Hydrostatics: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "Hydrostatics: the error diagnostic exceeds the text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HydrostaticsOperationV1 {
        Hydrostatics,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct HydrostaticsOptionsV1 {
        pub waterline_elevation: f64,
        pub symmetric: bool,
        pub longitude: LongitudeAxisV1,
    }

    impl Default for HydrostaticsOptionsV1 {
        fn default() -> Self {
            Self {
                waterline_elevation: 0.0,
                symmetric: false,
                longitude: LongitudeAxisV1::X,
            }
        }
    }

    impl From<HydrostaticsOptionsV1> for HydrostaticOptions {
        fn from(value: HydrostaticsOptionsV1) -> Self {
            Self {
                waterline_elevation: value.waterline_elevation,
                symmetric: value.symmetric,
                longitude: value.longitude,
            }
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: HydrostaticsOperationV1,
        pub options: HydrostaticsOptionsV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        SetWaterLineElevation(f64),
        SetSymmetric(bool),
        SetLongitude(LongitudeAxisV1),
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct HullOperandSurfaceV1 {
        pub operand: OperandRefV1,
        pub geometry_ref: ExactRefV1,
        pub faces: Vec<NurbsSurfaceInputV1>,
        /// True when any B-Rep face carries interior/outer trims not yet split
        /// into untrimmed surfaces; refused explicitly without untrimmed fallback.
        pub has_interior_trims: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveHullSurfaces,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveHullSurfaces {
            operands: Vec<OperandRefV1>,
            options: HydrostaticsOptionsV1,
        },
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
        HullSurfacesResolved { hulls: Vec<HullOperandSurfaceV1> },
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
        SetWaterLineElevation,
        ToggleSymmetric,
        SetLongitudeX,
        SetLongitudeY,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectSurfaces,
        ConfirmPreselected,
        WaterLineElevation,
        Longitude,
    }

    impl FamilyPromptV1 {
        #[must_use]
        pub const fn text(self) -> &'static str {
            match self {
                Self::SelectSurfaces => PROMPT_SELECT_SURFACES,
                Self::ConfirmPreselected => PROMPT_CONFIRM_PRESELECTED,
                Self::WaterLineElevation => PROMPT_WATERLINE_ELEVATION,
                Self::Longitude => PROMPT_LONGITUDE,
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Hydrostatics {
            options: HydrostaticsOptionsV1,
            result: HydrostaticResultV1,
            report: String,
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
                    "Hydrostatics: unsupported plan schema version",
                    false,
                ));
            }
            let correlation = Some(self.correlation);
            validate_identity(&self.correlation)?;
            if self.history_intent != HistoryIntentV1::NoNewRecord {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidOptionValue,
                    correlation,
                    FamilyFieldV1::HistoryIntent,
                    "Hydrostatics: analysis must use NoNewRecord history intent",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidOptionValue,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "Hydrostatics: analysis does not consume operands",
                    false,
                ));
            }
            let operands = operand_records(&self.expected_operands).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Hydrostatics: operand record count overflows",
                    false,
                )
            })?;
            if operands > MAX_TOTAL_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Hydrostatics: plan exceeds record limit",
                    false,
                ));
            }
            for op in &self.expected_operands {
                validate_operand(op)?;
            }
            match &self.family {
                FamilyPlanV1::Hydrostatics {
                    options,
                    result,
                    report,
                } => {
                    if !options.waterline_elevation.is_finite() || !result.all_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Plan,
                            "Hydrostatics: plan contains a non-finite value",
                            false,
                        ));
                    }
                    if report.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Plan,
                            "Hydrostatics: report exceeds text limit",
                            false,
                        ));
                    }
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            options: HydrostaticsOptionsV1,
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
    enum StageV1 {
        SelectSurfaces,
        ConfirmPreselected,
        WaterLineElevation { return_to_confirm: bool },
        Longitude { return_to_confirm: bool },
        Service,
        Closed,
    }

    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: ObjectIdV1,
        correlation: CorrelationV1,
        revision: u64,
        selected_operands: Vec<OperandRefV1>,
        options: HydrostaticsOptionsV1,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let preselected = !input.operands.is_empty();
            let stage = if preselected {
                StageV1::ConfirmPreselected
            } else {
                StageV1::SelectSurfaces
            };
            let prompt = if preselected {
                FamilyPromptV1::ConfirmPreselected
            } else {
                FamilyPromptV1::SelectSurfaces
            };
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                selected_operands: input.operands,
                options: input.family.options,
                stage,
                pending: None,
                next_service_id: 1,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt,
                    options: session.options,
                    diagnostic: None,
                    actions: actions_for_stage(stage),
                },
            };
            Ok((session, step))
        }

        #[must_use]
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectSurfaces => Some(FamilyPromptV1::SelectSurfaces),
                StageV1::ConfirmPreselected => Some(FamilyPromptV1::ConfirmPreselected),
                StageV1::WaterLineElevation { .. } => Some(FamilyPromptV1::WaterLineElevation),
                StageV1::Longitude { .. } => Some(FamilyPromptV1::Longitude),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        #[must_use]
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        #[must_use]
        pub fn options(&self) -> HydrostaticsOptionsV1 {
            self.options
        }

        #[must_use]
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        #[must_use]
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "Hydrostatics: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Hydrostatics: unsupported event schema version",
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

        fn await_input(&self, diagnostic: Option<ErrorV1>) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: self.prompt().unwrap_or(FamilyPromptV1::SelectSurfaces),
                options: self.options,
                diagnostic,
                actions: actions_for_stage(self.stage),
            }
        }

        fn retry(
            &self,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            self.await_input(Some(ErrorV1::new(
                code,
                Some(self.correlation),
                field,
                diagnostic,
                true,
            )))
        }

        fn admit(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "Hydrostatics: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "Hydrostatics: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Hydrostatics: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Hydrostatics: the request was already accepted",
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
                    "Hydrostatics: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn begin_service(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            if self.selected_operands.is_empty() {
                return Ok(self.retry(
                    ErrorCodeV1::EmptySelection,
                    FamilyFieldV1::Selection,
                    "Hydrostatics: select at least one surface or polysurface",
                ));
            }
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "Hydrostatics: service request counter exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ResolveHullSurfaces,
                },
                request: FamilyServiceRequestV1::ResolveHullSurfaces {
                    operands: self.selected_operands.clone(),
                    options: self.options,
                },
            };
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn return_stage(&self, return_to_confirm: bool) -> StageV1 {
            if return_to_confirm {
                StageV1::ConfirmPreselected
            } else {
                StageV1::SelectSurfaces
            }
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::Service {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "Hydrostatics: a service reply is required",
                    )),
                };
            }

            if matches!(input, ParsedInputV1::Cancel) {
                return Ok(StepOutcomeV1::Cancelled);
            }

            match self.stage {
                StageV1::WaterLineElevation { return_to_confirm } => match input {
                    ParsedInputV1::Scalar(z) => {
                        self.options.waterline_elevation = z;
                        self.stage = self.return_stage(return_to_confirm);
                        Ok(self.await_input(None))
                    }
                    ParsedInputV1::Enter => {
                        self.stage = self.return_stage(return_to_confirm);
                        Ok(self.await_input(None))
                    }
                    _ => Ok(self.retry(
                        ErrorCodeV1::InvalidOptionValue,
                        FamilyFieldV1::WaterLineElevation,
                        "Hydrostatics: enter a numeric waterline elevation",
                    )),
                },
                StageV1::Longitude { return_to_confirm } => match input {
                    ParsedInputV1::Text(ref raw) => match parse_longitude(raw) {
                        Some(axis) => {
                            self.options.longitude = axis;
                            self.stage = self.return_stage(return_to_confirm);
                            Ok(self.await_input(None))
                        }
                        None => Ok(self.retry(
                            ErrorCodeV1::InvalidOptionValue,
                            FamilyFieldV1::Longitude,
                            "Hydrostatics: Longitude must be X or Y",
                        )),
                    },
                    ParsedInputV1::SetLongitude(axis) => {
                        self.options.longitude = axis;
                        self.stage = self.return_stage(return_to_confirm);
                        Ok(self.await_input(None))
                    }
                    ParsedInputV1::Enter => {
                        self.stage = self.return_stage(return_to_confirm);
                        Ok(self.await_input(None))
                    }
                    _ => Ok(self.retry(
                        ErrorCodeV1::InvalidOptionValue,
                        FamilyFieldV1::Longitude,
                        "Hydrostatics: specify Longitude X or Y",
                    )),
                },
                StageV1::SelectSurfaces | StageV1::ConfirmPreselected => {
                    let return_to_confirm = self.stage == StageV1::ConfirmPreselected;
                    match input {
                        ParsedInputV1::Enter => {
                            if self.selected_operands.is_empty() {
                                Ok(StepOutcomeV1::Cancelled)
                            } else {
                                self.begin_service()
                            }
                        }
                        ParsedInputV1::Select(operands) => {
                            if operands.is_empty() {
                                return Ok(self.retry(
                                    ErrorCodeV1::EmptySelection,
                                    FamilyFieldV1::Selection,
                                    "Hydrostatics: select at least one surface or polysurface",
                                ));
                            }
                            self.selected_operands = operands;
                            self.begin_service()
                        }
                        ParsedInputV1::SetWaterLineElevation(z) => {
                            self.options.waterline_elevation = z;
                            Ok(self.await_input(None))
                        }
                        ParsedInputV1::SetSymmetric(sym) => {
                            self.options.symmetric = sym;
                            Ok(self.await_input(None))
                        }
                        ParsedInputV1::SetLongitude(axis) => {
                            self.options.longitude = axis;
                            Ok(self.await_input(None))
                        }
                        ParsedInputV1::Text(text) => {
                            self.handle_option_text(&text, return_to_confirm)
                        }
                        ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) => Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Selection,
                            "Hydrostatics: select surfaces/polysurfaces or choose an option",
                        )),
                        ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    }
                }
                StageV1::Service | StageV1::Closed => unreachable!("handled above"),
            }
        }

        fn handle_option_text(
            &mut self,
            raw: &str,
            return_to_confirm: bool,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let trimmed = raw.trim();
            if trimmed.eq_ignore_ascii_case("WaterLineElevation") {
                self.stage = StageV1::WaterLineElevation { return_to_confirm };
                return Ok(self.await_input(None));
            }
            if trimmed.eq_ignore_ascii_case("Symmetric") {
                self.options.symmetric = !self.options.symmetric;
                return Ok(self.await_input(None));
            }
            if trimmed.eq_ignore_ascii_case("Longitude") {
                self.stage = StageV1::Longitude { return_to_confirm };
                return Ok(self.await_input(None));
            }
            if let Some((key, val)) = trimmed.split_once('=') {
                let k = key.trim();
                let v = val.trim();
                if k.eq_ignore_ascii_case("Longitude") {
                    if let Some(axis) = parse_longitude(v) {
                        self.options.longitude = axis;
                        return Ok(self.await_input(None));
                    }
                    return Ok(self.retry(
                        ErrorCodeV1::InvalidOptionValue,
                        FamilyFieldV1::Longitude,
                        "Hydrostatics: Longitude must be X or Y",
                    ));
                }
                if k.eq_ignore_ascii_case("Symmetric") {
                    if v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("true") || v == "1" {
                        self.options.symmetric = true;
                        return Ok(self.await_input(None));
                    }
                    if v.eq_ignore_ascii_case("no") || v.eq_ignore_ascii_case("false") || v == "0" {
                        self.options.symmetric = false;
                        return Ok(self.await_input(None));
                    }
                    return Ok(self.retry(
                        ErrorCodeV1::InvalidOptionValue,
                        FamilyFieldV1::Symmetric,
                        "Hydrostatics: Symmetric must be Yes or No",
                    ));
                }
                if k.eq_ignore_ascii_case("WaterLineElevation") {
                    if let Ok(z) = v.parse::<f64>() {
                        if z.is_finite() {
                            self.options.waterline_elevation = z;
                            return Ok(self.await_input(None));
                        }
                    }
                    return Ok(self.retry(
                        ErrorCodeV1::InvalidOptionValue,
                        FamilyFieldV1::WaterLineElevation,
                        "Hydrostatics: WaterLineElevation must be a finite number",
                    ));
                }
            }
            Ok(self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Option,
                "Hydrostatics: unsupported option or text at this prompt",
            ))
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
                    "Hydrostatics: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "Hydrostatics: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "Hydrostatics: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "Hydrostatics: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "Hydrostatics: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "Hydrostatics: the service reply has the wrong kind",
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
                                "Hydrostatics: service refusal belongs to another session or document",
                            ));
                        }
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::HullSurfacesResolved { hulls } => {
                    if hulls.len() != self.selected_operands.len() {
                        return Err(self.error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            "Hydrostatics: resolved hull count mismatches selected operands",
                        ));
                    }
                    let mut all_faces = Vec::new();
                    for (expected, hull) in self.selected_operands.iter().zip(&hulls) {
                        if &hull.operand != expected {
                            return Err(self.error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(*event),
                                FamilyFieldV1::Operand,
                                "Hydrostatics: resolved operand disagrees with selection",
                            ));
                        }
                        if hull.geometry_ref.geometry_kind == GeometryKindV1::Curve {
                            return Ok(StepOutcomeV1::Refused {
                                error: ErrorV1::new(
                                    ErrorCodeV1::UnsupportedGeometryKind,
                                    Some(*event),
                                    FamilyFieldV1::Operand,
                                    "Hydrostatics: curves cannot be analyzed — select surfaces or polysurfaces",
                                    false,
                                ),
                                terminal: true,
                            });
                        }
                        if !hull.geometry_ref.recipe_valid {
                            return Err(self.error(
                                ErrorCodeV1::UnsupportedRoute,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "Hydrostatics: exact hull surface requires a valid recipe",
                            ));
                        }
                        if hull.has_interior_trims {
                            return Ok(StepOutcomeV1::Refused {
                                error: ErrorV1::new(
                                    ErrorCodeV1::UnsupportedRoute,
                                    Some(*event),
                                    FamilyFieldV1::Operand,
                                    "Hydrostatics: trimmed B-Rep faces require host OCCT trimming — silent untrimmed fallback is refused",
                                    false,
                                ),
                                terminal: true,
                            });
                        }
                        if hull.faces.is_empty() {
                            return Err(self.error(
                                ErrorCodeV1::EmptySelection,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "Hydrostatics: resolved hull contains no faces",
                            ));
                        }
                        all_faces.extend(hull.faces.iter().cloned());
                    }

                    let result =
                        compute_hydrostatics(&all_faces, self.options.into()).map_err(|err| {
                            let (code, msg) = match err {
                                HydrostaticsError::EmptyInput => (
                                    ErrorCodeV1::EmptySelection,
                                    "Hydrostatics: no faces to analyze",
                                ),
                                HydrostaticsError::NonFiniteOption => {
                                    (ErrorCodeV1::NonFinite, "Hydrostatics: option is not finite")
                                }
                                HydrostaticsError::TooManySurfaces => (
                                    ErrorCodeV1::LimitExceeded,
                                    "Hydrostatics: face count exceeds limit",
                                ),
                                HydrostaticsError::InvalidSurface
                                | HydrostaticsError::NonPositiveWeight
                                | HydrostaticsError::EvaluationFailed => (
                                    ErrorCodeV1::EvaluationFailed,
                                    "Hydrostatics: exact surface evaluation failed",
                                ),
                            };
                            self.error(code, Some(*event), FamilyFieldV1::ServiceReply, msg)
                        })?;

                    let report = result.format_report();
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: *event,
                        expected_operands: self.selected_operands.clone(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::NoNewRecord,
                        family: FamilyPlanV1::Hydrostatics {
                            options: self.options,
                            result,
                            report,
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
            StageV1::SelectSurfaces | StageV1::ConfirmPreselected => vec![
                ActionV1::SetWaterLineElevation,
                ActionV1::ToggleSymmetric,
                ActionV1::SetLongitudeX,
                ActionV1::SetLongitudeY,
            ],
            StageV1::WaterLineElevation { .. } => vec![ActionV1::SetWaterLineElevation],
            StageV1::Longitude { .. } => vec![ActionV1::SetLongitudeX, ActionV1::SetLongitudeY],
            StageV1::Service | StageV1::Closed => Vec::new(),
        }
    }

    fn parse_longitude(raw: &str) -> Option<LongitudeAxisV1> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("x") {
            Some(LongitudeAxisV1::X)
        } else if trimmed.eq_ignore_ascii_case("y") {
            Some(LongitudeAxisV1::Y)
        } else {
            None
        }
    }

    fn validate_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || correlation.document_id == NIL_ID
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::Correlation,
                "Hydrostatics: correlation identity is nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(operand: &OperandRefV1) -> Result<(), ErrorV1> {
        if operand.object_id == NIL_ID {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                None,
                FamilyFieldV1::Operand,
                "Hydrostatics: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "Hydrostatics: a component owner identity is nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn operand_records(operands: &[OperandRefV1]) -> Option<usize> {
        let mut records = 0usize;
        for op in operands {
            records = records.checked_add(1)?;
            if op.component.is_some() {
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
        if records > MAX_TOTAL_RECORDS {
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
                "Hydrostatics: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "Hydrostatics: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "Hydrostatics: the operand list exceeds the record limit",
        )?;
        for op in &input.operands {
            validate_operand(op)?;
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Hydrostatics: the input frame is not finite",
                    false,
                ));
            }
        }
        if !input.family.options.waterline_elevation.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::WaterLineElevation,
                "Hydrostatics: WaterLineElevation must be finite",
                false,
            ));
        }
        match input.family.operation {
            HydrostaticsOperationV1::Hydrostatics => {}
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
                            "Hydrostatics: text exceeds limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "Hydrostatics: selection exceeds record limit",
                    )?;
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
                            "Hydrostatics: point is not finite",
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
                            "Hydrostatics: scalar is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::SetWaterLineElevation(z) => {
                    if !z.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::WaterLineElevation,
                            "Hydrostatics: WaterLineElevation must be finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::SetSymmetric(_)
                | ParsedInputV1::SetLongitude(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "Hydrostatics: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::HullSurfacesResolved { hulls } = &reply.result {
                    let mut total_records = 0usize;
                    let mut payload_bytes = 0usize;
                    for hull in hulls {
                        validate_operand(&hull.operand)?;
                        if hull.geometry_ref.token.is_empty() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "Hydrostatics: exact reference token is empty",
                                false,
                            ));
                        }
                        payload_bytes = payload_bytes
                            .checked_add(hull.geometry_ref.token.len())
                            .ok_or_else(|| {
                                ErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    Some(correlation),
                                    FamilyFieldV1::ServiceReply,
                                    "Hydrostatics: payload byte count overflows",
                                    false,
                                )
                            })?;
                        if payload_bytes > MAX_PAYLOAD_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "Hydrostatics: payload exceeds limit",
                                false,
                            ));
                        }
                        let op_records = 1usize + usize::from(hull.operand.component.is_some());
                        total_records = total_records
                            .checked_add(op_records)
                            .and_then(|n| n.checked_add(hull.faces.len()))
                            .ok_or_else(|| {
                                ErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    Some(correlation),
                                    FamilyFieldV1::ServiceReply,
                                    "Hydrostatics: surface record count overflows",
                                    false,
                                )
                            })?;
                        if total_records > MAX_TOTAL_RECORDS {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "Hydrostatics: surface record count exceeds limit",
                                false,
                            ));
                        }
                        for face in &hull.faces {
                            let cvs = face.count[0].saturating_mul(face.count[1]);
                            if cvs > MAX_SURFACE_CVS {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    Some(correlation),
                                    FamilyFieldV1::ServiceReply,
                                    "Hydrostatics: face CV count exceeds limit",
                                    false,
                                ));
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
