// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline `Insert` command-state and request planning (#994).
//!
//! This module is a pure-Rust, offline V1 contract under `other_commands::insert::v1`.
//! It builds directly on the shared document block table foundation in
//! `narwhal_document_core::blocks` (`BlockTable`, `BlockDefinition`, `BlockInstance`,
//! `BlockMember`, `BlockMemberKind`, `BlockLinkMode`, `AffineTransform4x4`,
//! `ObjectId`, `BlockDefinitionId`, `LayerId`, `normalize_definition_name`, and
//! `next_unique_definition_name`).
//! It does not allocate a production `CommandId`, set `Executor::Native` in `catalog.rs`,
//! add C ABI exports, touch Python files, or mutate any live document directly.
//!
//! # State machine
//!
//! ```text
//! DefinitionOrFile
//!   |-- (existing name) -------------------> InsertionPoint -> Scale -> RotationAngle -> Ready
//!   |-- (File / path) -> AwaitService(LoadExternalModel)
//!                          |-- (Loaded) ---> InsertionPoint -> Scale -> RotationAngle -> Ready
//!                          |-- (Conflict) -> ConflictResolution -> InsertionPoint -> ... -> Ready
//!                          |-- (Refusal) --> Refused (terminal)
//! ```
//!
//! `Cancel` is accepted at every live stage (including while waiting for `AwaitService`)
//! and emits `StepOutcomeV1::Cancelled` with no `PlanV1` and no Undo record.
//!
//! # OURS choices
//!
//! - The V1 record shapes, correlation/request rules, service correlation matching,
//!   resource limits, and `BlockTable::next_unique_definition_name` (`Name_1`)
//!   conflict renaming are this project's contract.
//! - Scale of `0.0` on any axis is refused at option/input time without advancing stage;
//!   non-finite scalars/points are rejected (`NonFinite`) without advancing the watermark.
//! - `As=Group` and `As=Objects` always set `preserve_exact_analytic_members = true`
//!   (never tessellated).

pub mod v1 {
    use crate::protocol::{strip, Descriptor, OptionKind, OptionSpec, StepKind, Value};
    pub use narwhal_document_core::blocks::{
        fold_definition_name, normalize_definition_name, AffineTransform4x4, BlockDefinition,
        BlockDefinitionId, BlockError, BlockInstance, BlockLinkMode, BlockMember, BlockMemberKind,
        BlockTable, LayerId, MemberGeometryKind, ObjectId, ObjectState, MAX_BLOCK_DEFINITIONS,
        MAX_BLOCK_MEMBERS, MAX_BLOCK_NAME_BYTES, MAX_NESTING_DEPTH, NIL_ID,
    };
    use narwhal_pure_core::detmath::DetMath;
    use std::collections::{BTreeMap, BTreeSet};

    /// Only schema version accepted or emitted by this module.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/definition/action lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances in one plan.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum UTF-8 byte length for any single non-name text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate UTF-8/blob payload bytes across one envelope.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    const AXIS_NORM_EPS: f64 = 1.0e-12;
    const TRANSFORM_VERIFY_TOL: f64 = 1.0e-12;
    const MAX_CLOSE_MATCHES: usize = 5;
    const MAX_FUZZY_CHARS: usize = 128;
    const MAX_FUZZY_CELLS: usize = 500_000;

    /// A world point or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Typed sub-object reference.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectId,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Object (or sub-object) reference pinned to an exact revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectId,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane frame facts.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        /// Standard World Top construction plane.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0, 0.0, 0.0],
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

