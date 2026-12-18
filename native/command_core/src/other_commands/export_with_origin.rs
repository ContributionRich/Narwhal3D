//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline V1 command-state and planning foundation for `ExportWithOrigin` (#968).
//!
//! Exports selected objects so that a picked base point (Enter = world origin
//! `[0, 0, 0]`) and the current CPlane orientation become the world origin of
//! the exported file, without mutating the live document or creating Undo records.
//!
//! # Honest Activation Boundary
//!
//! This module is an offline Rust library contract under
//! `other_commands::export_with_origin::v1`. It does not register a production
//! `CommandId` or `NATIVE` catalog entry, add C ABI exports, modify `engine.rs`,
//! or touch Python files.

pub mod v1 {
    use narwhal_pure_core::export_with_origin::{
        validate_file_path_str, CPlaneOrientation, ExportError as PureExportError, ExportFormat,
        ExportOptions, ModelUnit, OriginFrameTransform, StepSchema, DEFAULT_MESH_ANGLE_DEG,
        DEFAULT_MESH_TOLERANCE, MAX_PATH_BYTES,
    };

    /// Required V1 schema version for every record in this module.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/component lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances (read-only export mutates 0 objects).
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum UTF-8 bytes in any single text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;

    /// 3D point in model units.
    pub type Point3 = [f64; 3];
    /// Stable non-nil 16-byte object identity.
    pub type ObjectIdV1 = [u8; 16];
    /// Row-major 4x4 rigid transform matrix mapping world space to export origin space.
    pub type Mat4 = [f64; 16];

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Stable component reference preserving owner identity and revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable operand reference at an exact document revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane frame.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        /// World XY construction plane.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0, 0.0, 0.0],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        /// True when every coordinate is finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }

