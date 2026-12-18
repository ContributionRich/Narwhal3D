//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `VolumeMoments` command-state and planning foundation (Issue #983).
//!
//! # What this is
//!
//! A pure-Rust `v1::Session::begin` / `Session::feed` state machine under
//! `other_commands::volume_moments::v1`, matching the `other_commands/tube.rs`
//! contract pattern. It validates selection correlation, revision, and bounds,
//! accepts closed surfaces, polysurfaces, and closed manifold meshes, refuses
//! open or non-solid objects by name, persists session options across retries,
//! computes exact volume moments of inertia, products of inertia, principal
//! moments/axes, and radii of gyration via `narwhal_pure_core::volume_moments`,
//! and supports optional host exact-master evaluation (`AwaitService`) combined
//! via the parallel-axis theorem.
//!
//! # Honest Activation Boundary
//!
//! This module is an offline Rust library contract. It does not register a
//! production `CommandId` or C ABI export, and `NATIVE` catalog registration in
//! `catalog.rs` is intentionally deferred until `VolumeMoments` is added to the
//! base command registry, TSVs, and UI content manifests.

pub mod v1 {
    use narwhal_pure_core::volume_moments::{
        combine_volume_moments, mesh_volume_moments, nurbs_solid_volume_moments, NurbsFaceInput,
        VolumeMomentsError, VolumeMomentsResult,
    };
    use std::collections::{HashMap, HashSet};
    use std::fmt::Write as _;

    /// Only schema version accepted or emitted by this module.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS resource limit: maximum total records across nested lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS resource limit: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS resource limit: maximum bytes in any single UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS resource limit: maximum aggregate text/blob payload bytes.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// Selection prompt for `VolumeMoments`.
    pub const SELECT_PROMPT: &str = "Select closed surfaces, polysurfaces, or meshes:";

    /// 3D point or vector in model units.
    pub type Point3 = [f64; 3];
    /// Non-nil 16-byte stable object identifier.
    pub type ObjectIdV1 = [u8; 16];

    const NIL_ID: [u8; 16] = [0u8; 16];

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
        OpenObjectRefused,
        ZeroVolume,
        InvalidGeometry,
        UnknownOption,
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
        Option,
        Text,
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

    fn truncate_utf8_with_ellipsis(s: &str, max_bytes: usize) -> String {
        if s.len() <= max_bytes {
            return s.to_owned();
        }
        let budget = max_bytes.saturating_sub(3);
        let mut end = budget.min(s.len());
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        let mut out = s[..end].to_owned();
        if max_bytes >= 3 {
            out.push_str("...");
        }
        out
    }

