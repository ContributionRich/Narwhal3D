//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline V1 command-state and planning foundation for `Orient` (two-point)
//! and `Orient3Pt` (three-point) (#703).
//!
//! # Public source authority
//!
//! - `narwhal3d/commands.py`: `OrientCmd` and `Orient3PtCmd` (READ, eventual
//!   retirement target only; 0 Python bytes changed here)
//! - `native/command_core/src/protocol.rs`: `Descriptor`, `Descriptor::validate`,
//!   `StepKind`, `OptionKind`, `OptionSpec`, `Value`, `CPlane`, `strip`
//! - `narwhal_pure_core::cplane`: `normalize`, `cross`
//!
//! # Measured compatibility behaviour
//!
//! - `Orient` (`OrientOperationV1::Orient2Point`):
//!   - Steps: `Select objects to orient:`, `Reference point 1:`,
//!     `Reference point 2:`, `Target point 1 <Reference point 1>:`,
//!     `Target point 2:`.
//!   - Options: `Copy` toggle (default `false`), `Scale` enum (`No`, `1D`, `3D`;
//!     default `No`).
//!   - Target-1 Enter default: pressing `Enter` at `Target point 1` uses
//!     `target1_default` when provided, otherwise staged `Reference point 1`.
//!   - Coincident reference or target pairs (`normalize(p2 - p1)` is `None`)
//!     are refused terminally with `CoincidentPair` (`"Orient: two reference
//!     (or target) points coincide"`), emitting no `PlanV1`.
//! - `Orient3Pt` (`OrientOperationV1::Orient3Point`):
//!   - Steps: `Select objects to orient:`, `Reference point 1:`,
//!     `Reference point 2:`, `Reference point 3:`, `Target point 1:`,
//!     `Target point 2:`, `Target point 3:`.
//!   - Options: `Copy` toggle (default `false`), `Scale` toggle (default
//!     `false`, mapping to `OrientScaleModeV1::No` vs `ThreeD`).
//!   - No Target-1 Enter default: `Enter` at `Target point 1` cancels.
//!   - Collinear reference or target triples (`normalize(cross(x, q - o))` is
//!     `None`) are refused terminally with `CollinearTriple` (`"Orient3Pt:
//!     three reference (or target) points are in a line"`), emitting no
//!     `PlanV1`.
//!   - Scale witness: when `Scale=Yes`, uniform scale factor is the ratio of
//!     the first-two-point target distance to the first-two-point reference
//!     distance (`scale_witness_pair = [0, 1]`). The third target point is for
//!     orientation only and never becomes the scale witness.
//!
//! # OURS choices and honest activation boundary
//!
//! - The V1 record types, correlation/request sequence rules, service
//!   correlation checks, and resource bounds (`MAX_RECORDS_V1 = 65_536`,
//!   `MAX_OUTPUT_INSTANCES_V1 = 65_536`, `MAX_TEXT_BYTES_V1 = 16_384`,
//!   `MAX_PAYLOAD_BYTES_V1 = 33_554_432`) are `OURS` project policy.
//! - Production activation is deferred: this module exports only the offline
//!   Rust namespace `other_commands::orient::v1`. It does not allocate a
//!   production `CommandId`, set `Executor::Native`, register a C ABI export,
//!   compute shared affine/preview matrices, or mutate any document.

/// Version 1 offline Rust contract for `Orient` and `Orient3Pt`.
pub mod v1 {
    use crate::protocol::{strip, CPlane, Descriptor, OptionKind, OptionSpec, StepKind, Value};
    use narwhal_pure_core::cplane::{cross, normalize};

    /// Supported V1 schema version for all envelopes in this module.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum total
    /// records across nested operand/component/action lists.
    pub const MAX_RECORDS_V1: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum planned
    /// output instances emitted by one [`PlanV1`].
    pub const MAX_OUTPUT_INSTANCES_V1: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum UTF-8 byte
    /// length for any single text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum aggregate
    /// text/blob/token payload bytes across one envelope.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// MEASURED (`narwhal3d/commands.py` `OrientCmd` / `Orient3PtCmd`): operand selection prompt.
    pub const ORIENT_SELECT_PROMPT_V1: &str = "Select objects to orient:";
    /// MEASURED (`OrientCmd` / `Orient3PtCmd`): first reference point prompt.
    pub const ORIENT_REF1_PROMPT_V1: &str = "Reference point 1:";
    /// MEASURED (`OrientCmd` / `Orient3PtCmd`): second reference point prompt.
    pub const ORIENT_REF2_PROMPT_V1: &str = "Reference point 2:";
    /// MEASURED (`Orient3PtCmd`): third reference point prompt.
    pub const ORIENT3PT_REF3_PROMPT_V1: &str = "Reference point 3:";
    /// MEASURED (`OrientCmd`): first target point prompt with Reference1 Enter default.
    pub const ORIENT_TARGET1_PROMPT_V1: &str = "Target point 1 <Reference point 1>:";
    /// Measured prompt when `target1_default` overrides Reference1 in `Orient`.
    pub const ORIENT_TARGET1_OVERRIDE_PROMPT_V1: &str = "Target point 1 <Default>:";
    /// MEASURED (`Orient3PtCmd`): first target point prompt (no Enter default).
    pub const ORIENT3PT_TARGET1_PROMPT_V1: &str = "Target point 1:";
    /// MEASURED (`OrientCmd` / `Orient3PtCmd`): second target point prompt.
    pub const ORIENT_TARGET2_PROMPT_V1: &str = "Target point 2:";
    /// MEASURED (`Orient3PtCmd`): third target point prompt.
    pub const ORIENT3PT_TARGET3_PROMPT_V1: &str = "Target point 3:";

    const NIL_ID: [u8; 16] = [0u8; 16];

    /// Three-dimensional point or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Fixed 16-byte stable object identifier (must be non-nil).
    pub type ObjectIdV1 = [u8; 16];

    /// Fixed 16-byte stable group identifier (must be non-nil).
    pub type GroupIdV1 = [u8; 16];

    /// Fixed 16-byte stable layer identifier (must be non-nil).
    pub type LayerIdV1 = [u8; 16];

