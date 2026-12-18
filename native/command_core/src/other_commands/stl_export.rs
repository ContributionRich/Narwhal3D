//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `STLExport` command-state and exact-mesh export session (#973).
//!
//! # State machine
//!
//! ```text
//! begin(objects = [])      -> SelectObjects -> ConfigureOptions -> [ConfirmOpenMesh] -> Ready
//! begin(objects = [..])    -> ConfigureOptions -> [ConfirmOpenMesh] -> Ready
//! ```
//!
//! * Options (`Tolerance`, `MaxAngleDeg`, `MaxAspectRatio`, `MinEdgeLength`,
//!   `MaxEdgeLength`, `FileType=Binary|Ascii`, `ExportOpenObjects`, `UnitsLabel`)
//!   persist in session state (`Session::options()` and `PlanV1::persisted_options`).
//! * Export meshes are generated exclusively from exact geometry via
//!   `narwhal_pure_core::stl_export`, never from attached coarse `viewport_mesh`es.
//! * If any output mesh is open (naked/non-manifold edges > 0) and
//!   `export_open_objects == false`, the session stops at `ConfirmOpenMesh`,
//!   offering `ExportAnyway` vs `Cancel` (which writes nothing).
//! * `STLExport` never mutates document geometry (`history_intent == HistoryIntentV1::NoNewRecord`).
//!
//! # OURS choices
//!
//! * Typed V1 envelopes, correlation/request watermark rules, and bounded resource
//!   caps mirror sibling `other_commands` modules.
//! * At `ConfirmOpenMesh`, `Enter` defaults safely to `Cancel` (requires explicit
//!   `ExportAnyway` or `ExportOpenObjects = true` before emitting open-mesh STL bytes).

pub mod v1 {
    use narwhal_pure_core::stl_export::{
        self, ExactGeometry, ExportObject, ObjectMeshReport, StlExportError, StlExportOptions,
        StlExportPlan, StlFileType, TriangleMesh, MAX_EXPORT_OBJECTS, MAX_UNITS_LABEL_BYTES,
    };

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/result/action lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate text/blob/token payload bytes.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// A stable 16-byte object identity. The all-zero value is never an identity.
    pub type ObjectIdV1 = [u8; 16];

