//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `DXFImport` command-state and planning session (#967).
//!
//! This module is an offline Rust V1 library contract under
//! `other_commands::dxf_import::v1`. It does not allocate a production
//! `CommandId`, set `Executor::Native`, add C ABI exports, touch Python, or
//! mutate any document directly.
//!
//! # State machine
//!
//! ```text
//! FilePath --(FilePath / non-option Text)--> ImportOptions --(Enter / ConfirmImport)--> AwaitService(ReadDxfFile) --> Ready | NoChange
//!    ^                                              ^                                        |
//!    |---(Option / option Text, persists)-----------|---(Option / option Text, persists)-----|
//!    |                                              |                                        v
//!    +------------------------------(Cancel at any live stage)-------------------------> Cancelled
//! ```
//!
//! # OURS choices
//!
//! * Options (`import_unreferenced_layers`, `import_unreferenced_linetypes`,
//!   `wide_polylines_as_surfaces`, `ignore_thickness`, `file_units`,
//!   `doc_units`, `light_viewport_background`, `verbose_bad_object_report`)
//!   persist in session state across prompts and remain inspectable via
//!   [`Session::options`] even after cancellation or completion, so callers can
//!   seed the next `DXFImport` invocation with the user's sticky settings.
//! * Cancelling (`Cancel`, or bare `Enter` at `FilePath`) closes the session
//!   as `StepOutcomeV1::Cancelled` without emitting a document-mutating plan
//!   (`HistoryIntentV1::NoNewRecord` semantics).
//! * Importing a valid DXF with zero entities, zero emitted layers, zero
//!   emitted linetypes, and zero named CPlanes finishes as `StepOutcomeV1::NoChange`
//!   (leaving document history unchanged).

pub mod v1 {
    use narwhal_pure_core::dxf_import::{
        import_dxf, DxfImportError, DxfImportOptions, DxfImportResult, DxfUnit, ImportedGeometry,
        MAX_INPUT_BYTES,
    };

    /// Required V1 schema version for all inputs, events, service messages, steps, plans, and errors.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/result lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output geometry instances in one commit.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum UTF-8 byte length for one text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate payload bytes across one envelope.
    pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;

    pub const FILE_PATH_PROMPT: &str = "DXF file to import:";
    pub const IMPORT_OPTIONS_PROMPT: &str = "DXF import options (press Enter to import):";

    pub type Point3 = [f64; 3];
    pub type ObjectIdV1 = [u8; 16];

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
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
        InvalidFilePath,
        InvalidOptionValue,
        DxfParseFailed,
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
        FilePath,
        Option,
        Text,
        Point,
        Scalar,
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
                    "DXFImport: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "DXFImport: error diagnostic exceeds text limit",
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
    pub enum DxfImportOperationV1 {
        DxfImport,
    }

