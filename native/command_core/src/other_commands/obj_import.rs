//! Offline OBJImport command-state and planning session (#972).
//!
//! Public source authority: `narwhal3d/import_commands.py` (`ImportCmd`, `_read_obj`),
//! `native/pure_core/src/obj_import.rs`, and `native/command_core/src/other_commands/tube.rs`.
//!
//! This module is a pure-Rust V1 library contract under `other_commands::obj_import::v1`.
//! It is not a runtime ABI, C export, production `CommandId`, or geometry store, and
//! performs zero filesystem I/O: the host supplies loaded OBJ/MTL bytes via service reply,
//! and the session delegates parsing and mapping to `narwhal_pure_core::obj_import`.
//!
//! # State machine
//!
//! ```text
//! FilePath -> Options -> AwaitService(LoadObjSource) -> Ready(PlanV1)
//! ```
//!
//! Options (`GroupsAs`, `IgnoreTextures`, `ColorFromMaterial`, `MapYToZ`) may be updated
//! at either `FilePath` or `Options` and persist in session state and in the emitted plan.
//! `Cancel` is accepted at every live stage (including `AwaitService`) and leaves the
//! document unchanged (`HistoryIntentV1::NoNewRecord`).
//!
//! # OURS choices
//!
//! - The V1 record shapes, correlation/service-correlation rules, and resource limits are
//!   this project's offline contract.
//! - Default options are `GroupsAs = Layers`, `IgnoreTextures = false`,
//!   `ColorFromMaterial = true`, `MapYToZ = false`.
//! - Every planned mesh carries `MeshTagV1::Mesh` (never analytic/NURBS).

pub mod v1 {
    use narwhal_pure_core::obj_import::{
        import_obj, FaceCornerIndex, GroupsAs, ImportedGeometryKind, ObjImportError,
        ObjImportOptions, MAX_MTL_BYTES,
    };

    /// Only schema version accepted or emitted by this module.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total plan records (`layers + groups + meshes + operands + consumes`).
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output mesh instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate byte payload across one service reply.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;
    /// OURS: maximum referenced MTL library payloads in one reply.
    pub const MAX_MTL_LIBRARIES: usize = 256;

    /// Non-nil 16-byte object identity.
    pub type ObjectIdV1 = [u8; 16];

    /// Session-local identity for one event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed sub-object reference.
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