    /// Which sub-object of an owner a component reference names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// A typed sub-object reference.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// An object (or component) at an exact revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Session-local identity for one event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error alternatives.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ErrorCodeV1 {
        UnsupportedVersion,
        InvalidIdentity,
        StaleRevision,
        DuplicateRequest,
        OutOfOrderRequest,
        NonFinite,
        LimitExceeded,
        AlreadyComplete,
        EmptySelection,
        InvalidOption,
        InvalidGeometry,
        OpenMeshWarning,
        UnsupportedRoute,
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
        Operand,
        Objects,
        Tolerance,
        MaxAngleDeg,
        MaxAspectRatio,
        MinEdgeLength,
        MaxEdgeLength,
        UnitsLabel,
        Option,
        Text,
        OpenMesh,
        Plan,
        Family,
    }

    /// A typed, bounded error.
    #[derive(Clone, Debug, PartialEq, Eq)]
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

    /// The one operation this family implements.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum StlExportOperationV1 {
        StlExport,
    }

    /// STL output file format.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub enum StlFileTypeV1 {
        #[default]
        Binary,
        Ascii,
    }

    impl From<StlFileTypeV1> for StlFileType {
        fn from(value: StlFileTypeV1) -> Self {
            match value {
                StlFileTypeV1::Binary => StlFileType::Binary,
                StlFileTypeV1::Ascii => StlFileType::Ascii,
            }
        }
    }

    impl From<StlFileType> for StlFileTypeV1 {
        fn from(value: StlFileType) -> Self {
            match value {
                StlFileType::Binary => StlFileTypeV1::Binary,
                StlFileType::Ascii => StlFileTypeV1::Ascii,
            }
        }
    }

    /// Persistent STL export command options.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StlExportOptionsV1 {
        pub tolerance: f64,
        pub max_angle_deg: Option<f64>,
        pub max_aspect_ratio: Option<f64>,
        pub min_edge_length: Option<f64>,
        pub max_edge_length: Option<f64>,
        pub file_type: StlFileTypeV1,
        pub export_open_objects: bool,
        pub units_label: String,
    }

    impl Default for StlExportOptionsV1 {
        fn default() -> Self {
            let pure = StlExportOptions::default();
            Self {
                tolerance: pure.tolerance,
                max_angle_deg: pure.max_angle_deg,
                max_aspect_ratio: pure.max_aspect_ratio,
                min_edge_length: pure.min_edge_length,
                max_edge_length: pure.max_edge_length,
                file_type: pure.file_type.into(),
                export_open_objects: pure.export_open_objects,
                units_label: pure.units_label,
            }
        }
    }

    impl StlExportOptionsV1 {
        fn to_pure(&self) -> StlExportOptions {
            StlExportOptions {
                tolerance: self.tolerance,
                max_angle_deg: self.max_angle_deg,
                max_aspect_ratio: self.max_aspect_ratio,
                min_edge_length: self.min_edge_length,
                max_edge_length: self.max_edge_length,
                file_type: self.file_type.into(),
                export_open_objects: self.export_open_objects,
                units_label: self.units_label.clone(),
            }
        }

        fn validate(&self, correlation: Option<CorrelationV1>) -> Result<(), ErrorV1> {
            let scalars = [
                Some(self.tolerance),
                self.max_angle_deg,
                self.max_aspect_ratio,
                self.min_edge_length,
                self.max_edge_length,
            ];
            for s in scalars.into_iter().flatten() {
                if !s.is_finite() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        correlation,
                        FamilyFieldV1::Option,
                        "STLExport: option value must be finite",
                        false,
                    ));
                }
            }
            self.to_pure().validate().map_err(|e| {
                ErrorV1::new(
                    ErrorCodeV1::InvalidOption,
                    correlation,
                    FamilyFieldV1::Option,
                    &e.to_string(),
                    false,
                )
            })
        }
    }

    /// One exportable exact object plus optional coarse viewport display proxy.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ExportObjectInputV1 {
        pub operand: OperandRefV1,
        pub name: String,
        pub geometry: ExactGeometry,
        pub viewport_mesh: Option<TriangleMesh>,
    }

    /// Family half of the initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: StlExportOperationV1,
        pub objects: Vec<ExportObjectInputV1>,
        pub options: StlExportOptionsV1,
    }

    /// Complete initial snapshot validated before creating a session.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed answers accepted by `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        SelectObjects(Vec<ExportObjectInputV1>),
        SetTolerance(f64),
        SetMaxAngleDeg(Option<f64>),
        SetMaxAspectRatio(Option<f64>),
        SetMinEdgeLength(Option<f64>),
        SetMaxEdgeLength(Option<f64>),
        SetFileType(StlFileTypeV1),
        SetExportOpenObjects(bool),
        SetUnitsLabel(String),
        ConfirmExport,
        ExportAnyway,
        Text(String),
    }

    /// One bounded event.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: ParsedInputV1,
    }

    /// Actions offered at a prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        ExportAnyway,
        Cancel,
    }

    /// Prompt stages of `STLExport`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectObjects,
        ConfigureOptions,
        ConfirmOpenMesh,
    }

    impl FamilyPromptV1 {
        pub fn text(self) -> &'static str {
            match self {
                Self::SelectObjects => "Select objects to export to STL:",
                Self::ConfigureOptions => {
                    "STL export options (Tolerance, MeshControls, FileType, ExportOpenObjects). Press Enter to export:"
                }
                Self::ConfirmOpenMesh => {
                    "One or more meshes are open (not watertight). Export anyway?"
                }
            }
        }
    }

    /// Undo intent: `STLExport` is read-only on document objects.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
    }

    /// Immutable export plan emitted on `Ready`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectIdV1>,
        pub history_intent: HistoryIntentV1,
        pub stl_bytes: Vec<u8>,
        pub header_comment: String,
        pub units_label: String,
        pub file_type: StlFileTypeV1,
        pub total_triangles: usize,
        pub object_reports: Vec<ObjectMeshReport>,
        pub has_open_meshes: bool,
        pub total_open_edge_count: usize,
        pub total_non_manifold_edge_count: usize,
        pub persisted_options: StlExportOptionsV1,
    }

    /// Typed outcome of one session step.
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
            actions: Vec<ActionV1>,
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

    /// One step reply.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        SelectObjects,
        ConfigureOptions,
        ConfirmOpenMesh,
        Closed,
    }

    /// One independent `STLExport` session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        objects: Vec<ExportObjectInputV1>,
        options: StlExportOptionsV1,
        pending_plan: Option<StlExportPlan>,
        prepared_revision: Option<u64>,
        stage: StageV1,
    }

    impl Session {
        /// Validate initial snapshot and begin at `SelectObjects` or `ConfigureOptions`.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let initial_stage = if input.family.objects.is_empty() {
                StageV1::SelectObjects
            } else {
                StageV1::ConfigureOptions
            };
            let initial_prompt = match initial_stage {
                StageV1::SelectObjects => FamilyPromptV1::SelectObjects,
                StageV1::ConfigureOptions => FamilyPromptV1::ConfigureOptions,
                StageV1::ConfirmOpenMesh | StageV1::Closed => FamilyPromptV1::ConfigureOptions,
            };
            // Drop attached display proxies at admission; export uses exact geometry only.
            let mut objects = input.family.objects;
            for obj in &mut objects {
                obj.viewport_mesh = None;
            }
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                objects,
                options: input.family.options,
                pending_plan: None,
                prepared_revision: None,
                stage: initial_stage,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: initial_prompt,
                    diagnostic: None,
                    actions: Vec::new(),
                },
            };
            Ok((session, step))
        }

        /// Currently active prompt, if the session is still open.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectObjects => Some(FamilyPromptV1::SelectObjects),
                StageV1::ConfigureOptions => Some(FamilyPromptV1::ConfigureOptions),
                StageV1::ConfirmOpenMesh => Some(FamilyPromptV1::ConfirmOpenMesh),
                StageV1::Closed => None,
            }
        }

        /// True when the session has completed, been cancelled, or terminally refused.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Current persisted options in this session.
        pub fn options(&self) -> &StlExportOptionsV1 {
            &self.options
        }

        /// Last accepted correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Advance the session by one event. On `Err`, the session is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "STLExport: the session is already complete",
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "STLExport: unsupported event schema version",
                    false,
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;

            let correlation = event.correlation;
            let mut next = self.clone();
            next.correlation = correlation;
            next.revision = correlation.document_revision;

            let outcome = next.feed_parsed(event.value)?;
            match &outcome {
                StepOutcomeV1::Ready { .. }
                | StepOutcomeV1::Cancelled
                | StepOutcomeV1::Refused { terminal: true, .. } => {
                    next.stage = StageV1::Closed;
                    next.pending_plan = None;
                }
                StepOutcomeV1::AwaitInput { .. }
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

        fn admit(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "STLExport: event belongs to another session or document",
                    false,
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "STLExport: document revision is stale",
                    false,
                ));
            }
            if correlation.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "STLExport: request_id is nil",
                    false,
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "STLExport: duplicate request_id",
                    false,
                ));
            }
            let expected = self.correlation.request_id.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "STLExport: request_id overflow",
                    false,
                )
            })?;
            if correlation.request_id != expected {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "STLExport: out-of-order request_id",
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
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::ConfigureOptions);
            let actions = if prompt == FamilyPromptV1::ConfirmOpenMesh {
                vec![ActionV1::ExportAnyway, ActionV1::Cancel]
            } else {
                Vec::new()
            };
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions,
            }
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::Closed => Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "STLExport: session is closed",
                    false,
                )),
                StageV1::ConfirmOpenMesh => self.handle_confirm_open_mesh(input),
                StageV1::SelectObjects | StageV1::ConfigureOptions => {
                    self.handle_select_or_configure(input)
                }
            }
        }

        fn handle_confirm_open_mesh(
            &mut self,
            input: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let normalized = match input {
                ParsedInputV1::ExportAnyway => Some(true),
                ParsedInputV1::Cancel | ParsedInputV1::Enter => Some(false),
                ParsedInputV1::Text(ref text) => {
                    let trimmed = text.trim();
                    if trimmed.eq_ignore_ascii_case("ExportAnyway")
                        || trimmed.eq_ignore_ascii_case("Yes")
                    {
                        Some(true)
                    } else if trimmed.eq_ignore_ascii_case("Cancel")
                        || trimmed.eq_ignore_ascii_case("No")
                    {
                        Some(false)
                    } else {
                        None
                    }
                }
                _ => None,
            };

            match normalized {
                Some(true) => {
                    if self.prepared_revision != Some(self.revision) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::StaleRevision,
                            Some(self.correlation),
                            FamilyFieldV1::DocumentRevision,
                            "STLExport: document revision changed while open-mesh warning was pending",
                            false,
                        ));
                    }
                    let plan = self.pending_plan.take().ok_or_else(|| {
                        ErrorV1::new(
                            ErrorCodeV1::InvalidGeometry,
                            Some(self.correlation),
                            FamilyFieldV1::Plan,
                            "STLExport: missing prepared plan at ConfirmOpenMesh",
                            false,
                        )
                    })?;
                    self.prepared_revision = None;
                    self.finalize_plan(plan)
                }
                Some(false) => {
                    self.pending_plan = None;
                    self.prepared_revision = None;
                    Ok(StepOutcomeV1::Cancelled)
                }
                None => Ok(self.retry(
                    ErrorCodeV1::InvalidOption,
                    FamilyFieldV1::OpenMesh,
                    "STLExport: choose ExportAnyway or Cancel for open meshes",
                )),
            }
        }

        fn handle_select_or_configure(
            &mut self,
            input: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => {
                    if self.stage == StageV1::SelectObjects {
                        if self.objects.is_empty() {
                            return Ok(StepOutcomeV1::Cancelled);
                        }
                        self.stage = StageV1::ConfigureOptions;
                        return Ok(StepOutcomeV1::AwaitInput {
                            prompt: FamilyPromptV1::ConfigureOptions,
                            diagnostic: None,
                            actions: Vec::new(),
                        });
                    }
                    self.prepare_and_maybe_emit()
                }
                ParsedInputV1::ConfirmExport => {
                    if self.objects.is_empty() {
                        return Ok(self.retry(
                            ErrorCodeV1::EmptySelection,
                            FamilyFieldV1::Objects,
                            "STLExport: select at least one object before exporting",
                        ));
                    }
                    self.prepare_and_maybe_emit()
                }
                ParsedInputV1::SelectObjects(objs) => {
                    if objs.is_empty() {
                        return Ok(self.retry(
                            ErrorCodeV1::EmptySelection,
                            FamilyFieldV1::Objects,
                            "STLExport: selection cannot be empty",
                        ));
                    }
                    validate_objects(&objs, Some(self.correlation))?;
                    let mut cleaned = objs;
                    for obj in &mut cleaned {
                        obj.viewport_mesh = None;
                    }
                    self.objects = cleaned;
                    self.stage = StageV1::ConfigureOptions;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1::ConfigureOptions,
                        diagnostic: None,
                        actions: Vec::new(),
                    })
                }
                ParsedInputV1::SetTolerance(tol) => {
                    if !tol.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::Tolerance,
                            "STLExport: tolerance must be finite",
                            false,
                        ));
                    }
                    let mut candidate = self.options.clone();
                    candidate.tolerance = tol;
                    if let Err(err) = candidate.validate(Some(self.correlation)) {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::Tolerance,
                            &err.diagnostic,
                        ));
                    }
                    self.options = candidate;
                    Ok(self.await_current_prompt())
                }
                ParsedInputV1::SetMaxAngleDeg(val) => {
                    if let Some(v) = val {
                        if !v.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(self.correlation),
                                FamilyFieldV1::MaxAngleDeg,
                                "STLExport: max_angle_deg must be finite",
                                false,
                            ));
                        }
                    }
                    let mut candidate = self.options.clone();
                    candidate.max_angle_deg = val;
                    if let Err(err) = candidate.validate(Some(self.correlation)) {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::MaxAngleDeg,
                            &err.diagnostic,
                        ));
                    }
                    self.options = candidate;
                    Ok(self.await_current_prompt())
                }
                ParsedInputV1::SetMaxAspectRatio(val) => {
                    if let Some(v) = val {
                        if !v.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(self.correlation),
                                FamilyFieldV1::MaxAspectRatio,
                                "STLExport: max_aspect_ratio must be finite",
                                false,
                            ));
                        }
                    }
                    let mut candidate = self.options.clone();
                    candidate.max_aspect_ratio = val;
                    if let Err(err) = candidate.validate(Some(self.correlation)) {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::MaxAspectRatio,
                            &err.diagnostic,
                        ));
                    }
                    self.options = candidate;
                    Ok(self.await_current_prompt())
                }
                ParsedInputV1::SetMinEdgeLength(val) => {
                    if let Some(v) = val {
                        if !v.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(self.correlation),
                                FamilyFieldV1::MinEdgeLength,
                                "STLExport: min_edge_length must be finite",
                                false,
                            ));
                        }
                    }
                    let mut candidate = self.options.clone();
                    candidate.min_edge_length = val;
                    if let Err(err) = candidate.validate(Some(self.correlation)) {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::MinEdgeLength,
                            &err.diagnostic,
                        ));
                    }
                    self.options = candidate;
                    Ok(self.await_current_prompt())
                }
                ParsedInputV1::SetMaxEdgeLength(val) => {
                    if let Some(v) = val {
                        if !v.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(self.correlation),
                                FamilyFieldV1::MaxEdgeLength,
                                "STLExport: max_edge_length must be finite",
                                false,
                            ));
                        }
                    }
                    let mut candidate = self.options.clone();
                    candidate.max_edge_length = val;
                    if let Err(err) = candidate.validate(Some(self.correlation)) {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::MaxEdgeLength,
                            &err.diagnostic,
                        ));
                    }
                    self.options = candidate;
                    Ok(self.await_current_prompt())
                }
                ParsedInputV1::SetFileType(ft) => {
                    self.options.file_type = ft;
                    Ok(self.await_current_prompt())
                }
                ParsedInputV1::SetExportOpenObjects(flag) => {
                    self.options.export_open_objects = flag;
                    Ok(self.await_current_prompt())
                }
                ParsedInputV1::SetUnitsLabel(label) => {
                    let mut candidate = self.options.clone();
                    candidate.units_label = label;
                    if let Err(err) = candidate.validate(Some(self.correlation)) {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::UnitsLabel,
                            &err.diagnostic,
                        ));
                    }
                    self.options = candidate;
                    Ok(self.await_current_prompt())
                }
                ParsedInputV1::ExportAnyway => Ok(self.retry(
                    ErrorCodeV1::InvalidOption,
                    FamilyFieldV1::Option,
                    "STLExport: ExportAnyway is only valid at the open-mesh prompt",
                )),
                ParsedInputV1::Text(text) => self.handle_option_text(&text),
            }
        }

        fn handle_option_text(&mut self, text: &str) -> Result<StepOutcomeV1, ErrorV1> {
            let trimmed = text.trim();
            if trimmed.eq_ignore_ascii_case("Binary")
                || trimmed.eq_ignore_ascii_case("FileType=Binary")
            {
                self.options.file_type = StlFileTypeV1::Binary;
                return Ok(self.await_current_prompt());
            }
            if trimmed.eq_ignore_ascii_case("Ascii")
                || trimmed.eq_ignore_ascii_case("FileType=Ascii")
            {
                self.options.file_type = StlFileTypeV1::Ascii;
                return Ok(self.await_current_prompt());
            }
            if trimmed.eq_ignore_ascii_case("ExportOpenObjects=Yes")
                || trimmed.eq_ignore_ascii_case("ExportOpenObjects=True")
            {
                self.options.export_open_objects = true;
                return Ok(self.await_current_prompt());
            }
            if trimmed.eq_ignore_ascii_case("ExportOpenObjects=No")
                || trimmed.eq_ignore_ascii_case("ExportOpenObjects=False")
            {
                self.options.export_open_objects = false;
                return Ok(self.await_current_prompt());
            }
            Ok(self.retry(
                ErrorCodeV1::InvalidOption,
                FamilyFieldV1::Text,
                "STLExport: unrecognized option keyword",
            ))
        }

        fn await_current_prompt(&self) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: self.prompt().unwrap_or(FamilyPromptV1::ConfigureOptions),
                diagnostic: None,
                actions: Vec::new(),
            }
        }

        fn prepare_and_maybe_emit(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            let pure_objects: Vec<ExportObject> = self
                .objects
                .iter()
                .map(|obj| ExportObject {
                    name: obj.name.clone(),
                    geometry: obj.geometry.clone(),
                    viewport_mesh: obj.viewport_mesh.clone(),
                })
                .collect();
            let pure_opts = self.options.to_pure();
            let plan = match stl_export::prepare_export(&pure_objects, &pure_opts) {
                Ok(p) => p,
                Err(err) => {
                    return Ok(StepOutcomeV1::Refused {
                        error: map_pure_error(&err, Some(self.correlation)),
                        terminal: true,
                    });
                }
            };

            if plan.has_open_meshes && !self.options.export_open_objects {
                let warn_msg = format_open_mesh_warning(&plan);
                self.pending_plan = Some(plan);
                self.prepared_revision = Some(self.revision);
                self.stage = StageV1::ConfirmOpenMesh;
                return Ok(StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::ConfirmOpenMesh,
                    diagnostic: Some(ErrorV1::new(
                        ErrorCodeV1::OpenMeshWarning,
                        Some(self.correlation),
                        FamilyFieldV1::OpenMesh,
                        &warn_msg,
                        true,
                    )),
                    actions: vec![ActionV1::ExportAnyway, ActionV1::Cancel],
                });
            }

            self.finalize_plan(plan)
        }

        fn finalize_plan(&self, plan: StlExportPlan) -> Result<StepOutcomeV1, ErrorV1> {
            let encoded = match plan.encode() {
                Ok(res) => res,
                Err(err) => {
                    return Ok(StepOutcomeV1::Refused {
                        error: map_pure_error(&err, Some(self.correlation)),
                        terminal: true,
                    });
                }
            };
            let expected_operands: Vec<OperandRefV1> =
                self.objects.iter().map(|o| o.operand.clone()).collect();
            Ok(StepOutcomeV1::Ready {
                plan: PlanV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: self.correlation,
                    expected_operands,
                    consume_ids: Vec::new(),
                    history_intent: HistoryIntentV1::NoNewRecord,
                    stl_bytes: encoded.stl_bytes,
                    header_comment: encoded.header_comment,
                    units_label: encoded.units_label,
                    file_type: encoded.file_type.into(),
                    total_triangles: encoded.total_triangles,
                    object_reports: encoded.object_reports,
                    has_open_meshes: encoded.has_open_meshes,
                    total_open_edge_count: encoded.total_open_edge_count,
                    total_non_manifold_edge_count: encoded.total_non_manifold_edge_count,
                    persisted_options: self.options.clone(),
                },
            })
        }
    }

    fn format_open_mesh_warning(plan: &StlExportPlan) -> String {
        let prefix = format!(
            "Open mesh warning: {} open edge(s), {} non-manifold edge(s) on [",
            plan.total_open_edge_count, plan.total_non_manifold_edge_count
        );
        let suffix = "]. Choose ExportAnyway or Cancel.";
        let names = plan.open_object_names();
        let total = names.len();
        let mut body = String::new();
        let mut shown = 0usize;
        // Reserve generous room for prefix, suffix, and ", ... (+N more)".
        let max_body = MAX_TEXT_BYTES.saturating_sub(prefix.len() + suffix.len() + 32);
        for name in names {
            let sep = if shown == 0 { "" } else { ", " };
            let candidate_len = body.len() + sep.len() + name.len();
            if candidate_len > max_body {
                break;
            }
            body.push_str(sep);
            body.push_str(name);
            shown += 1;
        }
        let omitted = total.saturating_sub(shown);
        if omitted > 0 {
            if shown > 0 {
                body.push_str(", ");
            }
            body.push_str(&format!("... (+{omitted} more)"));
        }
        let mut msg = format!("{prefix}{body}{suffix}");
        if msg.len() > MAX_TEXT_BYTES {
            msg.truncate(MAX_TEXT_BYTES);
            while !msg.is_char_boundary(msg.len()) {
                msg.pop();
            }
        }
        msg
    }

    fn map_pure_error(err: &StlExportError, correlation: Option<CorrelationV1>) -> ErrorV1 {
        let (code, field) = match err {
            StlExportError::InvalidOptions(_) => {
                (ErrorCodeV1::InvalidOption, FamilyFieldV1::Option)
            }
            StlExportError::InvalidGeometry(_) | StlExportError::UnsupportedSurfaceRecord => {
                (ErrorCodeV1::InvalidGeometry, FamilyFieldV1::Objects)
            }
            StlExportError::EmptySelection => (ErrorCodeV1::EmptySelection, FamilyFieldV1::Objects),
            StlExportError::OpenObjectsDisallowed { .. } => {
                (ErrorCodeV1::OpenMeshWarning, FamilyFieldV1::OpenMesh)
            }
            StlExportError::LimitExceeded(_) => (ErrorCodeV1::LimitExceeded, FamilyFieldV1::Plan),
            StlExportError::EncodeFailed(_) | StlExportError::DecodeFailed(_) => {
                (ErrorCodeV1::InvalidGeometry, FamilyFieldV1::Plan)
            }
        };
        ErrorV1::new(code, correlation, field, &err.to_string(), false)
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
                "STLExport: correlation identity is nil",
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
                "STLExport: operand object_id is nil",
                false,
            ));
        }
        if let Some(comp) = &operand.component {
            if comp.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operand,
                    "STLExport: component owner_id is nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn mesh_payload_bytes(mesh: &TriangleMesh) -> Option<usize> {
        let v_bytes = mesh
            .vertices
            .len()
            .checked_mul(std::mem::size_of::<[f64; 3]>())?;
        let t_bytes = mesh
            .triangles
            .len()
            .checked_mul(std::mem::size_of::<[u32; 3]>())?;
        v_bytes.checked_add(t_bytes)
    }

    fn geometry_payload_bytes(geom: &ExactGeometry) -> Option<usize> {
        match geom {
            ExactGeometry::Sphere { .. }
            | ExactGeometry::Box { .. }
            | ExactGeometry::Cylinder { .. }
            | ExactGeometry::PlanePatch { .. } => Some(0),
            ExactGeometry::NurbsSurface {
                knots_u,
                knots_v,
                cvs,
                ..
            } => {
                let ku = knots_u.len().checked_mul(std::mem::size_of::<f64>())?;
                let kv = knots_v.len().checked_mul(std::mem::size_of::<f64>())?;
                let cv = cvs.len().checked_mul(std::mem::size_of::<f64>())?;
                ku.checked_add(kv)?.checked_add(cv)
            }
            ExactGeometry::EncodedSurfaceRecord { bytes } => Some(bytes.len()),
            ExactGeometry::DocumentMesh(mesh) => mesh_payload_bytes(mesh),
        }
    }

    fn validate_objects(
        objects: &[ExportObjectInputV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if objects.len() > MAX_EXPORT_OBJECTS || objects.len() > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::Objects,
                "STLExport: object count exceeds limit",
                false,
            ));
        }
        let mut payload_bytes = 0usize;
        for obj in objects {
            validate_operand(&obj.operand, correlation)?;
            if obj.name.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Objects,
                    "STLExport: object name exceeds MAX_TEXT_BYTES",
                    false,
                ));
            }
            let geom_bytes = geometry_payload_bytes(&obj.geometry).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Objects,
                    "STLExport: geometry payload size overflows",
                    false,
                )
            })?;
            let proxy_bytes = match &obj.viewport_mesh {
                Some(mesh) => mesh_payload_bytes(mesh).ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Objects,
                        "STLExport: viewport mesh payload size overflows",
                        false,
                    )
                })?,
                None => 0,
            };
            payload_bytes = payload_bytes
                .checked_add(obj.name.len())
                .and_then(|n| n.checked_add(geom_bytes))
                .and_then(|n| n.checked_add(proxy_bytes))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Objects,
                        "STLExport: aggregate payload overflows",
                        false,
                    )
                })?;
            if payload_bytes > MAX_PAYLOAD_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Objects,
                    "STLExport: aggregate payload exceeds MAX_PAYLOAD_BYTES",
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
                "STLExport: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.operands.len() > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::Operand,
                "STLExport: operand count exceeds limit",
                false,
            ));
        }
        for op in &input.operands {
            validate_operand(op, Some(input.correlation))?;
        }
        validate_objects(&input.family.objects, Some(input.correlation))?;
        if input.family.options.units_label.len() > MAX_UNITS_LABEL_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidOption,
                Some(input.correlation),
                FamilyFieldV1::UnitsLabel,
                "STLExport: units_label exceeds limit",
                false,
            ));
        }
        input.family.options.validate(Some(input.correlation))?;
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        match &event.value {
            ParsedInputV1::SelectObjects(objs) => validate_objects(objs, Some(event.correlation)),
            ParsedInputV1::SetUnitsLabel(s) | ParsedInputV1::Text(s) => {
                if s.len() > MAX_TEXT_BYTES {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(event.correlation),
                        FamilyFieldV1::Text,
                        "STLExport: text input exceeds MAX_TEXT_BYTES",
                        false,
                    ));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
