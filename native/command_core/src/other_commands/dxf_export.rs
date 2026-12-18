//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `DXFExport` command-state and export-planning foundation (#966).
//!
//! Delegates all DXF formatting, named-scheme resolution, curve approximation,
//! deviation measurement, and ACI/layer mapping to `narwhal_pure_core::dxf_export`.
//!
//! # Honest Activation Boundary
//!
//! This module is an offline Rust V1 library contract under
//! `other_commands::dxf_export::v1`. It does not allocate a production
//! `CommandId`, modify `catalog.rs`, add C ABI exports, or touch Python/host
//! files until `DXFExport` is wired into the host command registry and UI.
//!
//! # State machine
//!
//! - If `InputV1.operands` is empty at `Session::begin`, the session prompts for
//!   object selection (`SelectObjects`), then advances to `ChooseOptions`.
//! - If `InputV1.operands` is non-empty at `Session::begin`, the session begins
//!   at `ChooseOptions`.
//! - At `ChooseOptions`, scheme/version/curve-style/surface-style/unit/tolerance
//!   edits update `Session::options()` persistently. `Enter`/`ConfirmExport`
//!   executes `dxf_export::export_dxf_bounded` and emits `PlanV1` with
//!   `HistoryIntentV1::NoNewRecord` (or `NoChange::NothingToExport` if only
//!   non-curves/empty polycurves were selected).
//! - `Cancel` at any prompt closes the session cleanly without emitting a plan
//!   or modifying the document, while keeping `Session::options()` intact.

pub mod v1 {
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;

    pub use narwhal_pure_core::dxf_export::{
        export_dxf, export_dxf_bounded, export_dxf_refs_bounded, ApproximationRecord, CurveStyle,
        DxfCurve, DxfExportInput, DxfExportObject, DxfExportReport, DxfGeometry, DxfLayer, DxfMesh,
        DxfSpline, DxfVersion, ExportError, ExportScheme, ExportUnit, LayerColor, SchemeOptions,
        SurfaceStyle, DEFAULT_TOLERANCE, MAX_POLYCURVE_DEPTH,
    };

    /// Only schema version accepted or emitted by this module.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across operand/object/layer lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum bytes in a single UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate DXF byte payload size in one plan (32 MiB).
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// A world point `[x, y, z]`.
    pub type Point3 = [f64; 3];
    /// Stable non-nil 16-byte object identity.
    pub type ObjectIdV1 = [u8; 16];

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Sub-object component reference.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Reference to a document object at an exact revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    struct OperandKey {
        object_id: ObjectIdV1,
        revision: u64,
    }

    impl OperandKey {
        fn from_ref(op: &OperandRefV1) -> Option<Self> {
            if op.component.is_some() {
                None
            } else {
                Some(Self {
                    object_id: op.object_id,
                    revision: op.revision,
                })
            }
        }
    }