    /// Session-local request correlation envelope.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Sub-object component reference preserving owner identity and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Immutable operand reference preserving stable object ID and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane frame facts validated for finiteness.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        /// World Top construction plane.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0, 0.0, 0.0],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        /// Converts to `crate::protocol::CPlane`.
        pub const fn to_cplane(self) -> CPlane {
            CPlane {
                origin: self.origin,
                x: self.x_axis,
                y: self.y_axis,
                z: self.z_axis,
            }
        }
    }

    /// Geometry kind discriminator for [`ExactRefV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    /// Exact-service authority discriminator for [`ExactRefV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// Owned bounded exact-service reference plus typed facts.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    impl ExactRefV1 {
        /// Validates token bounds and recipe validity.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.token.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Input,
                    "exact reference token must not be empty",
                    false,
                ));
            }
            if self.token.len() > MAX_PAYLOAD_BYTES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    None,
                    FamilyFieldV1::Input,
                    "exact reference token exceeds V1 payload limit",
                    false,
                ));
            }
            if !self.recipe_valid {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    None,
                    FamilyFieldV1::Input,
                    "exact reference requires a valid recipe",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Already-resolved curve frame facts (validated for finiteness and non-zero tangent).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    impl CurveFrameFactsV1 {
        /// Validates operand identity, finiteness, and non-zero tangent.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            validate_operands(&[self.curve], None)?;
            validate_point(self.point, None, FamilyFieldV1::Input)?;
            validate_point(self.tangent, None, FamilyFieldV1::Input)?;
            if unit_direction_checked(self.tangent, None, FamilyFieldV1::Input)?.is_none() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Input,
                    "curve fact tangent must not be zero",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Which command in the Orient family a session runs.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum OrientOperationV1 {
        /// Two-point `Orient`: Reference 1/2 -> Target 1/2, `Scale=No|1D|3D`.
        Orient2Point,
        /// Three-point `Orient3Pt`: Reference 1/2/3 -> Target 1/2/3, `Scale=No|Yes`.
        Orient3Point,
    }

    impl OrientOperationV1 {
        /// Canonical command name, MEASURED from `narwhal3d/commands.py`.
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::Orient2Point => "Orient",
                Self::Orient3Point => "Orient3Pt",
            }
        }

        /// Number of defining points on each side (source and target).
        pub const fn point_count(self) -> usize {
            match self {
                Self::Orient2Point => 2,
                Self::Orient3Point => 3,
            }
        }

        /// Builds the separate `protocol::Descriptor` for `Orient` or `Orient3Pt`.
        pub fn descriptor(self) -> Descriptor {
            match self {
                Self::Orient2Point => Descriptor {
                    name: self.command_name().to_string(),
                    steps: vec![
                        (ORIENT_SELECT_PROMPT_V1.to_string(), StepKind::ObjectsMulti),
                        (ORIENT_REF1_PROMPT_V1.to_string(), StepKind::Point),
                        (ORIENT_REF2_PROMPT_V1.to_string(), StepKind::Point),
                        (ORIENT_TARGET1_PROMPT_V1.to_string(), StepKind::Point),
                        (ORIENT_TARGET2_PROMPT_V1.to_string(), StepKind::Point),
                    ],
                    variable_points: false,
                    options: vec![
                        OptionSpec {
                            name: "Copy".to_string(),
                            kind: OptionKind::Toggle,
                            default: Some(Value::Bool(false)),
                        },
                        OptionSpec {
                            name: "Scale".to_string(),
                            kind: OptionKind::Enum(vec![
                                "No".to_string(),
                                "1D".to_string(),
                                "3D".to_string(),
                            ]),
                            default: Some(Value::Text("No".to_string())),
                        },
                    ],
                    preselect_names: 1,
                    cancel_on_empty_set: true,
                    silent_empty_cancel: false,
                    mode_switches: Vec::new(),
                    step_options: Vec::new(),
                },
                Self::Orient3Point => Descriptor {
                    name: self.command_name().to_string(),
                    steps: vec![
                        (ORIENT_SELECT_PROMPT_V1.to_string(), StepKind::ObjectsMulti),
                        (ORIENT_REF1_PROMPT_V1.to_string(), StepKind::Point),
                        (ORIENT_REF2_PROMPT_V1.to_string(), StepKind::Point),
                        (ORIENT3PT_REF3_PROMPT_V1.to_string(), StepKind::Point),
                        (ORIENT3PT_TARGET1_PROMPT_V1.to_string(), StepKind::Point),
                        (ORIENT_TARGET2_PROMPT_V1.to_string(), StepKind::Point),
                        (ORIENT3PT_TARGET3_PROMPT_V1.to_string(), StepKind::Point),
                    ],
                    variable_points: false,
                    options: vec![
                        OptionSpec {
                            name: "Copy".to_string(),
                            kind: OptionKind::Toggle,
                            default: Some(Value::Bool(false)),
                        },
                        OptionSpec {
                            name: "Scale".to_string(),
                            kind: OptionKind::Toggle,
                            default: Some(Value::Bool(false)),
                        },
                    ],
                    preselect_names: 1,
                    cancel_on_empty_set: true,
                    silent_empty_cancel: false,
                    mode_switches: Vec::new(),
                    step_options: Vec::new(),
                },
            }
        }
    }

    /// Documented scale discriminator emitted in requests and plans.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum OrientScaleModeV1 {
        /// Rigid orientation only (`Scale=No`).
        No,
        /// One-dimensional scale along the target axis (`Orient` `Scale=1D`).
        OneD,
        /// Uniform three-dimensional scale (`Orient` `Scale=3D` or `Orient3Pt` `Scale=Yes`).
        ThreeD,
    }

    impl OrientScaleModeV1 {
        /// Literal tag matching the command option values.
        pub const fn tag(self) -> &'static str {
            match self {
                Self::No => "No",
                Self::OneD => "1D",
                Self::ThreeD => "3D",
            }
        }
    }

    /// Family-specific initial scale option matching each command's signature.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum OrientScaleOptionV1 {
        /// `Orient` (`Orient2Point`): `No | 1D | 3D`, default `No`.
        TwoPoint(OrientScaleModeV1),
        /// `Orient3Pt` (`Orient3Point`): `bool`, default `false` (`No`).
        ThreePoint(bool),
    }

    impl OrientScaleOptionV1 {
        /// Normalizes the command option into the canonical [`OrientScaleModeV1`].
        pub const fn effective_mode(self) -> OrientScaleModeV1 {
            match self {
                Self::TwoPoint(mode) => mode,
                Self::ThreePoint(false) => OrientScaleModeV1::No,
                Self::ThreePoint(true) => OrientScaleModeV1::ThreeD,
            }
        }

        /// Literal display tag for the option state.
        pub const fn tag(self) -> &'static str {
            match self {
                Self::TwoPoint(mode) => mode.tag(),
                Self::ThreePoint(true) => "Yes",
                Self::ThreePoint(false) => "No",
            }
        }
    }

    /// Command options for `Orient` and `Orient3Pt`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OrientOptionsV1 {
        pub copy: bool,
        pub scale: OrientScaleOptionV1,
    }

    impl OrientOptionsV1 {
        /// Source-compatible defaults (`Copy=No`, `Scale=No`/`false`).
        pub const fn default_for(operation: OrientOperationV1) -> Self {
            match operation {
                OrientOperationV1::Orient2Point => Self {
                    copy: false,
                    scale: OrientScaleOptionV1::TwoPoint(OrientScaleModeV1::No),
                },
                OrientOperationV1::Orient3Point => Self {
                    copy: false,
                    scale: OrientScaleOptionV1::ThreePoint(false),
                },
            }
        }
    }

    /// Family-specific initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: OrientOperationV1,
        pub operands: Vec<OperandRefV1>,
        pub cplane: CPlaneFrameV1,
        pub options: OrientOptionsV1,
        pub target1_default: Option<Point3>,
    }

    /// Complete versioned initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Family-typed point roles and option updates.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum FamilyOptionActionV1 {
        Reference1(Point3),
        Reference2(Point3),
        Reference3(Point3),
        Target1(Point3),
        Target2(Point3),
        Target3(Point3),
        Copy(bool),
        ScaleMode(OrientScaleModeV1),
        Scale(bool),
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
        Family(FamilyOptionActionV1),
    }

    /// Typed service kind for `orient`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveTransform,
        /// OURS: constructible refusal-control discriminator for wrong-kind tests.
        UnexpectedKindControl,
    }

    /// Correlation envelope binding a pending service request and its single reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Family-specific service request payload emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveTransform {
            source_points: Vec<Point3>,
            target_points: Vec<Point3>,
            scale_mode: OrientScaleModeV1,
            scale_witness_pair: [u8; 2],
            scale_ratio: f64,
            copy: bool,
        },
    }

    /// Versioned service request emitted by [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Family-specific service reply payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        TransformResolved {
            matrix: [f64; 16],
            scale_witness_pair: [u8; 2],
        },
        NamedRefusal {
            error: ErrorV1,
        },
    }

    /// Versioned service reply fed back into [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    impl ServiceReplyV1 {
        /// Structural validation of schema version, identity, and payload finiteness/bounds.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            validate_service_reply(self, None)
        }
    }

    /// Discriminated event payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// Versioned event fed to [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Interactive prompt stage in the Orient family state machine.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum OrientPromptStageV1 {
        SelectObjects,
        Reference1,
        Reference2,
        Reference3,
        Target1,
        Target2,
        Target3,
    }

    /// Prompt state snapshot returned while awaiting user input.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyPromptV1 {
        pub operation: OrientOperationV1,
        pub stage: OrientPromptStageV1,
        pub prompt: String,
        pub options: OrientOptionsV1,
        pub source_points: Vec<Point3>,
        pub target_points: Vec<Point3>,
        pub target1_default: Option<Point3>,
    }

    /// Declared source-compatible session actions offered at a prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        SelectOperands,
        PickPoint,
        EnterUsesReference1Default,
        EnterUsesTarget1Default,
        SetCopy,
        SetScale,
        Cancel,
    }

    /// No-change completion reasons (unused by Orient offline planning; kept for V1 envelope).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Document history intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Orient {
            operation: OrientOperationV1,
            source_points: Vec<Point3>,
            target_points: Vec<Point3>,
            copy: bool,
            scale_mode: OrientScaleModeV1,
            scale_witness_pair: [u8; 2],
            scale_ratio: f64,
            transform: Option<[f64; 16]>,
        },
    }

    /// Immutable versioned execution intent. Never deletes source operands and
    /// never claims host application.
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
        /// Validates schema version, correlation identity, resource bounds,
        /// non-deletion (`consume_ids == []`), operand revision integrity,
        /// point non-degeneracy, scale mode/witness integrity, and transform
        /// matrix finiteness.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(self.correlation),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported PlanV1 schema_version {}; expected {}",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if self.correlation.session_id == 0
                || is_nil_id(self.correlation.document_id)
                || self.correlation.request_id == 0
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::Correlation,
                    "plan correlation requires nonzero session_id, nonzero request_id, and nonnil document_id",
                    false,
                ));
            }
            let operand_records =
                count_operand_records(&self.expected_operands, Some(self.correlation))?;
            let total_records = checked_sum(
                Some(self.correlation),
                &[operand_records, self.consume_ids.len()],
            )?;
            if total_records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    format!("plan record count {total_records} exceeds V1 limit {MAX_RECORDS_V1}"),
                    false,
                ));
            }
            if self.expected_operands.len() > MAX_OUTPUT_INSTANCES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Operands,
                    format!(
                        "plan output instance count {} exceeds V1 limit {MAX_OUTPUT_INSTANCES_V1}",
                        self.expected_operands.len()
                    ),
                    false,
                ));
            }
            if self.expected_operands.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::Operands,
                    "Orient plan requires at least one expected operand",
                    false,
                ));
            }
            validate_operands(&self.expected_operands, Some(self.correlation))?;
            validate_operands_revision(
                &self.expected_operands,
                self.correlation.document_revision,
                Some(self.correlation),
            )?;
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::ConsumeIds,
                    "Orient never deletes source objects; consume_ids must be empty",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "Orient plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }

            let FamilyPlanV1::Orient {
                operation,
                source_points,
                target_points,
                copy: _,
                scale_mode,
                scale_witness_pair,
                scale_ratio,
                transform,
            } = &self.family;

            let expected_len = operation.point_count();
            if source_points.len() != expected_len {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::SourcePoints,
                    format!(
                        "{} requires exactly {expected_len} source points, got {}",
                        operation.command_name(),
                        source_points.len()
                    ),
                    false,
                ));
            }
            if target_points.len() != expected_len {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::TargetPoints,
                    format!(
                        "{} requires exactly {expected_len} target points, got {}",
                        operation.command_name(),
                        target_points.len()
                    ),
                    false,
                ));
            }
            for &pt in source_points {
                validate_point(pt, Some(self.correlation), FamilyFieldV1::SourcePoints)?;
            }
            for &pt in target_points {
                validate_point(pt, Some(self.correlation), FamilyFieldV1::TargetPoints)?;
            }
            if *operation == OrientOperationV1::Orient3Point
                && *scale_mode == OrientScaleModeV1::OneD
            {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedScaleMode,
                    Some(self.correlation),
                    FamilyFieldV1::ScaleMode,
                    "Orient3Pt does not support 1D scale mode",
                    false,
                ));
            }
            if !scale_ratio.is_finite() || *scale_ratio <= 0.0 {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::ScaleMode,
                    "plan scale_ratio must be finite and positive",
                    false,
                ));
            }
            validate_point_geometry(
                *operation,
                source_points,
                target_points,
                Some(self.correlation),
            )?;
            let (expected_pair, expected_ratio) = plan_scale_witness(
                *operation,
                source_points,
                target_points,
                *scale_mode,
                Some(self.correlation),
            )?;
            if *scale_witness_pair != expected_pair {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::ScaleMode,
                    format!(
                        "invalid scale_witness_pair {:?}; expected {:?}",
                        scale_witness_pair, expected_pair
                    ),
                    false,
                ));
            }
            if (*scale_ratio - expected_ratio).abs() > expected_ratio * 1e-12 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::ScaleMode,
                    format!("scale_ratio {scale_ratio} does not match expected {expected_ratio}"),
                    false,
                ));
            }
            if let Some(matrix) = transform {
                if !matrix.iter().all(|v| v.is_finite()) {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        Some(self.correlation),
                        FamilyFieldV1::Transform,
                        "transform matrix entries must all be finite",
                        false,
                    ));
                }
            }
            Ok(())
        }
    }

    /// Step outcome enum.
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

    /// Versioned step result returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    impl StepV1 {
        /// Validates step envelope schema version, correlation, and nested payload invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(self.correlation),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported StepV1 schema_version {}; expected {}",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if self.correlation.session_id == 0
                || self.correlation.request_id == 0
                || is_nil_id(self.correlation.document_id)
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::Correlation,
                    "step correlation requires nonzero session_id, nonzero request_id, and nonnil document_id",
                    false,
                ));
            }
            match &self.outcome {
                StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic,
                    actions,
                } => {
                    validate_text_bounds(
                        &prompt.prompt,
                        Some(self.correlation),
                        FamilyFieldV1::Input,
                    )?;
                    validate_options_for_operation(
                        prompt.operation,
                        prompt.options,
                        Some(self.correlation),
                    )?;
                    let max_pts = prompt.operation.point_count();
                    if prompt.source_points.len() > max_pts {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(self.correlation),
                            FamilyFieldV1::SourcePoints,
                            "prompt source_points exceeds operation point count",
                            false,
                        ));
                    }
                    if prompt.target_points.len() > max_pts {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(self.correlation),
                            FamilyFieldV1::TargetPoints,
                            "prompt target_points exceeds operation point count",
                            false,
                        ));
                    }
                    for &pt in &prompt.source_points {
                        validate_point(pt, Some(self.correlation), FamilyFieldV1::SourcePoints)?;
                    }
                    for &pt in &prompt.target_points {
                        validate_point(pt, Some(self.correlation), FamilyFieldV1::TargetPoints)?;
                    }
                    if let Some(t1_def) = prompt.target1_default {
                        validate_point(t1_def, Some(self.correlation), FamilyFieldV1::Input)?;
                        if prompt.operation == OrientOperationV1::Orient3Point {
                            return Err(make_error(
                                ErrorCodeV1::UnsupportedRoute,
                                Some(self.correlation),
                                FamilyFieldV1::Input,
                                "Orient3Pt prompt cannot carry target1_default",
                                false,
                            ));
                        }
                    }
                    let stage_ok = match (prompt.operation, prompt.stage) {
                        (_, OrientPromptStageV1::SelectObjects) => {
                            prompt.source_points.is_empty() && prompt.target_points.is_empty()
                        }
                        (_, OrientPromptStageV1::Reference1) => {
                            prompt.source_points.is_empty() && prompt.target_points.is_empty()
                        }
                        (_, OrientPromptStageV1::Reference2) => {
                            prompt.source_points.len() == 1 && prompt.target_points.is_empty()
                        }
                        (OrientOperationV1::Orient3Point, OrientPromptStageV1::Reference3) => {
                            prompt.source_points.len() == 2 && prompt.target_points.is_empty()
                        }
                        (_, OrientPromptStageV1::Target1) => {
                            prompt.source_points.len() == max_pts && prompt.target_points.is_empty()
                        }
                        (_, OrientPromptStageV1::Target2) => {
                            prompt.source_points.len() == max_pts && prompt.target_points.len() == 1
                        }
                        (OrientOperationV1::Orient3Point, OrientPromptStageV1::Target3) => {
                            prompt.source_points.len() == 3 && prompt.target_points.len() == 2
                        }
                        (OrientOperationV1::Orient2Point, OrientPromptStageV1::Reference3)
                        | (OrientOperationV1::Orient2Point, OrientPromptStageV1::Target3) => false,
                    };
                    if !stage_ok {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(self.correlation),
                            FamilyFieldV1::Input,
                            "prompt stage does not match staged source/target point counts",
                            false,
                        ));
                    }
                    let expected_actions = expected_actions_for(
                        prompt.operation,
                        prompt.stage,
                        prompt.target1_default.is_some(),
                        false,
                    );
                    if actions.len() > MAX_RECORDS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(self.correlation),
                            FamilyFieldV1::Input,
                            "action list exceeds V1 record limit",
                            false,
                        ));
                    }
                    let actions_valid = actions.iter().all(|a| expected_actions.contains(a))
                        || (prompt.operation == OrientOperationV1::Orient2Point
                            && prompt.stage == OrientPromptStageV1::Target1
                            && actions.iter().all(|a| {
                                expected_actions_for(prompt.operation, prompt.stage, true, true)
                                    .contains(a)
                            }));
                    if !actions_valid {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(self.correlation),
                            FamilyFieldV1::Input,
                            "prompt actions do not match operation and stage",
                            false,
                        ));
                    }
                    if let Some(err) = diagnostic {
                        validate_error_envelope(err, Some(self.correlation))?;
                        if let Some(nested) = err.correlation {
                            if nested != self.correlation {
                                return Err(make_error(
                                    ErrorCodeV1::ReplyMismatch,
                                    Some(self.correlation),
                                    FamilyFieldV1::Correlation,
                                    "nested diagnostic correlation does not match step correlation",
                                    false,
                                ));
                            }
                        }
                    }
                }
                StepOutcomeV1::AwaitService { request } => {
                    if request.schema_version != SCHEMA_VERSION_V1 {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedVersion,
                            Some(self.correlation),
                            FamilyFieldV1::SchemaVersion,
                            "unsupported ServiceRequestV1 schema_version",
                            false,
                        ));
                    }
                    if request.correlation.service_request_id == 0 {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            Some(self.correlation),
                            FamilyFieldV1::ServiceReply,
                            "service request requires nonzero service_request_id",
                            false,
                        ));
                    }
                    if request.correlation.session_id != self.correlation.session_id
                        || request.correlation.document_id != self.correlation.document_id
                        || request.correlation.base_revision != self.correlation.document_revision
                    {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(self.correlation),
                            FamilyFieldV1::ServiceReply,
                            "service request correlation does not match step correlation",
                            false,
                        ));
                    }
                    if request.correlation.kind != FamilyServiceKindV1::ResolveTransform {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(self.correlation),
                            FamilyFieldV1::ServiceReply,
                            "service request kind must be ResolveTransform",
                            false,
                        ));
                    }
                    let FamilyServiceRequestV1::ResolveTransform {
                        source_points,
                        target_points,
                        scale_mode,
                        scale_witness_pair,
                        scale_ratio,
                        copy: _,
                    } = &request.request;
                    let operation = match source_points.len() {
                        2 => OrientOperationV1::Orient2Point,
                        3 => OrientOperationV1::Orient3Point,
                        _ => {
                            return Err(make_error(
                                ErrorCodeV1::UnsupportedRoute,
                                Some(self.correlation),
                                FamilyFieldV1::SourcePoints,
                                "ResolveTransform requires 2 or 3 source points",
                                false,
                            ));
                        }
                    };
                    if target_points.len() != operation.point_count() {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(self.correlation),
                            FamilyFieldV1::TargetPoints,
                            "ResolveTransform target_points count must match source_points count",
                            false,
                        ));
                    }
                    for &pt in source_points {
                        validate_point(pt, Some(self.correlation), FamilyFieldV1::SourcePoints)?;
                    }
                    for &pt in target_points {
                        validate_point(pt, Some(self.correlation), FamilyFieldV1::TargetPoints)?;
                    }
                    if operation == OrientOperationV1::Orient3Point
                        && *scale_mode == OrientScaleModeV1::OneD
                    {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedScaleMode,
                            Some(self.correlation),
                            FamilyFieldV1::ScaleMode,
                            "Orient3Pt ResolveTransform cannot use 1D scale mode",
                            false,
                        ));
                    }
                    if !scale_ratio.is_finite() || *scale_ratio <= 0.0 {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::ScaleMode,
                            "ResolveTransform scale_ratio must be finite and positive",
                            false,
                        ));
                    }
                    validate_point_geometry(
                        operation,
                        source_points,
                        target_points,
                        Some(self.correlation),
                    )?;
                    let (expected_pair, expected_ratio) = plan_scale_witness(
                        operation,
                        source_points,
                        target_points,
                        *scale_mode,
                        Some(self.correlation),
                    )?;
                    if *scale_witness_pair != expected_pair
                        || (*scale_ratio - expected_ratio).abs() > expected_ratio * 1e-12
                    {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(self.correlation),
                            FamilyFieldV1::ScaleMode,
                            "ResolveTransform scale witness pair or ratio mismatch",
                            false,
                        ));
                    }
                }
                StepOutcomeV1::Ready { plan } => {
                    if plan.correlation != self.correlation {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(self.correlation),
                            FamilyFieldV1::Plan,
                            "plan correlation does not match step correlation",
                            false,
                        ));
                    }
                    plan.validate()?;
                }
                StepOutcomeV1::NoChange { reason } => match *reason {},
                StepOutcomeV1::Refused { error, .. } => {
                    validate_error_envelope(error, Some(self.correlation))?;
                    if let Some(nested) = error.correlation {
                        if nested != self.correlation {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(self.correlation),
                                FamilyFieldV1::Correlation,
                                "nested refusal correlation does not match step correlation",
                                false,
                            ));
                        }
                    }
                }
                StepOutcomeV1::Cancelled => {}
            }
            Ok(())
        }
    }

    /// Typed error codes for the V1 contract and the `orient` family.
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
        CoincidentPair,
        CollinearTriple,
        UnsupportedScaleMode,
    }

    /// Typed diagnostic field locator.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        Input,
        ServiceReply,
        Plan,
        SourcePoints,
        TargetPoints,
        Options,
        ScaleMode,
        Transform,
        ConsumeIds,
        Session,
    }

    /// Versioned error payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ErrorV1 {
        pub schema_version: u32,
        pub code: ErrorCodeV1,
        pub correlation: Option<CorrelationV1>,
        pub field: FamilyFieldV1,
        pub diagnostic: String,
        pub retryable: bool,
    }

    #[derive(Clone, Debug, PartialEq)]
    struct PendingService {
        correlation: ServiceCorrelationV1,
        source_points: Vec<Point3>,
        target_points: Vec<Point3>,
        scale_mode: OrientScaleModeV1,
        scale_witness_pair: [u8; 2],
        scale_ratio: f64,
        copy: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitInput,
        AwaitService,
        Closed,
    }

    /// Independent offline state machine for `Orient` (`Orient2Point`) and
    /// `Orient3Pt` (`Orient3Point`).
    ///
    /// Callers/routers supply session-local `session_id`s that are distinct
    /// across the lifetime of any outstanding service replies (or route replies
    /// directly to the owning session instance). `ResolveTransform` replies are
    /// assumed to originate from the qualified transform-solver service; this
    /// offline planner validates reply correlation, finiteness, and
    /// `scale_witness_pair` without re-implementing shared matrix math.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        operation: OrientOperationV1,
        operands: Vec<OperandRefV1>,
        cplane: CPlaneFrameV1,
        options: OrientOptionsV1,
        target1_default: Option<Point3>,
        source_points: Vec<Point3>,
        target_points: Vec<Point3>,
        pending: Option<PendingService>,
        phase: Phase,
    }

    impl Session {
        /// Validates the complete initial snapshot before constructing an
        /// independent session and its initial [`StepV1`].
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(input.correlation),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported InputV1 schema_version {}; expected {}",
                        input.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if input.correlation.session_id == 0 || is_nil_id(input.correlation.document_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::Correlation,
                    "begin requires nonzero session_id and nonnil document_id",
                    false,
                ));
            }
            if input.correlation.request_id != 1 {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(input.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "begin requires request_id 1, got {}",
                        input.correlation.request_id
                    ),
                    false,
                ));
            }

            validate_frame(&input.family.cplane, Some(input.correlation))?;
            if let Some(frame) = &input.frame {
                validate_frame(frame, Some(input.correlation))?;
                if *frame != input.family.cplane {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(input.correlation),
                        FamilyFieldV1::Frame,
                        "InputV1.frame does not match FamilyInputV1.cplane",
                        false,
                    ));
                }
            }

            if let Some(t1_default) = input.family.target1_default {
                validate_point(t1_default, Some(input.correlation), FamilyFieldV1::Input)?;
                if input.family.operation == OrientOperationV1::Orient3Point {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(input.correlation),
                        FamilyFieldV1::Input,
                        "Orient3Pt does not support a Target point 1 Enter default",
                        false,
                    ));
                }
            }

            validate_options_for_operation(
                input.family.operation,
                input.family.options,
                Some(input.correlation),
            )?;

            // Check bounds and identity across the complete input envelope.
            let env_records = count_operand_records(&input.operands, Some(input.correlation))?;
            let fam_records =
                count_operand_records(&input.family.operands, Some(input.correlation))?;
            let total_records = checked_sum(Some(input.correlation), &[env_records, fam_records])?;
            if total_records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(input.correlation),
                    FamilyFieldV1::Operands,
                    format!(
                        "input operand record count {total_records} exceeds V1 limit {MAX_RECORDS_V1}"
                    ),
                    false,
                ));
            }
            if input.operands.len() > MAX_OUTPUT_INSTANCES_V1
                || input.family.operands.len() > MAX_OUTPUT_INSTANCES_V1
            {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(input.correlation),
                    FamilyFieldV1::Operands,
                    format!("operand instance count exceeds V1 limit {MAX_OUTPUT_INSTANCES_V1}"),
                    false,
                ));
            }
            validate_operands(&input.operands, Some(input.correlation))?;
            validate_operands(&input.family.operands, Some(input.correlation))?;
            validate_operands_revision(
                &input.operands,
                input.correlation.document_revision,
                Some(input.correlation),
            )?;
            validate_operands_revision(
                &input.family.operands,
                input.correlation.document_revision,
                Some(input.correlation),
            )?;

            let initial_operands =
                if !input.operands.is_empty() && !input.family.operands.is_empty() {
                    if input.operands != input.family.operands {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(input.correlation),
                            FamilyFieldV1::Operands,
                            "InputV1.operands and FamilyInputV1.operands disagree",
                            false,
                        ));
                    }
                    input.operands
                } else if !input.operands.is_empty() {
                    input.operands
                } else {
                    input.family.operands
                };

            let descriptor = input.family.operation.descriptor();
            if descriptor.validate().is_err() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(input.correlation),
                    FamilyFieldV1::Session,
                    "internal descriptor validation failed",
                    false,
                ));
            }

            let session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                operation: input.family.operation,
                operands: initial_operands,
                cplane: input.family.cplane,
                options: input.family.options,
                target1_default: input.family.target1_default,
                source_points: Vec::new(),
                target_points: Vec::new(),
                pending: None,
                phase: Phase::AwaitInput,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: input.correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: session.prompt_snapshot(),
                    diagnostic: None,
                    actions: session.prompt_actions(),
                },
            };
            Ok((session, step))
        }

        /// Advances the session with one parsed user input or one correlated
        /// service reply. Rejected malformed, version, identity, revision,
        /// sequence, bounds, or reply-mismatch events leave session state and
        /// request watermarks completely unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            // 1. Closed session is always checked first.
            if self.phase == Phase::Closed {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "session is already complete",
                    false,
                ));
            }

            // 2. Envelope schema version, payload bounds, and finite checks.
            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported EventV1 schema_version {}; expected {}",
                        event.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_event_value(&event.value, Some(event.correlation))?;

            // 3. Identity and document revision checks.
            if event.correlation.session_id == 0 || is_nil_id(event.correlation.document_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "event correlation requires nonzero session_id and nonnil document_id",
                    false,
                ));
            }
            if event.correlation.session_id != self.session_id
                || event.correlation.document_id != self.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "event session_id or document_id does not match this session",
                    false,
                ));
            }
            if event.correlation.document_revision != self.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "event document_revision {} does not match session revision {}",
                        event.correlation.document_revision, self.document_revision
                    ),
                    false,
                ));
            }

            // 4. Request sequence check.
            let expected_request_id = self.last_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "request_id counter overflow",
                    false,
                )
            })?;
            if event.correlation.request_id <= self.last_request_id {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "duplicate or already-accepted request_id {} (watermark {})",
                        event.correlation.request_id, self.last_request_id
                    ),
                    false,
                ));
            }
            if event.correlation.request_id != expected_request_id {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "expected next request_id {}, got {}",
                        expected_request_id, event.correlation.request_id
                    ),
                    false,
                ));
            }

            // 5. Pending-service correlation or family transition.
            match event.value {
                EventValueV1::ServiceReply(reply) => {
                    self.handle_service_reply(event.correlation, reply)
                }
                EventValueV1::Parsed(parsed) => self.handle_parsed_input(event.correlation, parsed),
            }
        }

        /// True once Ready, terminal Refused, or Cancelled has been emitted.
        pub fn is_closed(&self) -> bool {
            self.phase == Phase::Closed
        }

        /// Last accepted request ID watermark.
        pub const fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Frozen revision-bound operands.
        pub fn operands(&self) -> &[OperandRefV1] {
            &self.operands
        }

        /// Captured construction plane.
        pub const fn cplane(&self) -> CPlaneFrameV1 {
            self.cplane
        }

        /// Staged reference points in pick order.
        pub fn source_points(&self) -> &[Point3] {
            &self.source_points
        }

        /// Staged target points in pick order.
        pub fn target_points(&self) -> &[Point3] {
            &self.target_points
        }

        /// Active command options (`Copy`, `Scale`).
        pub const fn options(&self) -> OrientOptionsV1 {
            self.options
        }

        /// Current prompt stage, or `None` when waiting on a service reply or closed.
        pub fn current_stage(&self) -> Option<OrientPromptStageV1> {
            if self.phase != Phase::AwaitInput {
                return None;
            }
            Some(self.active_stage())
        }

        fn last_correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: self.last_request_id,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        fn active_stage(&self) -> OrientPromptStageV1 {
            if self.operands.is_empty() {
                return OrientPromptStageV1::SelectObjects;
            }
            match (
                self.operation,
                self.source_points.len(),
                self.target_points.len(),
            ) {
                (_, 0, _) => OrientPromptStageV1::Reference1,
                (_, 1, _) => OrientPromptStageV1::Reference2,
                (OrientOperationV1::Orient3Point, 2, _) => OrientPromptStageV1::Reference3,
                (_, _, 0) => OrientPromptStageV1::Target1,
                (_, _, 1) => OrientPromptStageV1::Target2,
                _ => OrientPromptStageV1::Target3,
            }
        }

        fn effective_target1_default(&self) -> Option<Point3> {
            match self.operation {
                OrientOperationV1::Orient2Point => self
                    .target1_default
                    .or_else(|| self.source_points.first().copied()),
                OrientOperationV1::Orient3Point => None,
            }
        }

        fn prompt_text(&self, stage: OrientPromptStageV1) -> &'static str {
            match (self.operation, stage) {
                (_, OrientPromptStageV1::SelectObjects) => ORIENT_SELECT_PROMPT_V1,
                (_, OrientPromptStageV1::Reference1) => ORIENT_REF1_PROMPT_V1,
                (_, OrientPromptStageV1::Reference2) => ORIENT_REF2_PROMPT_V1,
                (_, OrientPromptStageV1::Reference3) => ORIENT3PT_REF3_PROMPT_V1,
                (OrientOperationV1::Orient2Point, OrientPromptStageV1::Target1) => {
                    if self.target1_default.is_some() {
                        ORIENT_TARGET1_OVERRIDE_PROMPT_V1
                    } else {
                        ORIENT_TARGET1_PROMPT_V1
                    }
                }
                (OrientOperationV1::Orient3Point, OrientPromptStageV1::Target1) => {
                    ORIENT3PT_TARGET1_PROMPT_V1
                }
                (_, OrientPromptStageV1::Target2) => ORIENT_TARGET2_PROMPT_V1,
                (_, OrientPromptStageV1::Target3) => ORIENT3PT_TARGET3_PROMPT_V1,
            }
        }

        fn prompt_snapshot(&self) -> FamilyPromptV1 {
            let stage = self.active_stage();
            FamilyPromptV1 {
                operation: self.operation,
                stage,
                prompt: self.prompt_text(stage).to_string(),
                options: self.options,
                source_points: self.source_points.clone(),
                target_points: self.target_points.clone(),
                target1_default: self.effective_target1_default(),
            }
        }

        fn prompt_actions(&self) -> Vec<ActionV1> {
            expected_actions_for(
                self.operation,
                self.active_stage(),
                self.target1_default.is_some(),
                false,
            )
        }

        fn await_input_step(
            &mut self,
            correlation: CorrelationV1,
            diagnostic: Option<ErrorV1>,
        ) -> StepV1 {
            self.last_request_id = correlation.request_id;
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.prompt_snapshot(),
                    diagnostic,
                    actions: self.prompt_actions(),
                },
            }
        }

        fn close_cancelled(&mut self, correlation: CorrelationV1) -> StepV1 {
            self.last_request_id = correlation.request_id;
            self.phase = Phase::Closed;
            self.pending = None;
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::Cancelled,
            }
        }

        fn close_refused(&mut self, correlation: CorrelationV1, error: ErrorV1) -> StepV1 {
            self.last_request_id = correlation.request_id;
            self.phase = Phase::Closed;
            self.pending = None;
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::Refused {
                    error,
                    terminal: true,
                },
            }
        }

        fn retryable_diagnostic(
            &mut self,
            correlation: CorrelationV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: impl Into<String>,
        ) -> StepV1 {
            let err = make_error(code, Some(correlation), field, diagnostic, true);
            self.await_input_step(correlation, Some(err))
        }

        fn handle_parsed_input(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            if self.phase == Phase::AwaitService {
                return match parsed {
                    ParsedInputV1::Cancel => Ok(self.close_cancelled(correlation)),
                    _ => Err(make_error(
                        ErrorCodeV1::OutOfOrderRequest,
                        Some(correlation),
                        FamilyFieldV1::Input,
                        "session is awaiting a service reply; only the pending reply or Cancel is accepted",
                        false,
                    )),
                };
            }

            let stage = self.active_stage();
            match parsed {
                ParsedInputV1::Cancel => Ok(self.close_cancelled(correlation)),
                ParsedInputV1::Family(FamilyOptionActionV1::Copy(copy)) => {
                    self.options.copy = copy;
                    Ok(self.await_input_step(correlation, None))
                }
                ParsedInputV1::Family(FamilyOptionActionV1::ScaleMode(mode)) => {
                    match self.operation {
                        OrientOperationV1::Orient2Point => {
                            self.options.scale = OrientScaleOptionV1::TwoPoint(mode);
                            Ok(self.await_input_step(correlation, None))
                        }
                        OrientOperationV1::Orient3Point => Ok(self.retryable_diagnostic(
                            correlation,
                            ErrorCodeV1::UnsupportedScaleMode,
                            FamilyFieldV1::ScaleMode,
                            "Orient3Pt uses boolean Scale toggle, not Scale=No|1D|3D",
                        )),
                    }
                }
                ParsedInputV1::Family(FamilyOptionActionV1::Scale(enabled)) => {
                    match self.operation {
                        OrientOperationV1::Orient3Point => {
                            if enabled && self.target_points.len() >= 2 {
                                check_scale_ratio_non_overflow(
                                    &self.source_points,
                                    &self.target_points,
                                    Some(correlation),
                                )?;
                            }
                            self.options.scale = OrientScaleOptionV1::ThreePoint(enabled);
                            Ok(self.await_input_step(correlation, None))
                        }
                        OrientOperationV1::Orient2Point => Ok(self.retryable_diagnostic(
                            correlation,
                            ErrorCodeV1::UnsupportedScaleMode,
                            FamilyFieldV1::ScaleMode,
                            "Orient uses Scale=No|1D|3D rather than boolean Scale",
                        )),
                    }
                }
                ParsedInputV1::Text(text) => self.handle_text_option(correlation, &text),
                ParsedInputV1::Select(operands) => {
                    if stage != OrientPromptStageV1::SelectObjects {
                        return Ok(self.retryable_diagnostic(
                            correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Operands,
                            "operands are already frozen for this session",
                        ));
                    }
                    if operands.is_empty() {
                        return Ok(self.retryable_diagnostic(
                            correlation,
                            ErrorCodeV1::InvalidIdentity,
                            FamilyFieldV1::Operands,
                            "Select objects to orient: at least one operand is required",
                        ));
                    }
                    // Reject stale operands before advancing watermark or state.
                    validate_operands_revision(
                        &operands,
                        self.document_revision,
                        Some(correlation),
                    )?;
                    self.operands = operands;
                    Ok(self.await_input_step(correlation, None))
                }
                ParsedInputV1::Enter => {
                    if stage == OrientPromptStageV1::Target1
                        && self.operation == OrientOperationV1::Orient2Point
                    {
                        let Some(default_pt) = self.effective_target1_default() else {
                            return Err(make_error(
                                ErrorCodeV1::UnsupportedRoute,
                                Some(correlation),
                                FamilyFieldV1::TargetPoints,
                                "Reference point 1 must be set before Target point 1 default",
                                false,
                            ));
                        };
                        self.accept_point_for_stage(correlation, stage, default_pt)
                    } else {
                        Ok(self.close_cancelled(correlation))
                    }
                }
                ParsedInputV1::Point(pt) => {
                    if stage == OrientPromptStageV1::SelectObjects {
                        return Ok(self.retryable_diagnostic(
                            correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Input,
                            "Select objects to orient before picking reference points",
                        ));
                    }
                    self.accept_point_for_stage(correlation, stage, pt)
                }
                ParsedInputV1::Family(action) => self.handle_role_point(correlation, stage, action),
                ParsedInputV1::Scalar(_) => Ok(self.retryable_diagnostic(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Input,
                    "expected a point, declared option, Enter, or Cancel",
                )),
            }
        }

        fn handle_text_option(
            &mut self,
            correlation: CorrelationV1,
            raw: &str,
        ) -> Result<StepV1, ErrorV1> {
            let trimmed = strip(raw);
            if trimmed.is_empty() {
                return Ok(self.retryable_diagnostic(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Input,
                    "empty text is not an option; use Enter or Cancel explicitly",
                ));
            }
            if let Some((name_part, val_part)) = trimmed.split_once('=') {
                let name = strip(name_part);
                let val = strip(val_part);
                if name.eq_ignore_ascii_case("Copy") {
                    if let Some(flag) = parse_bool_token(val) {
                        self.options.copy = flag;
                        return Ok(self.await_input_step(correlation, None));
                    }
                    return Ok(self.retryable_diagnostic(
                        correlation,
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Options,
                        format!("Copy expects Yes or No, got '{}'", preview_text(val)),
                    ));
                }
                if name.eq_ignore_ascii_case("Scale") {
                    return match self.operation {
                        OrientOperationV1::Orient2Point => {
                            if val.eq_ignore_ascii_case("No") {
                                self.options.scale =
                                    OrientScaleOptionV1::TwoPoint(OrientScaleModeV1::No);
                                Ok(self.await_input_step(correlation, None))
                            } else if val.eq_ignore_ascii_case("1D") {
                                self.options.scale =
                                    OrientScaleOptionV1::TwoPoint(OrientScaleModeV1::OneD);
                                Ok(self.await_input_step(correlation, None))
                            } else if val.eq_ignore_ascii_case("3D") {
                                self.options.scale =
                                    OrientScaleOptionV1::TwoPoint(OrientScaleModeV1::ThreeD);
                                Ok(self.await_input_step(correlation, None))
                            } else {
                                Ok(self.retryable_diagnostic(
                                    correlation,
                                    ErrorCodeV1::UnsupportedScaleMode,
                                    FamilyFieldV1::ScaleMode,
                                    format!(
                                        "Orient Scale must be No, 1D, or 3D, got '{}'",
                                        preview_text(val)
                                    ),
                                ))
                            }
                        }
                        OrientOperationV1::Orient3Point => {
                            if let Some(flag) = parse_bool_token(val) {
                                if flag && self.target_points.len() >= 2 {
                                    check_scale_ratio_non_overflow(
                                        &self.source_points,
                                        &self.target_points,
                                        Some(correlation),
                                    )?;
                                }
                                self.options.scale = OrientScaleOptionV1::ThreePoint(flag);
                                Ok(self.await_input_step(correlation, None))
                            } else {
                                Ok(self.retryable_diagnostic(
                                    correlation,
                                    ErrorCodeV1::UnsupportedScaleMode,
                                    FamilyFieldV1::ScaleMode,
                                    format!(
                                        "Orient3Pt Scale must be Yes or No, got '{}'",
                                        preview_text(val)
                                    ),
                                ))
                            }
                        }
                    };
                }
                return Ok(self.retryable_diagnostic(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Options,
                    format!(
                        "{}: unknown option '{}'",
                        self.operation.command_name(),
                        preview_text(name)
                    ),
                ));
            }

            if trimmed.eq_ignore_ascii_case("Copy") {
                self.options.copy = !self.options.copy;
                return Ok(self.await_input_step(correlation, None));
            }
            if trimmed.eq_ignore_ascii_case("Scale") {
                return match self.operation {
                    OrientOperationV1::Orient3Point => {
                        let next =
                            !matches!(self.options.scale, OrientScaleOptionV1::ThreePoint(true));
                        if next && self.target_points.len() >= 2 {
                            check_scale_ratio_non_overflow(
                                &self.source_points,
                                &self.target_points,
                                Some(correlation),
                            )?;
                        }
                        self.options.scale = OrientScaleOptionV1::ThreePoint(next);
                        Ok(self.await_input_step(correlation, None))
                    }
                    OrientOperationV1::Orient2Point => Ok(self.retryable_diagnostic(
                        correlation,
                        ErrorCodeV1::UnsupportedScaleMode,
                        FamilyFieldV1::ScaleMode,
                        "Orient Scale requires a choice: Scale=No, Scale=1D, or Scale=3D",
                    )),
                };
            }
            Ok(self.retryable_diagnostic(
                correlation,
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Input,
                format!(
                    "{}: unexpected text input at {}",
                    self.operation.command_name(),
                    self.prompt_text(self.active_stage())
                ),
            ))
        }

        fn handle_role_point(
            &mut self,
            correlation: CorrelationV1,
            stage: OrientPromptStageV1,
            action: FamilyOptionActionV1,
        ) -> Result<StepV1, ErrorV1> {
            let (expected_stage, pt) = match action {
                FamilyOptionActionV1::Reference1(p) => (OrientPromptStageV1::Reference1, p),
                FamilyOptionActionV1::Reference2(p) => (OrientPromptStageV1::Reference2, p),
                FamilyOptionActionV1::Reference3(p) => {
                    if self.operation != OrientOperationV1::Orient3Point {
                        return Ok(self.retryable_diagnostic(
                            correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::SourcePoints,
                            "Orient only takes two reference points",
                        ));
                    }
                    (OrientPromptStageV1::Reference3, p)
                }
                FamilyOptionActionV1::Target1(p) => (OrientPromptStageV1::Target1, p),
                FamilyOptionActionV1::Target2(p) => (OrientPromptStageV1::Target2, p),
                FamilyOptionActionV1::Target3(p) => {
                    if self.operation != OrientOperationV1::Orient3Point {
                        return Ok(self.retryable_diagnostic(
                            correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::TargetPoints,
                            "Orient only takes two target points",
                        ));
                    }
                    (OrientPromptStageV1::Target3, p)
                }
                // Option variants are handled before this helper.
                FamilyOptionActionV1::Copy(_)
                | FamilyOptionActionV1::ScaleMode(_)
                | FamilyOptionActionV1::Scale(_) => {
                    return Ok(self.await_input_step(correlation, None));
                }
            };

            if stage != expected_stage {
                return Ok(self.retryable_diagnostic(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Input,
                    format!(
                        "point role {expected_stage:?} does not match active prompt stage {stage:?}"
                    ),
                ));
            }
            self.accept_point_for_stage(correlation, stage, pt)
        }

        fn accept_point_for_stage(
            &mut self,
            correlation: CorrelationV1,
            stage: OrientPromptStageV1,
            point: Point3,
        ) -> Result<StepV1, ErrorV1> {
            match stage {
                OrientPromptStageV1::Reference1 => {
                    self.source_points.push(point);
                    Ok(self.await_input_step(correlation, None))
                }
                OrientPromptStageV1::Reference2 => {
                    if let Some(&r1) = self.source_points.first() {
                        // Reject overflowing baseline vector/distance before freezing Reference2.
                        let _ =
                            dist_finite(r1, point, Some(correlation), FamilyFieldV1::SourcePoints)?;
                    }
                    self.source_points.push(point);
                    Ok(self.await_input_step(correlation, None))
                }
                OrientPromptStageV1::Reference3 => {
                    if let (Some(&r1), Some(&r2)) =
                        (self.source_points.first(), self.source_points.get(1))
                    {
                        // Reject overflowing cross product/difference before freezing Reference3.
                        let _ = is_valid_triple_checked(
                            r1,
                            r2,
                            point,
                            Some(correlation),
                            FamilyFieldV1::SourcePoints,
                        )?;
                    }
                    self.source_points.push(point);
                    Ok(self.await_input_step(correlation, None))
                }
                OrientPromptStageV1::Target1 => {
                    self.target_points.push(point);
                    Ok(self.await_input_step(correlation, None))
                }
                OrientPromptStageV1::Target2 => {
                    if let Some(&t1) = self.target_points.first() {
                        // Reject overflowing target baseline before freezing Target2.
                        let _ =
                            dist_finite(t1, point, Some(correlation), FamilyFieldV1::TargetPoints)?;
                    }
                    let mut candidate_targets = self.target_points.clone();
                    candidate_targets.push(point);
                    if self.operation == OrientOperationV1::Orient2Point {
                        self.complete_points_and_request(correlation, candidate_targets)
                    } else {
                        if self.options.scale.effective_mode() != OrientScaleModeV1::No {
                            check_scale_ratio_non_overflow(
                                &self.source_points,
                                &candidate_targets,
                                Some(correlation),
                            )?;
                        }
                        self.target_points = candidate_targets;
                        Ok(self.await_input_step(correlation, None))
                    }
                }
                OrientPromptStageV1::Target3 => {
                    let mut candidate_targets = self.target_points.clone();
                    candidate_targets.push(point);
                    self.complete_points_and_request(correlation, candidate_targets)
                }
                OrientPromptStageV1::SelectObjects => Ok(self.retryable_diagnostic(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Input,
                    "Select objects to orient before picking points",
                )),
            }
        }

        fn complete_points_and_request(
            &mut self,
            correlation: CorrelationV1,
            candidate_targets: Vec<Point3>,
        ) -> Result<StepV1, ErrorV1> {
            // Check finiteness/overflow of derived vectors and witness ratio BEFORE
            // mutating target_points or advancing last_request_id, so overflow is
            // rejected cleanly without corrupting session state.
            let scale_mode = self.options.scale.effective_mode();
            let geometry_check = validate_point_geometry(
                self.operation,
                &self.source_points,
                &candidate_targets,
                Some(correlation),
            );
            match geometry_check {
                Ok(()) => {}
                Err(err)
                    if matches!(
                        err.code,
                        ErrorCodeV1::CoincidentPair | ErrorCodeV1::CollinearTriple
                    ) =>
                {
                    self.target_points = candidate_targets;
                    return Ok(self.close_refused(correlation, err));
                }
                Err(err) => return Err(err),
            }

            let (scale_witness_pair, scale_ratio) = plan_scale_witness(
                self.operation,
                &self.source_points,
                &candidate_targets,
                scale_mode,
                Some(correlation),
            )?;

            let service_request_id = self.next_service_request_id;
            let next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "service_request_id counter overflow",
                    false,
                )
            })?;

            let service_correlation = ServiceCorrelationV1 {
                session_id: self.session_id,
                service_request_id,
                document_id: self.document_id,
                base_revision: self.document_revision,
                kind: FamilyServiceKindV1::ResolveTransform,
            };
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: service_correlation,
                request: FamilyServiceRequestV1::ResolveTransform {
                    source_points: self.source_points.clone(),
                    target_points: candidate_targets.clone(),
                    scale_mode,
                    scale_witness_pair,
                    scale_ratio,
                    copy: self.options.copy,
                },
            };

            self.target_points = candidate_targets.clone();
            self.next_service_request_id = next_service_id;
            self.pending = Some(PendingService {
                correlation: service_correlation,
                source_points: self.source_points.clone(),
                target_points: candidate_targets,
                scale_mode,
                scale_witness_pair,
                scale_ratio,
                copy: self.options.copy,
            });
            self.phase = Phase::AwaitService;
            self.last_request_id = correlation.request_id;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitService { request },
            })
        }

        fn handle_service_reply(
            &mut self,
            correlation: CorrelationV1,
            reply: ServiceReplyV1,
        ) -> Result<StepV1, ErrorV1> {
            if self.phase != Phase::AwaitService {
                return Err(make_error(
                    ErrorCodeV1::UnexpectedService,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "received unsolicited service reply while no service request is pending",
                    false,
                ));
            }
            let pending = self.pending.clone().ok_or_else(|| {
                make_error(
                    ErrorCodeV1::UnexpectedService,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "no pending service request",
                    false,
                )
            })?;

            if reply.correlation.session_id != pending.correlation.session_id
                || reply.correlation.document_id != pending.correlation.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "service reply session_id or document_id does not match pending request",
                    false,
                ));
            }
            if reply.correlation.base_revision != pending.correlation.base_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    format!(
                        "service reply base_revision {} does not match pending revision {}",
                        reply.correlation.base_revision, pending.correlation.base_revision
                    ),
                    false,
                ));
            }
            if reply.correlation != pending.correlation {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "service reply service_request_id or kind does not match pending request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { error } => {
                    if let Some(nested) = error.correlation {
                        if nested.session_id != self.session_id
                            || nested.document_id != self.document_id
                        {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "nested refusal correlation session_id or document_id does not match this session",
                                false,
                            ));
                        }
                        if nested.document_revision != self.document_revision {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                format!(
                                    "nested refusal document_revision {} does not match session revision {}",
                                    nested.document_revision, self.document_revision
                                ),
                                false,
                            ));
                        }
                        if nested.request_id != correlation.request_id {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "nested refusal request_id does not match the reply event request_id",
                                false,
                            ));
                        }
                    }
                    Ok(self.close_refused(correlation, error))
                }
                FamilyServiceResultV1::TransformResolved {
                    matrix,
                    scale_witness_pair,
                } => {
                    if scale_witness_pair != pending.scale_witness_pair {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            format!(
                                "resolved scale_witness_pair {:?} does not match pending {:?}",
                                scale_witness_pair, pending.scale_witness_pair
                            ),
                            false,
                        ));
                    }
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands: self.operands.clone(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::Orient {
                            operation: self.operation,
                            source_points: pending.source_points,
                            target_points: pending.target_points,
                            copy: pending.copy,
                            scale_mode: pending.scale_mode,
                            scale_witness_pair,
                            scale_ratio: pending.scale_ratio,
                            transform: Some(matrix),
                        },
                    };
                    plan.validate()?;

                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    self.pending = None;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Ready { plan },
                    })
                }
            }
        }
    }

    fn is_nil_id(id: [u8; 16]) -> bool {
        id == NIL_ID
    }

    fn make_error(
        code: ErrorCodeV1,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: impl Into<String>,
        retryable: bool,
    ) -> ErrorV1 {
        ErrorV1 {
            schema_version: SCHEMA_VERSION_V1,
            code,
            correlation,
            field,
            diagnostic: diagnostic.into(),
            retryable,
        }
    }

    fn expected_actions_for(
        operation: OrientOperationV1,
        stage: OrientPromptStageV1,
        has_target1_override: bool,
        allow_both_target1_defaults: bool,
    ) -> Vec<ActionV1> {
        let mut actions = Vec::new();
        match stage {
            OrientPromptStageV1::SelectObjects => actions.push(ActionV1::SelectOperands),
            OrientPromptStageV1::Target1 if operation == OrientOperationV1::Orient2Point => {
                actions.push(ActionV1::PickPoint);
                if allow_both_target1_defaults {
                    actions.push(ActionV1::EnterUsesReference1Default);
                    actions.push(ActionV1::EnterUsesTarget1Default);
                } else if has_target1_override {
                    actions.push(ActionV1::EnterUsesTarget1Default);
                } else {
                    actions.push(ActionV1::EnterUsesReference1Default);
                }
            }
            _ => actions.push(ActionV1::PickPoint),
        }
        actions.push(ActionV1::SetCopy);
        actions.push(ActionV1::SetScale);
        actions.push(ActionV1::Cancel);
        actions
    }

    fn preview_text(text: &str) -> String {
        const MAX_PREVIEW_BYTES: usize = 64;
        if text.len() <= MAX_PREVIEW_BYTES {
            return text.to_string();
        }
        let mut end = 0;
        for (idx, ch) in text.char_indices() {
            if idx + ch.len_utf8() > MAX_PREVIEW_BYTES {
                break;
            }
            end = idx + ch.len_utf8();
        }
        format!("{}...", &text[..end])
    }

    fn parse_bool_token(val: &str) -> Option<bool> {
        if val.eq_ignore_ascii_case("Yes")
            || val.eq_ignore_ascii_case("True")
            || val.eq_ignore_ascii_case("On")
            || val == "1"
        {
            Some(true)
        } else if val.eq_ignore_ascii_case("No")
            || val.eq_ignore_ascii_case("False")
            || val.eq_ignore_ascii_case("Off")
            || val == "0"
        {
            Some(false)
        } else {
            None
        }
    }

    fn checked_sum(correlation: Option<CorrelationV1>, parts: &[usize]) -> Result<usize, ErrorV1> {
        let mut total: usize = 0;
        for &part in parts {
            total = total.checked_add(part).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Input,
                    "record count arithmetic overflow",
                    false,
                )
            })?;
        }
        Ok(total)
    }

    fn count_operand_records(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let components = operands.iter().filter(|op| op.component.is_some()).count();
        checked_sum(correlation, &[operands.len(), components])
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            if is_nil_id(op.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operands,
                    "operand object_id must be nonnil",
                    false,
                ));
            }
            if let Some(component) = &op.component {
                if is_nil_id(component.owner_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::Operands,
                        "operand component owner_id must be nonnil",
                        false,
                    ));
                }
                if component.owner_id != op.object_id {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::Operands,
                        "operand component owner_id must match operand object_id",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_operands_revision(
        operands: &[OperandRefV1],
        expected_revision: u64,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            if op.revision != expected_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    correlation,
                    FamilyFieldV1::Operands,
                    format!(
                        "operand revision {} does not match document_revision {}",
                        op.revision, expected_revision
                    ),
                    false,
                ));
            }
            if let Some(component) = &op.component {
                if component.revision != op.revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        correlation,
                        FamilyFieldV1::Operands,
                        format!(
                            "component revision {} does not match operand revision {}",
                            component.revision, op.revision
                        ),
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_point(
        point: Point3,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if point.iter().all(|v| v.is_finite()) {
            Ok(())
        } else {
            Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                "point coordinates must be finite",
                false,
            ))
        }
    }

    fn validate_frame(
        frame: &CPlaneFrameV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        validate_point(frame.origin, correlation, FamilyFieldV1::Frame)?;
        validate_point(frame.x_axis, correlation, FamilyFieldV1::Frame)?;
        validate_point(frame.y_axis, correlation, FamilyFieldV1::Frame)?;
        validate_point(frame.z_axis, correlation, FamilyFieldV1::Frame)?;
        Ok(())
    }

    fn validate_text_bounds(
        text: &str,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let len = text.len();
        if len > MAX_TEXT_BYTES_V1 || len > MAX_PAYLOAD_BYTES_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                format!("text byte length {len} exceeds V1 text limit {MAX_TEXT_BYTES_V1}"),
                false,
            ));
        }
        Ok(())
    }

    fn validate_error_envelope(
        error: &ErrorV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if error.schema_version != SCHEMA_VERSION_V1 {
            return Err(make_error(
                ErrorCodeV1::UnsupportedVersion,
                correlation,
                FamilyFieldV1::ServiceReply,
                format!(
                    "unsupported nested error schema_version {}; expected {}",
                    error.schema_version, SCHEMA_VERSION_V1
                ),
                false,
            ));
        }
        if let Some(nested) = error.correlation {
            if nested.session_id == 0 || nested.request_id == 0 || is_nil_id(nested.document_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ServiceReply,
                    "nested error correlation requires nonzero session_id, nonzero request_id, and nonnil document_id",
                    false,
                ));
            }
        }
        validate_text_bounds(&error.diagnostic, correlation, FamilyFieldV1::ServiceReply)
    }

    fn validate_options_for_operation(
        operation: OrientOperationV1,
        options: OrientOptionsV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match (operation, options.scale) {
            (OrientOperationV1::Orient2Point, OrientScaleOptionV1::TwoPoint(_))
            | (OrientOperationV1::Orient3Point, OrientScaleOptionV1::ThreePoint(_)) => Ok(()),
            (OrientOperationV1::Orient2Point, OrientScaleOptionV1::ThreePoint(_)) => {
                Err(make_error(
                    ErrorCodeV1::UnsupportedScaleMode,
                    correlation,
                    FamilyFieldV1::ScaleMode,
                    "Orient requires TwoPoint scale option (No | 1D | 3D)",
                    false,
                ))
            }
            (OrientOperationV1::Orient3Point, OrientScaleOptionV1::TwoPoint(_)) => Err(make_error(
                ErrorCodeV1::UnsupportedScaleMode,
                correlation,
                FamilyFieldV1::ScaleMode,
                "Orient3Pt requires boolean ThreePoint scale option",
                false,
            )),
        }
    }

    fn validate_service_reply(
        reply: &ServiceReplyV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if reply.schema_version != SCHEMA_VERSION_V1 {
            return Err(make_error(
                ErrorCodeV1::UnsupportedVersion,
                correlation,
                FamilyFieldV1::ServiceReply,
                format!(
                    "unsupported ServiceReplyV1 schema_version {}; expected {}",
                    reply.schema_version, SCHEMA_VERSION_V1
                ),
                false,
            ));
        }
        if reply.correlation.session_id == 0
            || reply.correlation.service_request_id == 0
            || is_nil_id(reply.correlation.document_id)
        {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::ServiceReply,
                "service reply correlation requires nonzero session_id, nonzero service_request_id, and nonnil document_id",
                false,
            ));
        }
        match &reply.result {
            FamilyServiceResultV1::TransformResolved { matrix, .. } => {
                if !matrix.iter().all(|v| v.is_finite()) {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        correlation,
                        FamilyFieldV1::ServiceReply,
                        "TransformResolved matrix entries must all be finite",
                        false,
                    ));
                }
                Ok(())
            }
            FamilyServiceResultV1::NamedRefusal { error } => {
                validate_error_envelope(error, correlation)
            }
        }
    }

    fn validate_event_value(
        value: &EventValueV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Family(
                    FamilyOptionActionV1::Copy(_)
                    | FamilyOptionActionV1::ScaleMode(_)
                    | FamilyOptionActionV1::Scale(_),
                ) => Ok(()),
                ParsedInputV1::Point(pt)
                | ParsedInputV1::Family(
                    FamilyOptionActionV1::Reference1(pt)
                    | FamilyOptionActionV1::Reference2(pt)
                    | FamilyOptionActionV1::Reference3(pt)
                    | FamilyOptionActionV1::Target1(pt)
                    | FamilyOptionActionV1::Target2(pt)
                    | FamilyOptionActionV1::Target3(pt),
                ) => validate_point(*pt, correlation, FamilyFieldV1::Input),
                ParsedInputV1::Scalar(val) => {
                    if val.is_finite() {
                        Ok(())
                    } else {
                        Err(make_error(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Input,
                            "scalar value must be finite",
                            false,
                        ))
                    }
                }
                ParsedInputV1::Text(text) => {
                    validate_text_bounds(text, correlation, FamilyFieldV1::Input)
                }
                ParsedInputV1::Select(operands) => {
                    let count = count_operand_records(operands, correlation)?;
                    if count > MAX_RECORDS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Operands,
                            format!(
                                "select operand record count {count} exceeds V1 limit {MAX_RECORDS_V1}"
                            ),
                            false,
                        ));
                    }
                    if operands.len() > MAX_OUTPUT_INSTANCES_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Operands,
                            format!(
                                "select operand count {} exceeds V1 output limit {MAX_OUTPUT_INSTANCES_V1}",
                                operands.len()
                            ),
                            false,
                        ));
                    }
                    validate_operands(operands, correlation)
                }
            },
            EventValueV1::ServiceReply(reply) => validate_service_reply(reply, correlation),
        }
    }

    fn sub3_finite(
        a: Point3,
        b: Point3,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<[f64; 3], ErrorV1> {
        let diff = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        if diff.iter().all(|v| v.is_finite()) {
            Ok(diff)
        } else {
            Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                "point difference overflows finite coordinates",
                false,
            ))
        }
    }

    fn dist_finite(
        a: Point3,
        b: Point3,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<f64, ErrorV1> {
        let d = sub3_finite(b, a, correlation, field)?;
        let max_abs = d[0].abs().max(d[1].abs()).max(d[2].abs());
        if max_abs == 0.0 {
            return Ok(0.0);
        }
        let s = [d[0] / max_abs, d[1] / max_abs, d[2] / max_abs];
        let len = max_abs * (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt();
        if len.is_finite() {
            Ok(len)
        } else {
            Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                "point distance overflows finite coordinates",
                false,
            ))
        }
    }

    /// Computes a unit direction vector without intermediate squaring overflow.
    ///
    /// Returns `Ok(None)` only when the vector length is genuinely below the
    /// `pure_core::cplane` degeneracy threshold (`1e-9`). When the true length
    /// overflows `f64`, returns `Err(ErrorCodeV1::NonFinite)` rather than
    /// misreporting overflow as degeneracy.
    fn unit_direction_checked(
        v: [f64; 3],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<Option<[f64; 3]>, ErrorV1> {
        if !v.iter().all(|c| c.is_finite()) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                "direction vector contains non-finite coordinates",
                false,
            ));
        }
        if let Some(unit) = normalize(v) {
            return Ok(Some(unit));
        }
        let max_abs = v[0].abs().max(v[1].abs()).max(v[2].abs());
        if max_abs == 0.0 {
            return Ok(None);
        }
        let s = [v[0] / max_abs, v[1] / max_abs, v[2] / max_abs];
        let norm_s = (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt();
        let len = max_abs * norm_s;
        if !len.is_finite() {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                "direction vector length overflows finite coordinates",
                false,
            ));
        }
        if len < 1.0e-9 {
            return Ok(None);
        }
        let unit = [s[0] / norm_s, s[1] / norm_s, s[2] / norm_s];
        if unit.iter().all(|c| c.is_finite()) {
            Ok(Some(unit))
        } else {
            Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                "normalized direction vector is non-finite",
                false,
            ))
        }
    }

    fn validate_point_geometry(
        operation: OrientOperationV1,
        source_points: &[Point3],
        target_points: &[Point3],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match operation {
            OrientOperationV1::Orient2Point => {
                let (Some(&r1), Some(&r2)) = (source_points.first(), source_points.get(1)) else {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        correlation,
                        FamilyFieldV1::SourcePoints,
                        "Orient requires two reference points",
                        false,
                    ));
                };
                let (Some(&t1), Some(&t2)) = (target_points.first(), target_points.get(1)) else {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        correlation,
                        FamilyFieldV1::TargetPoints,
                        "Orient requires two target points",
                        false,
                    ));
                };
                let r_vec = sub3_finite(r2, r1, correlation, FamilyFieldV1::SourcePoints)?;
                if unit_direction_checked(r_vec, correlation, FamilyFieldV1::SourcePoints)?
                    .is_none()
                {
                    return Err(make_error(
                        ErrorCodeV1::CoincidentPair,
                        correlation,
                        FamilyFieldV1::SourcePoints,
                        "Orient: two reference (or target) points coincide",
                        false,
                    ));
                }
                let t_vec = sub3_finite(t2, t1, correlation, FamilyFieldV1::TargetPoints)?;
                if unit_direction_checked(t_vec, correlation, FamilyFieldV1::TargetPoints)?
                    .is_none()
                {
                    return Err(make_error(
                        ErrorCodeV1::CoincidentPair,
                        correlation,
                        FamilyFieldV1::TargetPoints,
                        "Orient: two reference (or target) points coincide",
                        false,
                    ));
                }
                Ok(())
            }
            OrientOperationV1::Orient3Point => {
                let (Some(&r1), Some(&r2), Some(&r3)) = (
                    source_points.first(),
                    source_points.get(1),
                    source_points.get(2),
                ) else {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        correlation,
                        FamilyFieldV1::SourcePoints,
                        "Orient3Pt requires three reference points",
                        false,
                    ));
                };
                let (Some(&t1), Some(&t2), Some(&t3)) = (
                    target_points.first(),
                    target_points.get(1),
                    target_points.get(2),
                ) else {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        correlation,
                        FamilyFieldV1::TargetPoints,
                        "Orient3Pt requires three target points",
                        false,
                    ));
                };
                if !is_valid_triple_checked(r1, r2, r3, correlation, FamilyFieldV1::SourcePoints)? {
                    return Err(make_error(
                        ErrorCodeV1::CollinearTriple,
                        correlation,
                        FamilyFieldV1::SourcePoints,
                        "Orient3Pt: three reference (or target) points are in a line",
                        false,
                    ));
                }
                if !is_valid_triple_checked(t1, t2, t3, correlation, FamilyFieldV1::TargetPoints)? {
                    return Err(make_error(
                        ErrorCodeV1::CollinearTriple,
                        correlation,
                        FamilyFieldV1::TargetPoints,
                        "Orient3Pt: three reference (or target) points are in a line",
                        false,
                    ));
                }
                Ok(())
            }
        }
    }

    fn is_valid_triple_checked(
        o: Point3,
        p: Point3,
        q: Point3,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<bool, ErrorV1> {
        let op = sub3_finite(p, o, correlation, field)?;
        let oq = sub3_finite(q, o, correlation, field)?;
        let Some(x) = unit_direction_checked(op, correlation, field)? else {
            return Ok(false);
        };
        let Some(cp) = cross(x, oq) else {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                "triple cross product overflows finite coordinates",
                false,
            ));
        };
        Ok(unit_direction_checked(cp, correlation, field)?.is_some())
    }

    /// Pre-`Target3` overflow guard for `Orient3Pt` when `Scale=Yes`.
    ///
    /// Rejects `NonFinite` only when a baseline length is non-finite or when a
    /// non-degenerate pair (`ref_len >= 1e-9 && tgt_len >= 1e-9`) overflows or
    /// underflows `tgt_len / ref_len`. Zero/degenerate baselines (`< 1e-9`) are
    /// allowed to proceed to `Target3` so `complete_points_and_request` refuses
    /// them with `StepOutcomeV1::Refused { error: CollinearTriple, terminal: true }`.
    fn check_scale_ratio_non_overflow(
        source_points: &[Point3],
        target_points: &[Point3],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let (Some(&r1), Some(&r2)) = (source_points.first(), source_points.get(1)) else {
            return Ok(());
        };
        let (Some(&t1), Some(&t2)) = (target_points.first(), target_points.get(1)) else {
            return Ok(());
        };
        let ref_len = dist_finite(r1, r2, correlation, FamilyFieldV1::SourcePoints)?;
        let tgt_len = dist_finite(t1, t2, correlation, FamilyFieldV1::TargetPoints)?;
        if ref_len < 1.0e-9 || tgt_len < 1.0e-9 {
            return Ok(());
        }
        let ratio = tgt_len / ref_len;
        if !ratio.is_finite() || ratio == 0.0 {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::ScaleMode,
                "computed scale ratio overflows or underflows finite coordinates",
                false,
            ));
        }
        Ok(())
    }

    /// Selects the defining point pair `[0, 1]` and computes the scale ratio.
    ///
    /// For `Orient3Pt`, the third point defines plane orientation only; the
    /// scale witness pair is always `[0, 1]` (`Reference1/2` -> `Target1/2`),
    /// never `[0, 2]` (`Target1/3`).
    fn plan_scale_witness(
        _operation: OrientOperationV1,
        source_points: &[Point3],
        target_points: &[Point3],
        scale_mode: OrientScaleModeV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<([u8; 2], f64), ErrorV1> {
        let pair: [u8; 2] = [0, 1];
        if scale_mode == OrientScaleModeV1::No {
            return Ok((pair, 1.0));
        }
        let (Some(&r_a), Some(&r_b)) = (
            source_points.get(usize::from(pair[0])),
            source_points.get(usize::from(pair[1])),
        ) else {
            return Err(make_error(
                ErrorCodeV1::UnsupportedRoute,
                correlation,
                FamilyFieldV1::SourcePoints,
                "source points missing scale witness pair",
                false,
            ));
        };
        let (Some(&t_a), Some(&t_b)) = (
            target_points.get(usize::from(pair[0])),
            target_points.get(usize::from(pair[1])),
        ) else {
            return Err(make_error(
                ErrorCodeV1::UnsupportedRoute,
                correlation,
                FamilyFieldV1::TargetPoints,
                "target points missing scale witness pair",
                false,
            ));
        };
        let ref_len = dist_finite(r_a, r_b, correlation, FamilyFieldV1::SourcePoints)?;
        let tgt_len = dist_finite(t_a, t_b, correlation, FamilyFieldV1::TargetPoints)?;
        if ref_len <= 0.0 {
            return Err(make_error(
                ErrorCodeV1::CoincidentPair,
                correlation,
                FamilyFieldV1::SourcePoints,
                "reference scale witness pair distance must be positive and finite",
                false,
            ));
        }
        if tgt_len <= 0.0 {
            return Err(make_error(
                ErrorCodeV1::CoincidentPair,
                correlation,
                FamilyFieldV1::TargetPoints,
                "target scale witness pair distance must be positive and finite",
                false,
            ));
        }
        let ratio = tgt_len / ref_len;
        if !ratio.is_finite() || ratio <= 0.0 {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::ScaleMode,
                "computed scale ratio must be finite and positive",
                false,
            ));
        }
        Ok((pair, ratio))
    }
}
