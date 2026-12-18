//! Sphere (#706): offline V1 construction-mode session and exact-producer request.
//!
//! Public source authority (READ, MEASURED): `narwhal3d/commands.py` (`SphereCmd`,
//! `_PrimitiveModesMixin`, `SizeStepMixin`, `_StickySizeMixin`),
//! `native/pure_core/src/primitive_modes.rs` (`solve_2point`, `solve_3point`,
//! `solve_orientation`, `solve_around_curve`, `solve_fit_sphere`),
//! `native/command_core/src/protocol.rs` (`Descriptor`, `Protocol`), and the
//! reference help `commands/sphere.htm`.
//!
//! Compatibility behaviour preserved from the Python source:
//! - Default construction: `"Center of sphere:"` (`Point`) followed by
//!   `"Radius:"` (`Distance`; updates to `"Diameter:"`, `"Circumference:"`,
//!   `"Area:"` when a size mode is chosen; Enter at `"Radius:"` accepts the
//!   session's configured sticky default radius).
//! - Supported construction modes chosen before the first point (or at `begin`):
//!   - `2Point`: `"Start of diameter:"`, `"End of diameter:"`.
//!   - `3Point`: `"First point:"`, `"Second point:"`, `"Third point:"`.
//!   - `Orientation`: `"Center of sphere:"`, `"End of axis:"`, `"Radius:"` (supports size modes).
//!   - `AroundCurve`: `"Select curve:"`, `"Center of sphere on curve:"`, `"Radius:"`
//!     (consumes already-resolved [`v1::CurveFrameFactsV1`]; supports size modes).
//!   - `FitPoints`: `"Select points to fit:"` (consumes already-resolved fit point coordinates).
//! - Unbuilt construction modes (`Tangent`, `ProjectOsnap`) refuse explicitly by
//!   name (`UnsupportedRoute`, non-terminal) without falling back to Default or
//!   mutating active mode state.
//! - Size options (`Diameter`/`Radius`, `Circumference`, `Area`) are refused in
//!   `2Point`, `3Point`, and `FitPoints` because the points fix the size.
//! - Switching construction modes after the first point or once a mode is active
//!   is refused (`"Sphere: <mode> is chosen before the first point"`).
//!
//! Production activation is deferred: this module defines only the offline
//! Rust library contract under [`v1`] (`other_commands::sphere::v1`). It does
//! not allocate a production `CommandId`, set `Executor::Native`, register a
//! C ABI export, or mutate any document.

/// Version 1 offline Rust contract for `Sphere`.
pub mod v1 {
    use crate::protocol::{Descriptor, OptionKind, OptionSpec, Protocol, StepKind};
    use narwhal_pure_core::detmath::DetMath;
    use narwhal_pure_core::primitive_modes::{
        solve_2point, solve_3point, solve_around_curve, solve_fit_sphere, solve_orientation,
        ERR_INVALID,
    };
    use std::sync::Arc;

    /// Supported V1 schema version for all envelopes in this module.
    pub const SCHEMA_VERSION: u32 = 1;

    /// OURS V1 resource limit (not a reference CAD application limit): maximum
    /// total records across nested operand/component/result/staging lists.
    pub const MAX_RECORDS: usize = 65_536;

    /// OURS V1 resource limit (not a reference CAD application limit): maximum
    /// planned output instances emitted by a single [`PlanV1`]. Sphere always
    /// plans one sphere instance.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS V1 resource limit (not a reference CAD application limit): maximum
    /// UTF-8 byte length for any single text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;

    /// OURS V1 resource limit (not a reference CAD application limit): maximum
    /// aggregate text/blob/token payload bytes across a single envelope.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    const AXIS_ZERO_TOL: f64 = 1e-12;

    /// Fixed 16-byte object identifier (must be non-nil).
    pub type ObjectIdV1 = [u8; 16];

    /// Three-dimensional world point `[x, y, z]`.
    pub type Point3 = [f64; 3];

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

