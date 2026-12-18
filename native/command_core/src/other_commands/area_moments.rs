//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `AreaMoments` command-state and cumulative-report planning (#975).
//!
//! Computes cumulative area moments of inertia (about world origin and about area
//! centroid), principal moments and orthonormal principal axes, radii of gyration,
//! polar moment, area, area centroid, and first moments with per-value error estimates
//! over surfaces, polysurfaces, meshes, and closed planar curves.
//!
//! This module is a Rust-only V1 library contract following the `other_commands::tube`
//! pattern. `NATIVE` catalog registration in `catalog.rs` is deferred until
//! `AreaMoments` is added to the host command registry, menubar, and UI content.
//!
//! # Exact geometry policy
//!
//! - Untrimmed NURBS surfaces and polysurfaces are integrated directly with exact
//!   Gauss-Legendre quadrature (`narwhal_pure_core::area_moments`).
//! - Closed planar curves are integrated with exact Green's theorem quadrature on
//!   their exact NURBS curves (`narwhal_pure_core::area_moments`).
//! - Triangle meshes are integrated with exact closed-form quadratic integration over
//!   their triangles.
//! - Trimmed Brep / analytic masters route through `AwaitService`
//!   (`ResolveExactAreaMoments`) for OCCT `BRepGProp` exact measurement.
//! - Display mesh proxies of exact masters (`DisplayMeshProxy`) are explicitly refused
//!   by name and never substituted for exact geometry.
//!
//! # State machine
//!
//! ```text
//! begin(preselected measurable operands) -> Ready { plan }  (or AwaitService -> Ready)
//! begin(no preselection)               -> AwaitInput(SelectObjects)
//! feed(SetOption / Text option)        -> AwaitInput(SelectObjects)  [options persist]
//! feed(SelectOperands)                 -> Ready { plan } | AwaitService | AwaitInput(retry)
//! feed(Cancel / empty Enter)           -> Cancelled                  [document unchanged]
//! ```
//!
//! # OURS choices
//!
//! - Record envelopes, correlation/request rules, service correlation matching, and
//!   bounds (`MAX_RECORDS = 65_536`) follow this project's V1 offline contract.
//! - `AreaMoments` is read-only and emits `HistoryIntentV1::NoNewRecord` on every plan.
//! - `Units` supports `ModelUnits` and length units from `numparse::UNIT_SYSTEM_MM`;
//!   `Liter` is explicitly refused as a volume unit while keeping the prior valid unit.

pub mod v1 {
    use narwhal_pure_core::area_moments::{
        combine_area_moments, curve_record_cv_count, mesh_area_moments,
        planar_curve_record_area_moments, planar_nurbs_area_moments, surface_area_moments,
        surface_record_area_moments, surface_record_cv_count, surfaces_area_moments, AreaMoments,
        NurbsCurveSpec, NurbsSurfaceSpec, MAX_SPLINE_ORDER as MAX_ORDER, P3,
    };
    use narwhal_pure_core::numparse::unit_system_mm;
    use std::collections::HashMap;

    pub const SCHEMA_VERSION: u32 = 1;
    pub const MAX_RECORDS: usize = 65_536;
    pub const MAX_TEXT_BYTES: usize = 16_384;
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    pub const PROMPT_SELECT_OBJECTS: &str =
        "Select surfaces, polysurfaces, meshes or closed planar curves for area moments calculation:";