    /// Typed error codes for `OBJImport`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ErrorCodeV1 {
        UnsupportedVersion,
        InvalidIdentity,
        StaleRevision,
        DuplicateRequest,
        OutOfOrderRequest,
        ReplyMismatch,
        UnexpectedService,
        LimitExceeded,
        UnsupportedRoute,
        AlreadyComplete,
        InvalidFilePath,
        InvalidOption,
        MalformedObj,
        InvalidMaterial,
        OutOfRangeIndex,
        NonFiniteCoordinate,
        NonMeshGeometry,
    }

    /// Which typed field an error concerns.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        RequestId,
        DocumentRevision,
        FilePath,
        Option,
        Text,
        Operand,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        ObjPayload,
        MtlPayload,
        Plan,
        ConsumeIds,
        Family,
    }

    /// Bounded typed error.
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
            let valid_corr = correlation
                .filter(|c| c.session_id != 0 && c.request_id != 0 && c.document_id != [0; 16]);
            Self {
                schema_version: SCHEMA_VERSION,
                code,
                correlation: valid_corr,
                field,
                diagnostic: truncate_utf8(diagnostic, MAX_TEXT_BYTES).to_owned(),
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
                    "OBJImport: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "OBJImport: diagnostic exceeds text limit",
                    false,
                ));
            }
            if let Some(c) = self.correlation {
                validate_identity(&c)?;
            }
            Ok(())
        }
    }

    /// Group mapping mode for `GroupsAs=...`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub enum GroupsAsV1 {
        Nothing,
        Groups,
        #[default]
        Layers,
        ObjectNames,
    }

    impl From<GroupsAsV1> for GroupsAs {
        fn from(value: GroupsAsV1) -> Self {
            match value {
                GroupsAsV1::Nothing => GroupsAs::Nothing,
                GroupsAsV1::Groups => GroupsAs::Groups,
                GroupsAsV1::Layers => GroupsAs::Layers,
                GroupsAsV1::ObjectNames => GroupsAs::ObjectNames,
            }
        }
    }

    /// Session options for `OBJImport`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ObjImportOptionsV1 {
        pub groups_as: GroupsAsV1,
        pub ignore_textures: bool,
        pub color_from_material: bool,
        pub map_y_to_z: bool,
    }

    impl Default for ObjImportOptionsV1 {
        fn default() -> Self {
            Self {
                groups_as: GroupsAsV1::Layers,
                ignore_textures: false,
                color_from_material: true,
                map_y_to_z: false,
            }
        }
    }

    impl From<ObjImportOptionsV1> for ObjImportOptions {
        fn from(value: ObjImportOptionsV1) -> Self {
            Self {
                groups_as: value.groups_as.into(),
                ignore_textures: value.ignore_textures,
                color_from_material: value.color_from_material,
                map_y_to_z: value.map_y_to_z,
            }
        }
    }

    /// Operation admitted by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ObjImportOperationV1 {
        ObjImport,
    }

    /// Initial snapshot supplied to [`Session::begin`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: ObjImportOperationV1,
        pub options: ObjImportOptionsV1,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed user events accepted by [`Session::feed`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        FilePath(String),
        SetGroupsAs(GroupsAsV1),
        SetIgnoreTextures(bool),
        SetColorFromMaterial(bool),
        SetMapYToZ(bool),
        Text(String),
    }

    /// Service kind for loading OBJ + MTL bytes from the host filesystem boundary.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        LoadObjSource,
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
        LoadObjSource {
            path: String,
            options: ObjImportOptionsV1,
        },
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Named MTL payload supplied by the host alongside the OBJ bytes.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct MtlLibraryPayloadV1 {
        pub name: String,
        pub bytes: Vec<u8>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        ObjSourceLoaded {
            obj_bytes: Vec<u8>,
            mtl_libraries: Vec<MtlLibraryPayloadV1>,
        },
        NamedRefusal(NamedRefusal),
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Prompt stages for `OBJImport`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        FilePath,
        Options,
    }

    impl FamilyPromptV1 {
        pub fn text(self) -> &'static str {
            match self {
                Self::FilePath => "OBJ file name to import:",
                Self::Options => {
                    "OBJ import options (GroupsAs IgnoreTextures ColorFromMaterial MapYToZ). Press Enter to import:"
                }
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        EmptyObj,
    }

    /// Explicit tag confirming imported objects are meshes, never analytic/NURBS.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum MeshTagV1 {
        Mesh,
    }

    /// Per-corner 0-based local indices preserving vertex, UV, and normal assignments.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct FaceCornerIndexV1 {
        pub vertex: usize,
        pub texcoord: Option<usize>,
        pub normal: Option<usize>,
    }

    impl From<FaceCornerIndex> for FaceCornerIndexV1 {
        fn from(value: FaceCornerIndex) -> Self {
            Self {
                vertex: value.vertex,
                texcoord: value.texcoord,
                normal: value.normal,
            }
        }
    }

    /// Planned mesh object ready for host document publication.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlannedMeshV1 {
        pub geometry_tag: MeshTagV1,
        pub object_name: Option<String>,
        pub layer_name: Option<String>,
        pub group_name: Option<String>,
        pub group_names: Vec<String>,
        pub material_name: Option<String>,
        pub color_rgb: Option<[u8; 3]>,
        pub alpha: f64,
        pub diffuse_texture: Option<String>,
        pub vertices: Vec<[f64; 3]>,
        pub normals: Vec<[f64; 3]>,
        pub texcoords: Vec<[f64; 2]>,
        pub faces: Vec<Vec<usize>>,
        pub face_corners: Vec<Vec<FaceCornerIndexV1>>,
        pub triangles: Vec<[usize; 3]>,
    }

    /// Undo boundary intent.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Operation-specific commit plan.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        ObjImport {
            path: String,
            options: ObjImportOptionsV1,
            layers_to_create: Vec<String>,
            groups_to_create: Vec<String>,
            meshes: Vec<PlannedMeshV1>,
            textures_ignored: usize,
        },
    }

    /// Immutable commit plan emitted on `StepOutcomeV1::Ready`.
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
        /// Validates schema, identities, record/instance bounds, and mesh-only tagging.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "OBJImport: unsupported plan schema version",
                    false,
                ));
            }
            let corr = Some(self.correlation);
            validate_identity(&self.correlation)?;
            for operand in &self.expected_operands {
                validate_operand(operand)?;
            }
            for id in &self.consume_ids {
                if *id == [0; 16] {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ConsumeIds,
                        "OBJImport: consumed object identity is nil",
                        false,
                    ));
                }
            }
            match &self.family {
                FamilyPlanV1::ObjImport {
                    path,
                    options: _,
                    layers_to_create,
                    groups_to_create,
                    meshes,
                    textures_ignored: _,
                } => {
                    if path.trim().is_empty() || path.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidFilePath,
                            corr,
                            FamilyFieldV1::FilePath,
                            "OBJImport: invalid plan file path",
                            false,
                        ));
                    }
                    if meshes.len() > MAX_OUTPUT_INSTANCES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            "OBJImport: mesh count exceeds output instance limit",
                            false,
                        ));
                    }
                    let total_records = self
                        .expected_operands
                        .len()
                        .checked_add(self.consume_ids.len())
                        .and_then(|n| n.checked_add(layers_to_create.len()))
                        .and_then(|n| n.checked_add(groups_to_create.len()))
                        .and_then(|n| n.checked_add(meshes.len()))
                        .ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::Plan,
                                "OBJImport: plan record count overflows",
                                false,
                            )
                        })?;
                    if total_records > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            "OBJImport: plan exceeds record limit",
                            false,
                        ));
                    }
                    let mut total_text_bytes = path.len();
                    for name in layers_to_create.iter().chain(groups_to_create.iter()) {
                        if name.len() > MAX_TEXT_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::Plan,
                                "OBJImport: layer/group name exceeds text limit",
                                false,
                            ));
                        }
                        total_text_bytes = total_text_bytes
                            .checked_add(name.len())
                            .filter(|&n| n <= MAX_PAYLOAD_BYTES)
                            .ok_or_else(|| {
                                ErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    corr,
                                    FamilyFieldV1::Plan,
                                    "OBJImport: plan text exceeds payload limit",
                                    false,
                                )
                            })?;
                    }
                    for mesh in meshes {
                        for text in [
                            &mesh.object_name,
                            &mesh.layer_name,
                            &mesh.group_name,
                            &mesh.material_name,
                            &mesh.diffuse_texture,
                        ]
                        .into_iter()
                        .flatten()
                        .chain(mesh.group_names.iter())
                        {
                            if text.len() > MAX_TEXT_BYTES {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    corr,
                                    FamilyFieldV1::Plan,
                                    "OBJImport: mesh metadata exceeds text limit",
                                    false,
                                ));
                            }
                            total_text_bytes = total_text_bytes
                                .checked_add(text.len())
                                .filter(|&n| n <= MAX_PAYLOAD_BYTES)
                                .ok_or_else(|| {
                                    ErrorV1::new(
                                        ErrorCodeV1::LimitExceeded,
                                        corr,
                                        FamilyFieldV1::Plan,
                                        "OBJImport: plan text exceeds payload limit",
                                        false,
                                    )
                                })?;
                        }
                        match mesh.geometry_tag {
                            MeshTagV1::Mesh => {}
                        }
                        if !mesh.alpha.is_finite()
                            || !mesh.vertices.iter().flatten().all(|v| v.is_finite())
                            || !mesh.normals.iter().flatten().all(|v| v.is_finite())
                            || !mesh.texcoords.iter().flatten().all(|v| v.is_finite())
                        {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFiniteCoordinate,
                                corr,
                                FamilyFieldV1::Plan,
                                "OBJImport: planned mesh contains non-finite values",
                                false,
                            ));
                        }
                        let v_len = mesh.vertices.len();
                        let vt_len = mesh.texcoords.len();
                        let vn_len = mesh.normals.len();
                        if mesh.faces.len() != mesh.face_corners.len() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::MalformedObj,
                                corr,
                                FamilyFieldV1::Plan,
                                "OBJImport: planned mesh faces/face_corners length mismatch",
                                false,
                            ));
                        }
                        for tri in &mesh.triangles {
                            if tri.iter().any(|&idx| idx >= v_len) {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::OutOfRangeIndex,
                                    corr,
                                    FamilyFieldV1::Plan,
                                    "OBJImport: planned triangle index out of range",
                                    false,
                                ));
                            }
                        }
                        for (face, corners) in mesh.faces.iter().zip(mesh.face_corners.iter()) {
                            if face.len() < 3 || face.len() != corners.len() {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::MalformedObj,
                                    corr,
                                    FamilyFieldV1::Plan,
                                    "OBJImport: planned polygon arity invalid",
                                    false,
                                ));
                            }
                            if face.iter().any(|&idx| idx >= v_len) {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::OutOfRangeIndex,
                                    corr,
                                    FamilyFieldV1::Plan,
                                    "OBJImport: planned face vertex index out of range",
                                    false,
                                ));
                            }
                            for (&fv, c) in face.iter().zip(corners.iter()) {
                                if c.vertex != fv {
                                    return Err(ErrorV1::new(
                                        ErrorCodeV1::MalformedObj,
                                        corr,
                                        FamilyFieldV1::Plan,
                                        "OBJImport: face corner vertex differs from polygon vertex",
                                        false,
                                    ));
                                }
                                if c.vertex >= v_len
                                    || c.texcoord.is_some_and(|t| t >= vt_len)
                                    || c.normal.is_some_and(|n| n >= vn_len)
                                {
                                    return Err(ErrorV1::new(
                                        ErrorCodeV1::OutOfRangeIndex,
                                        corr,
                                        FamilyFieldV1::Plan,
                                        "OBJImport: planned face-corner index out of range",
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

    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            options: ObjImportOptionsV1,
            diagnostic: Option<ErrorV1>,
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

    impl StepOutcomeV1 {
        /// History intent implied by this outcome; only `Ready` creates a document Undo record.
        pub fn history_intent(&self) -> HistoryIntentV1 {
            match self {
                Self::Ready { plan } => plan.history_intent,
                Self::AwaitInput { .. }
                | Self::AwaitService { .. }
                | Self::NoChange { .. }
                | Self::Refused { .. }
                | Self::Cancelled => HistoryIntentV1::NoNewRecord,
            }
        }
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
        Options,
        Service,
        Closed,
    }

    /// Independent offline session for `OBJImport`.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        options: ObjImportOptionsV1,
        path: Option<String>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate initial snapshot and open at the `FilePath` prompt.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let options = input.family.options;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                options,
                path: None,
                stage: StageV1::FilePath,
                pending: None,
                next_service_id: 1,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::FilePath,
                    options,
                    diagnostic: None,
                },
            };
            Ok((session, step))
        }

        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::FilePath => Some(FamilyPromptV1::FilePath),
                StageV1::Options => Some(FamilyPromptV1::Options),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        pub fn options(&self) -> ObjImportOptionsV1 {
            self.options
        }

        pub fn file_path(&self) -> Option<&str> {
            self.path.as_deref()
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
                return Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "OBJImport: the session is already complete",
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "OBJImport: unsupported event schema version",
                    false,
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

        fn admit(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "OBJImport: the event belongs to another session or document",
                    false,
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "OBJImport: the document revision is stale",
                    false,
                ));
            }
            if correlation.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "OBJImport: the request identity is nil",
                    false,
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "OBJImport: the request was already accepted",
                    false,
                ));
            }
            if self
                .correlation
                .request_id
                .checked_add(1)
                .is_none_or(|next| next != correlation.request_id)
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "OBJImport: requests must be consecutive",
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
            StepOutcomeV1::AwaitInput {
                prompt: self.prompt().unwrap_or(FamilyPromptV1::FilePath),
                options: self.options,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
            }
        }

        fn await_current(&self) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: self.prompt().unwrap_or(FamilyPromptV1::FilePath),
                options: self.options,
                diagnostic: None,
            }
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::Service {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(ErrorV1::new(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "OBJImport: a service reply is required",
                        false,
                    )),
                };
            }

            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => match self.stage {
                    StageV1::FilePath => Ok(StepOutcomeV1::Cancelled),
                    StageV1::Options => self.dispatch_load_service(),
                    StageV1::Service | StageV1::Closed => unreachable!("handled above"),
                },
                ParsedInputV1::SetGroupsAs(mode) => {
                    self.options.groups_as = mode;
                    Ok(self.await_current())
                }
                ParsedInputV1::SetIgnoreTextures(flag) => {
                    self.options.ignore_textures = flag;
                    Ok(self.await_current())
                }
                ParsedInputV1::SetColorFromMaterial(flag) => {
                    self.options.color_from_material = flag;
                    Ok(self.await_current())
                }
                ParsedInputV1::SetMapYToZ(flag) => {
                    self.options.map_y_to_z = flag;
                    Ok(self.await_current())
                }
                ParsedInputV1::FilePath(raw_path) => {
                    if self.stage != StageV1::FilePath {
                        return Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::FilePath,
                            "OBJImport: file path was already supplied",
                        ));
                    }
                    let trimmed = raw_path.trim();
                    if trimmed.is_empty() {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidFilePath,
                            FamilyFieldV1::FilePath,
                            "OBJImport: file path must not be empty",
                        ));
                    }
                    self.path = Some(trimmed.to_owned());
                    self.stage = StageV1::Options;
                    Ok(self.await_current())
                }
                ParsedInputV1::Text(text) => Ok(self.apply_text_option(&text)),
            }
        }

        fn apply_text_option(&mut self, raw: &str) -> StepOutcomeV1 {
            let trimmed = raw.trim();
            let Some((key, val)) = trimmed.split_once('=') else {
                return self.retry(
                    ErrorCodeV1::InvalidOption,
                    FamilyFieldV1::Text,
                    "OBJImport: expected Key=Value option assignment",
                );
            };
            let key = key.trim();
            let val = val.trim();
            if key.eq_ignore_ascii_case("GroupsAs") {
                let mode = if val.eq_ignore_ascii_case("Nothing") {
                    GroupsAsV1::Nothing
                } else if val.eq_ignore_ascii_case("Groups") {
                    GroupsAsV1::Groups
                } else if val.eq_ignore_ascii_case("Layers") {
                    GroupsAsV1::Layers
                } else if val.eq_ignore_ascii_case("ObjectNames") {
                    GroupsAsV1::ObjectNames
                } else {
                    return self.retry(
                        ErrorCodeV1::InvalidOption,
                        FamilyFieldV1::Option,
                        "OBJImport: GroupsAs must be Nothing, Groups, Layers, or ObjectNames",
                    );
                };
                self.options.groups_as = mode;
                return self.await_current();
            }
            if key.eq_ignore_ascii_case("IgnoreTextures") {
                let Some(flag) = parse_bool_option(val) else {
                    return self.retry(
                        ErrorCodeV1::InvalidOption,
                        FamilyFieldV1::Option,
                        "OBJImport: IgnoreTextures must be Yes/No or True/False",
                    );
                };
                self.options.ignore_textures = flag;
                return self.await_current();
            }
            if key.eq_ignore_ascii_case("ColorFromMaterial") {
                let Some(flag) = parse_bool_option(val) else {
                    return self.retry(
                        ErrorCodeV1::InvalidOption,
                        FamilyFieldV1::Option,
                        "OBJImport: ColorFromMaterial must be Yes/No or True/False",
                    );
                };
                self.options.color_from_material = flag;
                return self.await_current();
            }
            if key.eq_ignore_ascii_case("MapYToZ") {
                let Some(flag) = parse_bool_option(val) else {
                    return self.retry(
                        ErrorCodeV1::InvalidOption,
                        FamilyFieldV1::Option,
                        "OBJImport: MapYToZ must be Yes/No or True/False",
                    );
                };
                self.options.map_y_to_z = flag;
                return self.await_current();
            }
            self.retry(
                ErrorCodeV1::InvalidOption,
                FamilyFieldV1::Option,
                "OBJImport: unknown option",
            )
        }

        fn dispatch_load_service(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(path) = self.path.clone() else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::FilePath,
                    "OBJImport: missing file path",
                    false,
                ));
            };
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "OBJImport: service request counter exhausted",
                    false,
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::LoadObjSource,
                },
                request: FamilyServiceRequestV1::LoadObjSource {
                    path,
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
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnexpectedService,
                    Some(*event),
                    FamilyFieldV1::ServiceReply,
                    "OBJImport: no service request is pending",
                    false,
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "OBJImport: unsupported service reply schema version",
                    false,
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "OBJImport: service reply belongs to another session or document",
                    false,
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "OBJImport: service reply is stale",
                    false,
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "OBJImport: service reply does not match pending request",
                    false,
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "OBJImport: service reply kind mismatch",
                    false,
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
                FamilyServiceResultV1::ObjSourceLoaded {
                    obj_bytes,
                    mtl_libraries,
                } => {
                    let mtl_refs: Vec<(&str, &[u8])> = mtl_libraries
                        .iter()
                        .map(|m| (m.name.as_str(), m.bytes.as_slice()))
                        .collect();
                    let pure_opts: ObjImportOptions = self.options.into();
                    let doc = match import_obj(&obj_bytes, &mtl_refs, &pure_opts) {
                        Ok(doc) => doc,
                        Err(err) => {
                            let (code, field, msg) = map_pure_error(&err);
                            return Ok(StepOutcomeV1::Refused {
                                error: ErrorV1::new(code, Some(*event), field, &msg, false),
                                terminal: true,
                            });
                        }
                    };
                    if doc.meshes.is_empty() {
                        return Ok(StepOutcomeV1::NoChange {
                            reason: FamilyNoChangeV1::EmptyObj,
                        });
                    }
                    let meshes: Vec<PlannedMeshV1> = doc
                        .meshes
                        .into_iter()
                        .map(|m| {
                            let tag = match m.geometry_kind {
                                ImportedGeometryKind::Mesh => MeshTagV1::Mesh,
                            };
                            PlannedMeshV1 {
                                geometry_tag: tag,
                                object_name: m.object_name,
                                layer_name: m.layer_name,
                                group_name: m.group_name,
                                group_names: m.group_names,
                                material_name: m.material_name,
                                color_rgb: m.color_rgb,
                                alpha: m.alpha,
                                diffuse_texture: m.diffuse_texture,
                                vertices: m.vertices,
                                normals: m.normals,
                                texcoords: m.texcoords,
                                faces: m.faces,
                                face_corners: m
                                    .face_corners
                                    .into_iter()
                                    .map(|f| f.into_iter().map(FaceCornerIndexV1::from).collect())
                                    .collect(),
                                triangles: m.triangles,
                            }
                        })
                        .collect();
                    let path = self.path.clone().unwrap_or_default();
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: *event,
                        expected_operands: Vec::new(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::ObjImport {
                            path,
                            options: self.options,
                            layers_to_create: doc.layers,
                            groups_to_create: doc.groups,
                            meshes,
                            textures_ignored: doc.textures_ignored,
                        },
                    };
                    if let Err(error) = plan.validate() {
                        return Ok(StepOutcomeV1::Refused {
                            error,
                            terminal: true,
                        });
                    }
                    Ok(StepOutcomeV1::Ready { plan })
                }
            }
        }
    }

    fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
        if s.len() <= max_bytes {
            return s;
        }
        let mut end = max_bytes;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        &s[..end]
    }

    fn parse_bool_option(val: &str) -> Option<bool> {
        if val.eq_ignore_ascii_case("yes")
            || val.eq_ignore_ascii_case("true")
            || val == "1"
            || val.eq_ignore_ascii_case("on")
        {
            Some(true)
        } else if val.eq_ignore_ascii_case("no")
            || val.eq_ignore_ascii_case("false")
            || val == "0"
            || val.eq_ignore_ascii_case("off")
        {
            Some(false)
        } else {
            None
        }
    }

    fn map_pure_error(err: &ObjImportError) -> (ErrorCodeV1, FamilyFieldV1, String) {
        match err {
            ObjImportError::InputTooLarge { bytes, limit } => (
                ErrorCodeV1::LimitExceeded,
                FamilyFieldV1::ObjPayload,
                format!("OBJImport: input size {bytes} exceeds limit {limit}"),
            ),
            ObjImportError::LimitExceeded { kind, limit } => (
                ErrorCodeV1::LimitExceeded,
                if *kind == "materials" {
                    FamilyFieldV1::MtlPayload
                } else {
                    FamilyFieldV1::ObjPayload
                },
                format!("OBJImport: {kind} count exceeds limit {limit}"),
            ),
            ObjImportError::NonFiniteCoordinate { line, detail } => (
                ErrorCodeV1::NonFiniteCoordinate,
                FamilyFieldV1::ObjPayload,
                format!("OBJImport: line {line}: {detail}"),
            ),
            ObjImportError::InvalidVertex { line, detail }
            | ObjImportError::InvalidTexCoord { line, detail }
            | ObjImportError::InvalidNormal { line, detail }
            | ObjImportError::MalformedFace { line, detail } => (
                ErrorCodeV1::MalformedObj,
                FamilyFieldV1::ObjPayload,
                format!("OBJImport: line {line}: {detail}"),
            ),
            ObjImportError::OutOfRangeIndex {
                line,
                kind,
                index,
                available,
            } => (
                ErrorCodeV1::OutOfRangeIndex,
                FamilyFieldV1::ObjPayload,
                format!(
                    "OBJImport: line {line}: {kind} index {index} out of range (available {available})"
                ),
            ),
            ObjImportError::InvalidMaterial { line, detail } => (
                ErrorCodeV1::InvalidMaterial,
                FamilyFieldV1::MtlPayload,
                format!("OBJImport: line {line}: {detail}"),
            ),
            ObjImportError::MtlNonFiniteCoordinate { line, detail } => (
                ErrorCodeV1::NonFiniteCoordinate,
                FamilyFieldV1::MtlPayload,
                format!("OBJImport: line {line}: {detail}"),
            ),
            ObjImportError::MtlNameTooLong { line, bytes, limit } => (
                ErrorCodeV1::LimitExceeded,
                FamilyFieldV1::MtlPayload,
                format!("OBJImport: line {line}: MTL name length {bytes} exceeds {limit}"),
            ),
            ObjImportError::NameTooLong { line, bytes, limit } => (
                ErrorCodeV1::LimitExceeded,
                FamilyFieldV1::ObjPayload,
                format!("OBJImport: line {line}: name length {bytes} exceeds {limit}"),
            ),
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
                "OBJImport: correlation identity is nil",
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
                "OBJImport: operand identity is nil",
                false,
            ));
        }
        if let Some(comp) = &operand.component {
            if comp.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "OBJImport: component owner identity is nil",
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
                "OBJImport: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "OBJImport: begin uses request 1",
                false,
            ));
        }
        if !input.operands.is_empty() {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                Some(input.correlation),
                FamilyFieldV1::Operand,
                "OBJImport takes no preselected operands",
                false,
            ));
        }
        match input.family.operation {
            ObjImportOperationV1::ObjImport => {}
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let corr = Some(event.correlation);
        match &event.value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::FilePath(p) => {
                    if p.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::FilePath,
                            "OBJImport: file path exceeds text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Text(t) => {
                    if t.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Text,
                            "OBJImport: text exceeds text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::SetGroupsAs(_)
                | ParsedInputV1::SetIgnoreTextures(_)
                | ParsedInputV1::SetColorFromMaterial(_)
                | ParsedInputV1::SetMapYToZ(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        corr,
                        FamilyFieldV1::SchemaVersion,
                        "OBJImport: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::ObjSourceLoaded {
                    obj_bytes,
                    mtl_libraries,
                } = &reply.result
                {
                    if mtl_libraries.len() > MAX_MTL_LIBRARIES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::MtlPayload,
                            "OBJImport: too many MTL libraries",
                            false,
                        ));
                    }
                    let mut total = obj_bytes.len();
                    for lib in mtl_libraries {
                        if lib.name.len() > MAX_TEXT_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::MtlPayload,
                                "OBJImport: MTL name exceeds text limit",
                                false,
                            ));
                        }
                        if lib.bytes.len() > MAX_MTL_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::MtlPayload,
                                "OBJImport: MTL library exceeds size limit",
                                false,
                            ));
                        }
                        total = total
                            .checked_add(lib.name.len())
                            .and_then(|n| n.checked_add(lib.bytes.len()))
                            .ok_or_else(|| {
                                ErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    corr,
                                    FamilyFieldV1::ObjPayload,
                                    "OBJImport: payload size overflows",
                                    false,
                                )
                            })?;
                    }
                    if total > MAX_PAYLOAD_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::ObjPayload,
                            "OBJImport: aggregate payload exceeds limit",
                            false,
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}
