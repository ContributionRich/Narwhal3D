//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `STLImport` command-state and request planning (#974).
//!
//! This module is a pure-Rust V1 library contract under `other_commands::stl_import::v1`.
//! It is not a runtime ABI, a C export, a production `CommandId`, or a document store,
//! and it does not modify `catalog.rs`, `narwhal3d/commands.py`, `command_registry_*.tsv`,
//! or `native/ui_core/src/content_data/content.json`. `NATIVE` catalog registration is
//! deferred until `STLImport` is added to the host registry, menubar, and UI content.
//!
//! # State machine
//!
//! `Session::begin` validates the initial snapshot and prompts for the STL file path:
//!
//! ```text
//! SelectFile -> ImportOptions -> AwaitService(ReadStlFile) -> Ready | NoChange | Refused
//! ```
//!
//! At `SelectFile` or `ImportOptions`, options (`WeldAngle`, `SplitDisjoint`,
//! `FileUnits`) may be updated and persist in session state (`Session::options()`).
//! `Cancel` at any live stage (including while `AwaitService` is pending) or `Enter`
//! at `SelectFile` closes the session as `Cancelled` with `HistoryIntentV1::NoNewRecord`
//! and leaves the document unchanged.
//!
//! # Exact-geometry rule
//!
//! All produced objects carry `ImportedGeometryKindV1::Mesh` and are never converted
//! into analytic or NURBS geometry.
//!
//! # OURS choices
//!
//! - Default options: `weld_angle_deg = 45.0`, `split_disjoint = false`,
//!   `file_units = None` (resolving to the document's `doc_units` with exact 1:1 scale).
//! - Two-step prompt flow (`SelectFile` then `ImportOptions`) so options can be
//!   inspected or modified either before or after picking the file, and cancellation
//!   at either prompt leaves the document untouched while preserving session options.
//! - V1 envelope bounds (`MAX_RECORDS = 65_536`, `MAX_OUTPUT_INSTANCES = 65_536`,
//!   `MAX_TEXT_BYTES = 16_384`, `MAX_PAYLOAD_BYTES = 33_554_432`).

pub mod v1 {
    use narwhal_pure_core::stl_import::{
        import_stl, ImportedGeometryKind, StlFormat, StlImportError, StlImportOptions, StlUnit,
    };

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/consume/output lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output mesh objects in one plan.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate payload bytes across one envelope (32 MiB).
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// A world point in model units.
    pub type Point3 = [f64; 3];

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