    /// Session-local identity for one event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error codes for Insert V1.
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
        UnknownDefinition,
        InvalidDefinitionName,
        InvalidScale,
        InvalidFilePath,
        FileReadFailed,
        NameConflict,
        EmptyMembers,
        TessellatedGeometryRefused,
        DegenerateCPlaneAxis,
        InvalidLayer,
        CycleDetected,
        NestingDepthExceeded,
        InvalidTransform,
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
        BlockTable,
        CurrentLayer,
        DefinitionName,
        FilePath,
        ConflictResolution,
        InsertionPoint,
        Scale,
        Angle,
        Option,
        Text,
        Selection,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Plan,
        PlacedInstance,
        ConsumeIds,
        Family,
    }

    /// Bounded, typed error. `retryable` indicates the session stays on its prompt.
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
            diagnostic: impl Into<String>,
            retryable: bool,
        ) -> Self {
            Self {
                schema_version: SCHEMA_VERSION,
                code,
                correlation,
                field,
                diagnostic: bound_utf8_text(diagnostic.into(), MAX_TEXT_BYTES),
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
                    "Insert: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "Insert: error diagnostic exceeds text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// The single operation implemented by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum InsertOperationV1 {
        Insert,
    }

    /// Insertion output mode (`As=BlockInstance|Group|Objects`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum InsertAsV1 {
        BlockInstance,
        Group,
        Objects,
    }

    /// Scale input mode (`Scale=Uniform|XYZ`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ScaleModeV1 {
        Uniform,
        Xyz,
    }

    /// Incoming external block definition conflict resolution.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ConflictResolutionV1 {
        KeepExisting,
        Replace,
        KeepBoth,
    }

    /// Current command options.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct InsertOptionsV1 {
        pub insert_as: InsertAsV1,
        pub scale_mode: ScaleModeV1,
        pub scale: [f64; 3],
        pub angle_degrees: f64,
    }

    impl Default for InsertOptionsV1 {
        fn default() -> Self {
            Self {
                insert_as: InsertAsV1::BlockInstance,
                scale_mode: ScaleModeV1::Uniform,
                scale: [1.0, 1.0, 1.0],
                angle_degrees: 0.0,
            }
        }
    }

    /// Family-specific initial snapshot for `Session::begin`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: InsertOperationV1,
        pub cplane: CPlaneFrameV1,
        pub block_table: BlockTable,
        pub current_layer_id: LayerId,
        pub current_layer: String,
        pub options: InsertOptionsV1,
    }

    /// Complete initial snapshot validated at `Session::begin`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Command options that can be changed during live prompts.
    #[derive(Clone, Debug, PartialEq)]
    pub enum InsertOptionV1 {
        As(InsertAsV1),
        ScaleMode(ScaleModeV1),
        ScaleUniform(f64),
        ScaleXyz([f64; 3]),
        Angle(f64),
        File(String),
    }

    /// Parsed user input variants accepted by [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        DefinitionName(String),
        FilePath(String),
        ConflictResolution(ConflictResolutionV1),
        InsertionPoint(Point3),
        UniformScale(f64),
        ScaleXyz([f64; 3]),
        AngleDegrees(f64),
        Option(InsertOptionV1),
    }

    /// Typed service refusal.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Service request emitted by `Insert` when loading an external model file.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        LoadExternalModel { path: String },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::LoadExternalModel { .. } => FamilyServiceKindV1::LoadExternalModel,
            }
        }
    }

    /// Service result returned by the external model loader.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        ExternalModelLoaded {
            incoming_name: String,
            base_point: Point3,
            members: Vec<BlockMember>,
            exact_members_preserved: bool,
            source_sha256: [u8; 32],
        },
        ExternalModelConflict {
            incoming_name: String,
            existing_name: String,
            base_point: Point3,
            members: Vec<BlockMember>,
            exact_members_preserved: bool,
            source_sha256: [u8; 32],
        },
        NamedRefusal(NamedRefusal),
    }

    /// Service kind discriminator.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        LoadExternalModel,
    }

    /// Identity of one outstanding service request.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Bounded service request envelope.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Bounded service reply envelope.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Event payload: parsed user input or a service reply.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// Bounded session event.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Declared session actions (none for Insert V1).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

    /// Active prompt when waiting on user input.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        DefinitionOrFile,
        ExternalFilePath,
        ConflictResolution,
        InsertionPoint,
        ScaleUniform,
        ScaleXyz,
        RotationAngle,
    }

    impl FamilyPromptV1 {
        /// Prompt label for this step.
        pub fn text(self) -> &'static str {
            match self {
                Self::DefinitionOrFile => "Name of block to insert (or File):",
                Self::ExternalFilePath => "External model file path:",
                Self::ConflictResolution => {
                    "Block definition already exists (KeepExisting/Replace/KeepBoth):"
                }
                Self::InsertionPoint => "Insertion point:",
                Self::ScaleUniform => "Scale factor:",
                Self::ScaleXyz => "Scale X, Y, Z:",
                Self::RotationAngle => "Rotation angle:",
            }
        }
    }

    /// Why an accepted event produced no change (unused in Insert V1).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Typed outcome of one session step.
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

    /// One step reply.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Undo intent of a plan.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Resolved world placement for one exploded geometry member (`As=Group` or `As=Objects`).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct PlacedMemberV1 {
        pub source_object_id: ObjectId,
        pub layer_id: LayerId,
        pub kind: MemberGeometryKind,
        pub transform: AffineTransform4x4,
        pub preserve_exact_analytic_members: bool,
    }

    /// Result of applying a validated [`PlanV1`] onto a [`BlockTable`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum PlacementOutcomeV1 {
        BlockInstance(BlockInstance),
        Group {
            layer_id: LayerId,
            members: Vec<PlacedMemberV1>,
            preserve_exact_analytic_members: bool,
        },
        Objects {
            layer_id: LayerId,
            members: Vec<PlacedMemberV1>,
            preserve_exact_analytic_members: bool,
        },
    }

    /// Operation-specific plan payload emitted when `Session::feed` reaches `Ready`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Insert {
            definition_id: BlockDefinitionId,
            definition_name: String,
            source_file: Option<String>,
            source_sha256: Option<[u8; 32]>,
            link_mode: BlockLinkMode,
            conflict_resolution: Option<ConflictResolutionV1>,
            external_members: Vec<BlockMember>,
            insert_as: InsertAsV1,
            current_layer_id: LayerId,
            current_layer: String,
            base_point: Point3,
            insertion_point: Point3,
            scale: [f64; 3],
            angle_degrees: f64,
            angle_radians: f64,
            cplane: CPlaneFrameV1,
            transform: AffineTransform4x4,
            placed_instance: Option<BlockInstance>,
            preserve_exact_analytic_members: bool,
        },
    }

    /// Immutable plan intent emitted by a completed Insert session.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectId>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        /// Validate schema version, correlation, bounds, scale, exactness, instance, and transform math.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "Insert: unsupported plan schema version",
                    false,
                ));
            }
            let corr = Some(self.correlation);
            validate_identity(&self.correlation)?;
            let operand_count = operand_records(&self.expected_operands).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "Insert: plan record count overflows",
                    false,
                )
            })?;
            let total_records = operand_count
                .checked_add(self.consume_ids.len())
                .and_then(|n| n.checked_add(1))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Plan,
                        "Insert: plan record count overflows",
                        false,
                    )
                })?;
            if total_records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "Insert: plan exceeds record limit",
                    false,
                ));
            }
            for operand in &self.expected_operands {
                validate_operand(operand)?;
            }
            for id in &self.consume_ids {
                if *id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ConsumeIds,
                        "Insert: consumed object identity is nil",
                        false,
                    ));
                }
            }
            match &self.family {
                FamilyPlanV1::Insert {
                    definition_id,
                    definition_name,
                    source_file,
                    source_sha256,
                    link_mode,
                    conflict_resolution,
                    external_members,
                    insert_as,
                    current_layer_id,
                    current_layer,
                    base_point,
                    insertion_point,
                    scale,
                    angle_degrees,
                    angle_radians,
                    cplane,
                    transform,
                    placed_instance,
                    preserve_exact_analytic_members,
                } => {
                    if *definition_id == NIL_ID {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Plan,
                            "Insert: block definition identity cannot be nil",
                            false,
                        ));
                    }
                    if *current_layer_id == NIL_ID {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidLayer,
                            corr,
                            FamilyFieldV1::CurrentLayer,
                            "Insert: current layer identity cannot be nil",
                            false,
                        ));
                    }
                    match (&source_file, &source_sha256) {
                        (None, Some(_)) => {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "Insert: source digest requires a source file path",
                                false,
                            ));
                        }
                        (Some(_), None) => {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "Insert: external file plan requires a non-nil source SHA-256 digest",
                                false,
                            ));
                        }
                        (Some(_), Some(digest)) if *digest == [0u8; 32] => {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "Insert: external file source SHA-256 digest cannot be nil",
                                false,
                            ));
                        }
                        _ => {}
                    }
                    if source_file.is_some() {
                        if *conflict_resolution != Some(ConflictResolutionV1::KeepExisting) {
                            if *link_mode != BlockLinkMode::Embedded {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::UnsupportedRoute,
                                    corr,
                                    FamilyFieldV1::Plan,
                                    "Insert: external models must be embedded",
                                    false,
                                ));
                            }
                            if external_members.is_empty() {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::EmptyMembers,
                                    corr,
                                    FamilyFieldV1::Plan,
                                    "Insert: external definition requires non-empty members",
                                    false,
                                ));
                            }
                            validate_members_slice(external_members, corr, FamilyFieldV1::Plan)?;
                        } else if !external_members.is_empty() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                corr,
                                FamilyFieldV1::Plan,
                                "Insert: KeepExisting plan must not carry external replacement members",
                                false,
                            ));
                        }
                    } else if !external_members.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::Plan,
                            "Insert: existing definition plan must not carry external members",
                            false,
                        ));
                    }
                    if !*preserve_exact_analytic_members {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::TessellatedGeometryRefused,
                            corr,
                            FamilyFieldV1::Plan,
                            "Insert: analytic member geometry must remain exact",
                            false,
                        ));
                    }
                    normalize_definition_name(definition_name)
                        .map_err(|err| map_block_error(err, corr, FamilyFieldV1::DefinitionName))?;
                    let mut payload_bytes = definition_name.len();
                    if let Some(path) = source_file {
                        validate_nonempty_text(
                            path,
                            &mut payload_bytes,
                            corr,
                            FamilyFieldV1::FilePath,
                            "Insert: source file path is empty",
                        )?;
                    }
                    validate_nonempty_text(
                        current_layer,
                        &mut payload_bytes,
                        corr,
                        FamilyFieldV1::CurrentLayer,
                        "Insert: current layer name is empty",
                    )?;
                    validate_finite_point(
                        *base_point,
                        corr,
                        FamilyFieldV1::Plan,
                        "Insert: base point is not finite",
                    )?;
                    validate_finite_point(
                        *insertion_point,
                        corr,
                        FamilyFieldV1::InsertionPoint,
                        "Insert: insertion point is not finite",
                    )?;
                    validate_scale(*scale, corr)?;
                    validate_finite_scalar(
                        *angle_degrees,
                        corr,
                        FamilyFieldV1::Angle,
                        "Insert: rotation angle is not finite",
                    )?;
                    validate_finite_scalar(
                        *angle_radians,
                        corr,
                        FamilyFieldV1::Angle,
                        "Insert: rotation angle in radians is not finite",
                    )?;
                    if (angle_degrees.to_radians() - *angle_radians).abs() > TRANSFORM_VERIFY_TOL {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::Angle,
                            "Insert: angle_degrees and angle_radians disagree",
                            false,
                        ));
                    }
                    if !cplane.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::CPlane,
                            "Insert: CPlane frame is not finite",
                            false,
                        ));
                    }
                    transform
                        .validate()
                        .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Plan))?;
                    let expected = build_insert_transform(
                        *base_point,
                        *insertion_point,
                        *scale,
                        *angle_radians,
                        cplane.z_axis,
                        corr,
                    )?;
                    if !transform.approx_eq(&expected, TRANSFORM_VERIFY_TOL) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::Plan,
                            "Insert: transform disagrees with T(ins)*R(angle)*S(scale)*T(-base)",
                            false,
                        ));
                    }
                    match (*insert_as, placed_instance) {
                        (InsertAsV1::BlockInstance, Some(instance)) => {
                            if instance.id == NIL_ID {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::InvalidIdentity,
                                    corr,
                                    FamilyFieldV1::PlacedInstance,
                                    "Insert: placed block instance id cannot be nil",
                                    false,
                                ));
                            }
                            if instance.definition_id != *definition_id {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::ReplyMismatch,
                                    corr,
                                    FamilyFieldV1::PlacedInstance,
                                    "Insert: placed instance definition_id disagrees with plan",
                                    false,
                                ));
                            }
                            if instance.layer_id != *current_layer_id {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::ReplyMismatch,
                                    corr,
                                    FamilyFieldV1::PlacedInstance,
                                    "Insert: placed instance layer_id disagrees with plan",
                                    false,
                                ));
                            }
                            if instance.state != ObjectState::Normal
                                || !instance.group_ids.is_empty()
                            {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::ReplyMismatch,
                                    corr,
                                    FamilyFieldV1::PlacedInstance,
                                    "Insert: newly placed block instance must be Normal and ungrouped",
                                    false,
                                ));
                            }
                            instance.transform.validate().map_err(|err| {
                                map_block_error(err, corr, FamilyFieldV1::PlacedInstance)
                            })?;
                            if !instance
                                .transform
                                .approx_eq(transform, TRANSFORM_VERIFY_TOL)
                            {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::ReplyMismatch,
                                    corr,
                                    FamilyFieldV1::PlacedInstance,
                                    "Insert: placed instance transform disagrees with plan",
                                    false,
                                ));
                            }
                        }
                        (InsertAsV1::BlockInstance, None) => {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                corr,
                                FamilyFieldV1::PlacedInstance,
                                "Insert: As=BlockInstance plan requires a placed BlockInstance",
                                false,
                            ));
                        }
                        (InsertAsV1::Group | InsertAsV1::Objects, Some(_)) => {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                corr,
                                FamilyFieldV1::PlacedInstance,
                                "Insert: As=Group/Objects plan must not carry a BlockInstance",
                                false,
                            ));
                        }
                        (InsertAsV1::Group | InsertAsV1::Objects, None) => {}
                    }
                }
            }
            Ok(())
        }

        /// Transactionally applies this validated plan onto `table`, adding/updating external
        /// definitions as planned and placing either a `#1270` [`BlockInstance`] (`As=BlockInstance`)
        /// or exact composed member placements (`As=Group` / `As=Objects`).
        pub fn apply_to_block_table(
            &self,
            table: &mut BlockTable,
        ) -> Result<PlacementOutcomeV1, ErrorV1> {
            self.validate()?;
            let corr = Some(self.correlation);
            let FamilyPlanV1::Insert {
                definition_id,
                definition_name,
                source_file,
                source_sha256: _,
                link_mode,
                conflict_resolution,
                external_members,
                insert_as,
                current_layer_id,
                current_layer: _,
                base_point,
                insertion_point: _,
                scale: _,
                angle_degrees: _,
                angle_radians: _,
                cplane: _,
                transform,
                placed_instance,
                preserve_exact_analytic_members,
            } = &self.family;

            let mut next = table.clone();
            if source_file.is_some() {
                match conflict_resolution {
                    Some(ConflictResolutionV1::KeepExisting) => {
                        let existing = next.definition(*definition_id).ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::UnknownDefinition,
                                corr,
                                FamilyFieldV1::BlockTable,
                                "Insert: KeepExisting definition is missing from block table",
                                false,
                            )
                        })?;
                        if fold_definition_name(&existing.name)
                            != fold_definition_name(definition_name)
                        {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                corr,
                                FamilyFieldV1::DefinitionName,
                                "Insert: KeepExisting definition name disagrees with block table",
                                false,
                            ));
                        }
                    }
                    Some(ConflictResolutionV1::Replace) => {
                        next.update_definition_metadata(
                            *definition_id,
                            String::new(),
                            String::new(),
                            String::new(),
                            *base_point,
                            *link_mode,
                            None,
                        )
                        .map_err(|err| map_block_error(err, corr, FamilyFieldV1::BlockTable))?;
                        next.set_definition_members(*definition_id, external_members.clone())
                            .map_err(|err| map_block_error(err, corr, FamilyFieldV1::BlockTable))?;
                    }
                    Some(ConflictResolutionV1::KeepBoth) | None => {
                        let new_def = BlockDefinition {
                            id: *definition_id,
                            name: definition_name.clone(),
                            description: String::new(),
                            url: String::new(),
                            url_description: String::new(),
                            base_point: *base_point,
                            link_mode: *link_mode,
                            link_path: None,
                            members: external_members.clone(),
                        };
                        next.add_definition(new_def)
                            .map_err(|err| map_block_error(err, corr, FamilyFieldV1::BlockTable))?;
                    }
                }
            } else {
                let existing = next.definition(*definition_id).ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::UnknownDefinition,
                        corr,
                        FamilyFieldV1::BlockTable,
                        "Insert: target block definition is missing from block table",
                        false,
                    )
                })?;
                if existing.members.is_empty() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::EmptyMembers,
                        corr,
                        FamilyFieldV1::BlockTable,
                        format!(
                            "Insert: block definition '{}' has no members",
                            existing.name
                        ),
                        false,
                    ));
                }
            }

            let outcome = match insert_as {
                InsertAsV1::BlockInstance => {
                    let instance = placed_instance.clone().ok_or_else(|| {
                        ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::PlacedInstance,
                            "Insert: missing placed BlockInstance",
                            false,
                        )
                    })?;
                    next.add_instance(instance.clone())
                        .map_err(|err| map_block_error(err, corr, FamilyFieldV1::PlacedInstance))?;
                    PlacementOutcomeV1::BlockInstance(instance)
                }
                InsertAsV1::Group => {
                    let members =
                        expand_definition_members(&next, *definition_id, *transform, corr)?;
                    PlacementOutcomeV1::Group {
                        layer_id: *current_layer_id,
                        members,
                        preserve_exact_analytic_members: *preserve_exact_analytic_members,
                    }
                }
                InsertAsV1::Objects => {
                    let members =
                        expand_definition_members(&next, *definition_id, *transform, corr)?;
                    PlacementOutcomeV1::Objects {
                        layer_id: *current_layer_id,
                        members,
                        preserve_exact_analytic_members: *preserve_exact_analytic_members,
                    }
                }
            };

            *table = next;
            Ok(outcome)
        }
    }

    fn expand_definition_members(
        table: &BlockTable,
        root_def_id: BlockDefinitionId,
        root_transform: AffineTransform4x4,
        corr: Option<CorrelationV1>,
    ) -> Result<Vec<PlacedMemberV1>, ErrorV1> {
        let mut out = Vec::new();
        let mut stack: Vec<(BlockDefinitionId, AffineTransform4x4, usize)> =
            vec![(root_def_id, root_transform, 0usize)];

        while let Some((def_id, world_xform, depth)) = stack.pop() {
            let def = table.definition(def_id).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::UnknownDefinition,
                    corr,
                    FamilyFieldV1::BlockTable,
                    "Insert: referenced nested definition is missing from block table",
                    false,
                )
            })?;
            // Push in reverse order for nested instances so DFS preserves declaration order.
            let mut nested_children = Vec::new();
            for member in &def.members {
                match member.kind {
                    BlockMemberKind::Geometry { object_id, kind } => {
                        if out.len() >= MAX_OUTPUT_INSTANCES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::Plan,
                                "Insert: expanded member count exceeds output limit",
                                false,
                            ));
                        }
                        out.push(PlacedMemberV1 {
                            source_object_id: object_id,
                            layer_id: member.layer_id,
                            kind,
                            transform: world_xform,
                            preserve_exact_analytic_members: true,
                        });
                    }
                    BlockMemberKind::NestedInstance {
                        instance_id: _,
                        definition_id,
                        transform,
                    } => {
                        let next_depth = depth + 1;
                        if next_depth > MAX_NESTING_DEPTH {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NestingDepthExceeded,
                                corr,
                                FamilyFieldV1::BlockTable,
                                "Insert: nested block expansion exceeds maximum nesting depth",
                                false,
                            ));
                        }
                        let child_xform = world_xform
                            .compose(&transform)
                            .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Plan))?;
                        nested_children.push((definition_id, child_xform, next_depth));
                    }
                }
            }
            for child in nested_children.into_iter().rev() {
                stack.push(child);
            }
        }
        Ok(out)
    }

    /// Build the protocol descriptor for `Insert` (offline metadata only; not registered in catalog).
    pub fn descriptor() -> Descriptor {
        Descriptor {
            name: "Insert".into(),
            steps: vec![
                (
                    FamilyPromptV1::DefinitionOrFile.text().into(),
                    StepKind::Name,
                ),
                (
                    FamilyPromptV1::InsertionPoint.text().into(),
                    StepKind::Point,
                ),
                (FamilyPromptV1::ScaleUniform.text().into(), StepKind::Number),
                (
                    FamilyPromptV1::RotationAngle.text().into(),
                    StepKind::Number,
                ),
            ],
            variable_points: false,
            options: vec![
                OptionSpec {
                    name: "As".into(),
                    kind: OptionKind::Enum(vec![
                        "BlockInstance".into(),
                        "Group".into(),
                        "Objects".into(),
                    ]),
                    default: Some(Value::Text("BlockInstance".into())),
                },
                OptionSpec {
                    name: "Scale".into(),
                    kind: OptionKind::Enum(vec!["Uniform".into(), "XYZ".into()]),
                    default: Some(Value::Text("Uniform".into())),
                },
                OptionSpec {
                    name: "Angle".into(),
                    kind: OptionKind::NumberValue,
                    default: Some(Value::Number(0.0)),
                },
                OptionSpec {
                    name: "File".into(),
                    kind: OptionKind::TextValue,
                    default: None,
                },
            ],
            preselect_names: 0,
            cancel_on_empty_set: false,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        DefinitionOrFile,
        ExternalFilePath,
        Service,
        ConflictResolution,
        InsertionPoint,
        Scale,
        RotationAngle,
        Closed,
    }

    #[derive(Clone, Debug)]
    struct PendingConflict {
        path: String,
        source_sha256: Option<[u8; 32]>,
        incoming_name: String,
        existing_id: BlockDefinitionId,
        existing_name: String,
        incoming_base_point: Point3,
        incoming_members: Vec<BlockMember>,
    }

    #[derive(Clone, Debug)]
    struct ResolvedSource {
        definition_id: BlockDefinitionId,
        definition_name: String,
        base_point: Point3,
        link_mode: BlockLinkMode,
        source_file: Option<String>,
        source_sha256: Option<[u8; 32]>,
        conflict_resolution: Option<ConflictResolutionV1>,
        external_members: Vec<BlockMember>,
    }

    /// Independent offline `Insert` session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        cplane: CPlaneFrameV1,
        block_table: BlockTable,
        current_layer_id: LayerId,
        current_layer: String,
        options: InsertOptionsV1,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        pending_path: Option<String>,
        pending_conflict: Option<PendingConflict>,
        resolved_source: Option<ResolvedSource>,
        insertion_point: Option<Point3>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate initial snapshot and begin at `DefinitionOrFile`.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                cplane: input.family.cplane,
                block_table: input.family.block_table,
                current_layer_id: input.family.current_layer_id,
                current_layer: strip(&input.family.current_layer).to_owned(),
                options: input.family.options,
                stage: StageV1::DefinitionOrFile,
                pending: None,
                pending_path: None,
                pending_conflict: None,
                resolved_source: None,
                insertion_point: None,
                next_service_id: 1,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::DefinitionOrFile,
                    diagnostic: None,
                    actions: Vec::new(),
                },
            };
            Ok((session, step))
        }

        /// Active prompt if waiting for user input.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::DefinitionOrFile => Some(FamilyPromptV1::DefinitionOrFile),
                StageV1::ExternalFilePath => Some(FamilyPromptV1::ExternalFilePath),
                StageV1::ConflictResolution => Some(FamilyPromptV1::ConflictResolution),
                StageV1::InsertionPoint => Some(FamilyPromptV1::InsertionPoint),
                StageV1::Scale => Some(match self.options.scale_mode {
                    ScaleModeV1::Uniform => FamilyPromptV1::ScaleUniform,
                    ScaleModeV1::Xyz => FamilyPromptV1::ScaleXyz,
                }),
                StageV1::RotationAngle => Some(FamilyPromptV1::RotationAngle),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// Live prompt label reflecting the current defaults that `Enter` will use.
        pub fn prompt_text(&self) -> Option<String> {
            let prompt = self.prompt()?;
            let [sx, sy, sz] = self.options.scale;
            Some(match prompt {
                FamilyPromptV1::ScaleUniform => format!("Scale factor <{sx}>:"),
                FamilyPromptV1::ScaleXyz => format!("Scale X, Y, Z <{sx}, {sy}, {sz}>:"),
                FamilyPromptV1::RotationAngle => {
                    format!("Rotation angle <{}>:", self.options.angle_degrees)
                }
                _ => prompt.text().to_owned(),
            })
        }

        /// True once the session reached `Ready`, `Cancelled`, or a terminal `Refused`.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Outstanding service request if waiting on external model load.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Current command options.
        pub fn options(&self) -> &InsertOptionsV1 {
            &self.options
        }

        /// Read-only view of the session's [`BlockTable`] snapshot.
        pub fn block_table(&self) -> &BlockTable {
            &self.block_table
        }

        /// Last accepted event correlation.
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
                    "Insert: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Insert: unsupported event schema version",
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
            diagnostic: impl Into<String>,
        ) -> ErrorV1 {
            ErrorV1::new(code, correlation, field, diagnostic, false)
        }

        fn non_terminal_refusal(
            &self,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: impl Into<String>,
        ) -> StepOutcomeV1 {
            StepOutcomeV1::Refused {
                error: ErrorV1::new(code, Some(self.correlation), field, diagnostic, false),
                terminal: false,
            }
        }

        fn await_current(&self) -> StepOutcomeV1 {
            match self.prompt() {
                Some(prompt) => StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic: None,
                    actions: Vec::new(),
                },
                None => self.non_terminal_refusal(
                    ErrorCodeV1::OutOfOrderRequest,
                    FamilyFieldV1::Family,
                    "Insert: session is not at an input prompt",
                ),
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
                    "Insert: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision != self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "Insert: the document revision changed since session snapshot",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Insert: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Insert: the request was already accepted",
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
                    "Insert: requests must be consecutive",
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
                        "Insert: a service reply is required while loading external model",
                    )),
                };
            }

            if matches!(input, ParsedInputV1::Cancel) {
                return Ok(StepOutcomeV1::Cancelled);
            }

            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => self.handle_enter(),
                ParsedInputV1::Option(option) => self.apply_option(option),
                ParsedInputV1::Select(_) => Ok(self.non_terminal_refusal(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "Insert: object selection is not a step in this command",
                )),
                ParsedInputV1::DefinitionName(name) => self.handle_definition_name(&name),
                ParsedInputV1::FilePath(path) => self.handle_file_path(&path),
                ParsedInputV1::ConflictResolution(res) => self.handle_conflict_resolution(res),
                ParsedInputV1::InsertionPoint(pt) => self.handle_insertion_point(pt),
                ParsedInputV1::Point(pt) => match self.stage {
                    StageV1::InsertionPoint => self.handle_insertion_point(pt),
                    _ => Ok(self.non_terminal_refusal(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::InsertionPoint,
                        "Insert: a point is only accepted at the insertion point prompt",
                    )),
                },
                ParsedInputV1::UniformScale(value) => self.handle_uniform_scale(value),
                ParsedInputV1::ScaleXyz(xyz) => self.handle_scale_xyz(xyz),
                ParsedInputV1::AngleDegrees(deg) => self.handle_angle_degrees(deg),
                ParsedInputV1::Scalar(value) => match self.stage {
                    StageV1::Scale => self.handle_uniform_scale(value),
                    StageV1::RotationAngle => self.handle_angle_degrees(value),
                    _ => Ok(self.non_terminal_refusal(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Option,
                        "Insert: a scalar value is not accepted at this prompt",
                    )),
                },
                ParsedInputV1::Text(text) => self.handle_text(&text),
            }
        }

        fn handle_enter(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::DefinitionOrFile
                | StageV1::ExternalFilePath
                | StageV1::ConflictResolution
                | StageV1::InsertionPoint => Ok(StepOutcomeV1::Cancelled),
                StageV1::Scale => {
                    if let Err(err) = validate_scale(self.options.scale, Some(self.correlation)) {
                        return Ok(StepOutcomeV1::Refused {
                            error: err,
                            terminal: false,
                        });
                    }
                    self.stage = StageV1::RotationAngle;
                    Ok(self.await_current())
                }
                StageV1::RotationAngle => self.emit_ready_plan(),
                StageV1::Service | StageV1::Closed => Ok(StepOutcomeV1::Cancelled),
            }
        }

        fn apply_option(&mut self, option: InsertOptionV1) -> Result<StepOutcomeV1, ErrorV1> {
            match option {
                InsertOptionV1::As(mode) => {
                    self.options.insert_as = mode;
                    Ok(self.await_current())
                }
                InsertOptionV1::ScaleMode(mode) => {
                    self.options.scale_mode = mode;
                    if mode == ScaleModeV1::Uniform {
                        let [sx, _, _] = self.options.scale;
                        self.options.scale = [sx, sx, sx];
                    }
                    Ok(self.await_current())
                }
                InsertOptionV1::ScaleUniform(value) => {
                    let scale = [value, value, value];
                    match validate_scale(scale, Some(self.correlation)) {
                        Ok(()) => {}
                        Err(err) if err.code == ErrorCodeV1::NonFinite => return Err(err),
                        Err(err) => {
                            return Ok(StepOutcomeV1::Refused {
                                error: err,
                                terminal: false,
                            });
                        }
                    }
                    self.options.scale_mode = ScaleModeV1::Uniform;
                    self.options.scale = scale;
                    Ok(self.await_current())
                }
                InsertOptionV1::ScaleXyz(xyz) => {
                    match validate_scale(xyz, Some(self.correlation)) {
                        Ok(()) => {}
                        Err(err) if err.code == ErrorCodeV1::NonFinite => return Err(err),
                        Err(err) => {
                            return Ok(StepOutcomeV1::Refused {
                                error: err,
                                terminal: false,
                            });
                        }
                    }
                    self.options.scale_mode = ScaleModeV1::Xyz;
                    self.options.scale = xyz;
                    Ok(self.await_current())
                }
                InsertOptionV1::Angle(deg) => {
                    if !deg.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::Angle,
                            "Insert: rotation angle is not finite",
                        ));
                    }
                    self.options.angle_degrees = deg;
                    Ok(self.await_current())
                }
                InsertOptionV1::File(path) => {
                    let trimmed = strip(&path);
                    if trimmed.is_empty() {
                        self.stage = StageV1::ExternalFilePath;
                        Ok(self.await_current())
                    } else {
                        self.request_external_file(trimmed)
                    }
                }
            }
        }

        fn handle_text(&mut self, raw: &str) -> Result<StepOutcomeV1, ErrorV1> {
            let word = strip(raw);
            if let Some(opt_outcome) = self.try_parse_inline_option(word)? {
                return Ok(opt_outcome);
            }
            match self.stage {
                StageV1::DefinitionOrFile => {
                    if word.eq_ignore_ascii_case("File") {
                        self.stage = StageV1::ExternalFilePath;
                        return Ok(self.await_current());
                    }
                    self.handle_definition_name(word)
                }
                StageV1::ExternalFilePath => self.handle_file_path(word),
                StageV1::ConflictResolution => {
                    if word.eq_ignore_ascii_case("KeepExisting") {
                        self.handle_conflict_resolution(ConflictResolutionV1::KeepExisting)
                    } else if word.eq_ignore_ascii_case("Replace") {
                        self.handle_conflict_resolution(ConflictResolutionV1::Replace)
                    } else if word.eq_ignore_ascii_case("KeepBoth") {
                        self.handle_conflict_resolution(ConflictResolutionV1::KeepBoth)
                    } else {
                        Ok(self.non_terminal_refusal(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::ConflictResolution,
                            "Insert: choose KeepExisting, Replace, or KeepBoth",
                        ))
                    }
                }
                StageV1::Scale => {
                    if self.options.scale_mode == ScaleModeV1::Xyz {
                        if let Some(xyz) = parse_xyz_csv(word) {
                            return self.handle_scale_xyz(xyz);
                        }
                    }
                    if let Ok(value) = word.parse::<f64>() {
                        return self.handle_uniform_scale(value);
                    }
                    Ok(self.non_terminal_refusal(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Text,
                        "Insert: enter a numeric scale factor or XYZ triple",
                    ))
                }
                StageV1::InsertionPoint | StageV1::RotationAngle => Ok(self.non_terminal_refusal(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Text,
                    "Insert: unrecognized option or text at this prompt",
                )),
                StageV1::Service | StageV1::Closed => Ok(self.non_terminal_refusal(
                    ErrorCodeV1::AlreadyComplete,
                    FamilyFieldV1::Family,
                    "Insert: text is not valid here",
                )),
            }
        }

        fn try_parse_inline_option(
            &mut self,
            word: &str,
        ) -> Result<Option<StepOutcomeV1>, ErrorV1> {
            let Some((key, val)) = word.split_once('=') else {
                return Ok(None);
            };
            let key = strip(key);
            let val = strip(val);
            if key.eq_ignore_ascii_case("As") {
                let mode = if val.eq_ignore_ascii_case("BlockInstance") {
                    InsertAsV1::BlockInstance
                } else if val.eq_ignore_ascii_case("Group") {
                    InsertAsV1::Group
                } else if val.eq_ignore_ascii_case("Objects") {
                    InsertAsV1::Objects
                } else {
                    return Ok(Some(self.non_terminal_refusal(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Option,
                        format!("Insert: unknown As mode '{val}' (expected BlockInstance, Group, or Objects)"),
                    )));
                };
                return self.apply_option(InsertOptionV1::As(mode)).map(Some);
            }
            if key.eq_ignore_ascii_case("Scale") {
                let mode = if val.eq_ignore_ascii_case("Uniform") {
                    ScaleModeV1::Uniform
                } else if val.eq_ignore_ascii_case("XYZ") {
                    ScaleModeV1::Xyz
                } else if let Ok(v) = val.parse::<f64>() {
                    return self.apply_option(InsertOptionV1::ScaleUniform(v)).map(Some);
                } else {
                    return Ok(Some(self.non_terminal_refusal(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Option,
                        format!("Insert: unknown Scale option '{val}'"),
                    )));
                };
                return self.apply_option(InsertOptionV1::ScaleMode(mode)).map(Some);
            }
            if key.eq_ignore_ascii_case("Angle") {
                let Ok(deg) = val.parse::<f64>() else {
                    return Ok(Some(self.non_terminal_refusal(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Angle,
                        format!("Insert: invalid angle '{val}'"),
                    )));
                };
                return self.apply_option(InsertOptionV1::Angle(deg)).map(Some);
            }
            if key.eq_ignore_ascii_case("File") {
                return self
                    .apply_option(InsertOptionV1::File(val.to_owned()))
                    .map(Some);
            }
            Ok(None)
        }

        fn handle_definition_name(&mut self, raw_name: &str) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::DefinitionOrFile {
                return Ok(self.non_terminal_refusal(
                    ErrorCodeV1::OutOfOrderRequest,
                    FamilyFieldV1::DefinitionName,
                    "Insert: block definition was already chosen",
                ));
            }
            let normalized = match normalize_definition_name(raw_name) {
                Ok(name) => name,
                Err(_) => {
                    return Ok(self.non_terminal_refusal(
                        ErrorCodeV1::InvalidDefinitionName,
                        FamilyFieldV1::DefinitionName,
                        "Insert: block definition name is invalid",
                    ));
                }
            };
            if let Some(def) = self.block_table.definition_by_name(&normalized) {
                if def.members.is_empty() {
                    return Ok(self.non_terminal_refusal(
                        ErrorCodeV1::EmptyMembers,
                        FamilyFieldV1::DefinitionName,
                        format!("Insert: block definition '{}' has no members", def.name),
                    ));
                }
                self.resolved_source = Some(ResolvedSource {
                    definition_id: def.id,
                    definition_name: def.name.clone(),
                    base_point: def.base_point,
                    link_mode: def.link_mode,
                    source_file: None,
                    source_sha256: None,
                    conflict_resolution: None,
                    external_members: Vec::new(),
                });
                self.stage = StageV1::InsertionPoint;
                return Ok(self.await_current());
            }

            let candidates: Vec<String> = self
                .block_table
                .definitions()
                .map(|d| d.name.clone())
                .collect();
            let suggestions = suggest_close_names(&normalized, &candidates, MAX_CLOSE_MATCHES);
            let diagnostic = if suggestions.is_empty() {
                format!("Insert: block definition '{normalized}' was not found")
            } else {
                format!(
                    "Insert: block definition '{normalized}' was not found; close matches: {}",
                    suggestions.join(", ")
                )
            };
            Ok(self.non_terminal_refusal(
                ErrorCodeV1::UnknownDefinition,
                FamilyFieldV1::DefinitionName,
                diagnostic,
            ))
        }

        fn handle_file_path(&mut self, raw_path: &str) -> Result<StepOutcomeV1, ErrorV1> {
            if !matches!(
                self.stage,
                StageV1::DefinitionOrFile | StageV1::ExternalFilePath
            ) {
                return Ok(self.non_terminal_refusal(
                    ErrorCodeV1::OutOfOrderRequest,
                    FamilyFieldV1::FilePath,
                    "Insert: external file cannot be set after source resolution",
                ));
            }
            let trimmed = strip(raw_path);
            if trimmed.is_empty() {
                return Ok(self.non_terminal_refusal(
                    ErrorCodeV1::InvalidFilePath,
                    FamilyFieldV1::FilePath,
                    "Insert: external file path is required",
                ));
            }
            self.request_external_file(trimmed)
        }

        fn request_external_file(&mut self, path: &str) -> Result<StepOutcomeV1, ErrorV1> {
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "Insert: service request counter exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::LoadExternalModel,
                },
                request: FamilyServiceRequestV1::LoadExternalModel {
                    path: path.to_owned(),
                },
            };
            self.stage = StageV1::Service;
            self.pending_path = Some(path.to_owned());
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn handle_conflict_resolution(
            &mut self,
            resolution: ConflictResolutionV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::ConflictResolution {
                return Ok(self.non_terminal_refusal(
                    ErrorCodeV1::OutOfOrderRequest,
                    FamilyFieldV1::ConflictResolution,
                    "Insert: conflict resolution is not active",
                ));
            }
            let Some(conflict) = self.pending_conflict.take() else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::ConflictResolution,
                    "Insert: missing pending conflict state",
                ));
            };
            let source = match resolution {
                ConflictResolutionV1::KeepExisting => {
                    let existing = self
                        .block_table
                        .definition(conflict.existing_id)
                        .ok_or_else(|| {
                            self.error(
                                ErrorCodeV1::UnknownDefinition,
                                Some(self.correlation),
                                FamilyFieldV1::ConflictResolution,
                                "Insert: existing block definition is missing from block table",
                            )
                        })?;
                    ResolvedSource {
                        definition_id: existing.id,
                        definition_name: existing.name.clone(),
                        base_point: existing.base_point,
                        link_mode: existing.link_mode,
                        source_file: Some(conflict.path),
                        source_sha256: conflict.source_sha256,
                        conflict_resolution: Some(resolution),
                        external_members: Vec::new(),
                    }
                }
                ConflictResolutionV1::Replace => {
                    let mut check_table = self.block_table.clone();
                    check_table
                        .set_definition_members(
                            conflict.existing_id,
                            conflict.incoming_members.clone(),
                        )
                        .map_err(|err| {
                            map_block_error(
                                err,
                                Some(self.correlation),
                                FamilyFieldV1::ConflictResolution,
                            )
                        })?;
                    ResolvedSource {
                        definition_id: conflict.existing_id,
                        definition_name: conflict.existing_name,
                        base_point: conflict.incoming_base_point,
                        link_mode: BlockLinkMode::Embedded,
                        source_file: Some(conflict.path),
                        source_sha256: conflict.source_sha256,
                        conflict_resolution: Some(resolution),
                        external_members: conflict.incoming_members,
                    }
                }
                ConflictResolutionV1::KeepBoth => {
                    let unique_name = self
                        .block_table
                        .next_unique_definition_name(&conflict.incoming_name)
                        .map_err(|err| {
                            map_block_error(
                                err,
                                Some(self.correlation),
                                FamilyFieldV1::ConflictResolution,
                            )
                        })?;
                    let new_id = next_definition_id(&self.block_table, Some(self.correlation))?;
                    ResolvedSource {
                        definition_id: new_id,
                        definition_name: unique_name,
                        base_point: conflict.incoming_base_point,
                        link_mode: BlockLinkMode::Embedded,
                        source_file: Some(conflict.path),
                        source_sha256: conflict.source_sha256,
                        conflict_resolution: Some(resolution),
                        external_members: conflict.incoming_members,
                    }
                }
            };
            self.resolved_source = Some(source);
            self.stage = StageV1::InsertionPoint;
            Ok(self.await_current())
        }

        fn handle_insertion_point(&mut self, point: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::InsertionPoint {
                return Ok(self.non_terminal_refusal(
                    ErrorCodeV1::OutOfOrderRequest,
                    FamilyFieldV1::InsertionPoint,
                    "Insert: insertion point is not the current prompt",
                ));
            }
            validate_finite_point(
                point,
                Some(self.correlation),
                FamilyFieldV1::InsertionPoint,
                "Insert: insertion point is not finite",
            )?;
            self.insertion_point = Some(point);
            self.stage = StageV1::Scale;
            Ok(self.await_current())
        }

        fn handle_uniform_scale(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::Scale {
                return Ok(self.non_terminal_refusal(
                    ErrorCodeV1::OutOfOrderRequest,
                    FamilyFieldV1::Scale,
                    "Insert: scale is not the current prompt",
                ));
            }
            let scale = [value, value, value];
            match validate_scale(scale, Some(self.correlation)) {
                Ok(()) => {}
                Err(err) if err.code == ErrorCodeV1::NonFinite => return Err(err),
                Err(err) => {
                    return Ok(StepOutcomeV1::Refused {
                        error: err,
                        terminal: false,
                    });
                }
            }
            self.options.scale_mode = ScaleModeV1::Uniform;
            self.options.scale = scale;
            self.stage = StageV1::RotationAngle;
            Ok(self.await_current())
        }

        fn handle_scale_xyz(&mut self, xyz: [f64; 3]) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::Scale {
                return Ok(self.non_terminal_refusal(
                    ErrorCodeV1::OutOfOrderRequest,
                    FamilyFieldV1::Scale,
                    "Insert: scale is not the current prompt",
                ));
            }
            match validate_scale(xyz, Some(self.correlation)) {
                Ok(()) => {}
                Err(err) if err.code == ErrorCodeV1::NonFinite => return Err(err),
                Err(err) => {
                    return Ok(StepOutcomeV1::Refused {
                        error: err,
                        terminal: false,
                    });
                }
            }
            self.options.scale_mode = ScaleModeV1::Xyz;
            self.options.scale = xyz;
            self.stage = StageV1::RotationAngle;
            Ok(self.await_current())
        }

        fn handle_angle_degrees(&mut self, degrees: f64) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::RotationAngle {
                return Ok(self.non_terminal_refusal(
                    ErrorCodeV1::OutOfOrderRequest,
                    FamilyFieldV1::Angle,
                    "Insert: rotation angle is not the current prompt",
                ));
            }
            if !degrees.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Angle,
                    "Insert: rotation angle is not finite",
                ));
            }
            self.options.angle_degrees = degrees;
            self.emit_ready_plan()
        }

        fn emit_ready_plan(&self) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(source) = &self.resolved_source else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::DefinitionName,
                    "Insert: definition source is incomplete",
                ));
            };
            let Some(insertion_point) = self.insertion_point else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::InsertionPoint,
                    "Insert: insertion point is incomplete",
                ));
            };
            validate_scale(self.options.scale, Some(self.correlation))?;
            let angle_degrees = self.options.angle_degrees;
            let angle_radians = angle_degrees.to_radians();
            if !angle_radians.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Angle,
                    "Insert: rotation angle overflows radians",
                ));
            }
            let transform = build_insert_transform(
                source.base_point,
                insertion_point,
                self.options.scale,
                angle_radians,
                self.cplane.z_axis,
                Some(self.correlation),
            )?;
            let placed_instance = match self.options.insert_as {
                InsertAsV1::BlockInstance => Some(BlockInstance {
                    id: next_object_id(&self.block_table, Some(self.correlation))?,
                    definition_id: source.definition_id,
                    transform,
                    layer_id: self.current_layer_id,
                    state: ObjectState::Normal,
                    group_ids: Vec::new(),
                }),
                InsertAsV1::Group | InsertAsV1::Objects => None,
            };
            let link_mode = if source.source_file.is_some()
                && source.conflict_resolution != Some(ConflictResolutionV1::KeepExisting)
            {
                BlockLinkMode::Embedded
            } else {
                source.link_mode
            };
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands: Vec::new(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::Insert {
                    definition_id: source.definition_id,
                    definition_name: source.definition_name.clone(),
                    source_file: source.source_file.clone(),
                    source_sha256: source.source_sha256,
                    link_mode,
                    conflict_resolution: source.conflict_resolution,
                    external_members: source.external_members.clone(),
                    insert_as: self.options.insert_as,
                    current_layer_id: self.current_layer_id,
                    current_layer: self.current_layer.clone(),
                    base_point: source.base_point,
                    insertion_point,
                    scale: self.options.scale,
                    angle_degrees,
                    angle_radians,
                    cplane: self.cplane,
                    transform,
                    placed_instance,
                    preserve_exact_analytic_members: true,
                },
            };
            plan.validate()?;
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
                    "Insert: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "Insert: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "Insert: service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "Insert: service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "Insert: service reply does not match pending request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "Insert: service reply has wrong kind",
                ));
            }

            let path = self.pending_path.clone().unwrap_or_default();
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
                                "Insert: service refusal belongs to another session or document",
                            ));
                        }
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::ExternalModelLoaded {
                    incoming_name,
                    base_point,
                    members,
                    exact_members_preserved,
                    source_sha256,
                } => {
                    let normalized_in =
                        normalize_definition_name(&incoming_name).map_err(|err| {
                            map_block_error(err, Some(*event), FamilyFieldV1::ServiceReply)
                        })?;
                    if members.is_empty() {
                        return Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::EmptyMembers,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                format!("Insert: external model '{normalized_in}' has no members"),
                                false,
                            ),
                            terminal: true,
                        });
                    }
                    validate_external_members(
                        &members,
                        &self.block_table,
                        Some(*event),
                        FamilyFieldV1::ServiceReply,
                    )?;
                    if !exact_members_preserved {
                        return Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::TessellatedGeometryRefused,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "Insert: external model must preserve exact analytic members",
                                false,
                            ),
                            terminal: true,
                        });
                    }
                    if source_sha256 == [0u8; 32] {
                        return Err(self.error(
                            ErrorCodeV1::InvalidIdentity,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            "Insert: external model source SHA-256 digest cannot be nil",
                        ));
                    }
                    if let Some(existing) = self.block_table.definition_by_name(&normalized_in) {
                        self.pending = None;
                        self.pending_conflict = Some(PendingConflict {
                            path,
                            source_sha256: Some(source_sha256),
                            incoming_name: normalized_in,
                            existing_id: existing.id,
                            existing_name: existing.name.clone(),
                            incoming_base_point: base_point,
                            incoming_members: members,
                        });
                        self.stage = StageV1::ConflictResolution;
                        return Ok(self.await_current());
                    }
                    let definition_id = next_definition_id(&self.block_table, Some(*event))?;
                    self.pending = None;
                    self.resolved_source = Some(ResolvedSource {
                        definition_id,
                        definition_name: normalized_in,
                        base_point,
                        link_mode: BlockLinkMode::Embedded,
                        source_file: Some(path),
                        source_sha256: Some(source_sha256),
                        conflict_resolution: None,
                        external_members: members,
                    });
                    self.stage = StageV1::InsertionPoint;
                    Ok(self.await_current())
                }
                FamilyServiceResultV1::ExternalModelConflict {
                    incoming_name,
                    existing_name,
                    base_point,
                    members,
                    exact_members_preserved,
                    source_sha256,
                } => {
                    let normalized_in =
                        normalize_definition_name(&incoming_name).map_err(|err| {
                            map_block_error(err, Some(*event), FamilyFieldV1::ServiceReply)
                        })?;
                    let normalized_ex =
                        normalize_definition_name(&existing_name).map_err(|err| {
                            map_block_error(err, Some(*event), FamilyFieldV1::ServiceReply)
                        })?;
                    if members.is_empty() {
                        return Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::EmptyMembers,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                format!("Insert: external model '{normalized_in}' has no members"),
                                false,
                            ),
                            terminal: true,
                        });
                    }
                    validate_external_members(
                        &members,
                        &self.block_table,
                        Some(*event),
                        FamilyFieldV1::ServiceReply,
                    )?;
                    if !exact_members_preserved {
                        return Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::TessellatedGeometryRefused,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "Insert: external model must preserve exact analytic members",
                                false,
                            ),
                            terminal: true,
                        });
                    }
                    if source_sha256 == [0u8; 32] {
                        return Err(self.error(
                            ErrorCodeV1::InvalidIdentity,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            "Insert: external model conflict SHA-256 digest cannot be nil",
                        ));
                    }
                    let existing = self
                        .block_table
                        .definition_by_name(&normalized_ex)
                        .ok_or_else(|| {
                            self.error(
                                ErrorCodeV1::UnknownDefinition,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                format!(
                                    "Insert: conflicting definition '{normalized_ex}' was not found in block table"
                                ),
                            )
                        })?;
                    self.pending = None;
                    self.pending_conflict = Some(PendingConflict {
                        path,
                        source_sha256: Some(source_sha256),
                        incoming_name: normalized_in,
                        existing_id: existing.id,
                        existing_name: existing.name.clone(),
                        incoming_base_point: base_point,
                        incoming_members: members,
                    });
                    self.stage = StageV1::ConflictResolution;
                    Ok(self.await_current())
                }
            }
        }
    }

    /// Build `T(insertion) * R(angle_radians about CPlane Z) * S(sx, sy, sz) * T(-base)`
    /// as a validated [`AffineTransform4x4`].
    pub fn build_insert_transform(
        base: Point3,
        insertion: Point3,
        scale: [f64; 3],
        angle_radians: f64,
        cplane_z: Point3,
        correlation: Option<CorrelationV1>,
    ) -> Result<AffineTransform4x4, ErrorV1> {
        validate_finite_point(
            base,
            correlation,
            FamilyFieldV1::Plan,
            "Insert: base point is not finite",
        )?;
        validate_finite_point(
            insertion,
            correlation,
            FamilyFieldV1::InsertionPoint,
            "Insert: insertion point is not finite",
        )?;
        validate_scale(scale, correlation)?;
        validate_finite_scalar(
            angle_radians,
            correlation,
            FamilyFieldV1::Angle,
            "Insert: angle is not finite",
        )?;
        let unit_z = normalize_axis(cplane_z, correlation)?;

        let [bx, by, bz] = base;
        let [ix, iy, iz] = insertion;
        let [sx, sy, sz] = scale;
        let t_neg_base = AffineTransform4x4::translation(-bx, -by, -bz)
            .map_err(|err| map_block_error(err, correlation, FamilyFieldV1::Plan))?;
        let s_mat = AffineTransform4x4::scale(sx, sy, sz)
            .map_err(|err| map_block_error(err, correlation, FamilyFieldV1::Scale))?;
        let r_mat = rotation_axis_angle(unit_z, angle_radians, correlation)?;
        let t_ins = AffineTransform4x4::translation(ix, iy, iz)
            .map_err(|err| map_block_error(err, correlation, FamilyFieldV1::InsertionPoint))?;

        let scaled = s_mat
            .compose(&t_neg_base)
            .map_err(|err| map_block_error(err, correlation, FamilyFieldV1::Plan))?;
        let rotated = r_mat
            .compose(&scaled)
            .map_err(|err| map_block_error(err, correlation, FamilyFieldV1::Plan))?;
        t_ins
            .compose(&rotated)
            .map_err(|err| map_block_error(err, correlation, FamilyFieldV1::Plan))
    }

    fn rotation_axis_angle(
        unit_axis: Point3,
        angle_radians: f64,
        correlation: Option<CorrelationV1>,
    ) -> Result<AffineTransform4x4, ErrorV1> {
        let [kx, ky, kz] = unit_axis;
        let c = angle_radians.dcos();
        let s = angle_radians.dsin();
        let t = 1.0 - c;
        AffineTransform4x4::from_rows([
            [
                c + kx * kx * t,
                kx * ky * t - kz * s,
                kx * kz * t + ky * s,
                0.0,
            ],
            [
                ky * kx * t + kz * s,
                c + ky * ky * t,
                ky * kz * t - kx * s,
                0.0,
            ],
            [
                kz * kx * t - ky * s,
                kz * ky * t + kx * s,
                c + kz * kz * t,
                0.0,
            ],
            [0.0, 0.0, 0.0, 1.0],
        ])
        .map_err(|err| map_block_error(err, correlation, FamilyFieldV1::Plan))
    }

    fn next_definition_id(
        table: &BlockTable,
        correlation: Option<CorrelationV1>,
    ) -> Result<BlockDefinitionId, ErrorV1> {
        if table.definition_count() >= MAX_BLOCK_DEFINITIONS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::BlockTable,
                "Insert: block definition table capacity exceeded",
                false,
            ));
        }
        if let Some(last_id) = table.definitions().map(|d| d.id).max() {
            if let Some(next_id) = last_id.checked_add(1) {
                return Ok(next_id);
            }
        } else {
            return Ok(1);
        }
        for candidate in 1..=u64::MAX {
            if table.definition(candidate).is_none() {
                return Ok(candidate);
            }
        }
        Err(ErrorV1::new(
            ErrorCodeV1::LimitExceeded,
            correlation,
            FamilyFieldV1::BlockTable,
            "Insert: block definition ID space exhausted",
            false,
        ))
    }

    fn next_object_id(
        table: &BlockTable,
        correlation: Option<CorrelationV1>,
    ) -> Result<ObjectId, ErrorV1> {
        let max_instance = table.instances().map(|i| i.id).max().unwrap_or(0);
        if let Some(mut candidate) = max_instance.checked_add(1) {
            while table.instance(candidate).is_some() || table.is_non_instance(candidate) {
                candidate = candidate.checked_add(1).ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::BlockTable,
                        "Insert: object ID space exhausted",
                        false,
                    )
                })?;
            }
            return Ok(candidate);
        }
        for candidate in 1..=u64::MAX {
            if table.instance(candidate).is_none() && !table.is_non_instance(candidate) {
                return Ok(candidate);
            }
        }
        Err(ErrorV1::new(
            ErrorCodeV1::LimitExceeded,
            correlation,
            FamilyFieldV1::BlockTable,
            "Insert: object ID space exhausted",
            false,
        ))
    }

    fn map_block_error(
        err: BlockError,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> ErrorV1 {
        let code = match err {
            BlockError::NilId | BlockError::DuplicateId => ErrorCodeV1::InvalidIdentity,
            BlockError::InvalidName => ErrorCodeV1::InvalidDefinitionName,
            BlockError::DuplicateName => ErrorCodeV1::NameConflict,
            BlockError::DefinitionNotFound | BlockError::InstanceNotFound => {
                ErrorCodeV1::UnknownDefinition
            }
            BlockError::DefinitionInUse => ErrorCodeV1::UnsupportedRoute,
            BlockError::CycleDetected => ErrorCodeV1::CycleDetected,
            BlockError::NestingDepthExceeded => ErrorCodeV1::NestingDepthExceeded,
            BlockError::CapacityExceeded => ErrorCodeV1::LimitExceeded,
            BlockError::InvalidTransform
            | BlockError::SingularTransform
            | BlockError::NonOrthogonalTransform
            | BlockError::InvalidMirrorNormal => ErrorCodeV1::InvalidTransform,
        };
        ErrorV1::new(code, correlation, field, format!("Insert: {err}"), false)
    }

    fn validate_members_slice(
        members: &[BlockMember],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if members.len() > MAX_BLOCK_MEMBERS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                "Insert: block member count exceeds limit",
                false,
            ));
        }
        let mut seen_ids = BTreeSet::new();
        for member in members {
            if member.id == NIL_ID || member.layer_id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    field,
                    "Insert: block member or layer identity cannot be nil",
                    false,
                ));
            }
            if !seen_ids.insert(member.id) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    field,
                    "Insert: duplicate block member identity",
                    false,
                ));
            }
            match member.kind {
                BlockMemberKind::Geometry { object_id, .. } => {
                    if object_id == NIL_ID {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            correlation,
                            field,
                            "Insert: geometry member object_id cannot be nil",
                            false,
                        ));
                    }
                }
                BlockMemberKind::NestedInstance {
                    instance_id,
                    definition_id,
                    transform,
                } => {
                    if instance_id == NIL_ID || definition_id == NIL_ID {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            correlation,
                            field,
                            "Insert: nested instance or definition identity cannot be nil",
                            false,
                        ));
                    }
                    transform
                        .validate()
                        .map_err(|err| map_block_error(err, correlation, field))?;
                }
            }
        }
        Ok(())
    }

    fn validate_external_members(
        members: &[BlockMember],
        table: &BlockTable,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        validate_members_slice(members, correlation, field)?;
        for member in members {
            if let BlockMemberKind::NestedInstance { definition_id, .. } = member.kind {
                if table.definition(definition_id).is_none() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnknownDefinition,
                        correlation,
                        field,
                        "Insert: external nested member references unknown block definition",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn normalize_axis(axis: Point3, correlation: Option<CorrelationV1>) -> Result<Point3, ErrorV1> {
        validate_finite_point(
            axis,
            correlation,
            FamilyFieldV1::CPlane,
            "Insert: CPlane Z axis is not finite",
        )?;
        let [x, y, z] = axis;
        let len_sq = x * x + y * y + z * z;
        if !len_sq.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::CPlane,
                "Insert: CPlane Z axis overflows",
                false,
            ));
        }
        let len = len_sq.sqrt();
        if !len.is_finite() || len <= AXIS_NORM_EPS {
            return Err(ErrorV1::new(
                ErrorCodeV1::DegenerateCPlaneAxis,
                correlation,
                FamilyFieldV1::CPlane,
                "Insert: CPlane Z axis cannot be zero-length",
                false,
            ));
        }
        Ok([x / len, y / len, z / len])
    }

    fn parse_xyz_csv(text: &str) -> Option<[f64; 3]> {
        let mut iter = text.split(',').map(strip);
        let x = iter.next()?.parse::<f64>().ok()?;
        let y = iter.next()?.parse::<f64>().ok()?;
        let z = iter.next()?.parse::<f64>().ok()?;
        if iter.next().is_some() {
            return None;
        }
        Some([x, y, z])
    }

    fn bound_utf8_text(mut text: String, max_bytes: usize) -> String {
        if text.len() <= max_bytes {
            return text;
        }
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text
    }

    fn suggest_close_names(query: &str, candidates: &[String], max_count: usize) -> Vec<String> {
        let q_lower = fold_definition_name(query);
        if q_lower.is_empty() || candidates.is_empty() || max_count == 0 {
            return Vec::new();
        }
        let q_chars: Vec<char> = q_lower.chars().collect();
        let max_dist = (q_chars.len().div_ceil(2)).max(2);
        let mut fuzzy_cells_used = 0usize;

        let mut ranked: BTreeMap<(u8, usize, String), String> = BTreeMap::new();
        for candidate in candidates {
            let trimmed = strip(candidate);
            if trimmed.is_empty() {
                continue;
            }
            let c_lower = fold_definition_name(trimmed);
            let c_chars: Vec<char> = c_lower.chars().collect();
            let len_diff = q_chars.len().abs_diff(c_chars.len());
            let prefix = c_lower.starts_with(&q_lower) || q_lower.starts_with(&c_lower);
            let substr = !prefix && (c_lower.contains(&q_lower) || q_lower.contains(&c_lower));
            let subseq = !prefix && !substr && is_subsequence(&q_chars, &c_chars);

            let mut dist = len_diff;
            let mut fuzzy_match = false;
            if !prefix
                && !substr
                && q_chars.len() <= MAX_FUZZY_CHARS
                && c_chars.len() <= MAX_FUZZY_CHARS
                && len_diff <= max_dist
            {
                let needed = q_chars.len().saturating_mul(c_chars.len());
                if fuzzy_cells_used.saturating_add(needed) <= MAX_FUZZY_CELLS {
                    fuzzy_cells_used = fuzzy_cells_used.saturating_add(needed);
                    dist = levenshtein_chars(&q_chars, &c_chars);
                    fuzzy_match = dist <= max_dist;
                }
            }

            let bucket = if prefix {
                Some(0u8)
            } else if substr {
                Some(1u8)
            } else if subseq || fuzzy_match {
                Some(2u8)
            } else {
                None
            };
            if let Some(bucket) = bucket {
                ranked.insert((bucket, dist, c_lower), trimmed.to_owned());
            }
        }
        ranked.into_values().take(max_count).collect()
    }

    fn is_subsequence(needle: &[char], haystack: &[char]) -> bool {
        if needle.is_empty() {
            return true;
        }
        let mut idx = 0usize;
        for &ch in haystack {
            if needle.get(idx) == Some(&ch) {
                idx += 1;
                if idx == needle.len() {
                    return true;
                }
            }
        }
        false
    }

    fn levenshtein_chars(a: &[char], b: &[char]) -> usize {
        let cols = b.len() + 1;
        let mut prev: Vec<usize> = (0..cols).collect();
        let mut curr = vec![0usize; cols];

        for (i, &ca) in a.iter().enumerate() {
            if let Some(first) = curr.get_mut(0) {
                *first = i + 1;
            }
            for (j, &cb) in b.iter().enumerate() {
                let cost = usize::from(ca != cb);
                let del = prev
                    .get(j + 1)
                    .copied()
                    .unwrap_or(usize::MAX)
                    .saturating_add(1);
                let ins = curr.get(j).copied().unwrap_or(usize::MAX).saturating_add(1);
                let sub = prev
                    .get(j)
                    .copied()
                    .unwrap_or(usize::MAX)
                    .saturating_add(cost);
                if let Some(cell) = curr.get_mut(j + 1) {
                    *cell = del.min(ins).min(sub);
                }
            }
            std::mem::swap(&mut prev, &mut curr);
        }
        prev.get(b.len()).copied().unwrap_or(0)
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
                "Insert: correlation identity is nil",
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
                "Insert: operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "Insert: component owner identity is nil",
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

    fn validate_nonempty_text(
        text: &str,
        payload_bytes: &mut usize,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        empty_msg: &str,
    ) -> Result<(), ErrorV1> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                "Insert: text field exceeds limit",
                false,
            ));
        }
        *payload_bytes = payload_bytes.checked_add(text.len()).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                "Insert: payload size overflows",
                false,
            )
        })?;
        if *payload_bytes > MAX_PAYLOAD_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                "Insert: aggregate payload exceeds limit",
                false,
            ));
        }
        if strip(text).is_empty() {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidDefinitionName,
                correlation,
                field,
                empty_msg,
                false,
            ));
        }
        Ok(())
    }

    fn validate_finite_scalar(
        value: f64,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        if !value.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                diagnostic,
                false,
            ));
        }
        Ok(())
    }

    fn validate_finite_point(
        point: Point3,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        if !point.iter().all(|v| v.is_finite()) {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                diagnostic,
                false,
            ));
        }
        Ok(())
    }

    fn validate_scale(scale: [f64; 3], correlation: Option<CorrelationV1>) -> Result<(), ErrorV1> {
        let [sx, sy, sz] = scale;
        if !sx.is_finite() || !sy.is_finite() || !sz.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::Scale,
                "Insert: scale factor is not finite",
                false,
            ));
        }
        if sx == 0.0 || sy == 0.0 || sz == 0.0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidScale,
                correlation,
                FamilyFieldV1::Scale,
                "Insert: scale cannot be 0.0 on any axis",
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
                "Insert: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        let corr = Some(input.correlation);
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                corr,
                FamilyFieldV1::RequestId,
                "Insert: begin uses request 1",
                false,
            ));
        }
        let op_records = operand_records(&input.operands).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::Operand,
                "Insert: operand record count overflows",
                false,
            )
        })?;
        let total = op_records
            .checked_add(input.family.block_table.definition_count())
            .ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::BlockTable,
                    "Insert: input record count overflows",
                    false,
                )
            })?;
        if total > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::BlockTable,
                "Insert: input exceeds record limit",
                false,
            ));
        }
        for operand in &input.operands {
            validate_operand(operand)?;
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::CPlane,
                    "Insert: input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::CPlane,
                    "Insert: input frame disagrees with family cplane",
                    false,
                ));
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                corr,
                FamilyFieldV1::CPlane,
                "Insert: family cplane is not finite",
                false,
            ));
        }
        normalize_axis(input.family.cplane.z_axis, corr)?;

        if input.family.current_layer_id == NIL_ID
            || input.family.current_layer.len() > MAX_TEXT_BYTES
            || strip(&input.family.current_layer).is_empty()
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidLayer,
                corr,
                FamilyFieldV1::CurrentLayer,
                "Insert: current layer id or name is invalid",
                false,
            ));
        }

        validate_scale(input.family.options.scale, corr)?;
        if input.family.options.scale_mode == ScaleModeV1::Uniform {
            let [sx, sy, sz] = input.family.options.scale;
            if sx != sy || sy != sz {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidScale,
                    corr,
                    FamilyFieldV1::Scale,
                    "Insert: uniform scale mode requires equal X, Y, Z defaults",
                    false,
                ));
            }
        }
        validate_finite_scalar(
            input.family.options.angle_degrees,
            corr,
            FamilyFieldV1::Angle,
            "Insert: default angle is not finite",
        )?;

        let mut payload_bytes = input.family.current_layer.len();
        for def in input.family.block_table.definitions() {
            normalize_definition_name(&def.name)
                .map_err(|err| map_block_error(err, corr, FamilyFieldV1::BlockTable))?;
            payload_bytes = payload_bytes.checked_add(def.name.len()).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::BlockTable,
                    "Insert: payload size overflows",
                    false,
                )
            })?;
            if payload_bytes > MAX_PAYLOAD_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::BlockTable,
                    "Insert: aggregate payload exceeds limit",
                    false,
                ));
            }
            validate_finite_point(
                def.base_point,
                corr,
                FamilyFieldV1::BlockTable,
                "Insert: existing block definition base point is not finite",
            )?;
        }

        match input.family.operation {
            InsertOperationV1::Insert => {}
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let corr = Some(event.correlation);
        match &event.value {
            EventValueV1::Parsed(input) => match input {
                ParsedInputV1::Text(text)
                | ParsedInputV1::DefinitionName(text)
                | ParsedInputV1::FilePath(text) => {
                    if text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Text,
                            "Insert: text exceeds limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    let count = operand_records(operands).ok_or_else(|| {
                        ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Operand,
                            "Insert: selection exceeds record limit",
                            false,
                        )
                    })?;
                    if count > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Operand,
                            "Insert: selection exceeds record limit",
                            false,
                        ));
                    }
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::Point(pt) | ParsedInputV1::InsertionPoint(pt) => {
                    validate_finite_point(
                        *pt,
                        corr,
                        FamilyFieldV1::InsertionPoint,
                        "Insert: point is not finite",
                    )?;
                }
                ParsedInputV1::Scalar(v)
                | ParsedInputV1::UniformScale(v)
                | ParsedInputV1::AngleDegrees(v) => {
                    validate_finite_scalar(
                        *v,
                        corr,
                        FamilyFieldV1::Scale,
                        "Insert: scalar is not finite",
                    )?;
                }
                ParsedInputV1::ScaleXyz(xyz) => {
                    for v in xyz {
                        validate_finite_scalar(
                            *v,
                            corr,
                            FamilyFieldV1::Scale,
                            "Insert: scale component is not finite",
                        )?;
                    }
                }
                ParsedInputV1::Option(opt) => match opt {
                    InsertOptionV1::ScaleUniform(v) | InsertOptionV1::Angle(v) => {
                        validate_finite_scalar(
                            *v,
                            corr,
                            FamilyFieldV1::Option,
                            "Insert: option value is not finite",
                        )?;
                    }
                    InsertOptionV1::ScaleXyz(xyz) => {
                        for v in xyz {
                            validate_finite_scalar(
                                *v,
                                corr,
                                FamilyFieldV1::Scale,
                                "Insert: scale component is not finite",
                            )?;
                        }
                    }
                    InsertOptionV1::File(path) => {
                        if path.len() > MAX_TEXT_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::FilePath,
                                "Insert: file path exceeds limit",
                                false,
                            ));
                        }
                    }
                    InsertOptionV1::As(_) | InsertOptionV1::ScaleMode(_) => {}
                },
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::ConflictResolution(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        corr,
                        FamilyFieldV1::SchemaVersion,
                        "Insert: unsupported service reply schema version",
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::ExternalModelLoaded {
                        incoming_name,
                        base_point,
                        members,
                        ..
                    } => {
                        if incoming_name.len() > MAX_TEXT_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "Insert: definition name exceeds limit",
                                false,
                            ));
                        }
                        if members.len() > MAX_BLOCK_MEMBERS {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "Insert: external member count exceeds limit",
                                false,
                            ));
                        }
                        validate_finite_point(
                            *base_point,
                            corr,
                            FamilyFieldV1::ServiceReply,
                            "Insert: external base point is not finite",
                        )?;
                    }
                    FamilyServiceResultV1::ExternalModelConflict {
                        incoming_name,
                        existing_name,
                        base_point,
                        members,
                        ..
                    } => {
                        if incoming_name.len() > MAX_TEXT_BYTES
                            || existing_name.len() > MAX_TEXT_BYTES
                        {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "Insert: definition name exceeds limit",
                                false,
                            ));
                        }
                        if members.len() > MAX_BLOCK_MEMBERS {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "Insert: external member count exceeds limit",
                                false,
                            ));
                        }
                        validate_finite_point(
                            *base_point,
                            corr,
                            FamilyFieldV1::ServiceReply,
                            "Insert: external base point is not finite",
                        )?;
                    }
                    FamilyServiceResultV1::NamedRefusal(_) => {}
                }
            }
        }
        Ok(())
    }
}