        /// Convert to `narwhal_pure_core::export_with_origin::CPlaneOrientation`.
        pub fn to_pure_cplane(self) -> CPlaneOrientation {
            CPlaneOrientation {
                origin: self.origin,
                x_axis: self.x_axis,
                y_axis: self.y_axis,
                z_axis: self.z_axis,
            }
        }
    }

    /// Session-local correlation header for one event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Structured typed error codes.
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
        DegenerateCPlane,
        NonOrthogonalCPlane,
        LeftHandedCPlane,
        InvalidFilePath,
        UnsupportedFormat,
        InvalidOptionValue,
        NonAnalyticGeometry,
        ExportFailed,
    }

    /// Typed field identifier for diagnostics.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        RequestId,
        DocumentRevision,
        Operand,
        Selection,
        CPlane,
        BasePoint,
        FilePath,
        Option,
        Text,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Family,
    }

    /// Typed bounded error.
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

        /// Structural validation of an error record.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "ExportWithOrigin: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "ExportWithOrigin: error diagnostic exceeds text limit",
                    false,
                ));
            }
            if let Some(corr) = self.correlation {
                validate_identity(&corr)?;
            }
            Ok(())
        }
    }

    /// Supported export file format.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExportFormatV1 {
        Step,
        OpenNurbs3dm,
        Iges,
        Obj,
        Stl,
    }

    impl ExportFormatV1 {
        pub fn to_pure(self) -> ExportFormat {
            match self {
                Self::Step => ExportFormat::Step,
                Self::OpenNurbs3dm => ExportFormat::OpenNurbs3dm,
                Self::Iges => ExportFormat::Iges,
                Self::Obj => ExportFormat::Obj,
                Self::Stl => ExportFormat::Stl,
            }
        }

        pub fn from_pure(fmt: ExportFormat) -> Self {
            match fmt {
                ExportFormat::Step => Self::Step,
                ExportFormat::OpenNurbs3dm => Self::OpenNurbs3dm,
                ExportFormat::Iges => Self::Iges,
                ExportFormat::Obj => Self::Obj,
                ExportFormat::Stl => Self::Stl,
            }
        }
    }

    /// STEP application protocol schema.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum StepSchemaV1 {
        Ap214,
        Ap203,
    }

    impl StepSchemaV1 {
        pub fn to_pure(self) -> StepSchema {
            match self {
                Self::Ap214 => StepSchema::Ap214,
                Self::Ap203 => StepSchema::Ap203,
            }
        }
    }

    /// Document unit system.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ModelUnitV1 {
        Millimeters,
        Centimeters,
        Meters,
        Inches,
        Feet,
    }

    impl ModelUnitV1 {
        pub fn to_pure(self) -> ModelUnit {
            match self {
                Self::Millimeters => ModelUnit::Millimeters,
                Self::Centimeters => ModelUnit::Centimeters,
                Self::Meters => ModelUnit::Meters,
                Self::Inches => ModelUnit::Inches,
                Self::Feet => ModelUnit::Feet,
            }
        }
    }

    /// Persistent `ExportWithOrigin` options.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct ExportWithOriginOptionsV1 {
        pub format: ExportFormatV1,
        pub step_schema: StepSchemaV1,
        pub unit: ModelUnitV1,
        pub mesh_tolerance: f64,
        pub mesh_angle_deg: f64,
        pub binary_stl: bool,
        pub save_small: bool,
        pub save_textures: bool,
    }

    impl Default for ExportWithOriginOptionsV1 {
        fn default() -> Self {
            Self {
                format: ExportFormatV1::Step,
                step_schema: StepSchemaV1::Ap214,
                unit: ModelUnitV1::Millimeters,
                mesh_tolerance: DEFAULT_MESH_TOLERANCE,
                mesh_angle_deg: DEFAULT_MESH_ANGLE_DEG,
                binary_stl: true,
                save_small: false,
                save_textures: false,
            }
        }
    }

    impl ExportWithOriginOptionsV1 {
        /// Convert to `narwhal_pure_core::export_with_origin::ExportOptions`.
        pub fn to_pure(self) -> ExportOptions {
            ExportOptions {
                format: self.format.to_pure(),
                step_schema: self.step_schema.to_pure(),
                unit: self.unit.to_pure(),
                mesh_tolerance: self.mesh_tolerance,
                mesh_angle_deg: self.mesh_angle_deg,
                binary_stl: self.binary_stl,
                save_small: self.save_small,
                save_textures: self.save_textures,
            }
        }

        /// Validate option fields.
        pub fn validate(&self, correlation: Option<CorrelationV1>) -> Result<(), ErrorV1> {
            if !self.mesh_tolerance.is_finite() || !self.mesh_angle_deg.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    correlation,
                    FamilyFieldV1::Option,
                    "ExportWithOrigin: mesh option must be finite",
                    false,
                ));
            }
            if self.mesh_tolerance <= 0.0
                || self.mesh_angle_deg <= 0.0
                || self.mesh_angle_deg >= 180.0
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidOptionValue,
                    correlation,
                    FamilyFieldV1::Option,
                    "ExportWithOrigin: mesh tolerance must be > 0 and angle in (0, 180)",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Persistent option store shared across consecutive `ExportWithOrigin` sessions.
    #[derive(Clone, Copy, Debug, PartialEq, Default)]
    pub struct PersistentOptionsStoreV1 {
        pub options: ExportWithOriginOptionsV1,
    }

    impl PersistentOptionsStoreV1 {
        /// Update stored options from an active, cancelled, or completed session.
        pub fn record_from(&mut self, session: &Session) {
            self.options = session.options();
        }
    }

    /// Explicit option mutation input.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum ExportOptionUpdateV1 {
        Format(ExportFormatV1),
        StepSchema(StepSchemaV1),
        Unit(ModelUnitV1),
        MeshTolerance(f64),
        MeshAngleDeg(f64),
        BinaryStl(bool),
        SaveSmall(bool),
        SaveTextures(bool),
    }

    /// Operation identifier for this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExportWithOriginOperationV1 {
        ExportWithOrigin,
    }

    /// Family half of the initial session snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: ExportWithOriginOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: ExportWithOriginOptionsV1,
    }

    /// Complete initial snapshot for `Session::begin`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed user answer fed into `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Select(Vec<OperandRefV1>),
        Point(Point3),
        BasePoint(Point3),
        FilePath(String),
        Text(String),
        Option(ExportOptionUpdateV1),
    }

    /// Typed service refusal.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Service request kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ExportSnapshot,
    }

    /// Outstanding service request identity.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Request emitted to execute the read-only export snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ExportSnapshot {
            operands: Vec<OperandRefV1>,
            base_point: Point3,
            cplane: CPlaneFrameV1,
            origin_matrix: Mat4,
            file_path: String,
            options: ExportWithOriginOptionsV1,
        },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ExportSnapshot { .. } => FamilyServiceKindV1::ExportSnapshot,
            }
        }
    }

    /// Versioned service request envelope.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Typed service reply payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        ExportCompleted {
            bytes_written: usize,
            object_count: usize,
            analytic_solid_count: usize,
            verified_from_master: bool,
        },
        NamedRefusal(NamedRefusal),
    }

    /// Versioned service reply envelope.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// One event fed into `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// Versioned event envelope.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Declared session actions (none).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

    /// Active prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectObjects,
        BasePoint,
        FilePath,
    }

    impl FamilyPromptV1 {
        /// Prompt label shown to the user.
        pub fn text(self) -> &'static str {
            match self {
                Self::SelectObjects => "Select objects to export:",
                Self::BasePoint => "Base point <0,0,0>:",
                Self::FilePath => "Export file path:",
            }
        }
    }

    /// Why an accepted event produced no change (unused here).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Outcome of one session step.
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

    /// Versioned reply step.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Undo history intent: `ExportWithOrigin` never mutates the document and
    /// creates zero Undo records (`NoNewRecord`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
    }

    /// Family-specific plan payload for a completed read-only export snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        ExportWithOrigin {
            base_point: Point3,
            cplane: CPlaneFrameV1,
            origin_matrix: Mat4,
            file_path: String,
            options: ExportWithOriginOptionsV1,
            bytes_written: usize,
            object_count: usize,
            analytic_solid_count: usize,
            read_only_snapshot: bool,
            history_mutated: bool,
        },
    }

    /// Immutable execution plan emitted upon service completion.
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
        /// Structural, version, identity, bound, and read-only invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "ExportWithOrigin: unsupported plan schema version",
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
                    "ExportWithOrigin: operand record count overflows",
                    false,
                )
            })?;
            if operands > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "ExportWithOrigin: plan exceeds record limit",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "ExportWithOrigin: read-only export cannot consume live document objects",
                    false,
                ));
            }
            if self.expected_operands.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::EmptySelection,
                    correlation,
                    FamilyFieldV1::Operand,
                    "ExportWithOrigin: plan requires at least one selected operand",
                    false,
                ));
            }
            for op in &self.expected_operands {
                validate_operand(op)?;
            }
            match self.history_intent {
                HistoryIntentV1::NoNewRecord => {}
            }
            match &self.family {
                FamilyPlanV1::ExportWithOrigin {
                    base_point,
                    cplane,
                    origin_matrix,
                    file_path,
                    options,
                    bytes_written,
                    object_count,
                    analytic_solid_count: _,
                    read_only_snapshot,
                    history_mutated,
                } => {
                    if !base_point.iter().all(|v| v.is_finite())
                        || !cplane.is_finite()
                        || !origin_matrix.iter().all(|v| v.is_finite())
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Plan,
                            "ExportWithOrigin: plan contains non-finite transform values",
                            false,
                        ));
                    }
                    validate_cplane(*base_point, *cplane, correlation)?;
                    validate_file_path_str(file_path).map_err(|_| {
                        ErrorV1::new(
                            ErrorCodeV1::InvalidFilePath,
                            correlation,
                            FamilyFieldV1::FilePath,
                            "ExportWithOrigin: invalid file path in plan",
                            false,
                        )
                    })?;
                    options.validate(correlation)?;
                    if *bytes_written == 0 || *object_count != self.expected_operands.len() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            correlation,
                            FamilyFieldV1::Plan,
                            "ExportWithOrigin: inconsistent export count or empty output",
                            false,
                        ));
                    }
                    if !*read_only_snapshot || *history_mutated {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            correlation,
                            FamilyFieldV1::HistoryIntent,
                            "ExportWithOrigin: export must remain read-only with zero history mutations",
                            false,
                        ));
                    }
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        SelectObjects,
        BasePoint,
        FilePath,
        Service,
        Closed,
    }

    /// Independent V1 `ExportWithOrigin` command session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        cplane: CPlaneFrameV1,
        operands: Vec<OperandRefV1>,
        options: ExportWithOriginOptionsV1,
        base_point: Option<Point3>,
        file_path: Option<String>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate initial snapshot and begin at `BasePoint` (if operands were
        /// preselected) or `SelectObjects` (if no operands were preselected).
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let start_stage = if input.operands.is_empty() {
                StageV1::SelectObjects
            } else {
                StageV1::BasePoint
            };
            let start_prompt = match start_stage {
                StageV1::SelectObjects => FamilyPromptV1::SelectObjects,
                StageV1::BasePoint => FamilyPromptV1::BasePoint,
                StageV1::FilePath | StageV1::Service | StageV1::Closed => FamilyPromptV1::BasePoint,
            };
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                cplane: input.family.cplane,
                operands: input.operands,
                options: input.family.options,
                base_point: None,
                file_path: None,
                stage: start_stage,
                pending: None,
                next_service_id: 1,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: start_prompt,
                    diagnostic: None,
                    actions: Vec::new(),
                },
            };
            Ok((session, step))
        }

        /// Begin a session seeded from a `PersistentOptionsStoreV1`.
        pub fn begin_with_store(
            mut input: InputV1,
            store: &PersistentOptionsStoreV1,
        ) -> Result<(Self, StepV1), ErrorV1> {
            input.family.options = store.options;
            Self::begin(input)
        }

        /// Current prompt, if waiting for user input.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectObjects => Some(FamilyPromptV1::SelectObjects),
                StageV1::BasePoint => Some(FamilyPromptV1::BasePoint),
                StageV1::FilePath => Some(FamilyPromptV1::FilePath),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// True once the session has completed, refused terminally, or cancelled.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Current persistent export options on this session.
        pub fn options(&self) -> ExportWithOriginOptionsV1 {
            self.options
        }

        /// Selected operands captured by this session.
        pub fn operands(&self) -> &[OperandRefV1] {
            &self.operands
        }

        /// Picked base point, if already provided (or defaulted via Enter).
        pub fn base_point(&self) -> Option<Point3> {
            self.base_point
        }

        /// Outstanding service request, if awaiting service execution.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Advance the session by one event. On `Err`, session state and request watermark are unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "ExportWithOrigin: session is already closed",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "ExportWithOrigin: unsupported event schema version",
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

        fn retry(
            &self,
            prompt: FamilyPromptV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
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
                    "ExportWithOrigin: event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "ExportWithOrigin: document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "ExportWithOrigin: request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "ExportWithOrigin: duplicate request id",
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
                    "ExportWithOrigin: requests must be consecutive",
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
                        "ExportWithOrigin: a service reply is required",
                    )),
                };
            }

            let current_prompt = match self.stage {
                StageV1::SelectObjects => FamilyPromptV1::SelectObjects,
                StageV1::BasePoint => FamilyPromptV1::BasePoint,
                StageV1::FilePath => FamilyPromptV1::FilePath,
                StageV1::Service | StageV1::Closed => {
                    return Err(self.error(
                        ErrorCodeV1::AlreadyComplete,
                        Some(self.correlation),
                        FamilyFieldV1::Family,
                        "ExportWithOrigin: session is closed",
                    ));
                }
            };

            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => self.handle_enter(current_prompt),
                ParsedInputV1::Option(update) => self.apply_option_update(current_prompt, update),
                ParsedInputV1::Select(operands) => {
                    if self.stage != StageV1::SelectObjects {
                        return Ok(self.retry(
                            current_prompt,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Selection,
                            "ExportWithOrigin: selection is already set",
                        ));
                    }
                    if operands.is_empty() {
                        return Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::EmptySelection,
                                Some(self.correlation),
                                FamilyFieldV1::Selection,
                                "ExportWithOrigin: empty selection -- nothing to export",
                                false,
                            ),
                            terminal: true,
                        });
                    }
                    self.operands = operands;
                    self.stage = StageV1::BasePoint;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1::BasePoint,
                        diagnostic: None,
                        actions: Vec::new(),
                    })
                }
                ParsedInputV1::Point(pt) | ParsedInputV1::BasePoint(pt) => {
                    if self.stage != StageV1::BasePoint {
                        return Ok(self.retry(
                            current_prompt,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::BasePoint,
                            "ExportWithOrigin: point input is only accepted at the base point prompt",
                        ));
                    }
                    self.accept_base_point(pt)
                }
                ParsedInputV1::FilePath(path) => {
                    if self.stage != StageV1::FilePath {
                        return Ok(self.retry(
                            current_prompt,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::FilePath,
                            "ExportWithOrigin: file path is only accepted at the file path prompt",
                        ));
                    }
                    self.accept_file_path(path)
                }
                ParsedInputV1::Text(text) => {
                    if let Some(update_res) = parse_option_directive(&text) {
                        return match update_res {
                            Ok(update) => self.apply_option_update(current_prompt, update),
                            Err(msg) => Ok(self.retry(
                                current_prompt,
                                ErrorCodeV1::InvalidOptionValue,
                                FamilyFieldV1::Option,
                                msg,
                            )),
                        };
                    }
                    if self.stage == StageV1::FilePath {
                        self.accept_file_path(text)
                    } else {
                        Ok(self.retry(
                            current_prompt,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Text,
                            "ExportWithOrigin: unrecognized text option at this prompt",
                        ))
                    }
                }
            }
        }

        fn handle_enter(
            &mut self,
            current_prompt: FamilyPromptV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::SelectObjects => Ok(StepOutcomeV1::Cancelled),
                StageV1::BasePoint => self.accept_base_point([0.0, 0.0, 0.0]),
                StageV1::FilePath => Ok(StepOutcomeV1::Cancelled),
                StageV1::Service | StageV1::Closed => Ok(self.retry(
                    current_prompt,
                    ErrorCodeV1::AlreadyComplete,
                    FamilyFieldV1::Family,
                    "ExportWithOrigin: session is closed",
                )),
            }
        }

        fn apply_option_update(
            &mut self,
            current_prompt: FamilyPromptV1,
            update: ExportOptionUpdateV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let mut next_opts = self.options;
            match update {
                ExportOptionUpdateV1::Format(f) => next_opts.format = f,
                ExportOptionUpdateV1::StepSchema(s) => next_opts.step_schema = s,
                ExportOptionUpdateV1::Unit(u) => next_opts.unit = u,
                ExportOptionUpdateV1::MeshTolerance(tol) => {
                    if !tol.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::Option,
                            "ExportWithOrigin: mesh tolerance is not finite",
                        ));
                    }
                    if tol <= 0.0 {
                        return Ok(self.retry(
                            current_prompt,
                            ErrorCodeV1::InvalidOptionValue,
                            FamilyFieldV1::Option,
                            "ExportWithOrigin: mesh tolerance must be positive",
                        ));
                    }
                    next_opts.mesh_tolerance = tol;
                }
                ExportOptionUpdateV1::MeshAngleDeg(ang) => {
                    if !ang.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::Option,
                            "ExportWithOrigin: mesh angle is not finite",
                        ));
                    }
                    if ang <= 0.0 || ang >= 180.0 {
                        return Ok(self.retry(
                            current_prompt,
                            ErrorCodeV1::InvalidOptionValue,
                            FamilyFieldV1::Option,
                            "ExportWithOrigin: mesh angle must be in (0, 180) degrees",
                        ));
                    }
                    next_opts.mesh_angle_deg = ang;
                }
                ExportOptionUpdateV1::BinaryStl(b) => next_opts.binary_stl = b,
                ExportOptionUpdateV1::SaveSmall(b) => next_opts.save_small = b,
                ExportOptionUpdateV1::SaveTextures(b) => next_opts.save_textures = b,
            }
            self.options = next_opts;
            Ok(StepOutcomeV1::AwaitInput {
                prompt: current_prompt,
                diagnostic: None,
                actions: Vec::new(),
            })
        }

        fn accept_base_point(&mut self, pt: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            if !pt.iter().all(|v| v.is_finite()) {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::BasePoint,
                    "ExportWithOrigin: base point is not finite",
                ));
            }
            self.base_point = Some(pt);
            self.stage = StageV1::FilePath;
            Ok(StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::FilePath,
                diagnostic: None,
                actions: Vec::new(),
            })
        }

        fn accept_file_path(&mut self, path: String) -> Result<StepOutcomeV1, ErrorV1> {
            if self.operands.is_empty() {
                return Ok(StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::EmptySelection,
                        Some(self.correlation),
                        FamilyFieldV1::Selection,
                        "ExportWithOrigin: no objects selected",
                        false,
                    ),
                    terminal: true,
                });
            }
            let Some(base_point) = self.base_point else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::BasePoint,
                    "ExportWithOrigin: base point is missing",
                ));
            };
            if path.len() > MAX_PATH_BYTES {
                return Ok(self.retry(
                    FamilyPromptV1::FilePath,
                    ErrorCodeV1::InvalidFilePath,
                    FamilyFieldV1::FilePath,
                    "ExportWithOrigin: file path exceeds length limit",
                ));
            }
            let trimmed = match validate_file_path_str(&path) {
                Ok(t) => t.to_owned(),
                Err(_) => {
                    return Ok(self.retry(
                        FamilyPromptV1::FilePath,
                        ErrorCodeV1::InvalidFilePath,
                        FamilyFieldV1::FilePath,
                        "ExportWithOrigin: invalid or empty file path",
                    ));
                }
            };
            let resolved_fmt = match ExportFormat::from_extension(&trimmed) {
                Ok(fmt) => ExportFormatV1::from_pure(fmt),
                Err(PureExportError::UnsupportedExtension) => {
                    return Ok(self.retry(
                        FamilyPromptV1::FilePath,
                        ErrorCodeV1::UnsupportedFormat,
                        FamilyFieldV1::FilePath,
                        "ExportWithOrigin: unsupported export file extension",
                    ));
                }
                Err(_) => {
                    return Ok(self.retry(
                        FamilyPromptV1::FilePath,
                        ErrorCodeV1::InvalidFilePath,
                        FamilyFieldV1::FilePath,
                        "ExportWithOrigin: invalid file path",
                    ));
                }
            };
            self.options.format = resolved_fmt;

            let xform = validate_cplane(base_point, self.cplane, Some(self.correlation))?;
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "ExportWithOrigin: service request counter exhausted",
                )
            })?;
            self.file_path = Some(trimmed.clone());
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ExportSnapshot,
                },
                request: FamilyServiceRequestV1::ExportSnapshot {
                    operands: self.operands.clone(),
                    base_point,
                    cplane: self.cplane,
                    origin_matrix: xform.matrix,
                    file_path: trimmed,
                    options: self.options,
                },
            };
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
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
                    "ExportWithOrigin: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "ExportWithOrigin: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "ExportWithOrigin: service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "ExportWithOrigin: service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "ExportWithOrigin: service reply does not match request id",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "ExportWithOrigin: service reply has wrong kind",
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
                                "ExportWithOrigin: refusal belongs to another session or document",
                            ));
                        }
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::ExportCompleted {
                    bytes_written,
                    object_count,
                    analytic_solid_count,
                    verified_from_master,
                } => {
                    if !verified_from_master
                        || bytes_written == 0
                        || object_count != self.operands.len()
                    {
                        return Err(self.error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            "ExportWithOrigin: export reply failed master verification or count check",
                        ));
                    }
                    let FamilyServiceRequestV1::ExportSnapshot {
                        base_point,
                        cplane,
                        origin_matrix,
                        file_path,
                        options,
                        ..
                    } = request.request;
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: *event,
                        expected_operands: self.operands.clone(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::NoNewRecord,
                        family: FamilyPlanV1::ExportWithOrigin {
                            base_point,
                            cplane,
                            origin_matrix,
                            file_path,
                            options,
                            bytes_written,
                            object_count,
                            analytic_solid_count,
                            read_only_snapshot: true,
                            history_mutated: false,
                        },
                    };
                    plan.validate()?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
            }
        }
    }

    fn parse_option_directive(text: &str) -> Option<Result<ExportOptionUpdateV1, &'static str>> {
        let trimmed = text.trim();
        let (key, val) = trimmed.split_once('=')?;
        let key = key.trim();
        let val = val.trim();
        if key.eq_ignore_ascii_case("Format") {
            let fmt = if val.eq_ignore_ascii_case("STEP") || val.eq_ignore_ascii_case("STP") {
                ExportFormatV1::Step
            } else if val.eq_ignore_ascii_case("3DM") {
                ExportFormatV1::OpenNurbs3dm
            } else if val.eq_ignore_ascii_case("IGES") || val.eq_ignore_ascii_case("IGS") {
                ExportFormatV1::Iges
            } else if val.eq_ignore_ascii_case("OBJ") {
                ExportFormatV1::Obj
            } else if val.eq_ignore_ascii_case("STL") {
                ExportFormatV1::Stl
            } else {
                return Some(Err("ExportWithOrigin: unsupported Format option"));
            };
            return Some(Ok(ExportOptionUpdateV1::Format(fmt)));
        }
        if key.eq_ignore_ascii_case("StepSchema") || key.eq_ignore_ascii_case("Schema") {
            let schema = if val.eq_ignore_ascii_case("AP214") {
                StepSchemaV1::Ap214
            } else if val.eq_ignore_ascii_case("AP203") {
                StepSchemaV1::Ap203
            } else {
                return Some(Err("ExportWithOrigin: unsupported StepSchema option"));
            };
            return Some(Ok(ExportOptionUpdateV1::StepSchema(schema)));
        }
        if key.eq_ignore_ascii_case("Unit") {
            let unit = if val.eq_ignore_ascii_case("MM") || val.eq_ignore_ascii_case("Millimeters")
            {
                ModelUnitV1::Millimeters
            } else if val.eq_ignore_ascii_case("CM") || val.eq_ignore_ascii_case("Centimeters") {
                ModelUnitV1::Centimeters
            } else if val.eq_ignore_ascii_case("M") || val.eq_ignore_ascii_case("Meters") {
                ModelUnitV1::Meters
            } else if val.eq_ignore_ascii_case("INCH") || val.eq_ignore_ascii_case("Inches") {
                ModelUnitV1::Inches
            } else if val.eq_ignore_ascii_case("FT") || val.eq_ignore_ascii_case("Feet") {
                ModelUnitV1::Feet
            } else {
                return Some(Err("ExportWithOrigin: unsupported Unit option"));
            };
            return Some(Ok(ExportOptionUpdateV1::Unit(unit)));
        }
        if key.eq_ignore_ascii_case("MeshTolerance") || key.eq_ignore_ascii_case("Tolerance") {
            let Ok(v) = val.parse::<f64>() else {
                return Some(Err("ExportWithOrigin: invalid MeshTolerance number"));
            };
            return Some(Ok(ExportOptionUpdateV1::MeshTolerance(v)));
        }
        if key.eq_ignore_ascii_case("MeshAngle") || key.eq_ignore_ascii_case("Angle") {
            let Ok(v) = val.parse::<f64>() else {
                return Some(Err("ExportWithOrigin: invalid MeshAngle number"));
            };
            return Some(Ok(ExportOptionUpdateV1::MeshAngleDeg(v)));
        }
        if key.eq_ignore_ascii_case("BinaryStl") {
            let Some(b) = parse_bool_word(val) else {
                return Some(Err("ExportWithOrigin: BinaryStl expects Yes/No"));
            };
            return Some(Ok(ExportOptionUpdateV1::BinaryStl(b)));
        }
        if key.eq_ignore_ascii_case("SaveSmall") {
            let Some(b) = parse_bool_word(val) else {
                return Some(Err("ExportWithOrigin: SaveSmall expects Yes/No"));
            };
            return Some(Ok(ExportOptionUpdateV1::SaveSmall(b)));
        }
        if key.eq_ignore_ascii_case("SaveTextures") {
            let Some(b) = parse_bool_word(val) else {
                return Some(Err("ExportWithOrigin: SaveTextures expects Yes/No"));
            };
            return Some(Ok(ExportOptionUpdateV1::SaveTextures(b)));
        }
        None
    }

    fn parse_bool_word(val: &str) -> Option<bool> {
        if val.eq_ignore_ascii_case("yes") || val.eq_ignore_ascii_case("true") || val == "1" {
            Some(true)
        } else if val.eq_ignore_ascii_case("no") || val.eq_ignore_ascii_case("false") || val == "0"
        {
            Some(false)
        } else {
            None
        }
    }

    fn validate_cplane(
        base_point: Point3,
        cplane: CPlaneFrameV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<OriginFrameTransform, ErrorV1> {
        OriginFrameTransform::build(base_point, cplane.to_pure_cplane()).map_err(|err| {
            let (code, field, msg) = match err {
                PureExportError::NonFinite => (
                    ErrorCodeV1::NonFinite,
                    FamilyFieldV1::CPlane,
                    "ExportWithOrigin: CPlane or base point contains non-finite value",
                ),
                PureExportError::DegenerateCPlane => (
                    ErrorCodeV1::DegenerateCPlane,
                    FamilyFieldV1::CPlane,
                    "ExportWithOrigin: CPlane has a degenerate axis",
                ),
                PureExportError::NonOrthogonalCPlane => (
                    ErrorCodeV1::NonOrthogonalCPlane,
                    FamilyFieldV1::CPlane,
                    "ExportWithOrigin: CPlane axes are not orthogonal",
                ),
                PureExportError::LeftHandedCPlane => (
                    ErrorCodeV1::LeftHandedCPlane,
                    FamilyFieldV1::CPlane,
                    "ExportWithOrigin: CPlane frame is left-handed",
                ),
                _ => (
                    ErrorCodeV1::DegenerateCPlane,
                    FamilyFieldV1::CPlane,
                    "ExportWithOrigin: invalid CPlane",
                ),
            };
            ErrorV1::new(code, correlation, field, msg, false)
        })
    }

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "ExportWithOrigin: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "ExportWithOrigin: begin requires request_id == 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "ExportWithOrigin: operand list exceeds record limit",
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
                    "ExportWithOrigin: input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "ExportWithOrigin: input frame disagrees with family cplane",
                    false,
                ));
            }
        }
        validate_cplane(
            [0.0, 0.0, 0.0],
            input.family.cplane,
            Some(input.correlation),
        )?;
        input.family.options.validate(Some(input.correlation))?;
        match input.family.operation {
            ExportWithOriginOperationV1::ExportWithOrigin => {}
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
                "ExportWithOrigin: correlation identity is nil",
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
                "ExportWithOrigin: operand identity is nil",
                false,
            ));
        }
        if let Some(comp) = &operand.component {
            if comp.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "ExportWithOrigin: component owner identity is nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn operand_records(operands: &[OperandRefV1]) -> Option<usize> {
        let mut count = 0usize;
        for op in operands {
            count = count.checked_add(1)?;
            if op.component.is_some() {
                count = count.checked_add(1)?;
            }
        }
        Some(count)
    }

    fn validate_operand_budget(
        operands: &[OperandRefV1],
        correlation: CorrelationV1,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        let count = operand_records(operands).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                field,
                diagnostic,
                false,
            )
        })?;
        if count > MAX_RECORDS {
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

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = event.correlation;
        match &event.value {
            EventValueV1::Parsed(input) => match input {
                ParsedInputV1::Text(text) | ParsedInputV1::FilePath(text) => {
                    if text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Text,
                            "ExportWithOrigin: text exceeds limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "ExportWithOrigin: selection exceeds record limit",
                    )?;
                    for op in operands {
                        validate_operand(op)?;
                    }
                }
                ParsedInputV1::Point(pt) | ParsedInputV1::BasePoint(pt) => {
                    if !pt.iter().all(|v| v.is_finite()) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::BasePoint,
                            "ExportWithOrigin: point is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Option(ExportOptionUpdateV1::MeshTolerance(v))
                | ParsedInputV1::Option(ExportOptionUpdateV1::MeshAngleDeg(v)) => {
                    if !v.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::Option,
                            "ExportWithOrigin: option value is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Enter | ParsedInputV1::Cancel | ParsedInputV1::Option(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "ExportWithOrigin: unsupported service reply schema version",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }
}