    fn correlation_is_valid(c: CorrelationV1) -> bool {
        c.session_id != 0 && c.request_id != 0 && c.document_id != NIL_ID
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
                correlation: correlation.filter(|c| correlation_is_valid(*c)),
                field,
                diagnostic: truncate_utf8_with_ellipsis(diagnostic, MAX_TEXT_BYTES),
                retryable,
            }
        }

        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "VolumeMoments: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "VolumeMoments: the error diagnostic exceeds the text limit",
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
    pub enum VolumeMomentsOperationV1 {
        VolumeMoments,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub enum ReportUnitsV1 {
        #[default]
        ModelUnits,
        Microns,
        Millimeters,
        Centimeters,
        Meters,
        Kilometers,
        Inches,
        Feet,
        Yards,
        Miles,
    }

    impl ReportUnitsV1 {
        pub fn name(self) -> &'static str {
            match self {
                Self::ModelUnits => "ModelUnits",
                Self::Microns => "Microns",
                Self::Millimeters => "Millimeters",
                Self::Centimeters => "Centimeters",
                Self::Meters => "Meters",
                Self::Kilometers => "Kilometers",
                Self::Inches => "Inches",
                Self::Feet => "Feet",
                Self::Yards => "Yards",
                Self::Miles => "Miles",
            }
        }

        fn meters_per_unit(self) -> Option<f64> {
            match self {
                Self::ModelUnits => None,
                Self::Microns => Some(1e-6),
                Self::Millimeters => Some(0.001),
                Self::Centimeters => Some(0.01),
                Self::Meters => Some(1.0),
                Self::Kilometers => Some(1000.0),
                Self::Inches => Some(0.0254),
                Self::Feet => Some(0.3048),
                Self::Yards => Some(0.9144),
                Self::Miles => Some(1609.344),
            }
        }

        pub fn from_label(label: &str) -> Option<Self> {
            let trimmed = label.trim();
            if trimmed.eq_ignore_ascii_case("ModelUnits") {
                Some(Self::ModelUnits)
            } else if trimmed.eq_ignore_ascii_case("Microns") || trimmed.eq_ignore_ascii_case("um")
            {
                Some(Self::Microns)
            } else if trimmed.eq_ignore_ascii_case("Millimeters")
                || trimmed.eq_ignore_ascii_case("mm")
            {
                Some(Self::Millimeters)
            } else if trimmed.eq_ignore_ascii_case("Centimeters")
                || trimmed.eq_ignore_ascii_case("cm")
            {
                Some(Self::Centimeters)
            } else if trimmed.eq_ignore_ascii_case("Meters") || trimmed.eq_ignore_ascii_case("m") {
                Some(Self::Meters)
            } else if trimmed.eq_ignore_ascii_case("Kilometers")
                || trimmed.eq_ignore_ascii_case("km")
            {
                Some(Self::Kilometers)
            } else if trimmed.eq_ignore_ascii_case("Inches") || trimmed.eq_ignore_ascii_case("in") {
                Some(Self::Inches)
            } else if trimmed.eq_ignore_ascii_case("Feet") || trimmed.eq_ignore_ascii_case("ft") {
                Some(Self::Feet)
            } else if trimmed.eq_ignore_ascii_case("Yards") || trimmed.eq_ignore_ascii_case("yd") {
                Some(Self::Yards)
            } else if trimmed.eq_ignore_ascii_case("Miles") || trimmed.eq_ignore_ascii_case("mi") {
                Some(Self::Miles)
            } else {
                None
            }
        }

        /// Scale factor from `model_unit` to this report unit.
        ///
        /// If `model_unit` is unrecognized when a conversion unit is requested,
        /// retains scale `1.0` and the original `model_unit` label rather than
        /// mislabeling unconverted values with the target unit.
        pub fn scale_from(self, model_unit: &str) -> (f64, String) {
            let trimmed = model_unit.trim();
            let fallback_label = if trimmed.is_empty() {
                "model units".to_owned()
            } else {
                trimmed.to_ascii_lowercase()
            };
            let Some(target_m) = self.meters_per_unit() else {
                return (1.0, fallback_label);
            };
            let Some(model_m) = Self::from_label(trimmed).and_then(|u| u.meters_per_unit()) else {
                return (1.0, fallback_label);
            };
            (model_m / target_m, self.name().to_ascii_lowercase())
        }
    }

    /// Persistent session options for `VolumeMoments`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct VolumeMomentsOptionsV1 {
        pub units: ReportUnitsV1,
        pub show_errors: bool,
        pub include_world: bool,
        pub include_centroid: bool,
    }

    impl Default for VolumeMomentsOptionsV1 {
        fn default() -> Self {
            Self {
                units: ReportUnitsV1::ModelUnits,
                show_errors: true,
                include_world: true,
                include_centroid: true,
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum VolumeMomentsOptionV1 {
        Units(ReportUnitsV1),
        ShowErrors(bool),
        IncludeWorld(bool),
        IncludeCentroid(bool),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SolidKindV1 {
        ClosedSurface,
        ClosedPolysurface,
        ClosedMesh,
        OpenSurface,
        OpenPolysurface,
        OpenMesh,
        Unsupported,
    }

    impl SolidKindV1 {
        pub fn is_claimed_closed(self) -> bool {
            matches!(
                self,
                Self::ClosedSurface | Self::ClosedPolysurface | Self::ClosedMesh
            )
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct NurbsFaceSpecV1 {
        pub rational: bool,
        pub order: [usize; 2],
        pub count: [usize; 2],
        pub knots_u: Vec<f64>,
        pub knots_v: Vec<f64>,
        pub cvs: Vec<f64>,
        pub orientation_reversed: bool,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum SolidGeometryV1 {
        /// Exact NURBS boundary faces (single closed surface or closed polysurface).
        NurbsFaces(Vec<NurbsFaceSpecV1>),
        /// Closed manifold triangle mesh.
        Mesh {
            vertices: Vec<f64>,
            triangles: Vec<u32>,
        },
        /// Analytic/trimmed exact master evaluated by the host (`BRepGProp` service).
        HostExact,
        /// No evaluable geometry supplied (for open/unsupported refusals).
        None,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct SolidFactV1 {
        pub operand: OperandRefV1,
        pub name: String,
        pub kind: SolidKindV1,
        pub geometry: SolidGeometryV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: VolumeMomentsOperationV1,
        pub cplane: CPlaneFrameV1,
        pub model_unit: String,
        pub options: VolumeMomentsOptionsV1,
        pub solids: Vec<SolidFactV1>,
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
        /// Submit a complete selection batch for immediate evaluation.
        SelectSolids(Vec<SolidFactV1>),
        /// Incrementally add solids to the cumulative selection; `Enter` finalizes.
        AddSolids(Vec<SolidFactV1>),
        Option(VolumeMomentsOptionV1),
        Text(String),
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveSolidMoments,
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
        ResolveSolidMoments { solids: Vec<OperandRefV1> },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveSolidMoments { .. } => FamilyServiceKindV1::ResolveSolidMoments,
            }
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct HostSolidMassV1 {
        pub operand: OperandRefV1,
        pub name: String,
        pub is_closed: bool,
        pub moments: Option<VolumeMomentsResult>,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        SolidMomentsResolved { parts: Vec<HostSolidMassV1> },
        NamedRefusal(NamedRefusal),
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
    pub enum ActionV1 {}

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectSolids,
    }

    impl FamilyPromptV1 {
        pub fn text(self) -> &'static str {
            match self {
                Self::SelectSolids => SELECT_PROMPT,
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
            options: VolumeMomentsOptionsV1,
            selected_count: usize,
        },
        AwaitService {
            request: ServiceRequestV1,
            options: VolumeMomentsOptionsV1,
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
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct VolumeMomentsReportV1 {
        pub object_count: usize,
        pub object_names: Vec<String>,
        pub units_label: String,
        pub unit_scale: f64,
        pub raw_result: VolumeMomentsResult,
        pub scaled_result: VolumeMomentsResult,
        pub report_text: String,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        VolumeMoments {
            report: VolumeMomentsReportV1,
            options: VolumeMomentsOptionsV1,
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
                    "VolumeMoments: unsupported plan schema version",
                    false,
                ));
            }
            let correlation = Some(self.correlation);
            validate_identity(&self.correlation)?;
            let operand_count = operand_records(&self.expected_operands).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "VolumeMoments: plan record count overflows",
                    false,
                )
            })?;
            let total_records = operand_count
                .checked_add(self.consume_ids.len())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "VolumeMoments: plan record count overflows",
                        false,
                    )
                })?;
            if total_records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "VolumeMoments: plan exceeds record limit",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "VolumeMoments: report command must not consume objects",
                    false,
                ));
            }
            let mut seen_plan_ids: HashSet<ObjectIdV1> =
                HashSet::with_capacity(self.expected_operands.len());
            for op in &self.expected_operands {
                validate_operand(op)?;
                if !seen_plan_ids.insert(op.object_id) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::Plan,
                        "VolumeMoments: expected_operands contains duplicate object identity",
                        false,
                    ));
                }
            }
            match &self.family {
                FamilyPlanV1::VolumeMoments { report, .. } => {
                    let mut payload_bytes = report.report_text.len();
                    payload_bytes = payload_bytes
                        .checked_add(report.units_label.len())
                        .ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::Plan,
                                "VolumeMoments: plan payload size overflows",
                                false,
                            )
                        })?;
                    for nm in &report.object_names {
                        payload_bytes = payload_bytes.checked_add(nm.len()).ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::Plan,
                                "VolumeMoments: plan payload size overflows",
                                false,
                            )
                        })?;
                    }
                    if payload_bytes > MAX_PAYLOAD_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Plan,
                            "VolumeMoments: plan exceeds payload limit",
                            false,
                        ));
                    }
                    if report.object_count == 0
                        || report.object_names.len() != report.object_count
                        || self.expected_operands.len() != report.object_count
                        || !report.unit_scale.is_finite()
                        || report.unit_scale <= 0.0
                        || !report.raw_result.is_valid()
                        || !report.scaled_result.is_valid()
                        || report.report_text.len() > MAX_TEXT_BYTES
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Plan,
                            "VolumeMoments: invalid report payload",
                            false,
                        ));
                    }
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Debug)]
    struct AcceptedSolid {
        fact: SolidFactV1,
        local_moments: Option<VolumeMomentsResult>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        SelectSolids,
        Service,
        Closed,
    }

    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        model_unit: String,
        options: VolumeMomentsOptionsV1,
        accepted: Vec<AcceptedSolid>,
        object_revisions: HashMap<ObjectIdV1, u64>,
        retained_records: usize,
        retained_bytes: usize,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate initial snapshot. If closed preselected solids are supplied, evaluate
        /// immediately; if any preselected solid is open/invalid, refuse by name and open
        /// the selection prompt; if empty, open the selection prompt.
        ///
        /// Producer invariant: live host adapters must populate every [`SolidFactV1`] directly
        /// from the document state at `input.correlation.document_revision`, and consumers must
        /// verify [`PlanV1::expected_operands`] and `document_revision` before accepting results.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let mut session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                model_unit: input.family.model_unit,
                options: input.family.options,
                accepted: Vec::new(),
                object_revisions: HashMap::new(),
                retained_records: 0,
                retained_bytes: 0,
                stage: StageV1::SelectSolids,
                pending: None,
                next_service_id: 1,
            };

            let outcome = if input.family.solids.is_empty() {
                StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::SelectSolids,
                    diagnostic: None,
                    actions: Vec::new(),
                    options: session.options,
                    selected_count: 0,
                }
            } else {
                session.evaluate_batch(input.family.solids, true)?
            };

            match &outcome {
                StepOutcomeV1::Ready { .. }
                | StepOutcomeV1::NoChange { .. }
                | StepOutcomeV1::Cancelled
                | StepOutcomeV1::Refused { terminal: true, .. } => {
                    session.stage = StageV1::Closed;
                    session.pending = None;
                }
                StepOutcomeV1::AwaitInput { .. }
                | StepOutcomeV1::AwaitService { .. }
                | StepOutcomeV1::Refused {
                    terminal: false, ..
                } => {}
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

        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectSolids => Some(FamilyPromptV1::SelectSolids),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        pub fn options(&self) -> VolumeMomentsOptionsV1 {
            self.options
        }

        pub fn selected_names(&self) -> Vec<&str> {
            self.accepted.iter().map(|s| s.fact.name.as_str()).collect()
        }

        pub fn selected_count(&self) -> usize {
            self.accepted.len()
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

        /// Progress the session by one event. On `Err`, the session is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "VolumeMoments: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "VolumeMoments: unsupported event schema version",
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;

            let correlation = event.correlation;
            let revision_advanced = correlation.document_revision > self.revision;
            let mut next = self.clone();
            next.correlation = correlation;
            next.revision = correlation.document_revision;

            // Never reuse cached selection or pending host work after the document revision advances.
            if revision_advanced && (next.stage == StageV1::Service || !next.accepted.is_empty()) {
                next.pending = None;
                next.stage = StageV1::SelectSolids;
                next.accepted.clear();
                next.retained_records = 0;
                next.retained_bytes = 0;
                match &event.value {
                    EventValueV1::Parsed(ParsedInputV1::Cancel)
                    | EventValueV1::Parsed(ParsedInputV1::SelectSolids(_)) => {}
                    EventValueV1::Parsed(_) | EventValueV1::ServiceReply(_) => {
                        let outcome = next.retry(
                            ErrorCodeV1::StaleRevision,
                            FamilyFieldV1::Selection,
                            "VolumeMoments: document revision changed; reselect closed solids",
                        );
                        *self = next;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION,
                            correlation,
                            outcome,
                        });
                    }
                }
            }

            let outcome = match event.value {
                EventValueV1::Parsed(parsed) => next.feed_parsed(parsed)?,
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

        fn await_prompt(&self, diagnostic: Option<ErrorV1>) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::SelectSolids,
                diagnostic,
                actions: Vec::new(),
                options: self.options,
                selected_count: self.accepted.len(),
            }
        }

        fn retry(
            &self,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            self.await_prompt(Some(ErrorV1::new(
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
                    "VolumeMoments: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "VolumeMoments: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "VolumeMoments: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "VolumeMoments: the request was already accepted",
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
                    "VolumeMoments: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn apply_option(&mut self, option: VolumeMomentsOptionV1) {
            match option {
                VolumeMomentsOptionV1::Units(u) => self.options.units = u,
                VolumeMomentsOptionV1::ShowErrors(b) => self.options.show_errors = b,
                VolumeMomentsOptionV1::IncludeWorld(b) => self.options.include_world = b,
                VolumeMomentsOptionV1::IncludeCentroid(b) => self.options.include_centroid = b,
            }
        }

        fn handle_text(&mut self, raw: &str) -> StepOutcomeV1 {
            let trimmed = raw.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                if key.eq_ignore_ascii_case("Units") {
                    if let Some(u) = ReportUnitsV1::from_label(val) {
                        self.options.units = u;
                        return self.await_prompt(None);
                    }
                    return self.retry(
                        ErrorCodeV1::UnknownOption,
                        FamilyFieldV1::Option,
                        &format!("VolumeMoments: unknown Units value {val:?}"),
                    );
                }
                if key.eq_ignore_ascii_case("ShowErrors") {
                    if let Some(b) = parse_bool(val) {
                        self.options.show_errors = b;
                        return self.await_prompt(None);
                    }
                    return self.retry(
                        ErrorCodeV1::UnknownOption,
                        FamilyFieldV1::Option,
                        &format!("VolumeMoments: invalid ShowErrors value {val:?}"),
                    );
                }
                if key.eq_ignore_ascii_case("IncludeWorld") {
                    if let Some(b) = parse_bool(val) {
                        self.options.include_world = b;
                        return self.await_prompt(None);
                    }
                    return self.retry(
                        ErrorCodeV1::UnknownOption,
                        FamilyFieldV1::Option,
                        &format!("VolumeMoments: invalid IncludeWorld value {val:?}"),
                    );
                }
                if key.eq_ignore_ascii_case("IncludeCentroid") {
                    if let Some(b) = parse_bool(val) {
                        self.options.include_centroid = b;
                        return self.await_prompt(None);
                    }
                    return self.retry(
                        ErrorCodeV1::UnknownOption,
                        FamilyFieldV1::Option,
                        &format!("VolumeMoments: invalid IncludeCentroid value {val:?}"),
                    );
                }
            }
            self.retry(
                ErrorCodeV1::UnknownOption,
                FamilyFieldV1::Text,
                &format!("VolumeMoments: unrecognized input or option {trimmed:?}"),
            )
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::Service {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "VolumeMoments: a service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => {
                    if self.accepted.is_empty() {
                        Ok(StepOutcomeV1::Cancelled)
                    } else {
                        self.finalize_accepted()
                    }
                }
                ParsedInputV1::Option(opt) => {
                    self.apply_option(opt);
                    Ok(self.await_prompt(None))
                }
                ParsedInputV1::Text(t) => Ok(self.handle_text(&t)),
                ParsedInputV1::SelectSolids(solids) => {
                    if solids.is_empty() {
                        return Ok(StepOutcomeV1::Cancelled);
                    }
                    self.evaluate_batch(solids, true)
                }
                ParsedInputV1::AddSolids(solids) => {
                    if solids.is_empty() {
                        return Ok(self.await_prompt(None));
                    }
                    self.evaluate_batch(solids, false)
                }
            }
        }

        fn evaluate_batch(
            &mut self,
            solids: Vec<SolidFactV1>,
            finalize_if_valid: bool,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            // Check per-object revision monotonicity against prior observations and within this batch.
            let mut batch_revs: HashMap<ObjectIdV1, u64> = HashMap::with_capacity(solids.len());
            for solid in &solids {
                if let Some(&known_rev) = self.object_revisions.get(&solid.operand.object_id) {
                    if solid.operand.revision < known_rev {
                        return Err(self.error(
                            ErrorCodeV1::StaleRevision,
                            Some(self.correlation),
                            FamilyFieldV1::Operand,
                            "VolumeMoments: solid snapshot revision is older than observed revision",
                        ));
                    }
                }
                if let Some(&prev_rev) = batch_revs.get(&solid.operand.object_id) {
                    if prev_rev != solid.operand.revision {
                        return Err(self.error(
                            ErrorCodeV1::StaleRevision,
                            Some(self.correlation),
                            FamilyFieldV1::Operand,
                            "VolumeMoments: conflicting revisions for the same object in selection",
                        ));
                    }
                } else {
                    batch_revs.insert(solid.operand.object_id, solid.operand.revision);
                }
            }

            // Normalize/deduplicate by full operand identity in O(N) while preserving order.
            let mut seen_ops: HashSet<OperandRefV1> = HashSet::with_capacity(solids.len());
            let mut deduped: Vec<SolidFactV1> = Vec::with_capacity(solids.len());
            for solid in solids {
                if seen_ops.insert(solid.operand.clone()) {
                    deduped.push(solid);
                }
            }

            if !finalize_if_valid {
                let accepted_revs: HashMap<ObjectIdV1, u64> = self
                    .accepted
                    .iter()
                    .map(|e| (e.fact.operand.object_id, e.fact.operand.revision))
                    .collect();
                for solid in &deduped {
                    if let Some(&cached_rev) = accepted_revs.get(&solid.operand.object_id) {
                        if cached_rev != solid.operand.revision {
                            return Err(self.error(
                                ErrorCodeV1::StaleRevision,
                                Some(self.correlation),
                                FamilyFieldV1::Operand,
                                "VolumeMoments: cannot mix different revisions of the same selected solid",
                            ));
                        }
                    }
                }
            }

            let mut refused_open: Vec<String> = Vec::new();
            let mut refused_other: Vec<String> = Vec::new();
            let mut candidate: Vec<AcceptedSolid> = Vec::with_capacity(deduped.len());

            for solid in deduped {
                if !solid.kind.is_claimed_closed() {
                    match solid.kind {
                        SolidKindV1::OpenSurface
                        | SolidKindV1::OpenPolysurface
                        | SolidKindV1::OpenMesh => refused_open.push(solid.name.clone()),
                        SolidKindV1::Unsupported => refused_other.push(solid.name.clone()),
                        SolidKindV1::ClosedSurface
                        | SolidKindV1::ClosedPolysurface
                        | SolidKindV1::ClosedMesh => {}
                    }
                    continue;
                }

                match evaluate_solid_fact(&solid) {
                    Ok(maybe_mass) => {
                        candidate.push(AcceptedSolid {
                            fact: solid,
                            local_moments: maybe_mass,
                        });
                    }
                    Err(VolumeMomentsError::OpenSurfaceOrSolid) => {
                        refused_open.push(solid.name.clone());
                    }
                    Err(VolumeMomentsError::ZeroOrDegenerateVolume) => {
                        refused_other.push(format!("{} (zero volume)", solid.name));
                    }
                    Err(_) => {
                        refused_other.push(format!("{} (invalid geometry)", solid.name));
                    }
                }
            }

            let new_ids = batch_revs
                .keys()
                .filter(|id| !self.object_revisions.contains_key(*id))
                .count();
            if self.object_revisions.len().saturating_add(new_ids) > MAX_RECORDS {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Selection,
                    "VolumeMoments: retained object revision history exceeds record limit; restart session",
                ));
            }
            for (obj_id, rev) in batch_revs {
                let entry = self.object_revisions.entry(obj_id).or_insert(rev);
                if rev > *entry {
                    *entry = rev;
                }
            }

            if !refused_open.is_empty() || !refused_other.is_empty() {
                let mut msg = String::from("VolumeMoments:");
                if !refused_open.is_empty() {
                    let _ = write!(
                        msg,
                        " open object(s) refused: {}; select closed surfaces, polysurfaces, or meshes",
                        refused_open.join(", ")
                    );
                }
                if !refused_other.is_empty() {
                    if !refused_open.is_empty() {
                        msg.push(';');
                    }
                    let _ = write!(
                        msg,
                        " unsupported or invalid object(s) refused: {}",
                        refused_other.join(", ")
                    );
                }
                let code = if !refused_open.is_empty() {
                    ErrorCodeV1::OpenObjectRefused
                } else {
                    ErrorCodeV1::InvalidGeometry
                };
                return Ok(self.retry(code, FamilyFieldV1::Selection, &msg));
            }

            if finalize_if_valid {
                let (recs, bytes) = accepted_budget(&candidate).ok_or_else(|| {
                    self.error(
                        ErrorCodeV1::LimitExceeded,
                        Some(self.correlation),
                        FamilyFieldV1::Selection,
                        "VolumeMoments: selection exceeds budget",
                    )
                })?;
                if recs > MAX_RECORDS || bytes > MAX_PAYLOAD_BYTES {
                    return Err(self.error(
                        ErrorCodeV1::LimitExceeded,
                        Some(self.correlation),
                        FamilyFieldV1::Selection,
                        "VolumeMoments: selection exceeds budget",
                    ));
                }
                self.accepted = candidate;
                self.retained_records = recs;
                self.retained_bytes = bytes;
                self.finalize_accepted()
            } else {
                let existing_ops: HashSet<OperandRefV1> = self
                    .accepted
                    .iter()
                    .map(|e| e.fact.operand.clone())
                    .collect();
                let mut new_items: Vec<AcceptedSolid> = Vec::with_capacity(candidate.len());
                for item in candidate {
                    if !existing_ops.contains(&item.fact.operand) {
                        new_items.push(item);
                    }
                }
                let (add_recs, add_bytes) = accepted_budget(&new_items).ok_or_else(|| {
                    self.error(
                        ErrorCodeV1::LimitExceeded,
                        Some(self.correlation),
                        FamilyFieldV1::Selection,
                        "VolumeMoments: retained selection overflows budget",
                    )
                })?;
                let next_recs = self.retained_records.checked_add(add_recs).ok_or_else(|| {
                    self.error(
                        ErrorCodeV1::LimitExceeded,
                        Some(self.correlation),
                        FamilyFieldV1::Selection,
                        "VolumeMoments: retained selection overflows record limit",
                    )
                })?;
                let next_bytes = self.retained_bytes.checked_add(add_bytes).ok_or_else(|| {
                    self.error(
                        ErrorCodeV1::LimitExceeded,
                        Some(self.correlation),
                        FamilyFieldV1::Selection,
                        "VolumeMoments: retained selection overflows payload limit",
                    )
                })?;
                if next_recs > MAX_RECORDS || next_bytes > MAX_PAYLOAD_BYTES {
                    return Err(self.error(
                        ErrorCodeV1::LimitExceeded,
                        Some(self.correlation),
                        FamilyFieldV1::Selection,
                        "VolumeMoments: cumulative selection exceeds record or payload limit",
                    ));
                }
                self.accepted.extend(new_items);
                self.retained_records = next_recs;
                self.retained_bytes = next_bytes;
                Ok(self.await_prompt(None))
            }
        }

        fn finalize_accepted(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            let pending_ops: Vec<OperandRefV1> = self
                .accepted
                .iter()
                .filter(|s| s.local_moments.is_none())
                .map(|s| s.fact.operand.clone())
                .collect();

            if !pending_ops.is_empty() {
                let service_request_id = self.next_service_id;
                self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                    self.error(
                        ErrorCodeV1::LimitExceeded,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceRequestId,
                        "VolumeMoments: service request counter exhausted",
                    )
                })?;
                let request = ServiceRequestV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: ServiceCorrelationV1 {
                        session_id: self.session_id,
                        service_request_id,
                        document_id: self.document_id,
                        base_revision: self.revision,
                        kind: FamilyServiceKindV1::ResolveSolidMoments,
                    },
                    request: FamilyServiceRequestV1::ResolveSolidMoments {
                        solids: pending_ops,
                    },
                };
                self.stage = StageV1::Service;
                self.pending = Some(request.clone());
                return Ok(StepOutcomeV1::AwaitService {
                    request,
                    options: self.options,
                });
            }

            let parts: Vec<VolumeMomentsResult> = self
                .accepted
                .iter()
                .filter_map(|s| s.local_moments)
                .collect();
            let combined = combine_volume_moments(&parts).map_err(|e| match e {
                VolumeMomentsError::ZeroOrDegenerateVolume => self.error(
                    ErrorCodeV1::ZeroVolume,
                    Some(self.correlation),
                    FamilyFieldV1::Selection,
                    "VolumeMoments: combined volume is zero",
                ),
                _ => self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Selection,
                    "VolumeMoments: failed to combine volume moments",
                ),
            })?;

            let plan = self.build_plan(combined)?;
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
                    "VolumeMoments: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "VolumeMoments: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "VolumeMoments: service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "VolumeMoments: service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "VolumeMoments: service reply does not match request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "VolumeMoments: service reply has wrong kind",
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                    if refusal.error.retryable {
                        self.pending = None;
                        self.stage = StageV1::SelectSolids;
                        self.accepted.clear();
                        self.retained_records = 0;
                        self.retained_bytes = 0;
                        return Ok(self.await_prompt(Some(refusal.error)));
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::SolidMomentsResolved { parts } => {
                    let FamilyServiceRequestV1::ResolveSolidMoments { solids: requested } =
                        &request.request;

                    // Validate exact 1-to-1 match between reply parts and pending requested operands
                    // before checking closure or mutating any accepted moments.
                    if parts.len() != requested.len() {
                        return Err(self.error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            "VolumeMoments: reply part count does not match pending request",
                        ));
                    }

                    let req_index: HashMap<&OperandRefV1, usize> = requested
                        .iter()
                        .enumerate()
                        .map(|(idx, op)| (op, idx))
                        .collect();
                    let mut matched_slots: Vec<Option<usize>> = vec![None; requested.len()];
                    for (part_idx, part) in parts.iter().enumerate() {
                        let Some(&req_idx) = req_index.get(&part.operand) else {
                            return Err(self.error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "VolumeMoments: reply contains an unrequested operand",
                            ));
                        };
                        if matched_slots.get(req_idx).and_then(|s| *s).is_some() {
                            return Err(self.error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "VolumeMoments: reply contains duplicate operand",
                            ));
                        }
                        if let Some(slot) = matched_slots.get_mut(req_idx) {
                            *slot = Some(part_idx);
                        }
                    }

                    if matched_slots.iter().any(Option::is_none) {
                        return Err(self.error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            "VolumeMoments: reply did not resolve all requested operands",
                        ));
                    }

                    let mut open_names = Vec::new();
                    for part in &parts {
                        if !part.is_closed {
                            open_names.push(part.name.clone());
                        }
                    }
                    if !open_names.is_empty() {
                        self.pending = None;
                        self.stage = StageV1::SelectSolids;
                        self.accepted.clear();
                        self.retained_records = 0;
                        self.retained_bytes = 0;
                        let msg = format!(
                            "VolumeMoments: open object(s) refused: {}; select closed surfaces, polysurfaces, or meshes",
                            open_names.join(", ")
                        );
                        return Ok(self.retry(
                            ErrorCodeV1::OpenObjectRefused,
                            FamilyFieldV1::Selection,
                            &msg,
                        ));
                    }

                    // Validate all resolved moments before applying any mutation.
                    for part in &parts {
                        let Some(m) = part.moments else {
                            return Err(self.error(
                                ErrorCodeV1::InvalidGeometry,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                &format!(
                                    "VolumeMoments: missing mass properties for {}",
                                    part.name
                                ),
                            ));
                        };
                        if !m.is_valid() {
                            return Err(self.error(
                                ErrorCodeV1::NonFinite,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "VolumeMoments: host returned invalid or non-finite moments",
                            ));
                        }
                    }

                    let pending_slots: HashMap<OperandRefV1, usize> = self
                        .accepted
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| s.local_moments.is_none())
                        .map(|(idx, s)| (s.fact.operand.clone(), idx))
                        .collect();
                    for part in parts {
                        if let Some(&idx) = pending_slots.get(&part.operand) {
                            if let Some(slot) = self.accepted.get_mut(idx) {
                                slot.local_moments = part.moments;
                            }
                        }
                    }

                    let all_parts: Vec<VolumeMomentsResult> = self
                        .accepted
                        .iter()
                        .filter_map(|s| s.local_moments)
                        .collect();
                    let combined = combine_volume_moments(&all_parts).map_err(|_| {
                        self.error(
                            ErrorCodeV1::NonFinite,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            "VolumeMoments: failed to combine resolved moments",
                        )
                    })?;
                    let plan = self.build_plan(combined)?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
            }
        }

        fn build_plan(&self, raw_result: VolumeMomentsResult) -> Result<PlanV1, ErrorV1> {
            let (unit_scale, units_label) = self.options.units.scale_from(&self.model_unit);
            let scaled_result = scale_result(raw_result, unit_scale);
            if !scaled_result.is_valid() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "VolumeMoments: scaled report values overflow or are non-finite",
                ));
            }
            let object_names: Vec<String> =
                self.accepted.iter().map(|s| s.fact.name.clone()).collect();
            let report_text =
                format_report(&object_names, &units_label, scaled_result, self.options);
            let expected_operands: Vec<OperandRefV1> = self
                .accepted
                .iter()
                .map(|s| s.fact.operand.clone())
                .collect();
            let report = VolumeMomentsReportV1 {
                object_count: object_names.len(),
                object_names,
                units_label,
                unit_scale,
                raw_result,
                scaled_result,
                report_text,
            };
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands,
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::NoNewRecord,
                family: FamilyPlanV1::VolumeMoments {
                    report,
                    options: self.options,
                },
            };
            plan.validate()?;
            Ok(plan)
        }
    }

    fn parse_bool(val: &str) -> Option<bool> {
        if val.eq_ignore_ascii_case("yes") || val.eq_ignore_ascii_case("true") || val == "1" {
            Some(true)
        } else if val.eq_ignore_ascii_case("no") || val.eq_ignore_ascii_case("false") || val == "0"
        {
            Some(false)
        } else {
            None
        }
    }

    fn evaluate_solid_fact(
        solid: &SolidFactV1,
    ) -> Result<Option<VolumeMomentsResult>, VolumeMomentsError> {
        match &solid.geometry {
            SolidGeometryV1::NurbsFaces(faces) => {
                let inputs: Vec<NurbsFaceInput<'_>> = faces
                    .iter()
                    .map(|f| NurbsFaceInput {
                        rational: f.rational,
                        order: f.order,
                        count: f.count,
                        knots_u: &f.knots_u,
                        knots_v: &f.knots_v,
                        cvs: &f.cvs,
                        orientation_reversed: f.orientation_reversed,
                    })
                    .collect();
                nurbs_solid_volume_moments(&inputs).map(Some)
            }
            SolidGeometryV1::Mesh {
                vertices,
                triangles,
            } => mesh_volume_moments(vertices, triangles).map(Some),
            SolidGeometryV1::HostExact => Ok(None),
            SolidGeometryV1::None => Err(VolumeMomentsError::InvalidSurface),
        }
    }

    fn scale_p3(v: Point3, factor: f64) -> Point3 {
        [v[0] * factor, v[1] * factor, v[2] * factor]
    }

    fn scale_result(r: VolumeMomentsResult, s: f64) -> VolumeMomentsResult {
        if (s - 1.0).abs() == 0.0 {
            return r;
        }
        let s3 = s * s * s;
        let s5 = s3 * s * s;
        VolumeMomentsResult {
            volume: r.volume * s3,
            volume_err: r.volume_err * s3,
            centroid: scale_p3(r.centroid, s),
            centroid_err: scale_p3(r.centroid_err, s),
            world_moments: scale_p3(r.world_moments, s5),
            world_moments_err: scale_p3(r.world_moments_err, s5),
            world_products: scale_p3(r.world_products, s5),
            world_products_err: scale_p3(r.world_products_err, s5),
            centroid_moments: scale_p3(r.centroid_moments, s5),
            centroid_moments_err: scale_p3(r.centroid_moments_err, s5),
            centroid_products: scale_p3(r.centroid_products, s5),
            centroid_products_err: scale_p3(r.centroid_products_err, s5),
            principal_moments: scale_p3(r.principal_moments, s5),
            principal_axes: r.principal_axes,
            principal_radii_of_gyration: scale_p3(r.principal_radii_of_gyration, s),
            centroid_radii_of_gyration: scale_p3(r.centroid_radii_of_gyration, s),
            world_radii_of_gyration: scale_p3(r.world_radii_of_gyration, s),
        }
    }

    fn format_scalar(v: f64) -> String {
        if v == 0.0 {
            "0.000000000".to_owned()
        } else if (1e-6..1e9).contains(&v.abs()) {
            format!("{v:.9}")
        } else {
            format!("{v:.9e}")
        }
    }

    fn format_vec3(v: Point3) -> String {
        format!(
            "({}, {}, {})",
            format_scalar(v[0]),
            format_scalar(v[1]),
            format_scalar(v[2])
        )
    }

    fn format_report(
        names: &[String],
        units_label: &str,
        r: VolumeMomentsResult,
        opts: VolumeMomentsOptionsV1,
    ) -> String {
        let mut out = String::new();
        let unit_heading = truncate_utf8_with_ellipsis(units_label, 128);
        if names.len() == 1 {
            let name_heading = truncate_utf8_with_ellipsis(&names[0], 256);
            let _ = writeln!(out, "Volume Moments ({unit_heading}) — {name_heading}");
        } else {
            let _ = writeln!(
                out,
                "Cumulative Volume Moments ({unit_heading}) for {} objects",
                names.len()
            );
        }
        if opts.show_errors {
            let _ = writeln!(
                out,
                "Volume = {} (+/- {:.3e})",
                format_scalar(r.volume),
                r.volume_err
            );
            let _ = writeln!(
                out,
                "Volume Centroid = {} (+/- {:.3e}, {:.3e}, {:.3e})",
                format_vec3(r.centroid),
                r.centroid_err[0],
                r.centroid_err[1],
                r.centroid_err[2]
            );
        } else {
            let _ = writeln!(out, "Volume = {}", format_scalar(r.volume));
            let _ = writeln!(out, "Volume Centroid = {}", format_vec3(r.centroid));
        }
        if opts.include_world {
            let _ = writeln!(
                out,
                "World Moments (Ixx, Iyy, Izz) = {}",
                format_vec3(r.world_moments)
            );
            let _ = writeln!(
                out,
                "World Products (Pxy, Pxz, Pyz) = {}",
                format_vec3(r.world_products)
            );
        }
        if opts.include_centroid {
            let _ = writeln!(
                out,
                "Centroid Moments (Ixx_c, Iyy_c, Izz_c) = {}",
                format_vec3(r.centroid_moments)
            );
            let _ = writeln!(
                out,
                "Centroid Products (Pxy_c, Pxz_c, Pyz_c) = {}",
                format_vec3(r.centroid_products)
            );
        }
        let _ = writeln!(
            out,
            "Principal Moments (I1, I2, I3) = {}",
            format_vec3(r.principal_moments)
        );
        for (idx, ax) in r.principal_axes.iter().enumerate() {
            let _ = writeln!(
                out,
                "Principal Axis {} = ({:.9}, {:.9}, {:.9})",
                idx + 1,
                ax[0],
                ax[1],
                ax[2]
            );
        }
        let _ = writeln!(
            out,
            "Principal Radii of Gyration = {}",
            format_vec3(r.principal_radii_of_gyration)
        );
        out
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
                "VolumeMoments: the correlation identity is nil",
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
                "VolumeMoments: an operand identity is nil",
                false,
            ));
        }
        if operand.component.is_some() {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                None,
                FamilyFieldV1::Operand,
                "VolumeMoments: sub-object component selections are not closed solids",
                false,
            ));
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

    fn solid_records_and_bytes(solid: &SolidFactV1) -> Option<(usize, usize)> {
        let mut recs = 1usize;
        if solid.operand.component.is_some() {
            recs = recs.checked_add(1)?;
        }
        let mut bytes = solid.name.len();
        match &solid.geometry {
            SolidGeometryV1::NurbsFaces(faces) => {
                recs = recs.checked_add(faces.len())?;
                for f in faces {
                    let f64_count = f
                        .knots_u
                        .len()
                        .checked_add(f.knots_v.len())?
                        .checked_add(f.cvs.len())?;
                    recs = recs.checked_add(f64_count)?;
                    bytes = bytes.checked_add(f64_count.checked_mul(8)?)?;
                }
            }
            SolidGeometryV1::Mesh {
                vertices,
                triangles,
            } => {
                recs = recs
                    .checked_add(vertices.len())?
                    .checked_add(triangles.len())?;
                bytes = bytes
                    .checked_add(vertices.len().checked_mul(8)?)?
                    .checked_add(triangles.len().checked_mul(4)?)?;
            }
            SolidGeometryV1::HostExact | SolidGeometryV1::None => {}
        }
        Some((recs, bytes))
    }

    fn accepted_budget(items: &[AcceptedSolid]) -> Option<(usize, usize)> {
        let mut recs = 0usize;
        let mut bytes = 0usize;
        for item in items {
            let (r, b) = solid_records_and_bytes(&item.fact)?;
            recs = recs.checked_add(r)?;
            bytes = bytes.checked_add(b)?;
        }
        Some((recs, bytes))
    }

    fn validate_solids(solids: &[SolidFactV1], correlation: CorrelationV1) -> Result<(), ErrorV1> {
        let mut total_recs = 0usize;
        let mut total_bytes = 0usize;
        for s in solids {
            validate_operand(&s.operand)?;
            if s.name.is_empty() || s.name.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(correlation),
                    FamilyFieldV1::Operand,
                    "VolumeMoments: object name is empty or exceeds text limit",
                    false,
                ));
            }
            let (r, b) = solid_records_and_bytes(s).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Selection,
                    "VolumeMoments: selection budget overflows",
                    false,
                )
            })?;
            total_recs = total_recs.checked_add(r).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Selection,
                    "VolumeMoments: selection record count overflows",
                    false,
                )
            })?;
            total_bytes = total_bytes.checked_add(b).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Selection,
                    "VolumeMoments: selection payload size overflows",
                    false,
                )
            })?;
        }
        if total_recs > MAX_RECORDS || total_bytes > MAX_PAYLOAD_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                FamilyFieldV1::Selection,
                "VolumeMoments: selection exceeds record or payload limit",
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
                "VolumeMoments: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "VolumeMoments: begin uses request 1",
                false,
            ));
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "VolumeMoments: construction plane is not finite",
                false,
            ));
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() || frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "VolumeMoments: input frame is invalid or disagrees with cplane",
                    false,
                ));
            }
        }
        if input.family.model_unit.len() > MAX_TEXT_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::Family,
                "VolumeMoments: model_unit exceeds text limit",
                false,
            ));
        }
        let op_recs = operand_records(&input.operands).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::Operand,
                "VolumeMoments: operand list overflows record limit",
                false,
            )
        })?;
        if op_recs > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::Operand,
                "VolumeMoments: operand list exceeds record limit",
                false,
            ));
        }
        for op in &input.operands {
            validate_operand(op)?;
        }
        if !input.operands.is_empty()
            && (input.operands.len() != input.family.solids.len()
                || input
                    .operands
                    .iter()
                    .zip(&input.family.solids)
                    .any(|(a, b)| a != &b.operand))
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(input.correlation),
                FamilyFieldV1::Operand,
                "VolumeMoments: input operands do not match family solids",
                false,
            ));
        }
        validate_solids(&input.family.solids, input.correlation)?;
        match input.family.operation {
            VolumeMomentsOperationV1::VolumeMoments => {}
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = event.correlation;
        match &event.value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Text(t) => {
                    if t.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Text,
                            "VolumeMoments: text exceeds text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::SelectSolids(solids) | ParsedInputV1::AddSolids(solids) => {
                    validate_solids(solids, correlation)?;
                }
                ParsedInputV1::Enter | ParsedInputV1::Cancel | ParsedInputV1::Option(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "VolumeMoments: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::SolidMomentsResolved { parts } = &reply.result {
                    let mut recs = 0usize;
                    let mut bytes = 0usize;
                    for part in parts {
                        validate_operand(&part.operand)?;
                        if part.name.is_empty() || part.name.len() > MAX_TEXT_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "VolumeMoments: reply part name is empty or exceeds text limit",
                                false,
                            ));
                        }
                        recs = recs.checked_add(1).ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "VolumeMoments: reply record count overflows",
                                false,
                            )
                        })?;
                        if part.operand.component.is_some() {
                            recs = recs.checked_add(1).ok_or_else(|| {
                                ErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    Some(correlation),
                                    FamilyFieldV1::ServiceReply,
                                    "VolumeMoments: reply record count overflows",
                                    false,
                                )
                            })?;
                        }
                        bytes = bytes.checked_add(part.name.len()).ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "VolumeMoments: reply payload size overflows",
                                false,
                            )
                        })?;
                    }
                    if recs > MAX_RECORDS || bytes > MAX_PAYLOAD_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "VolumeMoments: reply exceeds record or payload limit",
                            false,
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}