    /// Captured construction-plane frame facts validated by existing frame services.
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
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };
    }

    /// Geometry kind denoted by an [`ExactRefV1`] token.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    /// Authority backing an [`ExactRefV1`] token.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// Owned, bounded exact-service reference plus typed authority facts.
    ///
    /// Never a raw pointer, master registry, or proof of host qualification.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    impl ExactRefV1 {
        /// Validates token bounds, non-emptiness, and recipe validity.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.token.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::ExactRef,
                    "exact reference token must not be empty",
                    false,
                ));
            }
            if self.token.len() > MAX_PAYLOAD_BYTES {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    None,
                    FamilyFieldV1::ExactRef,
                    format!(
                        "exact reference token length {} exceeds V1 payload limit {MAX_PAYLOAD_BYTES}",
                        self.token.len()
                    ),
                    false,
                ));
            }
            if !self.recipe_valid {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    None,
                    FamilyFieldV1::ExactRef,
                    "exact reference requires a valid recipe",
                    false,
                ));
            }
            if self.geometry_kind != GeometryKindV1::Solid
                && self.geometry_kind != GeometryKindV1::Surface
            {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    None,
                    FamilyFieldV1::ExactRef,
                    "exact sphere reference requires Solid or Surface geometry kind",
                    false,
                ));
            }
            if self.authority == ExactAuthorityV1::ExactPlanarWithRecipe {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    None,
                    FamilyFieldV1::ExactRef,
                    "exact sphere reference cannot use planar-only authority",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Already-resolved curve facts for `AroundCurve` (no curve solver lives here).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    impl CurveFrameFactsV1 {
        /// Validates operand identity, finiteness, and non-zero curve tangent.
        pub fn validate(&self, corr: Option<CorrelationV1>) -> Result<(), ErrorV1> {
            validate_operand(&self.curve, corr, FamilyFieldV1::CurveFacts)?;
            validate_point(self.point, corr, FamilyFieldV1::CurveFacts)?;
            validate_point(self.tangent, corr, FamilyFieldV1::CurveFacts)?;
            if norm3(self.tangent) <= AXIS_ZERO_TOL {
                return Err(make_error(
                    ErrorCodeV1::MissingModeFacts,
                    corr,
                    FamilyFieldV1::CurveFacts,
                    "Sphere: AroundCurve curve tangent must be non-zero",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// The Sphere operation identifier.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SphereOperationV1 {
        Sphere,
    }

    impl SphereOperationV1 {
        /// Canonical command name, MEASURED from `SphereCmd.name`.
        pub const fn command_name(self) -> &'static str {
            "Sphere"
        }

        /// Builds the `protocol::Descriptor` for the current construction and
        /// size modes, reusing the existing command-option matching contract.
        pub fn descriptor(
            self,
            construction: ConstructionModeV1,
            size_mode: SizeModeV1,
        ) -> Descriptor {
            let size_label = size_mode.step_label().to_owned();
            let steps = match construction {
                ConstructionModeV1::Default => vec![
                    ("Center of sphere:".to_owned(), StepKind::Point),
                    (size_label, StepKind::Distance),
                ],
                ConstructionModeV1::TwoPoint => vec![
                    ("Start of diameter:".to_owned(), StepKind::Point),
                    ("End of diameter:".to_owned(), StepKind::Point),
                ],
                ConstructionModeV1::ThreePoint => vec![
                    ("First point:".to_owned(), StepKind::Point),
                    ("Second point:".to_owned(), StepKind::Point),
                    ("Third point:".to_owned(), StepKind::Point),
                ],
                ConstructionModeV1::Orientation => vec![
                    ("Center of sphere:".to_owned(), StepKind::Point),
                    ("End of axis:".to_owned(), StepKind::Point),
                    (size_label, StepKind::Distance),
                ],
                ConstructionModeV1::AroundCurve => vec![
                    ("Select curve:".to_owned(), StepKind::Objects),
                    ("Center of sphere on curve:".to_owned(), StepKind::Point),
                    (size_label, StepKind::Distance),
                ],
                ConstructionModeV1::FitPoints => {
                    vec![("Select points to fit:".to_owned(), StepKind::ObjectsMulti)]
                }
            };
            let mode_opt = |name: &str| OptionSpec {
                name: name.to_owned(),
                kind: OptionKind::Mode,
                default: None,
            };
            let size_toggle_name = if size_mode == SizeModeV1::Diameter {
                "Radius"
            } else {
                "Diameter"
            };
            let preselect_names = usize::from(matches!(
                construction,
                ConstructionModeV1::AroundCurve | ConstructionModeV1::FitPoints
            ));
            Descriptor {
                name: self.command_name().to_owned(),
                steps,
                variable_points: false,
                options: vec![
                    mode_opt(size_toggle_name),
                    mode_opt("Circumference"),
                    mode_opt("Area"),
                    mode_opt("Orientation"),
                    mode_opt("ProjectOsnap"),
                    mode_opt("2Point"),
                    mode_opt("3Point"),
                    mode_opt("Tangent"),
                    mode_opt("AroundCurve"),
                    mode_opt("FitPoints"),
                ],
                preselect_names,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Supported construction modes for Sphere, matching `SphereCmd._primitive_modes`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ConstructionModeV1 {
        Default,
        TwoPoint,
        ThreePoint,
        Orientation,
        AroundCurve,
        FitPoints,
    }

    impl ConstructionModeV1 {
        /// Source-compatible option/mode name.
        pub const fn name(self) -> &'static str {
            match self {
                Self::Default => "Default",
                Self::TwoPoint => "2Point",
                Self::ThreePoint => "3Point",
                Self::Orientation => "Orientation",
                Self::AroundCurve => "AroundCurve",
                Self::FitPoints => "FitPoints",
            }
        }

        fn from_option_name(name: &str) -> Option<Self> {
            match name {
                "2Point" => Some(Self::TwoPoint),
                "3Point" => Some(Self::ThreePoint),
                "Orientation" => Some(Self::Orientation),
                "AroundCurve" => Some(Self::AroundCurve),
                "FitPoints" => Some(Self::FitPoints),
                _ => None,
            }
        }
    }

    /// Supported size modes for Sphere, matching `SizeStepMixin`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SizeModeV1 {
        Radius,
        Diameter,
        Circumference,
        Area,
    }

    impl SizeModeV1 {
        /// Lowercase mode name used in `SizeStepMixin` feedback messages.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Radius => "radius",
                Self::Diameter => "diameter",
                Self::Circumference => "circumference",
                Self::Area => "area",
            }
        }

        /// Capitalized option name.
        pub const fn option_name(self) -> &'static str {
            match self {
                Self::Radius => "Radius",
                Self::Diameter => "Diameter",
                Self::Circumference => "Circumference",
                Self::Area => "Area",
            }
        }

        /// Prompt label for the size step, MEASURED from `SizeStepMixin._apply_size_mode`.
        pub const fn step_label(self) -> &'static str {
            match self {
                Self::Radius => "Radius:",
                Self::Diameter => "Diameter:",
                Self::Circumference => "Circumference:",
                Self::Area => "Area:",
            }
        }

        fn from_option_name(name: &str) -> Option<Self> {
            match name {
                "Radius" => Some(Self::Radius),
                "Diameter" => Some(Self::Diameter),
                "Circumference" => Some(Self::Circumference),
                "Area" => Some(Self::Area),
                _ => None,
            }
        }

        /// Converts a positive finite size measurement into a positive finite
        /// sphere radius, matching `Command.radius_from` (`narwhal3d/commands.py`).
        pub fn radius_from(self, value: f64) -> Result<f64, ErrorCodeV1> {
            if !value.is_finite() {
                return Err(ErrorCodeV1::NonFinite);
            }
            if value <= 0.0 {
                return Err(ErrorCodeV1::NonPositiveRadius);
            }
            let r = match self {
                Self::Radius => value,
                Self::Diameter => value / 2.0,
                Self::Circumference => value / (2.0 * std::f64::consts::PI),
                Self::Area => (value / std::f64::consts::PI).sqrt(),
            };
            if !r.is_finite() {
                return Err(ErrorCodeV1::NonFinite);
            }
            if r <= 0.0 {
                return Err(ErrorCodeV1::NonPositiveRadius);
            }
            Ok(r)
        }
    }

    /// Declared unbuilt options that must remain explicit named refusals.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum UnsupportedModeV1 {
        Tangent,
        ProjectOsnap,
    }

    impl UnsupportedModeV1 {
        /// Exact source option name.
        pub const fn name(self) -> &'static str {
            match self {
                Self::Tangent => "Tangent",
                Self::ProjectOsnap => "ProjectOsnap",
            }
        }

        fn from_option_name(name: &str) -> Option<Self> {
            match name {
                "Tangent" => Some(Self::Tangent),
                "ProjectOsnap" => Some(Self::ProjectOsnap),
                _ => None,
            }
        }
    }

    /// Session defaults supplied at `begin` (no process-global sticky mutex).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct SphereDefaultsV1 {
        pub radius: f64,
    }

    impl Default for SphereDefaultsV1 {
        fn default() -> Self {
            Self { radius: 1.0 }
        }
    }

    /// Session construction and size options.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SphereOptionsV1 {
        pub construction: ConstructionModeV1,
        pub size: SizeModeV1,
    }

    impl Default for SphereOptionsV1 {
        fn default() -> Self {
            Self {
                construction: ConstructionModeV1::Default,
                size: SizeModeV1::Radius,
            }
        }
    }

    /// Pre-resolved point/curve facts supplied at `begin`, allowed only for the
    /// matching supported construction mode.
    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct ResolvedModeFactsV1 {
        pub curve_facts: Option<CurveFrameFactsV1>,
        pub fit_points: Vec<Point3>,
    }

    /// Family-specific initial snapshot for Sphere.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: SphereOperationV1,
        pub cplane: CPlaneFrameV1,
        pub defaults: SphereDefaultsV1,
        pub options: SphereOptionsV1,
        pub resolved_mode_facts: Option<ResolvedModeFactsV1>,
    }

    /// Complete versioned initial snapshot validated before constructing a session.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Family-typed user inputs and option/mode transitions.
    #[derive(Clone, Debug, PartialEq)]
    pub enum SphereParsedInputV1 {
        ConstructionMode(ConstructionModeV1),
        SizeMode(SizeModeV1),
        UnsupportedMode(UnsupportedModeV1),
        Center(Point3),
        Radius(f64),
        ModePoint(Point3),
        CurveFacts(CurveFrameFactsV1),
        FitPoints(Vec<Point3>),
    }

    /// Parsed user input variants.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        Sphere(SphereParsedInputV1),
    }

    /// Typed service kind for Sphere.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveSphereFrame,
    }

    /// Correlation envelope binding a service request and its single reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Family-specific service request payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveSphereFrame {
            construction: ConstructionModeV1,
            points: Vec<Point3>,
            size_mode: SizeModeV1,
            size_value: Option<f64>,
            curve_facts: Option<CurveFrameFactsV1>,
        },
    }

    /// Versioned service request emitted by a session.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Typed service refusal wrapper.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Family-specific service result payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        SphereResolved {
            center: Point3,
            radius: f64,
            frame: CPlaneFrameV1,
        },
        NamedRefusal(NamedRefusal),
    }

    /// Versioned service reply fed back into a session.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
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

    /// Prompt state for `AwaitInput`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        CenterOfSphere,
        Size(SizeModeV1),
        TwoPointStart,
        TwoPointEnd,
        ThreePointFirst,
        ThreePointSecond,
        ThreePointThird,
        OrientationCenter,
        OrientationAxisEnd,
        AroundCurveSelect,
        AroundCurvePoint,
        FitPointsSelect,
    }

    impl FamilyPromptV1 {
        /// Exact measured step prompt label from `SphereCmd`.
        pub const fn text(self) -> &'static str {
            match self {
                Self::CenterOfSphere | Self::OrientationCenter => "Center of sphere:",
                Self::OrientationAxisEnd => "End of axis:",
                Self::Size(mode) => mode.step_label(),
                Self::TwoPointStart => "Start of diameter:",
                Self::TwoPointEnd => "End of diameter:",
                Self::ThreePointFirst => "First point:",
                Self::ThreePointSecond => "Second point:",
                Self::ThreePointThird => "Third point:",
                Self::AroundCurveSelect => "Select curve:",
                Self::AroundCurvePoint => "Center of sphere on curve:",
                Self::FitPointsSelect => "Select points to fit:",
            }
        }

        /// Formatted prompt including `<default>` when sticky radius applies.
        pub fn formatted(self, default_radius: f64) -> String {
            if self == Self::Size(SizeModeV1::Radius) {
                format!("Radius <{default_radius:.3}>:")
            } else {
                self.text().to_owned()
            }
        }
    }

    /// Declared source-compatible session actions offered at a prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        AcceptDefaultRadius,
        ConfirmFitPoints,
        Cancel,
    }

    /// Uninhabited no-change reason: Sphere always creates a sphere, refuses, or cancels.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Document history intent for an emitted [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Exact-sphere producer tag pinned on [`FamilyPlanV1::Sphere`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SphereProducerV1 {
        ExactSphere,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Sphere {
            center: Point3,
            radius: f64,
            frame: CPlaneFrameV1,
            producer: SphereProducerV1,
        },
    }

    /// Immutable versioned execution intent. Never claims host publication or
    /// creates a new Undo record owner.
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
        /// non-deletion (`consume_ids` empty), history intent, and exact sphere invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(self.correlation),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported PlanV1 schema_version {}; expected {}",
                        self.schema_version, SCHEMA_VERSION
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
            if total_records > MAX_RECORDS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    format!("plan record count {total_records} exceeds V1 limit {MAX_RECORDS}"),
                    false,
                ));
            }
            // Output instance budget: Sphere always plans 1 sphere instance.
            let planned_outputs = usize::from(matches!(self.family, FamilyPlanV1::Sphere { .. }));
            if planned_outputs > MAX_OUTPUT_INSTANCES {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "plan output instance count exceeds V1 limit",
                    false,
                ));
            }
            validate_operands(&self.expected_operands, Some(self.correlation))?;
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::ConsumeIds,
                    "Sphere creates a new solid and consumes no operands; consume_ids must be empty",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "Sphere plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }
            let FamilyPlanV1::Sphere {
                center,
                radius,
                frame,
                producer,
            } = &self.family;
            if *producer != SphereProducerV1::ExactSphere {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::Producer,
                    "Sphere plan requires the ExactSphere producer",
                    false,
                ));
            }
            validate_point(*center, Some(self.correlation), FamilyFieldV1::Plan)?;
            if !radius.is_finite() {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Radius,
                    "Sphere plan radius must be finite",
                    false,
                ));
            }
            if *radius <= 0.0 {
                return Err(make_error(
                    ErrorCodeV1::NonPositiveRadius,
                    Some(self.correlation),
                    FamilyFieldV1::Radius,
                    "Radius must be positive",
                    false,
                ));
            }
            validate_frame(frame, Some(self.correlation), FamilyFieldV1::Frame)?;
            Ok(())
        }
    }

    /// Typed outcome of a single session transition.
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

    /// Typed error codes for Sphere V1.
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
        NonPositiveRadius,
        MissingModeFacts,
        UnsupportedConstruction,
    }

    /// Which envelope or family field caused an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        Operands,
        Component,
        Frame,
        CPlane,
        Defaults,
        Construction,
        SizeMode,
        Option,
        Center,
        Radius,
        ModePoint,
        CurveFacts,
        FitPoints,
        Text,
        Scalar,
        Point,
        Selection,
        ServiceCorrelation,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        ExactRef,
        Plan,
        ConsumeIds,
        Producer,
        Session,
    }

    /// Versioned, bounded typed error.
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
        /// Validates schema version, diagnostic text byte bound, and optional correlation identity.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "ErrorV1 schema_version must be 1",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Text,
                    format!(
                        "error diagnostic length {} exceeds V1 limit {MAX_TEXT_BYTES}",
                        self.diagnostic.len()
                    ),
                    false,
                ));
            }
            if let Some(corr) = self.correlation {
                if corr.session_id == 0 || is_nil_id(corr.document_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        Some(corr),
                        FamilyFieldV1::Correlation,
                        "error correlation requires nonzero session_id and nonnil document_id",
                        false,
                    ));
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        CenterOfSphere,
        Size,
        TwoPointStart,
        TwoPointEnd,
        ThreePointFirst,
        ThreePointSecond,
        ThreePointThird,
        OrientationCenter,
        OrientationAxisEnd,
        AroundCurveSelect,
        AroundCurvePoint,
        FitPointsSelect,
        AwaitService,
    }

    impl StageV1 {
        fn initial(construction: ConstructionModeV1) -> Self {
            match construction {
                ConstructionModeV1::Default => Self::CenterOfSphere,
                ConstructionModeV1::TwoPoint => Self::TwoPointStart,
                ConstructionModeV1::ThreePoint => Self::ThreePointFirst,
                ConstructionModeV1::Orientation => Self::OrientationCenter,
                ConstructionModeV1::AroundCurve => Self::AroundCurveSelect,
                ConstructionModeV1::FitPoints => Self::FitPointsSelect,
            }
        }

        fn prompt(self, size_mode: SizeModeV1) -> FamilyPromptV1 {
            match self {
                Self::CenterOfSphere | Self::AwaitService => FamilyPromptV1::CenterOfSphere,
                Self::Size => FamilyPromptV1::Size(size_mode),
                Self::TwoPointStart => FamilyPromptV1::TwoPointStart,
                Self::TwoPointEnd => FamilyPromptV1::TwoPointEnd,
                Self::ThreePointFirst => FamilyPromptV1::ThreePointFirst,
                Self::ThreePointSecond => FamilyPromptV1::ThreePointSecond,
                Self::ThreePointThird => FamilyPromptV1::ThreePointThird,
                Self::OrientationCenter => FamilyPromptV1::OrientationCenter,
                Self::OrientationAxisEnd => FamilyPromptV1::OrientationAxisEnd,
                Self::AroundCurveSelect => FamilyPromptV1::AroundCurveSelect,
                Self::AroundCurvePoint => FamilyPromptV1::AroundCurvePoint,
                Self::FitPointsSelect => FamilyPromptV1::FitPointsSelect,
            }
        }
    }

    /// Callable offline V1 session for Sphere construction-mode state, size-mode
    /// intent, sticky-default admission, and exact-sphere service request planning.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        correlation: CorrelationV1,
        last_request_id: u64,
        operands: Vec<OperandRefV1>,
        operand_record_count: usize,
        cplane: CPlaneFrameV1,
        default_radius: f64,
        construction: ConstructionModeV1,
        mode_locked: bool,
        size_mode: SizeModeV1,
        stage: StageV1,
        resume_stage: StageV1,
        points: Vec<Point3>,
        selected_curve: Option<OperandRefV1>,
        curve_facts: Option<CurveFrameFactsV1>,
        fit_points: Vec<Point3>,
        next_service_id: u64,
        pending: Option<ServiceRequestV1>,
        closed: bool,
    }

    impl Session {
        /// Validates the complete initial [`InputV1`] snapshot before creating a session.
        ///
        /// `begin` uses `correlation.request_id == 1`. Refused snapshots return `Err`
        /// and construct no `Session`.
        pub fn begin(input: InputV1) -> Result<(Session, StepV1), ErrorV1> {
            let corr = input.correlation;
            if input.schema_version != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(corr),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported InputV1 schema_version {}; expected {}",
                        input.schema_version, SCHEMA_VERSION
                    ),
                    false,
                ));
            }
            if corr.session_id == 0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(corr),
                    FamilyFieldV1::SessionId,
                    "session_id must be nonzero",
                    false,
                ));
            }
            if is_nil_id(corr.document_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(corr),
                    FamilyFieldV1::DocumentId,
                    "document_id must be nonnil",
                    false,
                ));
            }
            if corr.request_id == 0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(corr),
                    FamilyFieldV1::RequestId,
                    "begin request_id must be 1",
                    false,
                ));
            }
            if corr.request_id != 1 {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(corr),
                    FamilyFieldV1::RequestId,
                    format!("begin request_id must be 1, got {}", corr.request_id),
                    false,
                ));
            }

            let operand_records = count_operand_records(&input.operands, Some(corr))?;
            validate_operands(&input.operands, Some(corr))?;

            validate_frame(&input.family.cplane, Some(corr), FamilyFieldV1::CPlane)?;
            if let Some(frame) = &input.frame {
                validate_frame(frame, Some(corr), FamilyFieldV1::Frame)?;
                if *frame != input.family.cplane {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        Some(corr),
                        FamilyFieldV1::CPlane,
                        "InputV1.frame and family.cplane disagree",
                        false,
                    ));
                }
            }

            if !input.family.defaults.radius.is_finite() {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    Some(corr),
                    FamilyFieldV1::Defaults,
                    "defaults.radius must be finite",
                    false,
                ));
            }
            if input.family.defaults.radius <= 0.0 {
                return Err(make_error(
                    ErrorCodeV1::NonPositiveRadius,
                    Some(corr),
                    FamilyFieldV1::Defaults,
                    "defaults.radius must be positive",
                    false,
                ));
            }

            let construction = input.family.options.construction;
            let size_mode = input.family.options.size;
            let descriptor = input.family.operation.descriptor(construction, size_mode);
            if descriptor.validate().is_err() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(corr),
                    FamilyFieldV1::Construction,
                    "internal Sphere descriptor validation failed",
                    false,
                ));
            }

            let mut curve_facts = None;
            let mut selected_curve = None;
            let mut fit_points = Vec::new();
            let mut fact_records = 0usize;

            if let Some(facts) = &input.family.resolved_mode_facts {
                if let Some(cf) = facts.curve_facts {
                    if construction != ConstructionModeV1::AroundCurve {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(corr),
                            FamilyFieldV1::CurveFacts,
                            "curve_facts are only permitted for AroundCurve mode",
                            false,
                        ));
                    }
                    fact_records = checked_sum(
                        Some(corr),
                        &[fact_records, 1, usize::from(cf.curve.component.is_some())],
                    )?;
                }
                if !facts.fit_points.is_empty() {
                    if construction != ConstructionModeV1::FitPoints {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(corr),
                            FamilyFieldV1::FitPoints,
                            "fit_points are only permitted for FitPoints mode",
                            false,
                        ));
                    }
                    fact_records =
                        checked_sum(Some(corr), &[fact_records, facts.fit_points.len()])?;
                }
            }

            let total_records = checked_sum(Some(corr), &[operand_records, fact_records])?;
            if total_records > MAX_RECORDS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(corr),
                    FamilyFieldV1::Operands,
                    format!("input record count {total_records} exceeds V1 limit {MAX_RECORDS}"),
                    false,
                ));
            }

            if let Some(facts) = input.family.resolved_mode_facts {
                if let Some(cf) = facts.curve_facts {
                    cf.validate(Some(corr))?;
                    selected_curve = Some(cf.curve);
                    curve_facts = Some(cf);
                }
                if !facts.fit_points.is_empty() {
                    for pt in &facts.fit_points {
                        validate_point(*pt, Some(corr), FamilyFieldV1::FitPoints)?;
                    }
                    fit_points = facts.fit_points;
                }
            }

            let (initial_stage, initial_points) = if construction == ConstructionModeV1::AroundCurve
            {
                if let Some(cf) = curve_facts {
                    (StageV1::Size, vec![cf.point])
                } else {
                    (StageV1::initial(construction), Vec::new())
                }
            } else {
                (StageV1::initial(construction), Vec::new())
            };

            let mut session = Session {
                correlation: corr,
                last_request_id: corr.request_id,
                operands: input.operands,
                operand_record_count: operand_records,
                cplane: input.family.cplane,
                default_radius: input.family.defaults.radius,
                construction,
                mode_locked: construction != ConstructionModeV1::Default,
                size_mode,
                stage: initial_stage,
                resume_stage: initial_stage,
                points: initial_points,
                selected_curve,
                curve_facts,
                fit_points,
                next_service_id: 1,
                pending: None,
                closed: false,
            };

            if construction == ConstructionModeV1::FitPoints && !session.fit_points.is_empty() {
                let pts = session.fit_points.clone();
                let step =
                    session.issue_service(corr, ConstructionModeV1::FitPoints, pts, None, None)?;
                return Ok((session, step));
            }

            let step = session.await_step(corr, None);
            Ok((session, step))
        }

        /// True after `Ready`, terminal `Refused`, or `Cancelled`.
        pub fn is_closed(&self) -> bool {
            self.closed
        }

        /// Current active construction mode.
        pub fn construction(&self) -> ConstructionModeV1 {
            self.construction
        }

        /// Current active size mode.
        pub fn size_mode(&self) -> SizeModeV1 {
            self.size_mode
        }

        /// Last accepted feed/begin request ID.
        pub fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Outstanding typed service request, if awaiting a reply.
        pub fn pending_service_request(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Current prompt state.
        pub fn prompt(&self) -> FamilyPromptV1 {
            self.stage.prompt(self.size_mode)
        }

        /// Active `protocol::Descriptor` for the session's current construction and size modes.
        pub fn descriptor(&self) -> Descriptor {
            SphereOperationV1::Sphere.descriptor(self.construction, self.size_mode)
        }

        /// Construction plane captured at session begin.
        pub fn cplane(&self) -> CPlaneFrameV1 {
            self.cplane
        }

        /// Advances the session with one parsed user input or service reply.
        ///
        /// Closed sessions return `AlreadyComplete`. Rejected malformed, version,
        /// bound, correlation, or service-reply events change neither session state
        /// nor `last_request_id`.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = event.correlation;
            if self.closed {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(corr),
                    FamilyFieldV1::Session,
                    "Sphere: session is already complete",
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(corr),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported EventV1 schema_version {}; expected {}",
                        event.schema_version, SCHEMA_VERSION
                    ),
                    false,
                ));
            }

            self.validate_event_envelope(&event.value, corr)?;
            self.validate_correlation(&corr)?;

            let step = match event.value {
                EventValueV1::Parsed(parsed) => self.feed_parsed(parsed, corr)?,
                EventValueV1::ServiceReply(reply) => self.feed_service_reply(reply, corr)?,
            };
            self.last_request_id = corr.request_id;
            Ok(step)
        }

        fn validate_event_envelope(
            &self,
            value: &EventValueV1,
            corr: CorrelationV1,
        ) -> Result<(), ErrorV1> {
            match value {
                EventValueV1::Parsed(parsed) => self.validate_parsed_bounds(parsed, corr),
                EventValueV1::ServiceReply(reply) => validate_reply_envelope(reply, corr),
            }
        }

        fn validate_parsed_bounds(
            &self,
            parsed: &ParsedInputV1,
            corr: CorrelationV1,
        ) -> Result<(), ErrorV1> {
            match parsed {
                ParsedInputV1::Enter | ParsedInputV1::Cancel => Ok(()),
                ParsedInputV1::Point(p) => validate_point(*p, Some(corr), FamilyFieldV1::Point),
                ParsedInputV1::Scalar(s) => {
                    validate_finite_scalar(*s, corr, FamilyFieldV1::Scalar, "scalar must be finite")
                }
                ParsedInputV1::Text(text) => {
                    if text.len() > MAX_TEXT_BYTES || text.len() > MAX_PAYLOAD_BYTES {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(corr),
                            FamilyFieldV1::Text,
                            format!(
                                "text length {} exceeds V1 limit {MAX_TEXT_BYTES}",
                                text.len()
                            ),
                            false,
                        ));
                    }
                    Ok(())
                }
                ParsedInputV1::Select(operands) => {
                    let count = count_operand_records(operands, Some(corr))?;
                    let total = checked_sum(
                        Some(corr),
                        &[self.operand_record_count, self.fit_points.len(), count],
                    )?;
                    if total > MAX_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(corr),
                            FamilyFieldV1::Selection,
                            format!(
                                "selection record count {total} exceeds V1 limit {MAX_RECORDS}"
                            ),
                            false,
                        ));
                    }
                    validate_operands(operands, Some(corr))
                }
                ParsedInputV1::Sphere(fam) => match fam {
                    SphereParsedInputV1::ConstructionMode(_)
                    | SphereParsedInputV1::SizeMode(_)
                    | SphereParsedInputV1::UnsupportedMode(_) => Ok(()),
                    SphereParsedInputV1::Center(p) => {
                        validate_point(*p, Some(corr), FamilyFieldV1::Center)
                    }
                    SphereParsedInputV1::Radius(v) => validate_finite_scalar(
                        *v,
                        corr,
                        FamilyFieldV1::Radius,
                        "radius value must be finite",
                    ),
                    SphereParsedInputV1::ModePoint(p) => {
                        validate_point(*p, Some(corr), FamilyFieldV1::ModePoint)
                    }
                    SphereParsedInputV1::CurveFacts(cf) => {
                        let extra = 1 + usize::from(cf.curve.component.is_some());
                        let total = checked_sum(
                            Some(corr),
                            &[self.operand_record_count, self.fit_points.len(), extra],
                        )?;
                        if total > MAX_RECORDS {
                            return Err(make_error(
                                ErrorCodeV1::LimitExceeded,
                                Some(corr),
                                FamilyFieldV1::CurveFacts,
                                format!(
                                    "curve facts record count {total} exceeds V1 limit {MAX_RECORDS}"
                                ),
                                false,
                            ));
                        }
                        cf.validate(Some(corr))
                    }
                    SphereParsedInputV1::FitPoints(pts) => {
                        let total = checked_sum(
                            Some(corr),
                            &[self.operand_record_count, self.fit_points.len(), pts.len()],
                        )?;
                        if total > MAX_RECORDS {
                            return Err(make_error(
                                ErrorCodeV1::LimitExceeded,
                                Some(corr),
                                FamilyFieldV1::FitPoints,
                                format!(
                                    "fit point record count {total} exceeds V1 limit {MAX_RECORDS}"
                                ),
                                false,
                            ));
                        }
                        for p in pts {
                            validate_point(*p, Some(corr), FamilyFieldV1::FitPoints)?;
                        }
                        Ok(())
                    }
                },
            }
        }

        fn validate_correlation(&self, corr: &CorrelationV1) -> Result<(), ErrorV1> {
            if corr.session_id != self.correlation.session_id {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*corr),
                    FamilyFieldV1::SessionId,
                    "event session_id does not match session",
                    false,
                ));
            }
            if corr.document_id != self.correlation.document_id {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*corr),
                    FamilyFieldV1::DocumentId,
                    "event document_id does not match session",
                    false,
                ));
            }
            if corr.document_revision != self.correlation.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(*corr),
                    FamilyFieldV1::DocumentRevision,
                    "event document_revision does not match session",
                    false,
                ));
            }
            let expected = self.last_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(*corr),
                    FamilyFieldV1::RequestId,
                    "request_id counter overflowed",
                    false,
                )
            })?;
            if corr.request_id <= self.last_request_id {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*corr),
                    FamilyFieldV1::RequestId,
                    format!(
                        "request_id {} was already accepted (last={})",
                        corr.request_id, self.last_request_id
                    ),
                    false,
                ));
            }
            if corr.request_id != expected {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(*corr),
                    FamilyFieldV1::RequestId,
                    format!(
                        "expected consecutive request_id {expected}, got {}",
                        corr.request_id
                    ),
                    false,
                ));
            }
            Ok(())
        }

        fn feed_parsed(
            &mut self,
            parsed: ParsedInputV1,
            corr: CorrelationV1,
        ) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::AwaitService {
                return match parsed {
                    ParsedInputV1::Cancel => {
                        self.pending = None;
                        self.closed = true;
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION,
                            correlation: corr,
                            outcome: StepOutcomeV1::Cancelled,
                        })
                    }
                    _ => Err(make_error(
                        ErrorCodeV1::UnexpectedService,
                        Some(corr),
                        FamilyFieldV1::ServiceReply,
                        "Sphere: awaiting pending service reply",
                        false,
                    )),
                };
            }

            match parsed {
                ParsedInputV1::Cancel => {
                    self.closed = true;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: corr,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::Enter => self.handle_enter(corr),
                ParsedInputV1::Text(text) => self.handle_text(&text, corr),
                ParsedInputV1::Point(pt) => self.handle_point(pt, corr, FamilyFieldV1::Point),
                ParsedInputV1::Scalar(val) => self.handle_scalar(val, corr, FamilyFieldV1::Scalar),
                ParsedInputV1::Select(operands) => self.handle_select(operands, corr),
                ParsedInputV1::Sphere(fam) => match fam {
                    SphereParsedInputV1::ConstructionMode(mode) => {
                        Ok(self.handle_construction_mode(mode, corr))
                    }
                    SphereParsedInputV1::SizeMode(size) => Ok(self.handle_size_mode(size, corr)),
                    SphereParsedInputV1::UnsupportedMode(mode) => {
                        Ok(self.refuse_unsupported_mode(mode, corr))
                    }
                    SphereParsedInputV1::Center(pt) => {
                        if matches!(
                            self.stage,
                            StageV1::CenterOfSphere | StageV1::OrientationCenter
                        ) {
                            self.handle_point(pt, corr, FamilyFieldV1::Center)
                        } else {
                            Ok(self.retry(
                                corr,
                                ErrorCodeV1::UnsupportedRoute,
                                FamilyFieldV1::Center,
                                "Sphere: Center answer is only accepted at a center prompt",
                            ))
                        }
                    }
                    SphereParsedInputV1::Radius(val) => {
                        self.handle_scalar(val, corr, FamilyFieldV1::Radius)
                    }
                    SphereParsedInputV1::ModePoint(pt) => {
                        self.handle_point(pt, corr, FamilyFieldV1::ModePoint)
                    }
                    SphereParsedInputV1::CurveFacts(facts) => self.handle_curve_facts(facts, corr),
                    SphereParsedInputV1::FitPoints(pts) => self.handle_fit_points(pts, corr),
                },
            }
        }

        fn handle_enter(&mut self, corr: CorrelationV1) -> Result<StepV1, ErrorV1> {
            match self.stage {
                StageV1::Size => {
                    if self.size_mode == SizeModeV1::Radius {
                        let center = self.points.first().copied().ok_or_else(|| {
                            make_error(
                                ErrorCodeV1::MissingModeFacts,
                                Some(corr),
                                FamilyFieldV1::Center,
                                "Sphere: missing center point for default radius",
                                false,
                            )
                        })?;
                        let pts = match self.construction {
                            ConstructionModeV1::Default | ConstructionModeV1::AroundCurve => {
                                vec![center]
                            }
                            ConstructionModeV1::Orientation => self.points.clone(),
                            _ => self.points.clone(),
                        };
                        self.issue_service(
                            corr,
                            self.construction,
                            pts,
                            Some(self.default_radius),
                            self.curve_facts,
                        )
                    } else {
                        self.closed = true;
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION,
                            correlation: corr,
                            outcome: StepOutcomeV1::Cancelled,
                        })
                    }
                }
                StageV1::AroundCurveSelect => Ok(self.retry(
                    corr,
                    ErrorCodeV1::MissingModeFacts,
                    FamilyFieldV1::Selection,
                    "Nothing selected",
                )),
                StageV1::FitPointsSelect => {
                    if self.fit_points.is_empty() {
                        Ok(self.retry(
                            corr,
                            ErrorCodeV1::MissingModeFacts,
                            FamilyFieldV1::FitPoints,
                            "Nothing selected",
                        ))
                    } else {
                        let pts = self.fit_points.clone();
                        self.issue_service(corr, ConstructionModeV1::FitPoints, pts, None, None)
                    }
                }
                StageV1::CenterOfSphere
                | StageV1::TwoPointStart
                | StageV1::TwoPointEnd
                | StageV1::ThreePointFirst
                | StageV1::ThreePointSecond
                | StageV1::ThreePointThird
                | StageV1::OrientationCenter
                | StageV1::OrientationAxisEnd
                | StageV1::AroundCurvePoint => {
                    self.closed = true;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: corr,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                StageV1::AwaitService => Err(make_error(
                    ErrorCodeV1::UnexpectedService,
                    Some(corr),
                    FamilyFieldV1::ServiceReply,
                    "Sphere: awaiting pending service reply",
                    false,
                )),
            }
        }

        fn handle_text(&mut self, text: &str, corr: CorrelationV1) -> Result<StepV1, ErrorV1> {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return self.handle_enter(corr);
            }
            let protocol = Protocol::new(Arc::new(self.descriptor()));
            match protocol.match_mode_option(trimmed) {
                Some(Ok(option_name)) => {
                    if let Some(unsupported) = UnsupportedModeV1::from_option_name(option_name) {
                        return Ok(self.refuse_unsupported_mode(unsupported, corr));
                    }
                    if let Some(size) = SizeModeV1::from_option_name(option_name) {
                        return Ok(self.handle_size_mode(size, corr));
                    }
                    if let Some(mode) = ConstructionModeV1::from_option_name(option_name) {
                        return Ok(self.handle_construction_mode(mode, corr));
                    }
                    Ok(self.retry(
                        corr,
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Option,
                        &format!("Sphere: unsupported option {option_name}"),
                    ))
                }
                Some(Err(msg)) => Ok(self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Option,
                    &msg,
                )),
                None => {
                    let excerpt = truncate_utf8_excerpt(trimmed, 128);
                    Ok(self.retry(
                        corr,
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Text,
                        &format!("Sphere: unknown option {excerpt:?}"),
                    ))
                }
            }
        }

        fn refuse_unsupported_mode(&self, mode: UnsupportedModeV1, corr: CorrelationV1) -> StepV1 {
            StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation: corr,
                outcome: StepOutcomeV1::Refused {
                    error: make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(corr),
                        FamilyFieldV1::Option,
                        format!("Sphere: the {} option is not implemented yet", mode.name()),
                        true,
                    ),
                    terminal: false,
                },
            }
        }

        fn handle_construction_mode(
            &mut self,
            mode: ConstructionModeV1,
            corr: CorrelationV1,
        ) -> StepV1 {
            if mode == ConstructionModeV1::Default {
                if self.mode_locked || !self.points.is_empty() || !self.fit_points.is_empty() {
                    return StepV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: corr,
                        outcome: StepOutcomeV1::Refused {
                            error: make_error(
                                ErrorCodeV1::UnsupportedConstruction,
                                Some(corr),
                                FamilyFieldV1::Construction,
                                "Sphere: Default is chosen before the first point",
                                true,
                            ),
                            terminal: false,
                        },
                    };
                }
                return self.await_step(corr, None);
            }
            let has_progress = !self.points.is_empty()
                || self.selected_curve.is_some()
                || self.curve_facts.is_some()
                || !self.fit_points.is_empty();
            if self.mode_locked || has_progress {
                return StepV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: corr,
                    outcome: StepOutcomeV1::Refused {
                        error: make_error(
                            ErrorCodeV1::UnsupportedConstruction,
                            Some(corr),
                            FamilyFieldV1::Construction,
                            format!("Sphere: {} is chosen before the first point", mode.name()),
                            true,
                        ),
                        terminal: false,
                    },
                };
            }
            self.construction = mode;
            self.mode_locked = true;
            self.stage = StageV1::initial(mode);
            self.resume_stage = self.stage;
            self.await_step(corr, None)
        }

        fn handle_size_mode(&mut self, size: SizeModeV1, corr: CorrelationV1) -> StepV1 {
            if matches!(
                self.construction,
                ConstructionModeV1::TwoPoint
                    | ConstructionModeV1::ThreePoint
                    | ConstructionModeV1::FitPoints
            ) {
                return StepV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: corr,
                    outcome: StepOutcomeV1::Refused {
                        error: make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(corr),
                            FamilyFieldV1::SizeMode,
                            format!(
                                "Sphere: {} sets the size of a centre-and-radius sphere; in {} mode the points fix the size",
                                size.option_name(),
                                self.construction.name()
                            ),
                            true,
                        ),
                        terminal: false,
                    },
                };
            }
            self.size_mode = size;
            self.await_step(corr, None)
        }

        fn handle_point(
            &mut self,
            pt: Point3,
            corr: CorrelationV1,
            field: FamilyFieldV1,
        ) -> Result<StepV1, ErrorV1> {
            match self.stage {
                StageV1::CenterOfSphere => {
                    self.points.push(pt);
                    self.stage = StageV1::Size;
                    Ok(self.await_step(corr, None))
                }
                StageV1::Size => {
                    let center = self.points.first().copied().ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::MissingModeFacts,
                            Some(corr),
                            FamilyFieldV1::Center,
                            "Sphere: missing center before radius pick",
                            false,
                        )
                    })?;
                    let dist = dist3(center, pt);
                    if !dist.is_finite() {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            Some(corr),
                            field,
                            "Sphere: computed distance is not finite",
                            false,
                        ));
                    }
                    self.submit_size_value(dist, corr, field)
                }
                StageV1::TwoPointStart => {
                    self.points.push(pt);
                    self.stage = StageV1::TwoPointEnd;
                    Ok(self.await_step(corr, None))
                }
                StageV1::TwoPointEnd => {
                    let p1 = self.points.first().copied().ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::MissingModeFacts,
                            Some(corr),
                            FamilyFieldV1::ModePoint,
                            "Sphere: missing 2Point start point",
                            false,
                        )
                    })?;
                    self.points.push(pt);
                    self.issue_service(corr, ConstructionModeV1::TwoPoint, vec![p1, pt], None, None)
                }
                StageV1::ThreePointFirst => {
                    self.points.push(pt);
                    self.stage = StageV1::ThreePointSecond;
                    Ok(self.await_step(corr, None))
                }
                StageV1::ThreePointSecond => {
                    self.points.push(pt);
                    self.stage = StageV1::ThreePointThird;
                    Ok(self.await_step(corr, None))
                }
                StageV1::ThreePointThird => {
                    let p1 = self.points.first().copied().ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::MissingModeFacts,
                            Some(corr),
                            FamilyFieldV1::ModePoint,
                            "Sphere: missing 3Point first point",
                            false,
                        )
                    })?;
                    let p2 = self.points.get(1).copied().ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::MissingModeFacts,
                            Some(corr),
                            FamilyFieldV1::ModePoint,
                            "Sphere: missing 3Point second point",
                            false,
                        )
                    })?;
                    self.points.push(pt);
                    self.issue_service(
                        corr,
                        ConstructionModeV1::ThreePoint,
                        vec![p1, p2, pt],
                        None,
                        None,
                    )
                }
                StageV1::OrientationCenter => {
                    self.points.push(pt);
                    self.stage = StageV1::OrientationAxisEnd;
                    Ok(self.await_step(corr, None))
                }
                StageV1::OrientationAxisEnd => {
                    self.points.push(pt);
                    self.stage = StageV1::Size;
                    Ok(self.await_step(corr, None))
                }
                StageV1::AroundCurveSelect => Ok(self.retry(
                    corr,
                    ErrorCodeV1::MissingModeFacts,
                    FamilyFieldV1::Selection,
                    "Sphere: select a curve before picking a point on it",
                )),
                StageV1::AroundCurvePoint => Ok(self.retry(
                    corr,
                    ErrorCodeV1::MissingModeFacts,
                    FamilyFieldV1::CurveFacts,
                    "Sphere: AroundCurve requires resolved curve point and tangent facts",
                )),
                StageV1::FitPointsSelect => {
                    let next_total = checked_sum(
                        Some(corr),
                        &[self.operand_record_count, self.fit_points.len(), 1],
                    )?;
                    if next_total > MAX_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(corr),
                            FamilyFieldV1::FitPoints,
                            format!(
                                "fit point record count {next_total} exceeds V1 limit {MAX_RECORDS}"
                            ),
                            false,
                        ));
                    }
                    self.fit_points.push(pt);
                    Ok(self.await_step(corr, None))
                }
                StageV1::AwaitService => Err(make_error(
                    ErrorCodeV1::UnexpectedService,
                    Some(corr),
                    FamilyFieldV1::ServiceReply,
                    "Sphere: awaiting pending service reply",
                    false,
                )),
            }
        }

        fn handle_scalar(
            &mut self,
            value: f64,
            corr: CorrelationV1,
            field: FamilyFieldV1,
        ) -> Result<StepV1, ErrorV1> {
            if self.stage != StageV1::Size {
                return Ok(self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    field,
                    "Sphere: a scalar size value is only accepted at the size prompt",
                ));
            }
            self.submit_size_value(value, corr, field)
        }

        fn submit_size_value(
            &mut self,
            value: f64,
            corr: CorrelationV1,
            field: FamilyFieldV1,
        ) -> Result<StepV1, ErrorV1> {
            match self.size_mode.radius_from(value) {
                Ok(_) => {}
                Err(ErrorCodeV1::NonFinite) => {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        Some(corr),
                        field,
                        "Sphere: size value must produce a finite radius",
                        false,
                    ));
                }
                Err(ErrorCodeV1::NonPositiveRadius) => {
                    return Ok(self.retry(
                        corr,
                        ErrorCodeV1::NonPositiveRadius,
                        field,
                        "Radius must be positive",
                    ));
                }
                Err(code) => {
                    return Ok(self.retry(corr, code, field, "Invalid sphere size"));
                }
            }
            let pts = self.points.clone();
            self.issue_service(corr, self.construction, pts, Some(value), self.curve_facts)
        }

        fn handle_select(
            &mut self,
            operands: Vec<OperandRefV1>,
            corr: CorrelationV1,
        ) -> Result<StepV1, ErrorV1> {
            match self.stage {
                StageV1::AroundCurveSelect => {
                    if operands.is_empty() {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::MissingModeFacts,
                            FamilyFieldV1::Selection,
                            "Nothing selected",
                        ));
                    }
                    if operands.len() > 1 {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Selection,
                            "Sphere: select one curve",
                        ));
                    }
                    let Some(curve) = operands.first().copied() else {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::MissingModeFacts,
                            FamilyFieldV1::Selection,
                            "Nothing selected",
                        ));
                    };
                    self.selected_curve = Some(curve);
                    self.stage = StageV1::AroundCurvePoint;
                    Ok(self.await_step(corr, None))
                }
                StageV1::FitPointsSelect => Ok(self.retry(
                    corr,
                    ErrorCodeV1::MissingModeFacts,
                    FamilyFieldV1::FitPoints,
                    "Sphere: FitPoints requires resolved point coordinates",
                )),
                _ => Ok(self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "Sphere: selection input is not accepted at this prompt",
                )),
            }
        }

        fn handle_curve_facts(
            &mut self,
            facts: CurveFrameFactsV1,
            corr: CorrelationV1,
        ) -> Result<StepV1, ErrorV1> {
            if self.construction != ConstructionModeV1::AroundCurve
                || !matches!(
                    self.stage,
                    StageV1::AroundCurveSelect | StageV1::AroundCurvePoint
                )
            {
                return Ok(self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::CurveFacts,
                    "Sphere: CurveFacts are only accepted in AroundCurve mode before the radius",
                ));
            }
            if let Some(selected) = self.selected_curve {
                if facts.curve != selected {
                    return Ok(self.retry(
                        corr,
                        ErrorCodeV1::InvalidIdentity,
                        FamilyFieldV1::CurveFacts,
                        "Sphere: CurveFacts do not match the selected curve",
                    ));
                }
            } else {
                self.selected_curve = Some(facts.curve);
            }
            self.curve_facts = Some(facts);
            self.points = vec![facts.point];
            self.stage = StageV1::Size;
            Ok(self.await_step(corr, None))
        }

        fn handle_fit_points(
            &mut self,
            pts: Vec<Point3>,
            corr: CorrelationV1,
        ) -> Result<StepV1, ErrorV1> {
            if self.stage != StageV1::FitPointsSelect {
                return Ok(self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::FitPoints,
                    "Sphere: FitPoints are only accepted at the FitPoints selection prompt",
                ));
            }
            if pts.is_empty() {
                return Ok(self.retry(
                    corr,
                    ErrorCodeV1::MissingModeFacts,
                    FamilyFieldV1::FitPoints,
                    "Nothing selected",
                ));
            }
            self.fit_points.extend(pts);
            let combined = self.fit_points.clone();
            self.issue_service(corr, ConstructionModeV1::FitPoints, combined, None, None)
        }

        fn issue_service(
            &mut self,
            corr: CorrelationV1,
            construction: ConstructionModeV1,
            points: Vec<Point3>,
            size_value: Option<f64>,
            curve_facts: Option<CurveFrameFactsV1>,
        ) -> Result<StepV1, ErrorV1> {
            let service_request_id = self.next_service_id;
            let next_id = self.next_service_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(corr),
                    FamilyFieldV1::ServiceRequestId,
                    "Sphere: service_request_id counter overflowed",
                    false,
                )
            })?;
            self.next_service_id = next_id;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.correlation.session_id,
                    service_request_id,
                    document_id: self.correlation.document_id,
                    base_revision: self.correlation.document_revision,
                    kind: FamilyServiceKindV1::ResolveSphereFrame,
                },
                request: FamilyServiceRequestV1::ResolveSphereFrame {
                    construction,
                    points,
                    size_mode: self.size_mode,
                    size_value,
                    curve_facts,
                },
            };
            self.resume_stage = self.stage;
            self.stage = StageV1::AwaitService;
            self.pending = Some(request.clone());
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation: corr,
                outcome: StepOutcomeV1::AwaitService { request },
            })
        }

        fn feed_service_reply(
            &mut self,
            reply: ServiceReplyV1,
            corr: CorrelationV1,
        ) -> Result<StepV1, ErrorV1> {
            let Some(pending) = self.pending.as_ref() else {
                return Err(make_error(
                    ErrorCodeV1::UnexpectedService,
                    Some(corr),
                    FamilyFieldV1::ServiceReply,
                    "Sphere: unexpected service reply while no service request is pending",
                    false,
                ));
            };
            if reply.correlation.session_id != pending.correlation.session_id
                || reply.correlation.document_id != pending.correlation.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(corr),
                    FamilyFieldV1::ServiceCorrelation,
                    "service reply session or document identity mismatch",
                    false,
                ));
            }
            if reply.correlation.base_revision != pending.correlation.base_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(corr),
                    FamilyFieldV1::DocumentRevision,
                    "service reply base_revision is stale",
                    false,
                ));
            }
            if reply.correlation.service_request_id != pending.correlation.service_request_id
                || reply.correlation.kind != pending.correlation.kind
            {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(corr),
                    FamilyFieldV1::ServiceCorrelation,
                    "service reply request ID or kind does not match pending request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::SphereResolved {
                    center,
                    radius,
                    frame,
                } => {
                    if !radius.is_finite() {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            Some(corr),
                            FamilyFieldV1::Radius,
                            "Sphere service reply radius must be finite",
                            false,
                        ));
                    }
                    if radius <= 0.0 {
                        return Err(make_error(
                            ErrorCodeV1::NonPositiveRadius,
                            Some(corr),
                            FamilyFieldV1::Radius,
                            "Sphere service reply radius must be positive",
                            false,
                        ));
                    }
                    validate_point(center, Some(corr), FamilyFieldV1::Center)?;
                    validate_frame(&frame, Some(corr), FamilyFieldV1::Frame)?;

                    let mut expected_operands = self.operands.clone();
                    if let Some(curve) = self.selected_curve {
                        if !expected_operands.contains(&curve) {
                            let next_count = expected_operands
                                .len()
                                .checked_add(1 + usize::from(curve.component.is_some()))
                                .ok_or_else(|| {
                                    make_error(
                                        ErrorCodeV1::LimitExceeded,
                                        Some(corr),
                                        FamilyFieldV1::Operands,
                                        "plan operand count overflow",
                                        false,
                                    )
                                })?;
                            if next_count > MAX_RECORDS {
                                return Err(make_error(
                                    ErrorCodeV1::LimitExceeded,
                                    Some(corr),
                                    FamilyFieldV1::Operands,
                                    "plan operands exceed V1 record limit",
                                    false,
                                ));
                            }
                            expected_operands.push(curve);
                        }
                    }

                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: corr,
                        expected_operands,
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::Sphere {
                            center,
                            radius,
                            frame,
                            producer: SphereProducerV1::ExactSphere,
                        },
                    };
                    plan.validate()?;

                    self.pending = None;
                    self.closed = true;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: corr,
                        outcome: StepOutcomeV1::Ready { plan },
                    })
                }
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    if let Some(ec) = refusal.error.correlation {
                        if ec.session_id != self.correlation.session_id
                            || ec.document_id != self.correlation.document_id
                            || ec.document_revision != self.correlation.document_revision
                        {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(corr),
                                FamilyFieldV1::ServiceCorrelation,
                                "named refusal correlation does not match session",
                                false,
                            ));
                        }
                    }
                    let terminal = !refusal.error.retryable;
                    self.pending = None;
                    if terminal {
                        self.closed = true;
                    } else {
                        self.stage = self.resume_stage;
                        if matches!(self.stage, StageV1::TwoPointEnd | StageV1::ThreePointThird) {
                            self.points.pop();
                        } else if self.stage == StageV1::FitPointsSelect {
                            self.fit_points.clear();
                        }
                    }
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: corr,
                        outcome: StepOutcomeV1::Refused {
                            error: refusal.error,
                            terminal,
                        },
                    })
                }
            }
        }

        fn await_step(&self, corr: CorrelationV1, diagnostic: Option<ErrorV1>) -> StepV1 {
            let prompt = self.stage.prompt(self.size_mode);
            let mut actions = Vec::new();
            if self.stage == StageV1::Size && self.size_mode == SizeModeV1::Radius {
                actions.push(ActionV1::AcceptDefaultRadius);
            }
            if self.stage == StageV1::FitPointsSelect && !self.fit_points.is_empty() {
                actions.push(ActionV1::ConfirmFitPoints);
            }
            actions.push(ActionV1::Cancel);
            StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation: corr,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic,
                    actions,
                },
            }
        }

        fn retry(
            &self,
            corr: CorrelationV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepV1 {
            let err = make_error(code, Some(corr), field, diagnostic, true);
            self.await_step(corr, Some(err))
        }
    }

    /// Offline adapter executing a [`ServiceRequestV1`] against the existing
    /// `pure_core::primitive_modes` solvers and size-input conversion service.
    ///
    /// Returns a [`ServiceReplyV1`] carrying `SphereResolved` or `NamedRefusal`.
    pub fn resolve_sphere_service(
        request: &ServiceRequestV1,
        cplane: CPlaneFrameV1,
    ) -> Result<ServiceReplyV1, ErrorV1> {
        if request.schema_version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "ServiceRequestV1 schema_version must be 1",
                false,
            ));
        }
        validate_frame(&cplane, None, FamilyFieldV1::CPlane)?;

        let FamilyServiceRequestV1::ResolveSphereFrame {
            construction,
            points,
            size_mode,
            size_value,
            curve_facts,
        } = &request.request;

        let curve_records = curve_facts
            .as_ref()
            .map_or(0, |cf| 1 + usize::from(cf.curve.component.is_some()));
        let total_records = checked_sum(None, &[points.len(), curve_records])?;
        if total_records > MAX_RECORDS {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                None,
                FamilyFieldV1::FitPoints,
                format!(
                    "service request record count {total_records} exceeds V1 limit {MAX_RECORDS}"
                ),
                false,
            ));
        }

        for pt in points {
            validate_point(*pt, None, FamilyFieldV1::Point)?;
        }

        let refusal = |code: ErrorCodeV1, field: FamilyFieldV1, msg: &str| ServiceReplyV1 {
            schema_version: SCHEMA_VERSION,
            correlation: request.correlation,
            result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
                error: make_error(code, None, field, msg, false),
            }),
        };

        let resolved = match construction {
            ConstructionModeV1::Default => {
                let Some(center) = points.first().copied() else {
                    return Ok(refusal(
                        ErrorCodeV1::MissingModeFacts,
                        FamilyFieldV1::Center,
                        "Sphere: center point is missing",
                    ));
                };
                let Some(val) = *size_value else {
                    return Ok(refusal(
                        ErrorCodeV1::MissingModeFacts,
                        FamilyFieldV1::Radius,
                        "Sphere: size value is missing",
                    ));
                };
                let radius = match size_mode.radius_from(val) {
                    Ok(r) => r,
                    Err(ErrorCodeV1::NonFinite) => {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::Radius,
                            "Sphere: size value must be finite",
                            false,
                        ));
                    }
                    Err(_) => {
                        return Ok(refusal(
                            ErrorCodeV1::NonPositiveRadius,
                            FamilyFieldV1::Radius,
                            "Radius must be positive",
                        ));
                    }
                };
                FamilyServiceResultV1::SphereResolved {
                    center,
                    radius,
                    frame: cplane,
                }
            }
            ConstructionModeV1::TwoPoint => {
                let (Some(p1), Some(p2)) = (points.first().copied(), points.get(1).copied()) else {
                    return Ok(refusal(
                        ErrorCodeV1::MissingModeFacts,
                        FamilyFieldV1::ModePoint,
                        "Sphere: 2Point requires two diameter points",
                    ));
                };
                match solve_2point(p1, p2, cplane.x_axis, cplane.y_axis) {
                    Ok(f) => FamilyServiceResultV1::SphereResolved {
                        center: f.center,
                        radius: f.radius,
                        frame: frame_from_primitive(f),
                    },
                    Err(ERR_INVALID) => {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::ModePoint,
                            "Sphere: 2Point inputs must be finite",
                            false,
                        ));
                    }
                    Err(_) => {
                        return Ok(refusal(
                            ErrorCodeV1::MissingModeFacts,
                            FamilyFieldV1::ModePoint,
                            "Sphere: 2Point endpoints must be distinct",
                        ));
                    }
                }
            }
            ConstructionModeV1::ThreePoint => {
                let (Some(p1), Some(p2), Some(p3)) = (
                    points.first().copied(),
                    points.get(1).copied(),
                    points.get(2).copied(),
                ) else {
                    return Ok(refusal(
                        ErrorCodeV1::MissingModeFacts,
                        FamilyFieldV1::ModePoint,
                        "Sphere: 3Point requires three points",
                    ));
                };
                match solve_3point(p1, p2, p3) {
                    Ok(f) => FamilyServiceResultV1::SphereResolved {
                        center: f.center,
                        radius: f.radius,
                        frame: frame_from_primitive(f),
                    },
                    Err(ERR_INVALID) => {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::ModePoint,
                            "Sphere: 3Point inputs must be finite",
                            false,
                        ));
                    }
                    Err(_) => {
                        return Ok(refusal(
                            ErrorCodeV1::MissingModeFacts,
                            FamilyFieldV1::ModePoint,
                            "Sphere: 3Point points cannot lie in a line",
                        ));
                    }
                }
            }
            ConstructionModeV1::Orientation => {
                let (Some(center), Some(axis_end)) =
                    (points.first().copied(), points.get(1).copied())
                else {
                    return Ok(refusal(
                        ErrorCodeV1::MissingModeFacts,
                        FamilyFieldV1::ModePoint,
                        "Sphere: Orientation requires center and axis endpoint",
                    ));
                };
                let Some(val) = *size_value else {
                    return Ok(refusal(
                        ErrorCodeV1::MissingModeFacts,
                        FamilyFieldV1::Radius,
                        "Sphere: size value is missing",
                    ));
                };
                let radius = match size_mode.radius_from(val) {
                    Ok(r) => r,
                    Err(ErrorCodeV1::NonFinite) => {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::Radius,
                            "Sphere: size value must be finite",
                            false,
                        ));
                    }
                    Err(_) => {
                        return Ok(refusal(
                            ErrorCodeV1::NonPositiveRadius,
                            FamilyFieldV1::Radius,
                            "Radius must be positive",
                        ));
                    }
                };
                match solve_orientation(center, axis_end, radius, cplane.x_axis, cplane.y_axis) {
                    Ok(f) => FamilyServiceResultV1::SphereResolved {
                        center: f.center,
                        radius: f.radius,
                        frame: frame_from_primitive(f),
                    },
                    Err(ERR_INVALID) => {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::ModePoint,
                            "Sphere: Orientation inputs must be finite",
                            false,
                        ));
                    }
                    Err(_) => {
                        return Ok(refusal(
                            ErrorCodeV1::MissingModeFacts,
                            FamilyFieldV1::ModePoint,
                            "Sphere: Orientation center and axis endpoint must be distinct",
                        ));
                    }
                }
            }
            ConstructionModeV1::AroundCurve => {
                let Some(facts) = curve_facts else {
                    return Ok(refusal(
                        ErrorCodeV1::MissingModeFacts,
                        FamilyFieldV1::CurveFacts,
                        "Sphere: AroundCurve requires resolved curve facts",
                    ));
                };
                facts.validate(None)?;
                let Some(val) = *size_value else {
                    return Ok(refusal(
                        ErrorCodeV1::MissingModeFacts,
                        FamilyFieldV1::Radius,
                        "Sphere: size value is missing",
                    ));
                };
                let radius = match size_mode.radius_from(val) {
                    Ok(r) => r,
                    Err(ErrorCodeV1::NonFinite) => {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::Radius,
                            "Sphere: size value must be finite",
                            false,
                        ));
                    }
                    Err(_) => {
                        return Ok(refusal(
                            ErrorCodeV1::NonPositiveRadius,
                            FamilyFieldV1::Radius,
                            "Radius must be positive",
                        ));
                    }
                };
                match solve_around_curve(facts.point, facts.tangent, radius, cplane.z_axis) {
                    Ok(f) => FamilyServiceResultV1::SphereResolved {
                        center: f.center,
                        radius: f.radius,
                        frame: frame_from_primitive(f),
                    },
                    Err(ERR_INVALID) => {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::CurveFacts,
                            "Sphere: AroundCurve inputs must be finite",
                            false,
                        ));
                    }
                    Err(_) => {
                        return Ok(refusal(
                            ErrorCodeV1::MissingModeFacts,
                            FamilyFieldV1::CurveFacts,
                            "Sphere: AroundCurve curve tangent must be non-zero",
                        ));
                    }
                }
            }
            ConstructionModeV1::FitPoints => match solve_fit_sphere(points) {
                Ok(f) => FamilyServiceResultV1::SphereResolved {
                    center: f.center,
                    radius: f.radius,
                    frame: frame_from_primitive(f),
                },
                Err(ERR_INVALID) => {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        None,
                        FamilyFieldV1::FitPoints,
                        "Sphere: FitPoints inputs must be finite and bounded",
                        false,
                    ));
                }
                Err(_) => {
                    return Ok(refusal(
                        ErrorCodeV1::MissingModeFacts,
                        FamilyFieldV1::FitPoints,
                        "Sphere: FitPoints requires at least 4 non-coplanar points",
                    ));
                }
            },
        };

        Ok(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION,
            correlation: request.correlation,
            result: resolved,
        })
    }

    fn frame_from_primitive(
        f: narwhal_pure_core::primitive_modes::PrimitiveFrame,
    ) -> CPlaneFrameV1 {
        CPlaneFrameV1 {
            origin: f.center,
            x_axis: f.xaxis,
            y_axis: f.yaxis,
            z_axis: f.zaxis,
        }
    }

    fn validate_reply_envelope(reply: &ServiceReplyV1, corr: CorrelationV1) -> Result<(), ErrorV1> {
        if reply.schema_version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCodeV1::UnsupportedVersion,
                Some(corr),
                FamilyFieldV1::SchemaVersion,
                format!(
                    "unsupported ServiceReplyV1 schema_version {}; expected {}",
                    reply.schema_version, SCHEMA_VERSION
                ),
                false,
            ));
        }
        match &reply.result {
            FamilyServiceResultV1::SphereResolved {
                center,
                radius,
                frame,
            } => {
                validate_point(*center, Some(corr), FamilyFieldV1::Center)?;
                validate_finite_scalar(
                    *radius,
                    corr,
                    FamilyFieldV1::Radius,
                    "service reply radius must be finite",
                )?;
                validate_frame(frame, Some(corr), FamilyFieldV1::Frame)?;
            }
            FamilyServiceResultV1::NamedRefusal(refusal) => {
                refusal.error.validate().map_err(|mut err| {
                    err.correlation =
                        (corr.session_id != 0 && !is_nil_id(corr.document_id)).then_some(corr);
                    err
                })?;
            }
        }
        Ok(())
    }

    fn is_nil_id(id: [u8; 16]) -> bool {
        id.iter().all(|&b| b == 0)
    }

    fn norm3(v: Point3) -> f64 {
        v[0].dhypot(v[1]).dhypot(v[2])
    }

    fn dist3(a: Point3, b: Point3) -> f64 {
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let dz = b[2] - a[2];
        dx.dhypot(dy).dhypot(dz)
    }

    fn cross3(a: Point3, b: Point3) -> Point3 {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    }

    fn dot3(a: Point3, b: Point3) -> f64 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    fn truncate_utf8_excerpt(text: &str, max_bytes: usize) -> String {
        if text.len() <= max_bytes {
            return text.to_owned();
        }
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut out = text[..end].to_owned();
        out.push_str("...");
        out
    }

    fn validate_finite_scalar(
        value: f64,
        corr: CorrelationV1,
        field: FamilyFieldV1,
        msg: &str,
    ) -> Result<(), ErrorV1> {
        if !value.is_finite() {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                Some(corr),
                field,
                msg,
                false,
            ));
        }
        Ok(())
    }

    fn validate_point(
        point: Point3,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if !point.iter().all(|v| v.is_finite()) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "point coordinates must be finite",
                false,
            ));
        }
        Ok(())
    }

    fn validate_frame(
        frame: &CPlaneFrameV1,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        for vec3 in [frame.origin, frame.x_axis, frame.y_axis, frame.z_axis] {
            if !vec3.iter().all(|v| v.is_finite()) {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    corr,
                    field,
                    "frame coordinates must be finite",
                    false,
                ));
            }
        }
        for axis in [frame.x_axis, frame.y_axis, frame.z_axis] {
            if norm3(axis) <= AXIS_ZERO_TOL {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    field,
                    "frame axis must be non-zero",
                    false,
                ));
            }
        }
        let xy = cross3(frame.x_axis, frame.y_axis);
        if norm3(xy) <= AXIS_ZERO_TOL || dot3(xy, frame.z_axis).abs() <= AXIS_ZERO_TOL {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                corr,
                field,
                "frame axes must form a non-singular 3D basis",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(
        operand: &OperandRefV1,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if is_nil_id(operand.object_id) {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                corr,
                field,
                "operand object_id must be nonnil",
                false,
            ));
        }
        if let Some(comp) = &operand.component {
            if is_nil_id(comp.owner_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Component,
                    "component owner_id must be nonnil",
                    false,
                ));
            }
            if comp.owner_id != operand.object_id {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Component,
                    "component owner_id must match operand object_id",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            validate_operand(op, corr, FamilyFieldV1::Operands)?;
        }
        Ok(())
    }

    fn count_operand_records(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut total = operands.len();
        for op in operands {
            if op.component.is_some() {
                total = total.checked_add(1).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Operands,
                        "operand record count overflow",
                        false,
                    )
                })?;
            }
        }
        Ok(total)
    }

    fn checked_sum(corr: Option<CorrelationV1>, parts: &[usize]) -> Result<usize, ErrorV1> {
        let mut sum = 0usize;
        for &part in parts {
            sum = sum.checked_add(part).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Operands,
                    "record count overflowed V1 bound",
                    false,
                )
            })?;
        }
        Ok(sum)
    }

    fn make_error(
        code: ErrorCodeV1,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: impl Into<String>,
        retryable: bool,
    ) -> ErrorV1 {
        let safe_correlation =
            correlation.filter(|c| c.session_id != 0 && !is_nil_id(c.document_id));
        ErrorV1 {
            schema_version: SCHEMA_VERSION,
            code,
            correlation: safe_correlation,
            field,
            diagnostic: diagnostic.into(),
            retryable,
        }
    }
}