    /// Construction-plane frame snapshot.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        /// Default World Top construction plane.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        /// True when all coordinates are finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }
    }

    /// Session-local correlation identity for one event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error codes for `DXFExport`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ErrorCodeV1 {
        UnsupportedVersion,
        InvalidIdentity,
        StaleRevision,
        DuplicateRequest,
        OutOfOrderRequest,
        NonFinite,
        LimitExceeded,
        UnsupportedRoute,
        AlreadyComplete,
        InvalidTolerance,
        InvalidGeometry,
        InvalidLayerName,
        UnknownOption,
    }

    /// Which typed field an error concerns.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        RequestId,
        DocumentRevision,
        CPlane,
        Operand,
        Selection,
        Scheme,
        Version,
        CurveStyle,
        SurfaceStyle,
        Tolerance,
        Unit,
        Text,
        Plan,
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
    }

    /// Operation discriminator.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DxfExportOperationV1 {
        DxfExport,
    }

    /// Snapshot of one document object and its export geometry.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ExportObjectRecordV1 {
        pub operand: OperandRefV1,
        pub export: DxfExportObject,
    }

    /// Family input snapshot passed to [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: DxfExportOperationV1,
        pub cplane: CPlaneFrameV1,
        pub layers: Vec<DxfLayer>,
        pub catalog_objects: Vec<ExportObjectRecordV1>,
        pub persisted_options: SchemeOptions,
    }

    /// Initial snapshot passed to [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed user/host inputs accepted by [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        ConfirmExport,
        Select(Vec<OperandRefV1>),
        SetScheme(ExportScheme),
        SetVersion(DxfVersion),
        SetCurveStyle(CurveStyle),
        SetSurfaceStyle(SurfaceStyle),
        SetUnit(ExportUnit),
        SetTolerance(f64),
        SetProject2d(bool),
        SetCurvesOnly(bool),
        Text(String),
    }

    /// Event envelope passed to [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: ParsedInputV1,
    }

    /// Prompt currently awaited by the session.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectObjects,
        ChooseOptions,
    }

    impl FamilyPromptV1 {
        /// Human-readable command prompt label.
        pub fn text(self) -> &'static str {
            match self {
                Self::SelectObjects => "Select objects to export:",
                Self::ChooseOptions => {
                    "DXF export options (Scheme, Version, CurveStyle, Tolerance, Units). Press Enter to export:"
                }
            }
        }
    }

    /// Why an export completed without producing output bytes.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NothingToExport {
            skipped_non_curves: usize,
            skipped_empty: usize,
        },
    }

    /// Undo intent. `DXFExport` is read-only with respect to the CAD document.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
    }

    /// Family-specific payload in [`PlanV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        DxfExport {
            report: DxfExportReport,
            applied_options: SchemeOptions,
        },
    }

    /// Immutable export plan emitted on completion.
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
        /// Validate structural, identity, bound, and family invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "DXFExport: unsupported plan schema version",
                    false,
                ));
            }
            validate_identity(&self.correlation)?;
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "DXFExport: export never consumes document objects",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::NoNewRecord {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "DXFExport: history intent must be NoNewRecord",
                    false,
                ));
            }
            if self.expected_operands.len() > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Operand,
                    "DXFExport: plan operands exceed limit",
                    false,
                ));
            }
            for op in &self.expected_operands {
                validate_operand(op, Some(self.correlation))?;
                if op.component.is_some() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(self.correlation),
                        FamilyFieldV1::Operand,
                        "DXFExport: component-level operands are not supported",
                        false,
                    ));
                }
            }
            let FamilyPlanV1::DxfExport {
                report,
                applied_options,
            } = &self.family;
            if !applied_options.tolerance.is_finite() || applied_options.tolerance <= 0.0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidTolerance,
                    Some(self.correlation),
                    FamilyFieldV1::Tolerance,
                    "DXFExport: plan tolerance must be finite and positive",
                    false,
                ));
            }
            if report.dxf_bytes.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "DXFExport: ready plan must carry non-empty DXF bytes",
                    false,
                ));
            }
            if report.dxf_bytes.len() > MAX_PAYLOAD_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "DXFExport: exported payload exceeds byte limit",
                    false,
                ));
            }
            if !report.max_deviation.is_finite() || report.max_deviation < 0.0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "DXFExport: deviation report is invalid",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Result of advancing a session by one event.
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
            options: SchemeOptions,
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

    /// Versioned reply step.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        SelectObjects,
        ChooseOptions,
        Closed,
    }

    #[derive(Debug)]
    struct SnapshotData {
        layers: Vec<DxfLayer>,
        catalog_objects: Vec<ExportObjectRecordV1>,
        catalog_index: HashMap<OperandKey, usize>,
    }

    /// Independent `DXFExport` session owning its state and persistent options.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        snapshot: Arc<SnapshotData>,
        selected_indices: Vec<usize>,
        selected_operands: Vec<OperandRefV1>,
        options: SchemeOptions,
        stage: StageV1,
    }

    impl Session {
        /// Validate initial snapshot and open the `DXFExport` session.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let catalog_index = validate_input(&input)?;
            let correlation = input.correlation;
            let mut selected_indices = Vec::with_capacity(input.operands.len());
            let mut selected_operands = Vec::with_capacity(input.operands.len());
            let mut seen = HashSet::with_capacity(input.operands.len());
            for op in &input.operands {
                let Some(key) = OperandKey::from_ref(op) else {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Operand,
                        "DXFExport: component-level operands are not supported",
                        false,
                    ));
                };
                let Some(&idx) = catalog_index.get(&key) else {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Operand,
                        "DXFExport: pre-selected operand missing or stale in snapshot",
                        false,
                    ));
                };
                if seen.insert(key) {
                    selected_indices.push(idx);
                    selected_operands.push(op.clone());
                }
            }

            let stage = if selected_operands.is_empty() {
                StageV1::SelectObjects
            } else {
                StageV1::ChooseOptions
            };
            let prompt = if stage == StageV1::SelectObjects {
                FamilyPromptV1::SelectObjects
            } else {
                FamilyPromptV1::ChooseOptions
            };
            let options = input.family.persisted_options;
            let snapshot = Arc::new(SnapshotData {
                layers: input.family.layers,
                catalog_objects: input.family.catalog_objects,
                catalog_index,
            });
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                snapshot,
                selected_indices,
                selected_operands,
                options,
                stage,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic: None,
                    options,
                },
            };
            Ok((session, step))
        }

        /// Current prompt if the session is still live.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectObjects => Some(FamilyPromptV1::SelectObjects),
                StageV1::ChooseOptions => Some(FamilyPromptV1::ChooseOptions),
                StageV1::Closed => None,
            }
        }

        /// True once the session has finished or been cancelled.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Current persistent export options held in session state.
        pub fn options(&self) -> SchemeOptions {
            self.options
        }

        /// Last accepted correlation header.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Advance the session by one event. On `Err`, session state is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "DXFExport: the session is already complete",
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "DXFExport: unsupported event schema version",
                    false,
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;
            let correlation = event.correlation;

            // Stage only mutable scalar/small fields so `self.snapshot` is never cloned.
            let prev_correlation = self.correlation;
            let prev_options = self.options;
            let prev_stage = self.stage;
            let prev_selected_count = self.selected_operands.len();

            self.correlation = correlation;
            let res = self.feed_parsed(event.value);
            match res {
                Ok(outcome) => {
                    match &outcome {
                        StepOutcomeV1::Ready { .. }
                        | StepOutcomeV1::NoChange { .. }
                        | StepOutcomeV1::Cancelled
                        | StepOutcomeV1::Refused { terminal: true, .. } => {
                            self.stage = StageV1::Closed;
                        }
                        StepOutcomeV1::AwaitInput { .. }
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
                Err(err) => {
                    self.correlation = prev_correlation;
                    self.options = prev_options;
                    self.stage = prev_stage;
                    self.selected_operands.truncate(prev_selected_count);
                    self.selected_indices.truncate(prev_selected_count);
                    Err(err)
                }
            }
        }

        fn admit(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "DXFExport: event belongs to another session or document",
                    false,
                ));
            }
            if correlation.document_revision != self.revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "DXFExport: document revision does not match the export snapshot",
                    false,
                ));
            }
            if correlation.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DXFExport: request identity is nil",
                    false,
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DXFExport: duplicate request id",
                    false,
                ));
            }
            if self
                .correlation
                .request_id
                .checked_add(1)
                .is_none_or(|expected| expected != correlation.request_id)
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DXFExport: requests must be consecutive",
                    false,
                ));
            }
            Ok(())
        }

        fn retry(
            &self,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::ChooseOptions);
            StepOutcomeV1::AwaitInput {
                prompt,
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

        fn await_options(&self) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::ChooseOptions,
                diagnostic: None,
                options: self.options,
            }
        }

        fn ensure_options_stage(&self, field: FamilyFieldV1) -> Option<StepOutcomeV1> {
            if self.stage != StageV1::ChooseOptions {
                Some(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    field,
                    "DXFExport: select objects before setting options",
                ))
            } else {
                None
            }
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => match self.stage {
                    StageV1::SelectObjects => Ok(StepOutcomeV1::Cancelled),
                    StageV1::ChooseOptions => self.execute_export(),
                    StageV1::Closed => unreachable!("closed checked earlier"),
                },
                ParsedInputV1::ConfirmExport => match self.stage {
                    StageV1::SelectObjects => Ok(self.retry(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Selection,
                        "DXFExport: select objects before exporting",
                    )),
                    StageV1::ChooseOptions => self.execute_export(),
                    StageV1::Closed => unreachable!("closed checked earlier"),
                },
                ParsedInputV1::Select(operands) => self.handle_select(operands),
                ParsedInputV1::SetScheme(scheme) => {
                    if let Some(r) = self.ensure_options_stage(FamilyFieldV1::Scheme) {
                        return Ok(r);
                    }
                    self.options = scheme.options();
                    Ok(self.await_options())
                }
                ParsedInputV1::SetVersion(version) => {
                    if let Some(r) = self.ensure_options_stage(FamilyFieldV1::Version) {
                        return Ok(r);
                    }
                    self.options.version = version;
                    Ok(self.await_options())
                }
                ParsedInputV1::SetCurveStyle(style) => {
                    if let Some(r) = self.ensure_options_stage(FamilyFieldV1::CurveStyle) {
                        return Ok(r);
                    }
                    self.options.curve_style = style;
                    Ok(self.await_options())
                }
                ParsedInputV1::SetSurfaceStyle(style) => {
                    if let Some(r) = self.ensure_options_stage(FamilyFieldV1::SurfaceStyle) {
                        return Ok(r);
                    }
                    self.set_surface_style(style);
                    Ok(self.await_options())
                }
                ParsedInputV1::SetUnit(unit) => {
                    if let Some(r) = self.ensure_options_stage(FamilyFieldV1::Unit) {
                        return Ok(r);
                    }
                    self.options.unit = unit;
                    Ok(self.await_options())
                }
                ParsedInputV1::SetTolerance(tol) => self.set_tolerance(tol),
                ParsedInputV1::SetProject2d(proj) => {
                    if let Some(r) = self.ensure_options_stage(FamilyFieldV1::Scheme) {
                        return Ok(r);
                    }
                    self.options.project_2d = proj;
                    Ok(self.await_options())
                }
                ParsedInputV1::SetCurvesOnly(curves_only) => {
                    if let Some(r) = self.ensure_options_stage(FamilyFieldV1::Scheme) {
                        return Ok(r);
                    }
                    self.options.curves_only = curves_only;
                    Ok(self.await_options())
                }
                ParsedInputV1::Text(text) => self.handle_text(&text),
            }
        }

        fn handle_select(&mut self, operands: Vec<OperandRefV1>) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::SelectObjects {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DXFExport: objects are already selected",
                ));
            }
            if operands.is_empty() {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DXFExport: select at least one object to export",
                ));
            }
            let total_select = self
                .snapshot
                .layers
                .len()
                .checked_add(self.snapshot.catalog_objects.len())
                .and_then(|n| n.checked_add(operands.len()));
            if total_select.is_none_or(|n| n > MAX_RECORDS) {
                return Ok(self.retry(
                    ErrorCodeV1::LimitExceeded,
                    FamilyFieldV1::Selection,
                    "DXFExport: combined record count exceeds limit",
                ));
            }
            let mut indices = Vec::with_capacity(operands.len());
            let mut deduped = Vec::with_capacity(operands.len());
            let mut seen = HashSet::with_capacity(operands.len());
            for op in operands {
                let Some(key) = OperandKey::from_ref(&op) else {
                    return Ok(self.retry(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Selection,
                        "DXFExport: component-level selection is not supported",
                    ));
                };
                let Some(&idx) = self.snapshot.catalog_index.get(&key) else {
                    return Ok(self.retry(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Selection,
                        "DXFExport: selected object is missing or stale in the document snapshot",
                    ));
                };
                if seen.insert(key) {
                    indices.push(idx);
                    deduped.push(op);
                }
            }
            self.selected_indices = indices;
            self.selected_operands = deduped;
            self.stage = StageV1::ChooseOptions;
            Ok(self.await_options())
        }

        fn set_surface_style(&mut self, style: SurfaceStyle) {
            self.options.surface_style = style;
            if style != SurfaceStyle::CurvesOnly {
                self.options.curves_only = false;
            }
        }

        fn set_tolerance(&mut self, tol: f64) -> Result<StepOutcomeV1, ErrorV1> {
            if !tol.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Tolerance,
                    "DXFExport: tolerance must be finite",
                    false,
                ));
            }
            if let Some(r) = self.ensure_options_stage(FamilyFieldV1::Tolerance) {
                return Ok(r);
            }
            if tol <= 0.0 {
                return Ok(self.retry(
                    ErrorCodeV1::InvalidTolerance,
                    FamilyFieldV1::Tolerance,
                    "DXFExport: tolerance must be positive",
                ));
            }
            self.options.tolerance = tol;
            Ok(self.await_options())
        }

        fn handle_text(&mut self, raw: &str) -> Result<StepOutcomeV1, ErrorV1> {
            let trimmed = raw.trim();
            if let Some(r) = self.ensure_options_stage(FamilyFieldV1::Text) {
                return Ok(r);
            }
            if let Some((key, val)) = trimmed.split_once('=') {
                let k = key.trim().to_ascii_lowercase();
                let v = val.trim();
                match k.as_str() {
                    "scheme" => {
                        if let Some(s) = ExportScheme::parse(v) {
                            self.options = s.options();
                            return Ok(self.await_options());
                        }
                        return Ok(self.retry(
                            ErrorCodeV1::UnknownOption,
                            FamilyFieldV1::Scheme,
                            "DXFExport: unknown export scheme",
                        ));
                    }
                    "version" => {
                        if let Some(ver) = DxfVersion::parse(v) {
                            self.options.version = ver;
                            return Ok(self.await_options());
                        }
                        return Ok(self.retry(
                            ErrorCodeV1::UnknownOption,
                            FamilyFieldV1::Version,
                            "DXFExport: unknown DXF version",
                        ));
                    }
                    "curvestyle" | "style" => {
                        if let Some(st) = CurveStyle::parse(v) {
                            self.options.curve_style = st;
                            return Ok(self.await_options());
                        }
                        return Ok(self.retry(
                            ErrorCodeV1::UnknownOption,
                            FamilyFieldV1::CurveStyle,
                            "DXFExport: unknown curve style",
                        ));
                    }
                    "surfacestyle" | "surfaces" => {
                        if let Some(st) = SurfaceStyle::parse(v) {
                            self.set_surface_style(st);
                            return Ok(self.await_options());
                        }
                        return Ok(self.retry(
                            ErrorCodeV1::UnknownOption,
                            FamilyFieldV1::SurfaceStyle,
                            "DXFExport: unknown surface style",
                        ));
                    }
                    "unit" | "units" => {
                        if let Some(u) = ExportUnit::parse(v) {
                            self.options.unit = u;
                            return Ok(self.await_options());
                        }
                        return Ok(self.retry(
                            ErrorCodeV1::UnknownOption,
                            FamilyFieldV1::Unit,
                            "DXFExport: unknown export unit",
                        ));
                    }
                    "tolerance" | "tol" => {
                        let Ok(tol) = v.parse::<f64>() else {
                            return Ok(self.retry(
                                ErrorCodeV1::InvalidTolerance,
                                FamilyFieldV1::Tolerance,
                                "DXFExport: tolerance must be a positive number",
                            ));
                        };
                        return self.set_tolerance(tol);
                    }
                    _ => {
                        return Ok(self.retry(
                            ErrorCodeV1::UnknownOption,
                            FamilyFieldV1::Text,
                            "DXFExport: unknown option key",
                        ));
                    }
                }
            }
            if let Some(scheme) = ExportScheme::parse(trimmed) {
                self.options = scheme.options();
                return Ok(self.await_options());
            }
            Ok(self.retry(
                ErrorCodeV1::UnknownOption,
                FamilyFieldV1::Text,
                "DXFExport: unrecognized option input",
            ))
        }

        fn execute_export(&self) -> Result<StepOutcomeV1, ErrorV1> {
            let mut objects: Vec<&DxfExportObject> =
                Vec::with_capacity(self.selected_indices.len());
            for (&idx, op) in self
                .selected_indices
                .iter()
                .zip(self.selected_operands.iter())
            {
                let Some(rec) = self.snapshot.catalog_objects.get(idx) else {
                    return Ok(StepOutcomeV1::Refused {
                        error: ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(self.correlation),
                            FamilyFieldV1::Operand,
                            "DXFExport: operand missing from document snapshot",
                            false,
                        ),
                        terminal: true,
                    });
                };
                if &rec.operand != op {
                    return Ok(StepOutcomeV1::Refused {
                        error: ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(self.correlation),
                            FamilyFieldV1::Operand,
                            "DXFExport: operand snapshot mismatch",
                            false,
                        ),
                        terminal: true,
                    });
                }
                objects.push(&rec.export);
            }

            let report = match export_dxf_refs_bounded(
                &self.snapshot.layers,
                &objects,
                self.options,
                MAX_PAYLOAD_BYTES,
            ) {
                Ok(r) => r,
                Err(ExportError::ToleranceNotMet) => {
                    return Ok(self.retry(
                        ErrorCodeV1::InvalidTolerance,
                        FamilyFieldV1::Tolerance,
                        ExportError::ToleranceNotMet.message(),
                    ));
                }
                Err(ExportError::InvalidLayerName)
                    if !self.options.version.supports_modern_records() =>
                {
                    return Ok(self.retry(
                        ErrorCodeV1::InvalidLayerName,
                        FamilyFieldV1::Version,
                        ExportError::InvalidLayerName.message(),
                    ));
                }
                Err(ExportError::LimitExceeded)
                    if self.options.surface_style == SurfaceStyle::Polyface
                        || self.options.curve_style != CurveStyle::Natural =>
                {
                    let field = if self.options.surface_style == SurfaceStyle::Polyface {
                        FamilyFieldV1::SurfaceStyle
                    } else {
                        FamilyFieldV1::CurveStyle
                    };
                    return Ok(self.retry(
                        ErrorCodeV1::LimitExceeded,
                        field,
                        ExportError::LimitExceeded.message(),
                    ));
                }
                Err(err) => {
                    let (code, field) = match err {
                        ExportError::InvalidTolerance | ExportError::ToleranceNotMet => {
                            (ErrorCodeV1::InvalidTolerance, FamilyFieldV1::Tolerance)
                        }
                        ExportError::NonFiniteCoordinate => {
                            (ErrorCodeV1::NonFinite, FamilyFieldV1::Family)
                        }
                        ExportError::InvalidLayerName => {
                            (ErrorCodeV1::InvalidLayerName, FamilyFieldV1::Family)
                        }
                        ExportError::LimitExceeded | ExportError::PolyCurveTooDeep => {
                            (ErrorCodeV1::LimitExceeded, FamilyFieldV1::Plan)
                        }
                        ExportError::InvalidRadius
                        | ExportError::InvalidNormal
                        | ExportError::InvalidSpline(_)
                        | ExportError::InvalidMesh(_) => {
                            (ErrorCodeV1::InvalidGeometry, FamilyFieldV1::Family)
                        }
                    };
                    return Ok(StepOutcomeV1::Refused {
                        error: ErrorV1::new(
                            code,
                            Some(self.correlation),
                            field,
                            err.message(),
                            false,
                        ),
                        terminal: true,
                    });
                }
            };

            if report.entity_count == 0 {
                return Ok(StepOutcomeV1::NoChange {
                    reason: FamilyNoChangeV1::NothingToExport {
                        skipped_non_curves: report.skipped_non_curves,
                        skipped_empty: report.skipped_empty,
                    },
                });
            }

            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands: self.selected_operands.clone(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::NoNewRecord,
                family: FamilyPlanV1::DxfExport {
                    report,
                    applied_options: self.options,
                },
            };
            plan.validate()?;
            Ok(StepOutcomeV1::Ready { plan })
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
                "DXFExport: correlation identity is nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(
        operand: &OperandRefV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if operand.object_id == [0; 16] {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::Operand,
                "DXFExport: operand identity is nil",
                false,
            ));
        }
        if let Some(comp) = &operand.component {
            if comp.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operand,
                    "DXFExport: component owner identity is nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_input(input: &InputV1) -> Result<HashMap<OperandKey, usize>, ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "DXFExport: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "DXFExport: begin uses request 1",
                false,
            ));
        }
        let total_records = input
            .operands
            .len()
            .checked_add(input.family.catalog_objects.len())
            .and_then(|n| n.checked_add(input.family.layers.len()));
        if total_records.is_none_or(|n| n > MAX_RECORDS) {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::Operand,
                "DXFExport: input exceeds record limit",
                false,
            ));
        }
        for op in &input.operands {
            validate_operand(op, Some(input.correlation))?;
        }
        for layer in &input.family.layers {
            if layer.name.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(input.correlation),
                    FamilyFieldV1::Family,
                    "DXFExport: layer name exceeds text byte limit",
                    false,
                ));
            }
        }
        let mut catalog_index: HashMap<OperandKey, usize> =
            HashMap::with_capacity(input.family.catalog_objects.len());
        for (idx, rec) in input.family.catalog_objects.iter().enumerate() {
            validate_operand(&rec.operand, Some(input.correlation))?;
            if rec.export.layer.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(input.correlation),
                    FamilyFieldV1::Family,
                    "DXFExport: object layer name exceeds text byte limit",
                    false,
                ));
            }
            if let DxfGeometry::Curve(curve) = &rec.export.geometry {
                if curve.validate_depth().is_err() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(input.correlation),
                        FamilyFieldV1::Family,
                        "DXFExport: polycurve nesting depth exceeds limit",
                        false,
                    ));
                }
            }
            if let Some(key) = OperandKey::from_ref(&rec.operand) {
                if let Some(&prev_idx) = catalog_index.get(&key) {
                    if let Some(prev) = input.family.catalog_objects.get(prev_idx) {
                        if prev.export != rec.export {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                Some(input.correlation),
                                FamilyFieldV1::Operand,
                                "DXFExport: conflicting catalog records for the same operand",
                                false,
                            ));
                        }
                    }
                } else {
                    catalog_index.insert(key, idx);
                }
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "DXFExport: construction plane is not finite",
                false,
            ));
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() || frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DXFExport: input frame disagrees with family cplane",
                    false,
                ));
            }
        }
        let tol = input.family.persisted_options.tolerance;
        if !tol.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::Tolerance,
                "DXFExport: persisted tolerance is not finite",
                false,
            ));
        }
        if tol <= 0.0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidTolerance,
                Some(input.correlation),
                FamilyFieldV1::Tolerance,
                "DXFExport: persisted tolerance must be positive",
                false,
            ));
        }
        Ok(catalog_index)
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        match &event.value {
            ParsedInputV1::Text(text) if text.len() > MAX_TEXT_BYTES => Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(event.correlation),
                FamilyFieldV1::Text,
                "DXFExport: text exceeds byte limit",
                false,
            )),
            ParsedInputV1::Select(ops) => {
                if ops.len() > MAX_RECORDS {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(event.correlation),
                        FamilyFieldV1::Selection,
                        "DXFExport: selection exceeds record limit",
                        false,
                    ));
                }
                for op in ops {
                    validate_operand(op, Some(event.correlation))?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