    /// A captured construction plane. The axes are validated facts, not a handle.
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
    }

    /// Session-local identity for one event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Re-exported canonical unit enum for STL file and document units.
    pub type StlUnitV1 = StlUnit;

    /// Detected STL format.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum StlFormatV1 {
        Ascii,
        Binary,
    }

    impl From<StlFormat> for StlFormatV1 {
        fn from(fmt: StlFormat) -> Self {
            match fmt {
                StlFormat::Ascii => Self::Ascii,
                StlFormat::Binary => Self::Binary,
            }
        }
    }

    /// Explicit geometry tag for imported STL objects. Always [`Mesh`](Self::Mesh).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ImportedGeometryKindV1 {
        Mesh,
    }

    /// How the planned mesh objects were produced.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum StlMeshProducerV1 {
        PureCoreStlImport,
    }

    /// One planned mesh object produced by `STLImport`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ImportedMeshObjectV1 {
        pub geometry_kind: ImportedGeometryKindV1,
        pub vertices: Vec<Point3>,
        pub faces: Vec<[u32; 3]>,
        pub producer: StlMeshProducerV1,
    }

    /// Typed error alternatives.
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
        InvalidWeldAngle,
        InvalidFilePath,
        InvalidOption,
        MalformedStl,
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
        CPlane,
        Operand,
        FilePath,
        WeldAngle,
        SplitDisjoint,
        FileUnits,
        Option,
        Text,
        Selection,
        Point,
        Scalar,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        StlBytes,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Family,
    }

    /// A typed, bounded error.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ErrorV1 {
        pub schema_version: u32,
        pub code: ErrorCodeV1,
        pub correlation: Option<CorrelationV1>,
        pub field: FamilyFieldV1,
        pub diagnostic: String,
        pub retryable: bool,
    }

    fn valid_correlation(correlation: Option<CorrelationV1>) -> Option<CorrelationV1> {
        correlation.filter(|c| c.session_id != 0 && c.request_id != 0 && c.document_id != [0; 16])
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
                correlation: valid_correlation(correlation),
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
                    "STLImport: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "STLImport: the error diagnostic exceeds the text limit",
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
    pub enum StlImportOperationV1 {
        StlImport,
    }

    /// Persistent `STLImport` command options.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct StlImportOptionsV1 {
        pub weld_angle_deg: f64,
        pub split_disjoint: bool,
        /// `None` means file units match `doc_units` (1:1 scale).
        pub file_units: Option<StlUnitV1>,
    }

    impl Default for StlImportOptionsV1 {
        fn default() -> Self {
            Self {
                weld_angle_deg: 45.0,
                split_disjoint: false,
                file_units: None,
            }
        }
    }

    impl StlImportOptionsV1 {
        /// Resolve the effective file units against `doc_units`.
        pub fn resolved_file_units(self, doc_units: StlUnitV1) -> StlUnitV1 {
            self.file_units.unwrap_or(doc_units)
        }
    }

    /// Family snapshot supplied to [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: StlImportOperationV1,
        pub doc_units: StlUnitV1,
        pub cplane: CPlaneFrameV1,
        pub options: StlImportOptionsV1,
    }

    /// Complete initial snapshot validated before a session exists.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Typed option update for `STLImport`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum StlImportOptionV1 {
        WeldAngle(f64),
        SplitDisjoint(bool),
        FileUnits(Option<StlUnitV1>),
    }

    /// A parsed caller answer.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        FilePath(String),
        Option(StlImportOptionV1),
        Text(String),
        Point(Point3),
        Scalar(f64),
        Select(Vec<OperandRefV1>),
    }

    /// A typed service refusal.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Service request emitted to load the chosen STL file bytes.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ReadStlFile { path: String },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ReadStlFile { .. } => FamilyServiceKindV1::ReadStlFile,
            }
        }
    }

    /// Service reply carrying either the raw STL file bytes or a named refusal.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        StlFileLoaded { bytes: Vec<u8> },
        NamedRefusal(NamedRefusal),
    }

    /// Which service a correlation names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ReadStlFile,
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

    /// Bounded service request.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Bounded service reply.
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

    /// Declared session actions.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

    /// The prompt an `AwaitInput` step is waiting on.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectFile,
        ImportOptions,
    }

    impl FamilyPromptV1 {
        /// Prompt label.
        pub fn text(self) -> &'static str {
            match self {
                Self::SelectFile => "STL file to import:",
                Self::ImportOptions => {
                    "STL import options (WeldAngle, SplitDisjoint, FileUnits). Press Enter to import:"
                }
            }
        }
    }

    /// Why an accepted event produced no document change.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        EmptyStl,
    }

    /// Typed outcome of one step.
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

    /// Undo intent. Cancellation / empty / failure leaves `NoNewRecord`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Operation-specific plan data.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        StlImport {
            file_path: String,
            format: StlFormatV1,
            file_units: StlUnitV1,
            doc_units: StlUnitV1,
            weld_angle_deg: f64,
            split_disjoint: bool,
            meshes: Vec<ImportedMeshObjectV1>,
        },
    }

    /// Immutable intent emitted on `Ready`.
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
        /// Structural, version, identity, bound, and exact-geometry invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "STLImport: unsupported plan schema version",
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
                    "STLImport: plan record count overflows",
                    false,
                )
            })?;
            let output_count = match &self.family {
                FamilyPlanV1::StlImport { meshes, .. } => meshes.len(),
            };
            let records = operands
                .checked_add(self.consume_ids.len())
                .and_then(|n| n.checked_add(output_count))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "STLImport: plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "STLImport: plan exceeds record limit",
                    false,
                ));
            }
            for operand in &self.expected_operands {
                validate_operand(operand)?;
            }
            for id in &self.consume_ids {
                if *id == [0; 16] {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::ConsumeIds,
                        "STLImport: consumed object identity is nil",
                        false,
                    ));
                }
            }
            match &self.family {
                FamilyPlanV1::StlImport {
                    file_path,
                    weld_angle_deg,
                    meshes,
                    ..
                } => {
                    if file_path.trim().is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidFilePath,
                            correlation,
                            FamilyFieldV1::FilePath,
                            "STLImport: file path must not be empty",
                            false,
                        ));
                    }
                    if file_path.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::FilePath,
                            "STLImport: file path exceeds text limit",
                            false,
                        ));
                    }
                    if !weld_angle_deg.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::WeldAngle,
                            "STLImport: weld angle is not finite",
                            false,
                        ));
                    }
                    if !(0.0..=180.0).contains(weld_angle_deg) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidWeldAngle,
                            correlation,
                            FamilyFieldV1::WeldAngle,
                            "STLImport: weld angle must be within 0..=180",
                            false,
                        ));
                    }
                    if meshes.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::MalformedStl,
                            correlation,
                            FamilyFieldV1::Plan,
                            "STLImport: ready plan must contain at least one mesh",
                            false,
                        ));
                    }
                    if meshes.len() > MAX_OUTPUT_INSTANCES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Plan,
                            "STLImport: mesh count exceeds output-instance limit",
                            false,
                        ));
                    }
                    let mut payload_bytes = file_path.len();
                    for mesh in meshes {
                        if mesh.geometry_kind != ImportedGeometryKindV1::Mesh {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::MalformedStl,
                                correlation,
                                FamilyFieldV1::Plan,
                                "STLImport: imported object must be tagged Mesh",
                                false,
                            ));
                        }
                        if mesh.faces.is_empty() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::MalformedStl,
                                correlation,
                                FamilyFieldV1::Plan,
                                "STLImport: mesh object has zero faces",
                                false,
                            ));
                        }
                        let vert_bytes = mesh
                            .vertices
                            .len()
                            .checked_mul(std::mem::size_of::<Point3>())
                            .ok_or_else(|| {
                                ErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    correlation,
                                    FamilyFieldV1::Plan,
                                    "STLImport: mesh vertex payload overflows",
                                    false,
                                )
                            })?;
                        let face_bytes = mesh
                            .faces
                            .len()
                            .checked_mul(std::mem::size_of::<[u32; 3]>())
                            .ok_or_else(|| {
                                ErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    correlation,
                                    FamilyFieldV1::Plan,
                                    "STLImport: mesh face payload overflows",
                                    false,
                                )
                            })?;
                        payload_bytes = payload_bytes
                            .checked_add(vert_bytes)
                            .and_then(|n| n.checked_add(face_bytes))
                            .ok_or_else(|| {
                                ErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    correlation,
                                    FamilyFieldV1::Plan,
                                    "STLImport: aggregate plan payload overflows",
                                    false,
                                )
                            })?;
                        if payload_bytes > MAX_PAYLOAD_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::Plan,
                                "STLImport: ready plan exceeds 32 MiB payload limit",
                                false,
                            ));
                        }
                        for v in &mesh.vertices {
                            if !v.iter().all(|c| c.is_finite()) {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::NonFinite,
                                    correlation,
                                    FamilyFieldV1::Plan,
                                    "STLImport: mesh vertex contains non-finite coordinate",
                                    false,
                                ));
                            }
                        }
                        let n_verts = mesh.vertices.len();
                        for f in &mesh.faces {
                            if f.iter().any(|&idx| (idx as usize) >= n_verts) {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::MalformedStl,
                                    correlation,
                                    FamilyFieldV1::Plan,
                                    "STLImport: face index out of bounds",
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

    fn validate_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || correlation.document_id == [0; 16]
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::Correlation,
                "STLImport: the correlation identity is nil",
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
                "STLImport: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "STLImport: a component owner identity is nil",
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

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                Some(input.correlation),
                FamilyFieldV1::SchemaVersion,
                "STLImport: unsupported initial snapshot schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "STLImport: initial request_id must be 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "STLImport: initial operands exceed record limit",
        )?;
        for operand in &input.operands {
            validate_operand(operand)?;
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "STLImport: cplane frame contains non-finite value",
                false,
            ));
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "STLImport: frame contains non-finite value",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "STLImport: frame disagrees with family cplane",
                    false,
                ));
            }
        }
        if !input.family.options.weld_angle_deg.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::WeldAngle,
                "STLImport: initial weld angle is not finite",
                false,
            ));
        }
        if !(0.0..=180.0).contains(&input.family.options.weld_angle_deg) {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidWeldAngle,
                Some(input.correlation),
                FamilyFieldV1::WeldAngle,
                "STLImport: initial weld angle must be within 0..=180",
                false,
            ));
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = Some(event.correlation);
        match &event.value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::FilePath(s) | ParsedInputV1::Text(s) if s.len() > MAX_TEXT_BYTES => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Text,
                        "STLImport: text input exceeds byte limit",
                        false,
                    ));
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        event.correlation,
                        FamilyFieldV1::Selection,
                        "STLImport: selection exceeds record limit",
                    )?;
                }
                _ => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        correlation,
                        FamilyFieldV1::SchemaVersion,
                        "STLImport: unsupported service reply schema version",
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::StlFileLoaded { bytes } => {
                        if bytes.len() > MAX_PAYLOAD_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::StlBytes,
                                "STLImport: STL payload exceeds 32 MiB envelope limit",
                                false,
                            ));
                        }
                    }
                    FamilyServiceResultV1::NamedRefusal(refusal) => {
                        refusal.error.validate()?;
                    }
                }
            }
        }
        Ok(())
    }

    fn parse_bool_str(raw: &str) -> Option<bool> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Some(true),
            "false" | "no" | "off" | "0" => Some(false),
            _ => None,
        }
    }

    fn parse_text_option(raw: &str) -> Option<Result<StlImportOptionV1, &'static str>> {
        let trimmed = raw.trim();
        let (name, val) = trimmed.split_once('=')?;
        let key = name.trim().to_ascii_lowercase();
        let val = val.trim();
        match key.as_str() {
            "weldangle" | "weld_angle" => match val.parse::<f64>() {
                Ok(v) => Some(Ok(StlImportOptionV1::WeldAngle(v))),
                Err(_) => Some(Err("STLImport: invalid WeldAngle value")),
            },
            "splitdisjoint" | "split_disjoint" => match parse_bool_str(val) {
                Some(b) => Some(Ok(StlImportOptionV1::SplitDisjoint(b))),
                None => Some(Err("STLImport: invalid SplitDisjoint boolean value")),
            },
            "fileunits" | "file_units" => {
                if val.eq_ignore_ascii_case("doc")
                    || val.eq_ignore_ascii_case("document")
                    || val.eq_ignore_ascii_case("same")
                {
                    return Some(Ok(StlImportOptionV1::FileUnits(None)));
                }
                match StlUnitV1::parse(val) {
                    Some(u) => Some(Ok(StlImportOptionV1::FileUnits(Some(u)))),
                    None => Some(Err("STLImport: unrecognized FileUnits name")),
                }
            }
            _ => None,
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        SelectFile,
        ImportOptions,
        Service,
        Closed,
    }

    /// One independent `STLImport` session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        doc_units: StlUnitV1,
        options: StlImportOptionsV1,
        file_path: Option<String>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
        committed: bool,
    }

    impl Session {
        /// Validate the initial snapshot and prompt for the STL file path.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                doc_units: input.family.doc_units,
                options: input.family.options,
                file_path: None,
                stage: StageV1::SelectFile,
                pending: None,
                next_service_id: 1,
                committed: false,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::SelectFile,
                    diagnostic: None,
                    actions: Vec::new(),
                },
            };
            Ok((session, step))
        }

        /// Current prompt, if waiting for user input.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectFile => Some(FamilyPromptV1::SelectFile),
                StageV1::ImportOptions => Some(FamilyPromptV1::ImportOptions),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// Persistent session options (preserved across prompts and after close).
        pub fn options(&self) -> StlImportOptionsV1 {
            self.options
        }

        /// Selected STL file path, if any.
        pub fn file_path(&self) -> Option<&str> {
            self.file_path.as_deref()
        }

        /// Document units captured for this session.
        pub fn doc_units(&self) -> StlUnitV1 {
            self.doc_units
        }

        /// History intent reflecting whether a commit plan was emitted.
        pub fn history_intent(&self) -> HistoryIntentV1 {
            if self.committed {
                HistoryIntentV1::ExistingSingleRecordOnApply
            } else {
                HistoryIntentV1::NoNewRecord
            }
        }

        /// True once the session can no longer advance.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Outstanding service request, if awaiting file bytes.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Progress the session by one event. On `Err`, session state is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "STLImport: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "STLImport: unsupported event schema version",
                ));
            }
            validate_event_bounds(&event)?;
            let is_cancel = matches!(event.value, EventValueV1::Parsed(ParsedInputV1::Cancel));
            self.admit(&event.correlation, is_cancel)?;
            let correlation = event.correlation;
            let mut next = self.clone();
            next.correlation = correlation;
            if is_cancel && correlation.document_revision > next.revision {
                next.revision = correlation.document_revision;
            }
            let outcome = match event.value {
                EventValueV1::Parsed(input) => next.feed_parsed(input)?,
                EventValueV1::ServiceReply(reply) => next.feed_reply(reply)?,
            };
            match &outcome {
                StepOutcomeV1::Ready { .. } => {
                    next.committed = true;
                    next.stage = StageV1::Closed;
                    next.pending = None;
                }
                StepOutcomeV1::NoChange { .. }
                | StepOutcomeV1::Cancelled
                | StepOutcomeV1::Refused { terminal: true, .. } => {
                    next.committed = false;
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
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::SelectFile);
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

        fn admit(
            &self,
            correlation: &CorrelationV1,
            allow_revision_advance: bool,
        ) -> Result<(), ErrorV1> {
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "STLImport: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "STLImport: the document revision is stale",
                ));
            }
            if !allow_revision_advance && correlation.document_revision != self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "STLImport: document revision changed; a fresh snapshot is required",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "STLImport: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "STLImport: the request was already accepted",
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
                    "STLImport: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn apply_option(&mut self, option: StlImportOptionV1) -> Result<StepOutcomeV1, ErrorV1> {
            match option {
                StlImportOptionV1::WeldAngle(angle) => {
                    if !angle.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::WeldAngle,
                            "STLImport: weld angle is not finite",
                        ));
                    }
                    if !(0.0..=180.0).contains(&angle) {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidWeldAngle,
                            FamilyFieldV1::WeldAngle,
                            "STLImport: weld angle must be within 0..=180 degrees",
                        ));
                    }
                    self.options.weld_angle_deg = angle;
                }
                StlImportOptionV1::SplitDisjoint(split) => {
                    self.options.split_disjoint = split;
                }
                StlImportOptionV1::FileUnits(units) => {
                    self.options.file_units = units;
                }
            }
            Ok(StepOutcomeV1::AwaitInput {
                prompt: self.prompt().unwrap_or(FamilyPromptV1::SelectFile),
                diagnostic: None,
                actions: Vec::new(),
            })
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::Service {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "STLImport: a service reply is required",
                    )),
                };
            }

            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => match self.stage {
                    StageV1::SelectFile => Ok(StepOutcomeV1::Cancelled),
                    StageV1::ImportOptions => self.request_stl_bytes(),
                    StageV1::Service | StageV1::Closed => Ok(StepOutcomeV1::Cancelled),
                },
                ParsedInputV1::Option(opt) => self.apply_option(opt),
                ParsedInputV1::Text(text) => match parse_text_option(&text) {
                    Some(Ok(opt)) => self.apply_option(opt),
                    Some(Err(msg)) => {
                        Ok(self.retry(ErrorCodeV1::InvalidOption, FamilyFieldV1::Option, msg))
                    }
                    None => Ok(self.retry(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Text,
                        "STLImport: unrecognized text input at this prompt",
                    )),
                },
                ParsedInputV1::FilePath(path) => {
                    if self.stage != StageV1::SelectFile {
                        return Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::FilePath,
                            "STLImport: file path was already selected",
                        ));
                    }
                    if path.trim().is_empty() {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidFilePath,
                            FamilyFieldV1::FilePath,
                            "STLImport: file path must not be empty",
                        ));
                    }
                    self.file_path = Some(path);
                    self.stage = StageV1::ImportOptions;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1::ImportOptions,
                        diagnostic: None,
                        actions: Vec::new(),
                    })
                }
                ParsedInputV1::Point(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Point,
                    "STLImport: point input is not accepted at this prompt",
                )),
                ParsedInputV1::Scalar(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Scalar,
                    "STLImport: bare scalar input is not accepted; specify an option",
                )),
                ParsedInputV1::Select(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "STLImport: there is no object selection step",
                )),
            }
        }

        fn request_stl_bytes(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(path) = self.file_path.clone() else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::FilePath,
                    "STLImport: file path is missing",
                ));
            };
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "STLImport: service request counter exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ReadStlFile,
                },
                request: FamilyServiceRequestV1::ReadStlFile { path },
            };
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn feed_reply(&mut self, reply: ServiceReplyV1) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(pending) = &self.pending else {
                return Err(self.error(
                    ErrorCodeV1::UnexpectedService,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceReply,
                    "STLImport: no service request is outstanding",
                ));
            };
            if reply.correlation != pending.correlation {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceReply,
                    "STLImport: service reply correlation mismatch",
                ));
            }
            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    if let Some(err_corr) = refusal.error.correlation {
                        if err_corr.session_id != self.session_id
                            || err_corr.document_id != self.document_id
                        {
                            return Err(self.error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(self.correlation),
                                FamilyFieldV1::ServiceReply,
                                "STLImport: named refusal belongs to another session or document",
                            ));
                        }
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::StlFileLoaded { bytes } => {
                    let file_units = self.options.resolved_file_units(self.doc_units);
                    let pure_opts = StlImportOptions {
                        weld_angle_deg: self.options.weld_angle_deg,
                        split_disjoint: self.options.split_disjoint,
                        file_units,
                        doc_units: self.doc_units,
                    };
                    let imported = match import_stl(&bytes, pure_opts) {
                        Ok(res) => res,
                        Err(err) => {
                            let code = match err {
                                StlImportError::InvalidWeldAngle => ErrorCodeV1::InvalidWeldAngle,
                                StlImportError::LimitExceeded(_) => ErrorCodeV1::LimitExceeded,
                                StlImportError::NonFiniteCoordinate => ErrorCodeV1::NonFinite,
                                StlImportError::Malformed(_) => ErrorCodeV1::MalformedStl,
                            };
                            return Ok(StepOutcomeV1::Refused {
                                error: self.error(
                                    code,
                                    Some(self.correlation),
                                    FamilyFieldV1::StlBytes,
                                    &err.message(),
                                ),
                                terminal: true,
                            });
                        }
                    };
                    if imported.meshes.is_empty() {
                        return Ok(StepOutcomeV1::NoChange {
                            reason: FamilyNoChangeV1::EmptyStl,
                        });
                    }
                    if imported.meshes.len() > MAX_OUTPUT_INSTANCES {
                        return Ok(StepOutcomeV1::Refused {
                            error: self.error(
                                ErrorCodeV1::LimitExceeded,
                                Some(self.correlation),
                                FamilyFieldV1::Plan,
                                "STLImport: split mesh count exceeds output-instance limit",
                            ),
                            terminal: true,
                        });
                    }
                    let meshes = imported
                        .meshes
                        .into_iter()
                        .map(|m| {
                            let kind = match m.geometry_kind {
                                ImportedGeometryKind::Mesh => ImportedGeometryKindV1::Mesh,
                            };
                            ImportedMeshObjectV1 {
                                geometry_kind: kind,
                                vertices: m.vertices,
                                faces: m.faces,
                                producer: StlMeshProducerV1::PureCoreStlImport,
                            }
                        })
                        .collect();
                    let file_path = self.file_path.clone().unwrap_or_default();
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: self.correlation,
                        expected_operands: Vec::new(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::StlImport {
                            file_path,
                            format: imported.format.into(),
                            file_units,
                            doc_units: self.doc_units,
                            weld_angle_deg: self.options.weld_angle_deg,
                            split_disjoint: self.options.split_disjoint,
                            meshes,
                        },
                    };
                    match plan.validate() {
                        Ok(()) => Ok(StepOutcomeV1::Ready { plan }),
                        Err(error) => Ok(StepOutcomeV1::Refused {
                            error,
                            terminal: true,
                        }),
                    }
                }
            }
        }
    }
}