    /// Sticky options for `DXFImport` persisted in session state.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct DxfImportOptionsV1 {
        pub import_unreferenced_layers: bool,
        pub import_unreferenced_linetypes: bool,
        pub wide_polylines_as_surfaces: bool,
        pub ignore_thickness: bool,
        pub file_units: Option<DxfUnit>,
        pub doc_units: DxfUnit,
        pub light_viewport_background: bool,
        pub verbose_bad_object_report: bool,
    }

    impl Default for DxfImportOptionsV1 {
        fn default() -> Self {
            Self::from(DxfImportOptions::default())
        }
    }

    impl From<DxfImportOptions> for DxfImportOptionsV1 {
        fn from(o: DxfImportOptions) -> Self {
            Self {
                import_unreferenced_layers: o.import_unreferenced_layers,
                import_unreferenced_linetypes: o.import_unreferenced_linetypes,
                wide_polylines_as_surfaces: o.wide_polylines_as_surfaces,
                ignore_thickness: o.ignore_thickness,
                file_units: o.file_units,
                doc_units: o.doc_units,
                light_viewport_background: o.light_viewport_background,
                verbose_bad_object_report: o.verbose_bad_object_report,
            }
        }
    }

    impl From<DxfImportOptionsV1> for DxfImportOptions {
        fn from(o: DxfImportOptionsV1) -> Self {
            Self {
                import_unreferenced_layers: o.import_unreferenced_layers,
                import_unreferenced_linetypes: o.import_unreferenced_linetypes,
                wide_polylines_as_surfaces: o.wide_polylines_as_surfaces,
                ignore_thickness: o.ignore_thickness,
                file_units: o.file_units,
                doc_units: o.doc_units,
                light_viewport_background: o.light_viewport_background,
                verbose_bad_object_report: o.verbose_bad_object_report,
            }
        }
    }

    /// Individual option mutations accepted at `FilePath` and `ImportOptions` prompts.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DxfImportOptionV1 {
        ImportUnreferencedLayers(bool),
        ImportUnreferencedLinetypes(bool),
        WidePolylinesAsSurfaces(bool),
        IgnoreThickness(bool),
        FileUnits(Option<DxfUnit>),
        LightViewportBackground(bool),
        VerboseBadObjectReport(bool),
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: DxfImportOperationV1,
        pub doc_units: DxfUnit,
        pub options: DxfImportOptionsV1,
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
        FilePath(String),
        Option(DxfImportOptionV1),
        ConfirmImport,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ReadDxfFile,
        /// OURS: control kind for wrong-kind reply testing.
        UnexpectedKindControl,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ReadDxfFile { path: String },
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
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
        DxfFileBytes { bytes: Vec<u8> },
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
        EnterFilePath,
        ToggleOption,
        ConfirmImport,
        Cancel,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        FilePath,
        ImportOptions,
    }

    impl FamilyPromptV1 {
        pub const fn text(self) -> &'static str {
            match self {
                Self::FilePath => FILE_PATH_PROMPT,
                Self::ImportOptions => IMPORT_OPTIONS_PROMPT,
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        EmptyDxf { message: String },
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        DxfImport {
            file_path: String,
            applied_options: DxfImportOptionsV1,
            result: DxfImportResult,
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
                    "DXFImport: unsupported plan schema version",
                    false,
                ));
            }
            let correlation = Some(self.correlation);
            validate_identity(&self.correlation)?;
            if !self.expected_operands.is_empty() || !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DXFImport: import does not consume or require existing operands",
                    false,
                ));
            }
            let FamilyPlanV1::DxfImport {
                file_path,
                applied_options: _,
                result,
            } = &self.family;
            if file_path.trim().is_empty() || file_path.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidFilePath,
                    correlation,
                    FamilyFieldV1::FilePath,
                    "DXFImport: plan file path is invalid",
                    false,
                ));
            }
            if !result.unit_scale.is_finite() || result.unit_scale <= 0.0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DXFImport: plan unit scale is not finite and positive",
                    false,
                ));
            }
            if result.entities.len() > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DXFImport: imported entity count exceeds output limit",
                    false,
                ));
            }

            let mut total_records = 0usize;
            let mut total_text_bytes = file_path.len();
            let check_text = |s: &str, bytes_acc: &mut usize| -> Result<(), ErrorV1> {
                if s.len() > MAX_TEXT_BYTES {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DXFImport: plan text field exceeds byte limit",
                        false,
                    ));
                }
                *bytes_acc = bytes_acc.checked_add(s.len()).ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DXFImport: plan payload byte counter overflows",
                        false,
                    )
                })?;
                if *bytes_acc > MAX_PAYLOAD_BYTES {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DXFImport: plan aggregate payload exceeds byte limit",
                        false,
                    ));
                }
                Ok(())
            };
            let add_records = |n: usize, rec_acc: &mut usize| -> Result<(), ErrorV1> {
                *rec_acc = rec_acc.checked_add(n).ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DXFImport: plan record counter overflows",
                        false,
                    )
                })?;
                if *rec_acc > MAX_RECORDS {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DXFImport: plan nested record count exceeds MAX_RECORDS",
                        false,
                    ));
                }
                Ok(())
            };

            if let Some(ver) = &result.acad_version {
                check_text(ver, &mut total_text_bytes)?;
            }
            for layer in &result.layers {
                add_records(1, &mut total_records)?;
                check_text(&layer.name, &mut total_text_bytes)?;
                check_text(&layer.linetype, &mut total_text_bytes)?;
            }
            for lt in &result.linetypes {
                add_records(1usize.saturating_add(lt.dashes.len()), &mut total_records)?;
                check_text(&lt.name, &mut total_text_bytes)?;
                check_text(&lt.description, &mut total_text_bytes)?;
                if !lt.total_pattern_length.is_finite()
                    || lt.total_pattern_length < 0.0
                    || lt.dashes.iter().any(|d| !d.is_finite())
                {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DXFImport: imported linetype contains invalid numeric values",
                        false,
                    ));
                }
            }
            for cp in &result.cplanes {
                add_records(1, &mut total_records)?;
                check_text(&cp.name, &mut total_text_bytes)?;
                if !cp
                    .frame
                    .origin
                    .iter()
                    .chain(&cp.frame.x_axis)
                    .chain(&cp.frame.y_axis)
                    .chain(&cp.frame.z_axis)
                    .all(|v| v.is_finite())
                {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DXFImport: imported CPlane contains non-finite coordinates",
                        false,
                    ));
                }
            }
            for diag in &result.bad_objects {
                add_records(1, &mut total_records)?;
                check_text(&diag.record_kind, &mut total_text_bytes)?;
                check_text(&diag.reason, &mut total_text_bytes)?;
                if let Some(h) = &diag.handle {
                    check_text(h, &mut total_text_bytes)?;
                }
                if let Some(l) = &diag.layer {
                    check_text(l, &mut total_text_bytes)?;
                }
                if let Some(d) = &diag.detail {
                    check_text(d, &mut total_text_bytes)?;
                }
            }
            for line in &result.bad_object_report {
                add_records(1, &mut total_records)?;
                check_text(line, &mut total_text_bytes)?;
            }
            for sk in &result.skipped_entities {
                add_records(1, &mut total_records)?;
                check_text(&sk.entity_type, &mut total_text_bytes)?;
            }

            for ent in &result.entities {
                let geom_records = match &ent.geometry {
                    ImportedGeometry::Line { .. }
                    | ImportedGeometry::Arc(_)
                    | ImportedGeometry::Circle(_) => 1usize,
                    ImportedGeometry::Polyline { points, .. } => points.len(),
                    ImportedGeometry::Polycurve { segments, .. } => segments.len(),
                    ImportedGeometry::PlanarSurface(s) => {
                        s.segments.len().saturating_add(s.corner_fills.len())
                    }
                    ImportedGeometry::NurbsCurve(n) => n
                        .control_points
                        .len()
                        .saturating_add(n.knots.len())
                        .saturating_add(n.weights.len()),
                    ImportedGeometry::Mesh(m) => m.vertices.len().saturating_add(m.faces.len()),
                };
                add_records(
                    1usize
                        .saturating_add(ent.user_text.len())
                        .saturating_add(geom_records),
                    &mut total_records,
                )?;
                if let Some(h) = &ent.handle {
                    check_text(h, &mut total_text_bytes)?;
                }
                check_text(&ent.layer, &mut total_text_bytes)?;
                if let Some(lt) = &ent.linetype {
                    check_text(lt, &mut total_text_bytes)?;
                }
                for ut in &ent.user_text {
                    check_text(&ut.key, &mut total_text_bytes)?;
                    check_text(&ut.value, &mut total_text_bytes)?;
                }
                if ent.thickness.is_some_and(|t| !t.is_finite()) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DXFImport: imported entity thickness is not finite",
                        false,
                    ));
                }
                if !geometry_is_finite(&ent.geometry) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DXFImport: imported geometry contains a non-finite coordinate",
                        false,
                    ));
                }
            }
            Ok(())
        }
    }

    fn arc_is_finite(a: &narwhal_pure_core::dxf_import::ArcData) -> bool {
        a.center.iter().all(|v| v.is_finite())
            && a.radius.is_finite()
            && a.radius > 0.0
            && a.x_axis.iter().all(|v| v.is_finite())
            && a.y_axis.iter().all(|v| v.is_finite())
            && a.normal.iter().all(|v| v.is_finite())
            && a.start_angle_rad.is_finite()
            && a.end_angle_rad.is_finite()
            && a.sweep_rad.is_finite()
            && a.start_point.iter().all(|v| v.is_finite())
            && a.mid_point.iter().all(|v| v.is_finite())
            && a.end_point.iter().all(|v| v.is_finite())
    }

    fn polycurve_seg_is_finite(seg: &narwhal_pure_core::dxf_import::PolycurveSegment) -> bool {
        match seg {
            narwhal_pure_core::dxf_import::PolycurveSegment::Line { start, end } => {
                start.iter().chain(end).all(|v| v.is_finite())
            }
            narwhal_pure_core::dxf_import::PolycurveSegment::Arc(a) => arc_is_finite(a),
        }
    }

    fn geometry_is_finite(geom: &ImportedGeometry) -> bool {
        match geom {
            ImportedGeometry::Line { start, end } => start.iter().chain(end).all(|v| v.is_finite()),
            ImportedGeometry::Arc(a) => arc_is_finite(a),
            ImportedGeometry::Circle(c) => {
                c.center.iter().all(|v| v.is_finite())
                    && c.radius.is_finite()
                    && c.radius > 0.0
                    && c.x_axis.iter().all(|v| v.is_finite())
                    && c.y_axis.iter().all(|v| v.is_finite())
                    && c.normal.iter().all(|v| v.is_finite())
            }
            ImportedGeometry::Polyline { points, .. } => {
                points.iter().flatten().all(|v| v.is_finite())
            }
            ImportedGeometry::Polycurve { segments, .. } => {
                segments.iter().all(polycurve_seg_is_finite)
            }
            ImportedGeometry::PlanarSurface(s) => {
                s.normal.iter().all(|v| v.is_finite())
                    && s.corner_fills
                        .iter()
                        .flatten()
                        .flatten()
                        .all(|v| v.is_finite())
                    && s.segments.iter().all(|seg| {
                        polycurve_seg_is_finite(&seg.centerline)
                            && seg.start_width.is_finite()
                            && seg.start_width >= 0.0
                            && seg.end_width.is_finite()
                            && seg.end_width >= 0.0
                            && seg
                                .left_start
                                .iter()
                                .chain(&seg.left_end)
                                .chain(&seg.right_start)
                                .chain(&seg.right_end)
                                .all(|v| v.is_finite())
                    })
            }
            ImportedGeometry::NurbsCurve(n) => {
                n.knots.iter().all(|v| v.is_finite())
                    && n.control_points.iter().flatten().all(|v| v.is_finite())
                    && n.weights.iter().all(|v| v.is_finite() && *v > 0.0)
            }
            ImportedGeometry::Mesh(m) => m.vertices.iter().flatten().all(|v| v.is_finite()),
        }
    }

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
    enum StageV1 {
        FilePath,
        ImportOptions,
        Service,
        Closed,
    }

    /// Independent `DXFImport` command session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        options: DxfImportOptionsV1,
        file_path: Option<String>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate initial snapshot and begin at the `FilePath` prompt.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let mut options = input.family.options;
            options.doc_units = input.family.doc_units;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                options,
                file_path: None,
                stage: StageV1::FilePath,
                pending: None,
                next_service_id: 1,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::FilePath,
                    diagnostic: None,
                    actions: vec![
                        ActionV1::EnterFilePath,
                        ActionV1::ToggleOption,
                        ActionV1::Cancel,
                    ],
                },
            };
            Ok((session, step))
        }

        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::FilePath => Some(FamilyPromptV1::FilePath),
                StageV1::ImportOptions => Some(FamilyPromptV1::ImportOptions),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        pub fn options(&self) -> DxfImportOptionsV1 {
            self.options
        }

        pub fn file_path(&self) -> Option<&str> {
            self.file_path.as_deref()
        }

        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Build a subsequent session's [`InputV1`] carrying forward the persisted options.
        pub fn next_input(&self, correlation: CorrelationV1, doc_units: DxfUnit) -> InputV1 {
            let mut persisted = self.options;
            persisted.doc_units = doc_units;
            InputV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                operands: Vec::new(),
                frame: Some(CPlaneFrameV1::WORLD_TOP),
                family: FamilyInputV1 {
                    operation: DxfImportOperationV1::DxfImport,
                    doc_units,
                    options: persisted,
                },
            }
        }

        /// Advance the session by one event. On `Err`, session state is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "DXFImport: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "DXFImport: unsupported event schema version",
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

        fn actions_for_stage(&self) -> Vec<ActionV1> {
            match self.stage {
                StageV1::FilePath => vec![
                    ActionV1::EnterFilePath,
                    ActionV1::ToggleOption,
                    ActionV1::Cancel,
                ],
                StageV1::ImportOptions => vec![
                    ActionV1::ToggleOption,
                    ActionV1::ConfirmImport,
                    ActionV1::Cancel,
                ],
                StageV1::Service | StageV1::Closed => Vec::new(),
            }
        }

        fn retry(
            &self,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: self.prompt().unwrap_or(FamilyPromptV1::FilePath),
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: self.actions_for_stage(),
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
                    "DXFImport: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "DXFImport: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DXFImport: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DXFImport: the request was already accepted",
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
                    "DXFImport: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn apply_option(&mut self, option: DxfImportOptionV1) -> StepOutcomeV1 {
            match option {
                DxfImportOptionV1::ImportUnreferencedLayers(v) => {
                    self.options.import_unreferenced_layers = v;
                }
                DxfImportOptionV1::ImportUnreferencedLinetypes(v) => {
                    self.options.import_unreferenced_linetypes = v;
                }
                DxfImportOptionV1::WidePolylinesAsSurfaces(v) => {
                    self.options.wide_polylines_as_surfaces = v;
                }
                DxfImportOptionV1::IgnoreThickness(v) => {
                    self.options.ignore_thickness = v;
                }
                DxfImportOptionV1::FileUnits(u) => {
                    self.options.file_units = u;
                }
                DxfImportOptionV1::LightViewportBackground(v) => {
                    self.options.light_viewport_background = v;
                }
                DxfImportOptionV1::VerboseBadObjectReport(v) => {
                    self.options.verbose_bad_object_report = v;
                }
            }
            StepOutcomeV1::AwaitInput {
                prompt: self.prompt().unwrap_or(FamilyPromptV1::FilePath),
                diagnostic: None,
                actions: self.actions_for_stage(),
            }
        }

        fn parse_option_text(&self, raw: &str) -> Option<Result<DxfImportOptionV1, &'static str>> {
            let trimmed = raw.trim();
            let (name, val) = match trimmed.split_once('=') {
                Some((k, v)) => (k.trim(), Some(v.trim())),
                None => (trimmed, None),
            };
            let key = name.to_ascii_lowercase();
            let parse_bool = |v: Option<&str>, cur: bool| -> Result<bool, &'static str> {
                match v {
                    None => Ok(!cur),
                    Some(s) => match s.to_ascii_lowercase().as_str() {
                        "yes" | "true" | "on" | "1" => Ok(true),
                        "no" | "false" | "off" | "0" => Ok(false),
                        _ => Err("DXFImport: expected Yes or No for toggle option"),
                    },
                }
            };
            match key.as_str() {
                "importunreferencedlayers" => Some(
                    parse_bool(val, self.options.import_unreferenced_layers)
                        .map(DxfImportOptionV1::ImportUnreferencedLayers),
                ),
                "importunreferencedlinetypes" => Some(
                    parse_bool(val, self.options.import_unreferenced_linetypes)
                        .map(DxfImportOptionV1::ImportUnreferencedLinetypes),
                ),
                "widepolylinesassurfaces" => Some(
                    parse_bool(val, self.options.wide_polylines_as_surfaces)
                        .map(DxfImportOptionV1::WidePolylinesAsSurfaces),
                ),
                "ignorethickness" => Some(
                    parse_bool(val, self.options.ignore_thickness)
                        .map(DxfImportOptionV1::IgnoreThickness),
                ),
                "lightbackground" | "lightviewportbackground" => Some(
                    parse_bool(val, self.options.light_viewport_background)
                        .map(DxfImportOptionV1::LightViewportBackground),
                ),
                "verbosebadobjectreport" => Some(
                    parse_bool(val, self.options.verbose_bad_object_report)
                        .map(DxfImportOptionV1::VerboseBadObjectReport),
                ),
                "fileunits" => {
                    let Some(v) = val else {
                        return Some(Err("DXFImport: FileUnits requires a unit name or Auto"));
                    };
                    if v.eq_ignore_ascii_case("auto") || v.eq_ignore_ascii_case("fromfile") {
                        Some(Ok(DxfImportOptionV1::FileUnits(None)))
                    } else if let Some(u) = DxfUnit::parse_name(v) {
                        Some(Ok(DxfImportOptionV1::FileUnits(Some(u))))
                    } else {
                        Some(Err("DXFImport: unrecognized FileUnits value"))
                    }
                }
                _ => None,
            }
        }

        fn accept_file_path(&mut self, raw: &str) -> StepOutcomeV1 {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.contains('\0') {
                return self.retry(
                    ErrorCodeV1::InvalidFilePath,
                    FamilyFieldV1::FilePath,
                    "DXFImport: a non-empty valid file path is required",
                );
            }
            self.file_path = Some(trimmed.to_owned());
            self.stage = StageV1::ImportOptions;
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::ImportOptions,
                diagnostic: None,
                actions: self.actions_for_stage(),
            }
        }

        fn request_read_file(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(path) = self.file_path.clone() else {
                return Ok(self.retry(
                    ErrorCodeV1::InvalidFilePath,
                    FamilyFieldV1::FilePath,
                    "DXFImport: file path is missing",
                ));
            };
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "DXFImport: service request counter exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ReadDxfFile,
                },
                request: FamilyServiceRequestV1::ReadDxfFile { path },
            };
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::Service => {
                    return match input {
                        ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                        _ => Err(self.error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(self.correlation),
                            FamilyFieldV1::ServiceReply,
                            "DXFImport: a file-read service reply is required",
                        )),
                    };
                }
                StageV1::Closed => {
                    return Err(self.error(
                        ErrorCodeV1::AlreadyComplete,
                        Some(self.correlation),
                        FamilyFieldV1::Family,
                        "DXFImport: the session is already complete",
                    ));
                }
                StageV1::FilePath | StageV1::ImportOptions => {}
            }
            let at_options = self.stage == StageV1::ImportOptions;

            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => {
                    if at_options {
                        self.request_read_file()
                    } else {
                        Ok(StepOutcomeV1::Cancelled)
                    }
                }
                ParsedInputV1::ConfirmImport => {
                    if at_options {
                        self.request_read_file()
                    } else {
                        Ok(self.retry(
                            ErrorCodeV1::InvalidFilePath,
                            FamilyFieldV1::FilePath,
                            "DXFImport: enter a DXF file path first",
                        ))
                    }
                }
                ParsedInputV1::Option(opt) => Ok(self.apply_option(opt)),
                ParsedInputV1::FilePath(path) => Ok(self.accept_file_path(&path)),
                ParsedInputV1::Text(text) => {
                    if let Some(opt_res) = self.parse_option_text(&text) {
                        return match opt_res {
                            Ok(opt) => Ok(self.apply_option(opt)),
                            Err(msg) => Ok(self.retry(
                                ErrorCodeV1::InvalidOptionValue,
                                FamilyFieldV1::Option,
                                msg,
                            )),
                        };
                    }
                    if !at_options {
                        Ok(self.accept_file_path(&text))
                    } else if text.trim().eq_ignore_ascii_case("import") {
                        self.request_read_file()
                    } else {
                        Ok(self.retry(
                            ErrorCodeV1::InvalidOptionValue,
                            FamilyFieldV1::Text,
                            "DXFImport: unknown option; press Enter to import or Cancel",
                        ))
                    }
                }
                ParsedInputV1::Point(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Point,
                    "DXFImport: point input is not supported at this prompt",
                )),
                ParsedInputV1::Scalar(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Scalar,
                    "DXFImport: numeric input is not supported at this prompt",
                )),
                ParsedInputV1::Select(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DXFImport: there is no object selection step",
                )),
            }
        }

        fn feed_reply(
            &mut self,
            reply: ServiceReplyV1,
            correlation: &CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(pending) = &self.pending else {
                return Err(self.error(
                    ErrorCodeV1::UnexpectedService,
                    Some(*correlation),
                    FamilyFieldV1::ServiceReply,
                    "DXFImport: no file-read service request is pending",
                ));
            };
            if reply.correlation != pending.correlation {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*correlation),
                    FamilyFieldV1::ServiceReply,
                    "DXFImport: service reply correlation does not match the pending request",
                ));
            }
            if correlation.document_revision != pending.correlation.base_revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "DXFImport: document changed while file-read service was pending",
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
                FamilyServiceResultV1::DxfFileBytes { bytes } => {
                    let pure_opts = DxfImportOptions::from(self.options);
                    match import_dxf(&bytes, &pure_opts) {
                        Ok(result) => {
                            if result.entities.is_empty()
                                && result.layers.is_empty()
                                && result.linetypes.is_empty()
                                && result.cplanes.is_empty()
                            {
                                return Ok(StepOutcomeV1::NoChange {
                                    reason: FamilyNoChangeV1::EmptyDxf {
                                        message: "DXFImport: file contains no importable geometry or tables".to_owned(),
                                    },
                                });
                            }
                            let plan = PlanV1 {
                                schema_version: SCHEMA_VERSION,
                                correlation: *correlation,
                                expected_operands: Vec::new(),
                                consume_ids: Vec::new(),
                                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                                family: FamilyPlanV1::DxfImport {
                                    file_path: self.file_path.clone().unwrap_or_default(),
                                    applied_options: self.options,
                                    result,
                                },
                            };
                            plan.validate()?;
                            Ok(StepOutcomeV1::Ready { plan })
                        }
                        Err(err) => Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::DxfParseFailed,
                                Some(*correlation),
                                FamilyFieldV1::ServiceReply,
                                &format!("DXFImport: {}", describe_import_error(&err)),
                                false,
                            ),
                            terminal: true,
                        }),
                    }
                }
            }
        }
    }

    fn describe_import_error(err: &DxfImportError) -> String {
        match err {
            DxfImportError::InputTooLarge => "DXF file exceeds maximum supported size".to_owned(),
            DxfImportError::BinaryDxfUnsupported => {
                "binary DXF files are not supported; save as ASCII DXF".to_owned()
            }
            DxfImportError::TruncatedStream => {
                "DXF file is truncated (unpaired group code)".to_owned()
            }
            DxfImportError::InvalidGroupCode(tok) => {
                format!("invalid DXF group code '{tok}'")
            }
            DxfImportError::InvalidAcadVersion(ver) => {
                format!("invalid DXF $ACADVER '{ver}'")
            }
            DxfImportError::InvalidUnitScale => "invalid DXF unit scale factor".to_owned(),
            DxfImportError::UnsupportedInsunits(code) => {
                format!("unsupported DXF $INSUNITS code {code}; specify FileUnits explicitly")
            }
            DxfImportError::LimitExceeded(what) => format!("DXF limit exceeded: {what}"),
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
                "DXFImport: correlation identity must be non-nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                Some(input.correlation),
                FamilyFieldV1::SchemaVersion,
                "DXFImport: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "DXFImport: initial request_id must be 1",
                false,
            ));
        }
        if !input.operands.is_empty() {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                Some(input.correlation),
                FamilyFieldV1::Operand,
                "DXFImport: initial operands must be empty",
                false,
            ));
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DXFImport: initial frame contains non-finite values",
                    false,
                ));
            }
        }
        if input.family.doc_units == DxfUnit::Unitless {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidOptionValue,
                Some(input.correlation),
                FamilyFieldV1::Option,
                "DXFImport: document units cannot be Unitless",
                false,
            ));
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = event.correlation;
        match &event.value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Text(text) | ParsedInputV1::FilePath(text) => {
                    if text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Text,
                            "DXFImport: text payload exceeds limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Point(pt) => {
                    if !pt.iter().all(|v| v.is_finite()) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::Point,
                            "DXFImport: point is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Scalar(v) => {
                    if !v.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::Scalar,
                            "DXFImport: scalar is not finite",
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
                            "DXFImport: selection exceeds record limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Option(_)
                | ParsedInputV1::ConfirmImport => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "DXFImport: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::DxfFileBytes { bytes } = &reply.result {
                    if bytes.len() > MAX_INPUT_BYTES || bytes.len() > MAX_PAYLOAD_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "DXFImport: DXF byte payload exceeds limit",
                            false,
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}