    pub type ObjectIdV1 = [u8; 16];

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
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
        UnsupportedOptionValue,
        NoMeasurableObjects,
        DisplayMeshProxyRefused,
        TrimmedFaceWithoutMaster,
        InvalidGeometry,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        Operand,
        Geometry,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Option,
        Text,
        Selection,
        Plan,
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
                    "AreaMoments: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "AreaMoments: error diagnostic exceeds text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// Report display units matching `AreaCmd.UNIT_CHOICES`.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub enum ReportUnitsV1 {
        #[default]
        ModelUnits,
        Micron,
        Millimeter,
        Centimeter,
        Decimeter,
        Meter,
        Kilometer,
        Microinch,
        Mil,
        Inch,
        Foot,
        Yard,
        Mile,
    }

    impl ReportUnitsV1 {
        pub fn as_str(self) -> &'static str {
            match self {
                Self::ModelUnits => "ModelUnits",
                Self::Micron => "Micron",
                Self::Millimeter => "Millimeter",
                Self::Centimeter => "Centimeter",
                Self::Decimeter => "Decimeter",
                Self::Meter => "Meter",
                Self::Kilometer => "Kilometer",
                Self::Microinch => "Microinch",
                Self::Mil => "Mil",
                Self::Inch => "Inch",
                Self::Foot => "Foot",
                Self::Yard => "Yard",
                Self::Mile => "Mile",
            }
        }

        fn plural_label(self, model_unit: &str) -> String {
            match self {
                Self::ModelUnits => {
                    let trimmed = model_unit.trim();
                    if trimmed.is_empty() {
                        "model units".to_owned()
                    } else {
                        trimmed.to_ascii_lowercase()
                    }
                }
                Self::Micron => "microns".into(),
                Self::Millimeter => "millimeters".into(),
                Self::Centimeter => "centimeters".into(),
                Self::Decimeter => "decimeters".into(),
                Self::Meter => "meters".into(),
                Self::Kilometer => "kilometers".into(),
                Self::Microinch => "microinches".into(),
                Self::Mil => "mils".into(),
                Self::Inch => "inches".into(),
                Self::Foot => "feet".into(),
                Self::Yard => "yards".into(),
                Self::Mile => "miles".into(),
            }
        }

        fn parse(text: &str) -> Result<Self, &'static str> {
            let key = text.trim().to_ascii_lowercase();
            match key.as_str() {
                "modelunits" | "model_units" => Ok(Self::ModelUnits),
                "micron" | "microns" => Ok(Self::Micron),
                "millimeter" | "millimeters" | "mm" => Ok(Self::Millimeter),
                "centimeter" | "centimeters" | "cm" => Ok(Self::Centimeter),
                "decimeter" | "decimeters" | "dm" => Ok(Self::Decimeter),
                "meter" | "meters" | "m" => Ok(Self::Meter),
                "kilometer" | "kilometers" | "km" => Ok(Self::Kilometer),
                "microinch" | "microinches" => Ok(Self::Microinch),
                "mil" | "mils" => Ok(Self::Mil),
                "inch" | "inches" | "in" => Ok(Self::Inch),
                "foot" | "feet" | "ft" => Ok(Self::Foot),
                "yard" | "yards" | "yd" => Ok(Self::Yard),
                "mile" | "miles" | "mi" => Ok(Self::Mile),
                "liter" | "liters" => Err("AreaMoments: Liter is a volume unit, not an area unit"),
                _ => Err("AreaMoments: unknown unit choice"),
            }
        }

        /// Length scale factor: `value_in_report_units = value_in_model_units * factor`.
        fn scale_from_model(self, model_unit: &str) -> Result<f64, ErrorV1> {
            if self == Self::ModelUnits {
                return Ok(1.0);
            }
            let trimmed = model_unit.trim();
            let model_mm = if trimmed.is_empty() {
                1.0
            } else {
                unit_system_mm(trimmed).ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::UnsupportedOptionValue,
                        None,
                        FamilyFieldV1::Option,
                        "AreaMoments: unknown model unit for conversion",
                        false,
                    )
                })?
            };
            let target_key = self.plural_label(model_unit);
            let target_mm = unit_system_mm(&target_key).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::UnsupportedOptionValue,
                    None,
                    FamilyFieldV1::Option,
                    "AreaMoments: unsupported target unit scale",
                    false,
                )
            })?;
            let factor = model_mm / target_mm;
            if !factor.is_finite() || factor <= 0.0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::Option,
                    "AreaMoments: non-finite unit scale factor",
                    false,
                ));
            }
            Ok(factor)
        }
    }

    /// Persistent command options for `AreaMoments`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct AreaMomentsOptionsV1 {
        pub units: ReportUnitsV1,
        pub include_world_moments: bool,
        pub include_centroid_moments: bool,
        pub include_principal_moments: bool,
        pub include_radii_of_gyration: bool,
        pub show_report_window: bool,
    }

    impl Default for AreaMomentsOptionsV1 {
        fn default() -> Self {
            Self {
                units: ReportUnitsV1::ModelUnits,
                include_world_moments: true,
                include_centroid_moments: true,
                include_principal_moments: true,
                include_radii_of_gyration: true,
                show_report_window: true,
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum AreaMomentsOptionUpdateV1 {
        Units(ReportUnitsV1),
        IncludeWorldMoments(bool),
        IncludeCentroidMoments(bool),
        IncludePrincipalMoments(bool),
        IncludeRadiiOfGyration(bool),
        ShowReportWindow(bool),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum AreaMomentsOperationV1 {
        AreaMoments,
    }

    /// Exact geometry payload carried for one selected document operand.
    #[derive(Clone, Debug, PartialEq)]
    pub enum AreaGeometryV1 {
        /// Untrimmed 3-D NURBS surface.
        NurbsSurface(NurbsSurfaceSpec),
        /// Encoded binary `ON_NurbsSurface` record.
        NurbsSurfaceRecord(Vec<u8>),
        /// Multi-face untrimmed NURBS polysurface.
        NurbsPolysurface(Vec<NurbsSurfaceSpec>),
        /// Closed planar 3-D NURBS curve.
        ClosedPlanarCurve(NurbsCurveSpec),
        /// Encoded binary `ON_NurbsCurve` record of a closed planar curve.
        ClosedPlanarCurveRecord(Vec<u8>),
        /// Triangle mesh whose facets are the true geometry.
        Mesh {
            vertices: Vec<P3>,
            triangles: Vec<[usize; 3]>,
        },
        /// Analytic/trimmed OCCT master requiring `BRepGProp` resolution via `AwaitService`.
        ExactMaster { token: Vec<u8>, description: String },
        /// Display tessellation of an exact master — MUST be refused, never measured.
        DisplayMeshProxy,
        /// Trimmed face without an exact master — MUST be refused.
        TrimmedWithoutMaster,
        /// Open curve — skipped / re-prompted if nothing measurable remains.
        OpenCurve,
        /// Non-planar curve — skipped / re-prompted if nothing measurable remains.
        NonPlanarCurve,
        /// Unsupported object kind (e.g. point, annotation).
        UnsupportedKind,
    }

    /// One selected object together with its geometry fact.
    #[derive(Clone, Debug, PartialEq)]
    pub struct AreaOperandV1 {
        pub operand: OperandRefV1,
        pub label: String,
        pub geometry: AreaGeometryV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: AreaMomentsOperationV1,
        pub model_unit: String,
        pub options: AreaMomentsOptionsV1,
        pub preselected: Vec<AreaOperandV1>,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub family: FamilyInputV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        SetOption(AreaMomentsOptionUpdateV1),
        Text(String),
        Select(Vec<AreaOperandV1>),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveExactAreaMoments,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct ExactMasterQueryV1 {
        pub operand: OperandRefV1,
        pub label: String,
        pub token: Vec<u8>,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveExactAreaMoments { masters: Vec<ExactMasterQueryV1> },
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
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct ExactAreaMomentsEntryV1 {
        pub operand: OperandRefV1,
        pub moments: AreaMoments,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusalV1 {
        pub error: ErrorV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        ExactAreaMomentsResolved {
            entries: Vec<ExactAreaMomentsEntryV1>,
        },
        NamedRefusal(NamedRefusalV1),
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
    pub enum FamilyPromptV1 {
        SelectObjects,
    }

    impl FamilyPromptV1 {
        pub fn text(self) -> &'static str {
            match self {
                Self::SelectObjects => PROMPT_SELECT_OBJECTS,
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum ReportActionV1 {
        CopyToClipboard,
        SaveToFile { suggested_filename: String },
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
    }

    /// Scaled cumulative report with per-value error estimates and report-window payload.
    #[derive(Clone, Debug, PartialEq)]
    pub struct AreaMomentsReportV1 {
        pub object_count: usize,
        pub unit_label: String,
        pub moments: AreaMoments,
        pub options: AreaMomentsOptionsV1,
        pub skipped: Vec<String>,
        pub formatted_report: String,
        pub actions: Vec<ReportActionV1>,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        AreaMoments(AreaMomentsReportV1),
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
            options: AreaMomentsOptionsV1,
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

    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        SelectObjects,
        Service,
        Closed,
    }

    /// Stateful `AreaMoments` session preserving option settings across retries and
    /// completion.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        model_unit: String,
        options: AreaMomentsOptionsV1,
        stage: StageV1,
        pending_service: Option<ServiceRequestV1>,
        pending_parts: Vec<(OperandRefV1, AreaMoments)>,
        pending_master_ids: Vec<OperandRefV1>,
        pending_skipped: Vec<String>,
        pending_expected: Vec<OperandRefV1>,
        next_service_id: u64,
    }

    impl Session {
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let _ = input
                .family
                .options
                .units
                .scale_from_model(&input.family.model_unit)?;
            let correlation = input.correlation;
            let mut session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                model_unit: input.family.model_unit,
                options: input.family.options,
                stage: StageV1::SelectObjects,
                pending_service: None,
                pending_parts: Vec::new(),
                pending_master_ids: Vec::new(),
                pending_skipped: Vec::new(),
                pending_expected: Vec::new(),
                next_service_id: 1,
            };

            let outcome = if input.family.preselected.is_empty() {
                StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::SelectObjects,
                    diagnostic: None,
                    options: session.options,
                }
            } else {
                session.process_selection(input.family.preselected)?
            };
            if matches!(
                outcome,
                StepOutcomeV1::Ready { .. }
                    | StepOutcomeV1::Cancelled
                    | StepOutcomeV1::Refused { terminal: true, .. }
            ) {
                session.close_terminal();
            }
            Ok((
                session,
                StepV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation,
                    outcome,
                },
            ))
        }

        pub fn options(&self) -> AreaMomentsOptionsV1 {
            self.options
        }

        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending_service.as_ref()
        }

        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "AreaMoments: session is already closed",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "AreaMoments: unsupported event schema version",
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
                    next.close_terminal();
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

        fn close_terminal(&mut self) {
            self.stage = StageV1::Closed;
            self.pending_service = None;
            self.pending_parts.clear();
            self.pending_master_ids.clear();
            self.pending_skipped.clear();
            self.pending_expected.clear();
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
                prompt: FamilyPromptV1::SelectObjects,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                options: self.options,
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
                    "AreaMoments: event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "AreaMoments: document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "AreaMoments: request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "AreaMoments: duplicate request",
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
                    "AreaMoments: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::Service {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "AreaMoments: a service reply is pending",
                    )),
                };
            }
            match input {
                ParsedInputV1::Cancel | ParsedInputV1::Enter => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::SetOption(update) => Ok(self.apply_option_update(update)),
                ParsedInputV1::Text(text) => Ok(self.handle_text_option(&text)),
                ParsedInputV1::Select(operands) => self.process_selection(operands),
            }
        }

        fn apply_option_update(&mut self, update: AreaMomentsOptionUpdateV1) -> StepOutcomeV1 {
            match update {
                AreaMomentsOptionUpdateV1::Units(u) => {
                    if let Err(err) = u.scale_from_model(&self.model_unit) {
                        return self.retry(err.code, FamilyFieldV1::Option, &err.diagnostic);
                    }
                    self.options.units = u;
                }
                AreaMomentsOptionUpdateV1::IncludeWorldMoments(v) => {
                    self.options.include_world_moments = v
                }
                AreaMomentsOptionUpdateV1::IncludeCentroidMoments(v) => {
                    self.options.include_centroid_moments = v
                }
                AreaMomentsOptionUpdateV1::IncludePrincipalMoments(v) => {
                    self.options.include_principal_moments = v
                }
                AreaMomentsOptionUpdateV1::IncludeRadiiOfGyration(v) => {
                    self.options.include_radii_of_gyration = v
                }
                AreaMomentsOptionUpdateV1::ShowReportWindow(v) => {
                    self.options.show_report_window = v
                }
            }
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::SelectObjects,
                diagnostic: None,
                options: self.options,
            }
        }

        fn handle_text_option(&mut self, text: &str) -> StepOutcomeV1 {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return StepOutcomeV1::Cancelled;
            }
            let Some((key, val)) = trimmed.split_once('=') else {
                return self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Text,
                    "AreaMoments: expected Option=Value or object selection",
                );
            };
            let key_low = key.trim().to_ascii_lowercase();
            let val_trimmed = val.trim();
            match key_low.as_str() {
                "units" => match ReportUnitsV1::parse(val_trimmed) {
                    Ok(u) => match u.scale_from_model(&self.model_unit) {
                        Ok(_) => {
                            self.options.units = u;
                            StepOutcomeV1::AwaitInput {
                                prompt: FamilyPromptV1::SelectObjects,
                                diagnostic: None,
                                options: self.options,
                            }
                        }
                        Err(err) => self.retry(err.code, FamilyFieldV1::Option, &err.diagnostic),
                    },
                    Err(msg) => self.retry(
                        ErrorCodeV1::UnsupportedOptionValue,
                        FamilyFieldV1::Option,
                        msg,
                    ),
                },
                "includeworld" | "includeworldmoments" => match parse_bool_word(val_trimmed) {
                    Some(v) => {
                        self.options.include_world_moments = v;
                        StepOutcomeV1::AwaitInput {
                            prompt: FamilyPromptV1::SelectObjects,
                            diagnostic: None,
                            options: self.options,
                        }
                    }
                    None => self.retry(
                        ErrorCodeV1::UnsupportedOptionValue,
                        FamilyFieldV1::Option,
                        "AreaMoments: IncludeWorld expects Yes or No",
                    ),
                },
                "includecentroid" | "includecentroidmoments" => {
                    match parse_bool_word(val_trimmed) {
                        Some(v) => {
                            self.options.include_centroid_moments = v;
                            StepOutcomeV1::AwaitInput {
                                prompt: FamilyPromptV1::SelectObjects,
                                diagnostic: None,
                                options: self.options,
                            }
                        }
                        None => self.retry(
                            ErrorCodeV1::UnsupportedOptionValue,
                            FamilyFieldV1::Option,
                            "AreaMoments: IncludeCentroid expects Yes or No",
                        ),
                    }
                }
                "includeprincipal" | "includeprincipalmoments" => {
                    match parse_bool_word(val_trimmed) {
                        Some(v) => {
                            self.options.include_principal_moments = v;
                            StepOutcomeV1::AwaitInput {
                                prompt: FamilyPromptV1::SelectObjects,
                                diagnostic: None,
                                options: self.options,
                            }
                        }
                        None => self.retry(
                            ErrorCodeV1::UnsupportedOptionValue,
                            FamilyFieldV1::Option,
                            "AreaMoments: IncludePrincipal expects Yes or No",
                        ),
                    }
                }
                "includeradii" | "includeradiiofgyration" => match parse_bool_word(val_trimmed) {
                    Some(v) => {
                        self.options.include_radii_of_gyration = v;
                        StepOutcomeV1::AwaitInput {
                            prompt: FamilyPromptV1::SelectObjects,
                            diagnostic: None,
                            options: self.options,
                        }
                    }
                    None => self.retry(
                        ErrorCodeV1::UnsupportedOptionValue,
                        FamilyFieldV1::Option,
                        "AreaMoments: IncludeRadiiOfGyration expects Yes or No",
                    ),
                },
                "showreport" | "showreportwindow" => match parse_bool_word(val_trimmed) {
                    Some(v) => {
                        self.options.show_report_window = v;
                        StepOutcomeV1::AwaitInput {
                            prompt: FamilyPromptV1::SelectObjects,
                            diagnostic: None,
                            options: self.options,
                        }
                    }
                    None => self.retry(
                        ErrorCodeV1::UnsupportedOptionValue,
                        FamilyFieldV1::Option,
                        "AreaMoments: ShowReportWindow expects Yes or No",
                    ),
                },
                _ => self.retry(
                    ErrorCodeV1::UnsupportedOptionValue,
                    FamilyFieldV1::Option,
                    "AreaMoments: unknown option",
                ),
            }
        }

        fn process_selection(
            &mut self,
            operands: Vec<AreaOperandV1>,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if operands.is_empty() {
                return Ok(self.retry(
                    ErrorCodeV1::NoMeasurableObjects,
                    FamilyFieldV1::Selection,
                    "AreaMoments: select at least one surface, polysurface, mesh or closed planar curve",
                ));
            }
            let mut parts = Vec::new();
            let mut skipped = Vec::new();
            let mut expected = Vec::new();
            let mut master_queries = Vec::new();

            for item in operands {
                let label = if item.label.is_empty() {
                    "object".to_owned()
                } else {
                    item.label.clone()
                };
                match item.geometry {
                    AreaGeometryV1::DisplayMeshProxy => {
                        let msg = bound_diagnostic(
                            "AreaMoments: ",
                            &label,
                            " exact geometry is unavailable (the display mesh is not the shape)",
                        );
                        return Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::DisplayMeshProxyRefused,
                                Some(self.correlation),
                                FamilyFieldV1::Geometry,
                                &msg,
                                false,
                            ),
                            terminal: false,
                        });
                    }
                    AreaGeometryV1::TrimmedWithoutMaster => {
                        skipped.push(format!(
                            "{label}: trimmed face cannot be measured without an exact master"
                        ));
                    }
                    AreaGeometryV1::OpenCurve => {
                        skipped.push(format!("{label}: not a closed curve"));
                    }
                    AreaGeometryV1::NonPlanarCurve => {
                        skipped.push(format!("{label}: not a planar closed curve"));
                    }
                    AreaGeometryV1::UnsupportedKind => {
                        skipped.push(format!(
                            "{label}: not a surface, polysurface, mesh or closed planar curve"
                        ));
                    }
                    AreaGeometryV1::ExactMaster { token, .. } => {
                        expected.push(item.operand.clone());
                        master_queries.push(ExactMasterQueryV1 {
                            operand: item.operand,
                            label,
                            token,
                        });
                    }
                    _ => {
                        let measured = match item.geometry {
                            AreaGeometryV1::NurbsSurface(spec) => surface_area_moments(&spec),
                            AreaGeometryV1::NurbsSurfaceRecord(rec) => {
                                surface_record_area_moments(&rec)
                            }
                            AreaGeometryV1::NurbsPolysurface(faces) => {
                                surfaces_area_moments(&faces)
                            }
                            AreaGeometryV1::ClosedPlanarCurve(spec) => {
                                planar_nurbs_area_moments(&spec)
                            }
                            AreaGeometryV1::ClosedPlanarCurveRecord(rec) => {
                                planar_curve_record_area_moments(&rec)
                            }
                            AreaGeometryV1::Mesh {
                                vertices,
                                triangles,
                            } => mesh_area_moments(&vertices, &triangles),
                            AreaGeometryV1::DisplayMeshProxy
                            | AreaGeometryV1::TrimmedWithoutMaster
                            | AreaGeometryV1::OpenCurve
                            | AreaGeometryV1::NonPlanarCurve
                            | AreaGeometryV1::UnsupportedKind
                            | AreaGeometryV1::ExactMaster { .. } => continue,
                        };
                        match measured {
                            Ok(m) => {
                                expected.push(item.operand.clone());
                                parts.push((item.operand, m));
                            }
                            Err(e) => skipped.push(format!("{label}: {}", e.message())),
                        }
                    }
                }
            }

            if !master_queries.is_empty() {
                if let Err(err) = self.options.units.scale_from_model(&self.model_unit) {
                    return Ok(self.retry(err.code, FamilyFieldV1::Option, &err.diagnostic));
                }
                let service_request_id = self.next_service_id;
                self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                    self.error(
                        ErrorCodeV1::LimitExceeded,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceRequestId,
                        "AreaMoments: service request counter exhausted",
                    )
                })?;
                let master_ids: Vec<OperandRefV1> =
                    master_queries.iter().map(|q| q.operand.clone()).collect();
                let request = ServiceRequestV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: ServiceCorrelationV1 {
                        session_id: self.session_id,
                        service_request_id,
                        document_id: self.document_id,
                        base_revision: self.revision,
                        kind: FamilyServiceKindV1::ResolveExactAreaMoments,
                    },
                    request: FamilyServiceRequestV1::ResolveExactAreaMoments {
                        masters: master_queries,
                    },
                };
                self.pending_parts = parts;
                self.pending_master_ids = master_ids;
                self.pending_skipped = skipped;
                self.pending_expected = expected;
                self.pending_service = Some(request.clone());
                self.stage = StageV1::Service;
                return Ok(StepOutcomeV1::AwaitService { request });
            }

            if parts.is_empty() {
                let msg = if skipped.is_empty() {
                    "AreaMoments: no measurable objects in selection".to_owned()
                } else {
                    bound_diagnostic("AreaMoments: ", &skipped.join("; "), "")
                };
                return Ok(self.retry(
                    ErrorCodeV1::NoMeasurableObjects,
                    FamilyFieldV1::Selection,
                    &msg,
                ));
            }

            let raw_moments: Vec<AreaMoments> = parts.into_iter().map(|(_, m)| m).collect();
            self.build_ready(raw_moments, skipped, expected)
        }

        fn feed_reply(
            &mut self,
            reply: ServiceReplyV1,
            event: &CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(request) = self.pending_service.clone() else {
                return Err(self.error(
                    ErrorCodeV1::UnexpectedService,
                    Some(*event),
                    FamilyFieldV1::ServiceReply,
                    "AreaMoments: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "AreaMoments: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "AreaMoments: service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "AreaMoments: service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id
                || reply.correlation.kind != request.correlation.kind
            {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "AreaMoments: service reply correlation mismatch",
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
                FamilyServiceResultV1::ExactAreaMomentsResolved { entries } => {
                    if entries.len() != self.pending_master_ids.len() {
                        return Err(self.error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            "AreaMoments: service reply entry count does not match requested masters",
                        ));
                    }
                    let mut all_parts: Vec<AreaMoments> =
                        self.pending_parts.iter().map(|(_, m)| *m).collect();
                    let mut remaining: HashMap<&OperandRefV1, usize> =
                        HashMap::with_capacity(self.pending_master_ids.len());
                    for id in &self.pending_master_ids {
                        *remaining.entry(id).or_insert(0) += 1;
                    }
                    for entry in entries {
                        validate_operand(&entry.operand)?;
                        let Some(count) = remaining.get_mut(&entry.operand) else {
                            return Err(self.error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "AreaMoments: service reply operand does not match a pending master",
                            ));
                        };
                        if *count == 0 {
                            return Err(self.error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "AreaMoments: service reply contains duplicate master operand",
                            ));
                        }
                        *count -= 1;
                        if AreaMoments::from_array(&entry.moments.to_array()).is_none() {
                            return Err(self.error(
                                ErrorCodeV1::InvalidGeometry,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "AreaMoments: service returned invalid or non-finite moments",
                            ));
                        }
                        all_parts.push(entry.moments);
                    }
                    let skipped = std::mem::take(&mut self.pending_skipped);
                    let expected = std::mem::take(&mut self.pending_expected);
                    self.pending_parts.clear();
                    self.pending_master_ids.clear();
                    self.pending_service = None;
                    if all_parts.is_empty() {
                        return Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::NoMeasurableObjects,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "AreaMoments: exact service returned no measurable results",
                                false,
                            ),
                            terminal: true,
                        });
                    }
                    self.build_ready(all_parts, skipped, expected)
                }
            }
        }

        fn build_ready(
            &self,
            raw_parts: Vec<AreaMoments>,
            skipped: Vec<String>,
            expected_operands: Vec<OperandRefV1>,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let object_count = raw_parts.len();
            let combined = combine_area_moments(&raw_parts).map_err(|e| {
                self.error(
                    ErrorCodeV1::InvalidGeometry,
                    Some(self.correlation),
                    FamilyFieldV1::Geometry,
                    e.message(),
                )
            })?;
            let factor = self.options.units.scale_from_model(&self.model_unit)?;
            let scaled = scale_area_moments(&combined, factor).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "AreaMoments: unit-scaled moments overflowed",
                )
            })?;
            let unit_label = self.options.units.plural_label(&self.model_unit);
            let formatted_report =
                format_report(object_count, &unit_label, &scaled, &self.options, &skipped);
            let report = AreaMomentsReportV1 {
                object_count,
                unit_label,
                moments: scaled,
                options: self.options,
                skipped,
                formatted_report,
                actions: vec![
                    ReportActionV1::CopyToClipboard,
                    ReportActionV1::SaveToFile {
                        suggested_filename: "area_moments_report.txt".to_owned(),
                    },
                ],
            };
            Ok(StepOutcomeV1::Ready {
                plan: PlanV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: self.correlation,
                    expected_operands,
                    history_intent: HistoryIntentV1::NoNewRecord,
                    family: FamilyPlanV1::AreaMoments(report),
                },
            })
        }
    }

    fn parse_bool_word(word: &str) -> Option<bool> {
        match word.trim().to_ascii_lowercase().as_str() {
            "yes" | "true" | "on" | "1" => Some(true),
            "no" | "false" | "off" | "0" => Some(false),
            _ => None,
        }
    }

    fn scale_arr3(v: [f64; 3], s: f64) -> [f64; 3] {
        [v[0] * s, v[1] * s, v[2] * s]
    }

    fn scale_area_moments(m: &AreaMoments, l: f64) -> Option<AreaMoments> {
        let l2 = l * l;
        let l3 = l2 * l;
        let l4 = l2 * l2;
        let scaled = AreaMoments {
            area: m.area * l2,
            area_err: m.area_err * l2,
            centroid: scale_arr3(m.centroid, l),
            centroid_err: scale_arr3(m.centroid_err, l),
            first_moments: scale_arr3(m.first_moments, l3),
            first_moments_err: scale_arr3(m.first_moments_err, l3),
            world_moments: scale_arr3(m.world_moments, l4),
            world_moments_err: scale_arr3(m.world_moments_err, l4),
            world_products: scale_arr3(m.world_products, l4),
            world_products_err: scale_arr3(m.world_products_err, l4),
            world_radii_of_gyration: scale_arr3(m.world_radii_of_gyration, l),
            world_radii_of_gyration_err: scale_arr3(m.world_radii_of_gyration_err, l),
            world_polar_moment: m.world_polar_moment * l4,
            world_polar_moment_err: m.world_polar_moment_err * l4,
            centroid_moments: scale_arr3(m.centroid_moments, l4),
            centroid_moments_err: scale_arr3(m.centroid_moments_err, l4),
            centroid_products: scale_arr3(m.centroid_products, l4),
            centroid_products_err: scale_arr3(m.centroid_products_err, l4),
            centroid_radii_of_gyration: scale_arr3(m.centroid_radii_of_gyration, l),
            centroid_radii_of_gyration_err: scale_arr3(m.centroid_radii_of_gyration_err, l),
            polar_moment: m.polar_moment * l4,
            polar_moment_err: m.polar_moment_err * l4,
            principal_moments: scale_arr3(m.principal_moments, l4),
            principal_moments_err: scale_arr3(m.principal_moments_err, l4),
            principal_axes: m.principal_axes,
            principal_axes_err: m.principal_axes_err,
            principal_radii_of_gyration: scale_arr3(m.principal_radii_of_gyration, l),
            principal_radii_of_gyration_err: scale_arr3(m.principal_radii_of_gyration_err, l),
        };
        AreaMoments::from_array(&scaled.to_array())
    }

    fn format_report(
        object_count: usize,
        unit: &str,
        m: &AreaMoments,
        options: &AreaMomentsOptionsV1,
        skipped: &[String],
    ) -> String {
        let mut lines = Vec::new();
        let header = if object_count == 1 {
            format!("Area Moments ({unit}):")
        } else {
            format!("Cumulative Area Moments for {object_count} objects ({unit}):")
        };
        lines.push(header);
        lines.push(format!(
            "  Area = {:.9} (+/- {:.3e}) square {unit}",
            m.area, m.area_err
        ));
        lines.push(format!(
            "  Area Centroid = ({:.9}, {:.9}, {:.9}) (+/- {:.3e}, {:.3e}, {:.3e}) {unit}",
            m.centroid[0],
            m.centroid[1],
            m.centroid[2],
            m.centroid_err[0],
            m.centroid_err[1],
            m.centroid_err[2]
        ));
        lines.push(format!(
            "  First Moments = ({:.9}, {:.9}, {:.9}) (+/- {:.3e}, {:.3e}, {:.3e}) {unit}^3",
            m.first_moments[0],
            m.first_moments[1],
            m.first_moments[2],
            m.first_moments_err[0],
            m.first_moments_err[1],
            m.first_moments_err[2]
        ));
        if options.include_world_moments {
            lines.push(format!(
                "  Area Moments about World Axes (Ixx, Iyy, Izz) = ({:.9}, {:.9}, {:.9}) (+/- {:.3e}, {:.3e}, {:.3e}) {unit}^4",
                m.world_moments[0],
                m.world_moments[1],
                m.world_moments[2],
                m.world_moments_err[0],
                m.world_moments_err[1],
                m.world_moments_err[2]
            ));
            lines.push(format!(
                "  Area Products about World Axes (Ixy, Iyz, Izx) = ({:.9}, {:.9}, {:.9}) (+/- {:.3e}, {:.3e}, {:.3e}) {unit}^4",
                m.world_products[0],
                m.world_products[1],
                m.world_products[2],
                m.world_products_err[0],
                m.world_products_err[1],
                m.world_products_err[2]
            ));
            lines.push(format!(
                "  World Polar Moment = {:.9} (+/- {:.3e}) {unit}^4",
                m.world_polar_moment, m.world_polar_moment_err
            ));
        }
        if options.include_centroid_moments {
            lines.push(format!(
                "  Area Moments about Centroid (Ixx, Iyy, Izz) = ({:.9}, {:.9}, {:.9}) (+/- {:.3e}, {:.3e}, {:.3e}) {unit}^4",
                m.centroid_moments[0],
                m.centroid_moments[1],
                m.centroid_moments[2],
                m.centroid_moments_err[0],
                m.centroid_moments_err[1],
                m.centroid_moments_err[2]
            ));
            lines.push(format!(
                "  Area Products about Centroid (Ixy, Iyz, Izx) = ({:.9}, {:.9}, {:.9}) (+/- {:.3e}, {:.3e}, {:.3e}) {unit}^4",
                m.centroid_products[0],
                m.centroid_products[1],
                m.centroid_products[2],
                m.centroid_products_err[0],
                m.centroid_products_err[1],
                m.centroid_products_err[2]
            ));
            lines.push(format!(
                "  Centroidal Polar Moment = {:.9} (+/- {:.3e}) {unit}^4",
                m.polar_moment, m.polar_moment_err
            ));
        }
        if options.include_principal_moments {
            lines.push(format!(
                "  Principal Moments (I1, I2, I3) = ({:.9}, {:.9}, {:.9}) (+/- {:.3e}, {:.3e}, {:.3e}) {unit}^4",
                m.principal_moments[0],
                m.principal_moments[1],
                m.principal_moments[2],
                m.principal_moments_err[0],
                m.principal_moments_err[1],
                m.principal_moments_err[2]
            ));
            for k in 0..3 {
                lines.push(format!(
                    "  Principal Axis {}: ({:.9}, {:.9}, {:.9}) (+/- {:.3e})",
                    k + 1,
                    m.principal_axes[k][0],
                    m.principal_axes[k][1],
                    m.principal_axes[k][2],
                    m.principal_axes_err[k]
                ));
            }
        }
        if options.include_radii_of_gyration {
            lines.push(format!(
                "  Principal Radii of Gyration = ({:.9}, {:.9}, {:.9}) (+/- {:.3e}, {:.3e}, {:.3e}) {unit}",
                m.principal_radii_of_gyration[0],
                m.principal_radii_of_gyration[1],
                m.principal_radii_of_gyration[2],
                m.principal_radii_of_gyration_err[0],
                m.principal_radii_of_gyration_err[1],
                m.principal_radii_of_gyration_err[2]
            ));
            lines.push(format!(
                "  Centroidal Radii of Gyration = ({:.9}, {:.9}, {:.9}) (+/- {:.3e}, {:.3e}, {:.3e}) {unit}",
                m.centroid_radii_of_gyration[0],
                m.centroid_radii_of_gyration[1],
                m.centroid_radii_of_gyration[2],
                m.centroid_radii_of_gyration_err[0],
                m.centroid_radii_of_gyration_err[1],
                m.centroid_radii_of_gyration_err[2]
            ));
        }
        if !skipped.is_empty() {
            lines.push(format!("  Skipped: {}", skipped.join("; ")));
        }
        lines.join("\n")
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
                "AreaMoments: correlation identity is nil",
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
                "AreaMoments: operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "AreaMoments: component owner identity is nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_operand_list(
        operands: &[OperandRefV1],
        correlation: CorrelationV1,
    ) -> Result<(), ErrorV1> {
        let mut records = 0usize;
        for operand in operands {
            records = records.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Operand,
                    "AreaMoments: operand count overflows",
                    false,
                )
            })?;
            if operand.component.is_some() {
                records = records.checked_add(1).ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Operand,
                        "AreaMoments: operand count overflows",
                        false,
                    )
                })?;
            }
            validate_operand(operand)?;
        }
        if records > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                FamilyFieldV1::Operand,
                "AreaMoments: operand count exceeds record limit",
                false,
            ));
        }
        Ok(())
    }

    fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
        let mut end = max_bytes.min(s.len());
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        &s[..end]
    }

    fn bound_diagnostic(prefix: &str, body: &str, suffix: &str) -> String {
        let fixed = prefix.len().saturating_add(suffix.len());
        if fixed >= MAX_TEXT_BYTES {
            return truncate_utf8(prefix, MAX_TEXT_BYTES).to_owned();
        }
        let budget = MAX_TEXT_BYTES - fixed;
        let clipped = if body.len() > budget {
            let ellipsis = "...";
            let keep = budget.saturating_sub(ellipsis.len());
            format!("{}{}", truncate_utf8(body, keep), ellipsis)
        } else {
            body.to_owned()
        };
        format!("{prefix}{clipped}{suffix}")
    }

    fn validate_nurbs_surface_spec_bounds(
        spec: &NurbsSurfaceSpec,
        correlation: CorrelationV1,
        total_records: &mut usize,
        payload_bytes: &mut usize,
    ) -> Result<(), ErrorV1> {
        let limit_err = |field, msg| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                field,
                msg,
                false,
            )
        };
        let invalid_err = |msg| {
            ErrorV1::new(
                ErrorCodeV1::InvalidGeometry,
                Some(correlation),
                FamilyFieldV1::Geometry,
                msg,
                false,
            )
        };
        if !(2..=MAX_ORDER).contains(&spec.order[0])
            || !(2..=MAX_ORDER).contains(&spec.order[1])
            || spec.count[0] < spec.order[0]
            || spec.count[1] < spec.order[1]
        {
            return Err(invalid_err(
                "AreaMoments: invalid NURBS surface order or count",
            ));
        }
        let cv_total = spec.count[0].checked_mul(spec.count[1]).ok_or_else(|| {
            limit_err(
                FamilyFieldV1::Geometry,
                "AreaMoments: surface CV count overflows",
            )
        })?;
        let cv_dim = if spec.rational { 4usize } else { 3 };
        let expected_cvs = cv_total.checked_mul(cv_dim).ok_or_else(|| {
            limit_err(
                FamilyFieldV1::Geometry,
                "AreaMoments: surface CV length overflows",
            )
        })?;
        if spec.knots[0].len() != spec.count[0] + spec.order[0] - 2
            || spec.knots[1].len() != spec.count[1] + spec.order[1] - 2
            || spec.cvs.len() != expected_cvs
        {
            return Err(invalid_err(
                "AreaMoments: NURBS surface buffer length does not match declared dimensions",
            ));
        }
        *total_records = total_records.saturating_add(cv_total);
        let floats = spec.knots[0]
            .len()
            .saturating_add(spec.knots[1].len())
            .saturating_add(spec.cvs.len());
        *payload_bytes =
            payload_bytes.saturating_add(floats.saturating_mul(std::mem::size_of::<f64>()));
        Ok(())
    }

    fn validate_area_operands(
        items: &[AreaOperandV1],
        correlation: CorrelationV1,
    ) -> Result<(), ErrorV1> {
        if items.len() > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                FamilyFieldV1::Selection,
                "AreaMoments: selection exceeds record limit",
                false,
            ));
        }
        let mut total_records = items.len();
        let mut payload_bytes = 0usize;
        for item in items {
            validate_operand(&item.operand)?;
            if item.operand.component.is_some() {
                total_records = total_records.saturating_add(1);
            }
            if item.label.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Text,
                    "AreaMoments: object label exceeds text limit",
                    false,
                ));
            }
            payload_bytes = payload_bytes.saturating_add(item.label.len());
            match &item.geometry {
                AreaGeometryV1::NurbsSurface(spec) => {
                    validate_nurbs_surface_spec_bounds(
                        spec,
                        correlation,
                        &mut total_records,
                        &mut payload_bytes,
                    )?;
                }
                AreaGeometryV1::NurbsPolysurface(faces) => {
                    total_records = total_records.saturating_add(faces.len());
                    if total_records > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Geometry,
                            "AreaMoments: polysurface face count exceeds record limit",
                            false,
                        ));
                    }
                    for face in faces {
                        validate_nurbs_surface_spec_bounds(
                            face,
                            correlation,
                            &mut total_records,
                            &mut payload_bytes,
                        )?;
                        if total_records > MAX_RECORDS || payload_bytes > MAX_PAYLOAD_BYTES {
                            break;
                        }
                    }
                }
                AreaGeometryV1::ClosedPlanarCurve(spec) => {
                    if !(2..=MAX_ORDER).contains(&spec.order) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidGeometry,
                            Some(correlation),
                            FamilyFieldV1::Geometry,
                            "AreaMoments: unsupported curve order",
                            false,
                        ));
                    }
                    let dim = if spec.rational { 4usize } else { 3 };
                    if !spec.cvs.len().is_multiple_of(dim) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidGeometry,
                            Some(correlation),
                            FamilyFieldV1::Geometry,
                            "AreaMoments: curve CV length mismatch",
                            false,
                        ));
                    }
                    let cv_count = spec.cvs.len() / dim;
                    if cv_count < spec.order || spec.knots.len() != cv_count + spec.order - 2 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidGeometry,
                            Some(correlation),
                            FamilyFieldV1::Geometry,
                            "AreaMoments: curve knot count does not match CV count",
                            false,
                        ));
                    }
                    total_records = total_records.saturating_add(cv_count);
                    payload_bytes = payload_bytes.saturating_add(
                        spec.knots
                            .len()
                            .saturating_add(spec.cvs.len())
                            .saturating_mul(std::mem::size_of::<f64>()),
                    );
                }
                AreaGeometryV1::NurbsSurfaceRecord(b) => {
                    payload_bytes = payload_bytes.saturating_add(b.len());
                    if payload_bytes <= MAX_PAYLOAD_BYTES {
                        if let Some(cv_count) = surface_record_cv_count(b) {
                            total_records = total_records.saturating_add(cv_count);
                        }
                    }
                }
                AreaGeometryV1::ClosedPlanarCurveRecord(b) => {
                    payload_bytes = payload_bytes.saturating_add(b.len());
                    if payload_bytes <= MAX_PAYLOAD_BYTES {
                        if let Some(cv_count) = curve_record_cv_count(b) {
                            total_records = total_records.saturating_add(cv_count);
                        }
                    }
                }
                AreaGeometryV1::ExactMaster { token, description } => {
                    if token.is_empty() || description.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidGeometry,
                            Some(correlation),
                            FamilyFieldV1::Geometry,
                            "AreaMoments: exact master token/description is invalid",
                            false,
                        ));
                    }
                    payload_bytes = payload_bytes
                        .saturating_add(token.len())
                        .saturating_add(description.len());
                }
                AreaGeometryV1::Mesh {
                    vertices,
                    triangles,
                } => {
                    total_records = total_records
                        .saturating_add(vertices.len())
                        .saturating_add(triangles.len());
                    payload_bytes = payload_bytes
                        .saturating_add(vertices.len().saturating_mul(std::mem::size_of::<P3>()))
                        .saturating_add(
                            triangles
                                .len()
                                .saturating_mul(std::mem::size_of::<[usize; 3]>()),
                        );
                }
                _ => {}
            }
            if total_records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Geometry,
                    "AreaMoments: geometry exceeds record limit",
                    false,
                ));
            }
            if payload_bytes > MAX_PAYLOAD_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Geometry,
                    "AreaMoments: payload exceeds byte limit",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "AreaMoments: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "AreaMoments: begin uses request 1",
                false,
            ));
        }
        if input.family.model_unit.len() > MAX_TEXT_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::Text,
                "AreaMoments: model_unit exceeds text limit",
                false,
            ));
        }
        validate_operand_list(&input.operands, input.correlation)?;
        validate_area_operands(&input.family.preselected, input.correlation)?;
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        match &event.value {
            EventValueV1::Parsed(ParsedInputV1::Text(t)) if t.len() > MAX_TEXT_BYTES => {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(event.correlation),
                    FamilyFieldV1::Text,
                    "AreaMoments: text exceeds limit",
                    false,
                ));
            }
            EventValueV1::Parsed(ParsedInputV1::Select(items)) => {
                validate_area_operands(items, event.correlation)?;
            }
            EventValueV1::ServiceReply(reply) => {
                if let FamilyServiceResultV1::ExactAreaMomentsResolved { entries } = &reply.result {
                    let mut reply_records = 0usize;
                    for entry in entries {
                        reply_records =
                            reply_records.saturating_add(if entry.operand.component.is_some() {
                                2
                            } else {
                                1
                            });
                        if reply_records > MAX_RECORDS {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                Some(event.correlation),
                                FamilyFieldV1::ServiceReply,
                                "AreaMoments: service entries exceed record limit",
                                false,
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}
