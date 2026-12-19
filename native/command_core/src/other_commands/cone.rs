//! Offline `Cone` command-state, construction/height admission, and plan module (#707).
//!
//! Public source authority: `narwhal3d/commands.py` (`ConeCmd`, `_PrimitiveModesMixin`,
//! `_StickySizeMixin`, `HeightAxisMixin`, `SizeStepMixin`) and
//! `narwhal3d/bridge.py` (`make_cone`, capped cone producer intent).
//!
//! This module is a Rust-only V1 library contract under [`v1`] (`other_commands::cone::v1`).
//! It is **not** a runtime ABI, C export, production `CommandId`, document store, or
//! effect acknowledgement. Parsed scalar/point answers and host curve/fit-point/frame
//! service replies are owned Rust values supplied by callers; Blender objects are never
//! resolved inside Rust. Production activation and Python retirement remain deferred.
//!
//! # Construction modes and prompts (MEASURED from `ConeCmd`)
//!
//! - `Default`: `"Base of cone:"` -> `"Radius:"` (or `"Diameter:"` / `"Circumference:"` /
//!   `"Area:"` per `size_mode`, with sticky `Enter` default when in `Radius` mode) ->
//!   `"End of cone:"` (with sticky `Enter` default).
//! - `TwoPoint` (`"2Point"`): `"Start of diameter:"` -> `"End of diameter:"` ->
//!   `"End of cone:"` (base circle solved via `primitive_modes::solve_2point`).
//! - `ThreePoint` (`"3Point"`): `"First point:"` -> `"Second point:"` ->
//!   `"Third point:"` -> `"End of cone:"` (base circle solved via
//!   `primitive_modes::solve_3point`).
//! - `Vertical`: `"Base of cone:"` -> `"Radius:"` (optional scalar locks radius,
//!   followed by a direction pick which may be axial; keeps the base circle in the
//!   active CPlane so the cone axis runs along CPlane `+Z`, matching
//!   `ConeCmd._vertical_axis_frame`) -> `"End of cone:"`.
//! - `AroundCurve`: `"Select curve:"` -> `"Base of cone on curve:"` (either direct
//!   `CurveFrameFactsV1` or a point pick requesting host curve/tangent resolution via
//!   `ResolveCurveFrame`) -> `"Radius:"` -> `"End of cone:"` (base circle solved via
//!   `primitive_modes::solve_around_curve`).
//! - `FitPoints`: `"Select points to fit:"` (either direct point list or object
//!   selection requesting host point extraction via `ResolveFitPoints`, solved via
//!   `primitive_modes::solve_fit_circle`) -> `"End of cone:"`.
//! - `Tangent` and `ProjectOsnap` remain declared unimplemented modes that refuse
//!   explicitly by name (`UnsupportedConstruction`).
//!
//! # OURS choices
//!
//! - The V1 versioned envelope types, `CorrelationV1` / `ServiceCorrelationV1` rules,
//!   and resource bounds (`65,536` records, `65,536` outputs, `16,384` text bytes,
//!   `33,554,432` aggregate payload bytes) are this project's contract.
//! - Switching between supported `ConstructionModeV1` values before completion
//!   (e.g. `TwoPoint` -> `Default`) is permitted while awaiting input and discards
//!   all mode-local point, locked-radius, curve-fact, and cached-frame answers,
//!   restarting at step 0 of the selected mode.
//! - Non-positive radius values at a radius step produce a retryable diagnostic
//!   (`NonPositiveRadius`) with no service request; non-positive heights at the final
//!   height admission guard produce a terminal refusal (`NonPositiveHeight`, matching
//!   `ConeCmd.execute`'s `"Radius and height must be positive"`) with no service
//!   request and no plan.

pub mod v1 {
    use narwhal_pure_core::primitive_modes::{
        solve_2point, solve_3point, solve_around_curve, solve_fit_circle, PrimitiveFrame,
    };
    use std::collections::BTreeMap;

    /// Required V1 schema version for every input, event, step, plan, request, reply, and error.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum total records across
    /// nested operand/component/point/action lists.
    pub const MAX_RECORDS_V1: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES_V1: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum UTF-8 bytes in a single text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum aggregate text/blob/token payload bytes.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// MEASURED first-use radius sticky default from `ConeCmd._sticky_defaults`.
    pub const DEFAULT_STICKY_RADIUS_V1: f64 = 1.0;

    /// MEASURED first-use height sticky default from `ConeCmd._sticky_defaults`.
    pub const DEFAULT_STICKY_HEIGHT_V1: f64 = 10.0;

    const ZERO_TOLERANCE: f64 = 1e-12;

    /// A 3D point or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Non-nil 16-byte object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil 16-byte group identifier.
    pub type GroupIdV1 = [u8; 16];

    /// Non-nil 16-byte layer identifier.
    pub type LayerIdV1 = [u8; 16];

    /// Session-local correlation envelope. `session_id` and `request_id` are nonzero;
    /// `document_id` is non-nil; `begin` uses `request_id == 1` and each accepted `feed`
    /// increments it by 1.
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

    /// Stable component reference preserving owner identity and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable operand reference preserving object ID and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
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
        /// World Top XY construction plane.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        /// Returns true if all coordinates are finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }

        fn has_valid_basis(&self) -> bool {
            let (Some(ux), Some(uy), Some(uz)) = (
                normalize3(self.x_axis),
                normalize3(self.y_axis),
                normalize3(self.z_axis),
            ) else {
                return false;
            };
            dot3(cross3(ux, uy), uz).abs() > ZERO_TOLERANCE
        }
    }

    /// Exact geometry kind for an [`ExactRefV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    /// Exact geometry authority backing an [`ExactRefV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// Owned bounded service reference plus typed exactness facts.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    impl ExactRefV1 {
        /// Validates non-empty bounded token and valid recipe facts.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.token.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::ServiceReply,
                    "Cone: exact reference token must not be empty",
                    false,
                ));
            }
            if self.token.len() > MAX_PAYLOAD_BYTES_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    None,
                    FamilyFieldV1::ServiceReply,
                    "Cone: exact reference token exceeds V1 payload limit",
                    false,
                ));
            }
            if !self.recipe_valid {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    None,
                    FamilyFieldV1::ServiceReply,
                    "Cone: exact reference requires a valid recipe",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Already-resolved curve facts for `AroundCurve`. No curve solver lives here.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    impl CurveFrameFactsV1 {
        /// Validates finiteness, nonzero tangent, and non-nil curve identity.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if !all_finite3(self.point) || !all_finite3(self.tangent) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::CurveFacts,
                    "Cone: curve frame point and tangent must be finite",
                    false,
                ));
            }
            let tan_norm = norm3(self.tangent);
            if !tan_norm.is_finite() || tan_norm <= ZERO_TOLERANCE {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::CurveFacts,
                    "Cone: curve frame tangent must be nonzero and normalizable",
                    false,
                ));
            }
            validate_operand(&self.curve, None, FamilyFieldV1::CurveFacts)
        }
    }

    /// The one operation this family implements.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ConeOperationV1 {
        Cone,
    }

    /// Sticky radius and height defaults (`{ radius: 1.0, height: 10.0 }` per `ConeCmd`).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct ConeDefaultsV1 {
        pub radius: f64,
        pub height: f64,
    }

    impl Default for ConeDefaultsV1 {
        fn default() -> Self {
            Self {
                radius: DEFAULT_STICKY_RADIUS_V1,
                height: DEFAULT_STICKY_HEIGHT_V1,
            }
        }
    }

    /// Construction modes declared by `ConeCmd`. `Tangent` and `ProjectOsnap`
    /// remain unimplemented and refuse explicitly by name.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ConstructionModeV1 {
        Default,
        TwoPoint,
        ThreePoint,
        Vertical,
        AroundCurve,
        FitPoints,
        Tangent,
        ProjectOsnap,
    }

    impl ConstructionModeV1 {
        /// Canonical command-line option name.
        pub const fn name(self) -> &'static str {
            match self {
                Self::Default => "Default",
                Self::TwoPoint => "2Point",
                Self::ThreePoint => "3Point",
                Self::Vertical => "Vertical",
                Self::AroundCurve => "AroundCurve",
                Self::FitPoints => "FitPoints",
                Self::Tangent => "Tangent",
                Self::ProjectOsnap => "ProjectOsnap",
            }
        }

        /// True when this construction mode is implemented in this family.
        pub const fn supported(self) -> bool {
            matches!(
                self,
                Self::Default
                    | Self::TwoPoint
                    | Self::ThreePoint
                    | Self::Vertical
                    | Self::AroundCurve
                    | Self::FitPoints
            )
        }

        const fn fixes_size_by_points(self) -> bool {
            matches!(self, Self::TwoPoint | Self::ThreePoint | Self::FitPoints)
        }
    }

    /// Radius-equivalent size interpretation (`SizeStepMixin` / `Command.radius_from`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SizeModeV1 {
        Radius,
        Diameter,
        Circumference,
        Area,
    }

    impl SizeModeV1 {
        /// Lowercase mode name matching `SizeStepMixin.on_mode`.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Radius => "radius",
                Self::Diameter => "diameter",
                Self::Circumference => "circumference",
                Self::Area => "area",
            }
        }

        /// Canonical option name matching `ConeCmd.options`.
        pub const fn option_name(self) -> &'static str {
            match self {
                Self::Radius => "Radius",
                Self::Diameter => "Diameter",
                Self::Circumference => "Circumference",
                Self::Area => "Area",
            }
        }

        /// Size prompt label matching `SizeStepMixin._apply_size_mode`.
        pub const fn prompt_label(self) -> &'static str {
            match self {
                Self::Radius => "Radius:",
                Self::Diameter => "Diameter:",
                Self::Circumference => "Circumference:",
                Self::Area => "Area:",
            }
        }

        /// Converts a positive typed/measured value under this mode to a base radius.
        pub fn radius_from(self, value: f64) -> f64 {
            match self {
                Self::Radius => value,
                Self::Diameter => value * 0.5,
                Self::Circumference => value / (2.0 * std::f64::consts::PI),
                Self::Area => (value / std::f64::consts::PI).sqrt(),
            }
        }
    }

    /// Cone command options (`construction` and `size`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ConeOptionsV1 {
        pub construction: ConstructionModeV1,
        pub size: SizeModeV1,
    }

    impl Default for ConeOptionsV1 {
        fn default() -> Self {
            Self {
                construction: ConstructionModeV1::Default,
                size: SizeModeV1::Radius,
            }
        }
    }

    /// Family-specific initial snapshot.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: ConeOperationV1,
        pub cplane: CPlaneFrameV1,
        pub defaults: ConeDefaultsV1,
        pub options: ConeOptionsV1,
    }

    /// Complete initial snapshot validated by [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed (non-service) input variants accepted by [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        ConstructionMode(ConstructionModeV1),
        SizeMode(SizeModeV1),
        BaseCenter(Point3),
        Radius(f64),
        Height(f64),
        CurveFacts(CurveFrameFactsV1),
        FitPoints(Vec<Point3>),
    }

    /// Typed service refusal payload.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Service kinds this family can issue.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveConeFrame,
        ResolveCurveFrame,
        ResolveFitPoints,
    }

    /// Correlation binding one outstanding service request and its single reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Typed service request payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveConeFrame {
            construction: ConstructionModeV1,
            cplane: CPlaneFrameV1,
            points: Vec<Point3>,
            radius_intent: f64,
            height_intent: f64,
            curve_facts: Option<CurveFrameFactsV1>,
        },
        ResolveCurveFrame {
            curve: OperandRefV1,
            pick: Point3,
        },
        ResolveFitPoints {
            operands: Vec<OperandRefV1>,
            cplane: CPlaneFrameV1,
        },
    }

    impl FamilyServiceRequestV1 {
        /// Returns the matching [`FamilyServiceKindV1`] discriminator.
        pub const fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveConeFrame { .. } => FamilyServiceKindV1::ResolveConeFrame,
                Self::ResolveCurveFrame { .. } => FamilyServiceKindV1::ResolveCurveFrame,
                Self::ResolveFitPoints { .. } => FamilyServiceKindV1::ResolveFitPoints,
            }
        }
    }

    /// Versioned service request emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    impl ServiceRequestV1 {
        /// Re-checks version, identity, bounds, and finiteness invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "Cone: unsupported service request schema_version",
                    false,
                ));
            }
            validate_service_correlation(&self.correlation)?;
            if self.request.kind() != self.correlation.kind {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    None,
                    FamilyFieldV1::ServiceKind,
                    "Cone: service request payload kind does not match correlation kind",
                    false,
                ));
            }
            match &self.request {
                FamilyServiceRequestV1::ResolveConeFrame {
                    construction,
                    cplane,
                    points,
                    radius_intent,
                    height_intent,
                    curve_facts,
                } => {
                    if !construction.supported() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedConstruction,
                            None,
                            FamilyFieldV1::Construction,
                            "Cone: unsupported construction mode in service request",
                            false,
                        ));
                    }
                    if !cplane.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::CPlane,
                            "Cone: service request cplane is not finite",
                            false,
                        ));
                    }
                    if !cplane.has_valid_basis() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            None,
                            FamilyFieldV1::CPlane,
                            "Cone: service request cplane basis must be linearly independent",
                            false,
                        ));
                    }
                    if points.len() > MAX_RECORDS_V1 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            None,
                            FamilyFieldV1::Points,
                            "Cone: service request points exceed V1 record limit",
                            false,
                        ));
                    }
                    for &pt in points {
                        if !all_finite3(pt) {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                None,
                                FamilyFieldV1::Points,
                                "Cone: service request point is not finite",
                                false,
                            ));
                        }
                    }
                    if !radius_intent.is_finite() || !height_intent.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::Height,
                            "Cone: service request radius/height is not finite",
                            false,
                        ));
                    }
                    if *radius_intent <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonPositiveRadius,
                            None,
                            FamilyFieldV1::Radius,
                            "Cone: radius must be positive",
                            false,
                        ));
                    }
                    if *height_intent <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonPositiveHeight,
                            None,
                            FamilyFieldV1::Height,
                            "Cone: height must be positive",
                            false,
                        ));
                    }
                    if let Some(facts) = curve_facts {
                        facts.validate()?;
                    }
                }
                FamilyServiceRequestV1::ResolveCurveFrame { curve, pick } => {
                    validate_operand(curve, None, FamilyFieldV1::Operand)?;
                    if !all_finite3(*pick) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::Point,
                            "Cone: curve pick point is not finite",
                            false,
                        ));
                    }
                }
                FamilyServiceRequestV1::ResolveFitPoints { operands, cplane } => {
                    validate_operand_list(operands, None, FamilyFieldV1::Operand)?;
                    if !cplane.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::CPlane,
                            "Cone: cplane is not finite",
                            false,
                        ));
                    }
                    if !cplane.has_valid_basis() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            None,
                            FamilyFieldV1::CPlane,
                            "Cone: cplane basis must be linearly independent",
                            false,
                        ));
                    }
                }
            }
            Ok(())
        }
    }

    /// Typed service reply payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        ConeResolved {
            frame: CPlaneFrameV1,
            radius: f64,
            height: f64,
        },
        CurveFrameResolved {
            facts: CurveFrameFactsV1,
        },
        FitPointsResolved {
            points: Vec<Point3>,
        },
        NamedRefusal(NamedRefusal),
    }

    /// Versioned service reply fed back into [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    impl ServiceReplyV1 {
        /// Re-checks version, service correlation identity, bounds, and finiteness.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "Cone: unsupported service reply schema_version",
                    false,
                ));
            }
            validate_service_correlation(&self.correlation)?;
            validate_reply_payload_kind(self.correlation.kind, &self.result, None)?;
            match &self.result {
                FamilyServiceResultV1::ConeResolved {
                    frame,
                    radius,
                    height,
                } => {
                    if !frame.is_finite() || !radius.is_finite() || !height.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::ServiceReply,
                            "Cone: service reply contains non-finite values",
                            false,
                        ));
                    }
                    if !frame.has_valid_basis() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            None,
                            FamilyFieldV1::CPlane,
                            "Cone: service reply frame basis must be linearly independent",
                            false,
                        ));
                    }
                    if *radius <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonPositiveRadius,
                            None,
                            FamilyFieldV1::Radius,
                            "Cone: service reply radius must be positive",
                            false,
                        ));
                    }
                    if *height <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonPositiveHeight,
                            None,
                            FamilyFieldV1::Height,
                            "Cone: service reply height must be positive",
                            false,
                        ));
                    }
                }
                FamilyServiceResultV1::CurveFrameResolved { facts } => {
                    facts.validate()?;
                }
                FamilyServiceResultV1::FitPointsResolved { points } => {
                    if points.len() > MAX_RECORDS_V1 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            None,
                            FamilyFieldV1::Points,
                            "Cone: service reply points exceed V1 record limit",
                            false,
                        ));
                    }
                    for &pt in points {
                        if !all_finite3(pt) {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                None,
                                FamilyFieldV1::Points,
                                "Cone: service reply point is not finite",
                                false,
                            ));
                        }
                    }
                }
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                }
            }
            Ok(())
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

    /// Declared source-compatible session actions. Cone declares none.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

    /// Prompt stages across all supported Cone construction modes.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        BaseCenter,
        Size(SizeModeV1),
        Height,
        TwoPointStart,
        TwoPointEnd,
        ThreePointFirst,
        ThreePointSecond,
        ThreePointThird,
        VerticalCenter,
        VerticalRadius(SizeModeV1),
        AroundCurveSelect,
        AroundCurvePoint,
        FitPointsSelect,
    }

    impl FamilyPromptV1 {
        /// Returns the source-compatible prompt label (MEASURED from `ConeCmd`).
        pub const fn label(self) -> &'static str {
            match self {
                Self::BaseCenter | Self::VerticalCenter => "Base of cone:",
                Self::Size(size) | Self::VerticalRadius(size) => size.prompt_label(),
                Self::Height => "End of cone:",
                Self::TwoPointStart => "Start of diameter:",
                Self::TwoPointEnd => "End of diameter:",
                Self::ThreePointFirst => "First point:",
                Self::ThreePointSecond => "Second point:",
                Self::ThreePointThird => "Third point:",
                Self::AroundCurveSelect => "Select curve:",
                Self::AroundCurvePoint => "Base of cone on curve:",
                Self::FitPointsSelect => "Select points to fit:",
            }
        }
    }

    /// No-change completion reasons. Cone declares none.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Typed outcome of one accepted transition.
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
        /// Validates schema version, correlation, and nested request/plan/error invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(self.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Cone: unsupported step schema_version",
                    false,
                ));
            }
            validate_correlation_identity(&self.correlation)?;
            match &self.outcome {
                StepOutcomeV1::AwaitInput {
                    diagnostic,
                    actions,
                    ..
                } => {
                    if actions.len() > MAX_RECORDS_V1 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(self.correlation),
                            FamilyFieldV1::Family,
                            "Cone: actions exceed V1 record limit",
                            false,
                        ));
                    }
                    if let Some(diag) = diagnostic {
                        diag.validate()?;
                    }
                    Ok(())
                }
                StepOutcomeV1::AwaitService { request } => {
                    request.validate()?;
                    if request.correlation.session_id != self.correlation.session_id
                        || request.correlation.document_id != self.correlation.document_id
                        || request.correlation.base_revision != self.correlation.document_revision
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            Some(self.correlation),
                            FamilyFieldV1::ServiceCorrelation,
                            "Cone: service request correlation disagrees with step correlation",
                            false,
                        ));
                    }
                    Ok(())
                }
                StepOutcomeV1::Ready { plan } => {
                    if plan.correlation != self.correlation {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            Some(self.correlation),
                            FamilyFieldV1::Plan,
                            "Cone: plan correlation disagrees with step correlation",
                            false,
                        ));
                    }
                    plan.validate()
                }
                StepOutcomeV1::Refused { error, .. } => error.validate(),
                StepOutcomeV1::NoChange { .. } | StepOutcomeV1::Cancelled => Ok(()),
            }
        }
    }

    /// Document history intent for an emitted [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Exact cone producer intent pinned by [`FamilyPlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ConeProducerV1 {
        ExactCappedCone,
    }

    /// Family-specific immutable plan data.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Cone {
            base_center: Point3,
            frame: CPlaneFrameV1,
            radius: f64,
            height: f64,
            producer: ConeProducerV1,
        },
    }

    /// Immutable versioned execution intent. Ready is not publication or a new Undo owner.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<[u8; 16]>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        /// Re-checks structural, schema version, identity, bound, and cone invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(self.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Cone: unsupported plan schema_version",
                    false,
                ));
            }
            let corr = Some(self.correlation);
            validate_correlation_identity(&self.correlation)?;
            let op_records = operand_records(&self.expected_operands).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "Cone: plan record count overflows",
                    false,
                )
            })?;
            let total_records =
                op_records
                    .checked_add(self.consume_ids.len())
                    .ok_or_else(|| {
                        ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            "Cone: plan record count overflows",
                            false,
                        )
                    })?;
            if total_records > MAX_RECORDS_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "Cone: plan exceeds V1 record limit",
                    false,
                ));
            }
            let planned_outputs = 1usize;
            if planned_outputs > MAX_OUTPUT_INSTANCES_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "Cone: plan exceeds V1 output-instance limit",
                    false,
                ));
            }
            validate_operand_list(&self.expected_operands, corr, FamilyFieldV1::Operand)?;
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "Cone: creation consumes no objects; consume_ids must be empty",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "Cone: plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }
            let FamilyPlanV1::Cone {
                base_center,
                frame,
                radius,
                height,
                producer,
            } = &self.family;
            if *producer != ConeProducerV1::ExactCappedCone {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "Cone: plan requires ExactCappedCone producer",
                    false,
                ));
            }
            if !all_finite3(*base_center) || !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::CPlane,
                    "Cone: plan base_center or frame is not finite",
                    false,
                ));
            }
            if !frame.has_valid_basis() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::CPlane,
                    "Cone: plan frame basis must be linearly independent",
                    false,
                ));
            }
            if !radius.is_finite() || !height.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::Plan,
                    "Cone: plan radius or height is not finite",
                    false,
                ));
            }
            if *radius <= 0.0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonPositiveRadius,
                    corr,
                    FamilyFieldV1::Radius,
                    "Radius and height must be positive",
                    false,
                ));
            }
            if *height <= 0.0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonPositiveHeight,
                    corr,
                    FamilyFieldV1::Height,
                    "Radius and height must be positive",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Common V1 error codes plus the Cone family error codes.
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
        NonPositiveHeight,
        UnsupportedConstruction,
    }

    /// Typed diagnostic field locator.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        Operand,
        CPlane,
        Construction,
        SizeMode,
        BaseCenter,
        Radius,
        Height,
        Point,
        Points,
        Scalar,
        Text,
        CurveFacts,
        ServiceCorrelation,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Family,
    }

    /// Versioned diagnostic/refusal record.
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
        pub fn new(
            code: ErrorCodeV1,
            correlation: Option<CorrelationV1>,
            field: FamilyFieldV1,
            diagnostic: impl Into<String>,
            retryable: bool,
        ) -> Self {
            Self {
                schema_version: SCHEMA_VERSION_V1,
                code,
                correlation,
                field,
                diagnostic: diagnostic.into(),
                retryable,
            }
        }

        /// Validates schema version, diagnostic text limit, and correlation identity if present.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "Cone: unsupported error schema_version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Text,
                    "Cone: error diagnostic exceeds V1 text limit",
                    false,
                ));
            }
            if let Some(corr) = &self.correlation {
                validate_correlation_identity(corr)?;
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        BaseCenter,
        Size,
        Height,
        TwoPointStart,
        TwoPointEnd,
        ThreePointFirst,
        ThreePointSecond,
        ThreePointThird,
        VerticalCenter,
        VerticalRadius,
        AroundCurveSelect,
        AroundCurvePoint,
        FitPointsSelect,
        AwaitService,
        Closed,
    }

    /// Independent offline state machine for `Cone`.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_id: u64,
        cplane: CPlaneFrameV1,
        construction: ConstructionModeV1,
        size_mode: SizeModeV1,
        sticky_radius: f64,
        sticky_height: f64,
        stage: StageV1,
        resume_stage: StageV1,
        points: Vec<Point3>,
        raw_size: Option<f64>,
        locked_radius: Option<f64>,
        resolved_radius: Option<f64>,
        resolved_frame: Option<CPlaneFrameV1>,
        selected_operands: Vec<OperandRefV1>,
        fit_operands: Vec<OperandRefV1>,
        curve_facts: Option<CurveFrameFactsV1>,
        pending: Option<ServiceRequestV1>,
    }

    impl Session {
        /// Validates the complete initial snapshot and starts at the first prompt for
        /// the requested construction mode. Refused snapshots create no session.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let corr = input.correlation;
            let construction = input.family.options.construction;
            let size_mode = input.family.options.size;
            let mut selected_operands = Vec::new();
            let first_stage = if construction == ConstructionModeV1::AroundCurve {
                if let Some(first_op) = input.operands.first() {
                    selected_operands.push(*first_op);
                    StageV1::AroundCurvePoint
                } else {
                    StageV1::AroundCurveSelect
                }
            } else {
                if construction == ConstructionModeV1::FitPoints && !input.operands.is_empty() {
                    selected_operands = input.operands;
                }
                first_stage_for(construction)
            };
            let session = Self {
                session_id: corr.session_id,
                document_id: corr.document_id,
                document_revision: corr.document_revision,
                last_request_id: corr.request_id,
                next_service_id: 1,
                cplane: input.family.cplane,
                construction,
                size_mode,
                sticky_radius: input.family.defaults.radius,
                sticky_height: input.family.defaults.height,
                stage: first_stage,
                resume_stage: first_stage,
                points: Vec::new(),
                raw_size: None,
                locked_radius: None,
                resolved_radius: None,
                resolved_frame: None,
                selected_operands,
                fit_operands: Vec::new(),
                curve_facts: None,
                pending: None,
            };
            let prompt = session.prompt().unwrap_or(FamilyPromptV1::BaseCenter);
            let step = StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic: None,
                    actions: Vec::new(),
                },
            };
            Ok((session, step))
        }

        /// Returns whether the session has finished (`Ready`, terminal `Refused`, or `Cancelled`).
        pub const fn is_closed(&self) -> bool {
            matches!(self.stage, StageV1::Closed)
        }

        /// Returns the last accepted request ID watermark.
        pub const fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Returns the active construction mode.
        pub const fn construction(&self) -> ConstructionModeV1 {
            self.construction
        }

        /// Returns the active size mode.
        pub const fn size_mode(&self) -> SizeModeV1 {
            self.size_mode
        }

        /// Returns the session's sticky radius default.
        pub const fn sticky_radius(&self) -> f64 {
            self.sticky_radius
        }

        /// Returns the session's sticky height default.
        pub const fn sticky_height(&self) -> f64 {
            self.sticky_height
        }

        /// Returns the currently collected mode-local points.
        pub fn collected_points(&self) -> &[Point3] {
            &self.points
        }

        /// Returns the outstanding service request if awaiting a service reply.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Returns the current prompt if awaiting user input.
        pub const fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::BaseCenter => Some(FamilyPromptV1::BaseCenter),
                StageV1::Size => Some(FamilyPromptV1::Size(self.size_mode)),
                StageV1::Height => Some(FamilyPromptV1::Height),
                StageV1::TwoPointStart => Some(FamilyPromptV1::TwoPointStart),
                StageV1::TwoPointEnd => Some(FamilyPromptV1::TwoPointEnd),
                StageV1::ThreePointFirst => Some(FamilyPromptV1::ThreePointFirst),
                StageV1::ThreePointSecond => Some(FamilyPromptV1::ThreePointSecond),
                StageV1::ThreePointThird => Some(FamilyPromptV1::ThreePointThird),
                StageV1::VerticalCenter => Some(FamilyPromptV1::VerticalCenter),
                StageV1::VerticalRadius => Some(FamilyPromptV1::VerticalRadius(self.size_mode)),
                StageV1::AroundCurveSelect => Some(FamilyPromptV1::AroundCurveSelect),
                StageV1::AroundCurvePoint => Some(FamilyPromptV1::AroundCurvePoint),
                StageV1::FitPointsSelect => Some(FamilyPromptV1::FitPointsSelect),
                StageV1::AwaitService | StageV1::Closed => None,
            }
        }

        /// Advances the session with one event. Any rejected `Err(ErrorV1)` leaves
        /// session state and the accepted-request watermark completely unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            // 1. Closed session is always checked first.
            if self.is_closed() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Family,
                    "Cone: session is already complete",
                    false,
                ));
            }

            // 2. Envelope schema version, payload bounds, and finite checks before correlation/state.
            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Cone: unsupported event schema_version",
                    false,
                ));
            }
            validate_event_bounds(&event)?;

            // 3. Identity, document revision, and monotonic request sequence.
            self.validate_event_correlation(&event.correlation)?;

            let corr = event.correlation;
            if self.stage == StageV1::FitPointsSelect {
                if let EventValueV1::Parsed(ParsedInputV1::Point(pt)) = event.value {
                    if self.points.len() >= MAX_RECORDS_V1 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(corr),
                            FamilyFieldV1::Points,
                            "Cone: point count exceeds V1 record limit",
                            false,
                        ));
                    }
                    self.points.push(pt);
                    self.last_request_id = corr.request_id;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: corr,
                        outcome: self.await_current(None),
                    });
                }
            }

            // 4. Transition on a clone so errors never partially mutate state.
            let mut next = self.clone();
            let outcome = match event.value {
                EventValueV1::Parsed(parsed) => next.feed_parsed(corr, parsed)?,
                EventValueV1::ServiceReply(reply) => next.feed_service_reply(corr, reply)?,
            };

            if matches!(
                outcome,
                StepOutcomeV1::Ready { .. }
                    | StepOutcomeV1::NoChange { .. }
                    | StepOutcomeV1::Cancelled
                    | StepOutcomeV1::Refused { terminal: true, .. }
            ) {
                next.stage = StageV1::Closed;
                next.pending = None;
            }
            next.last_request_id = corr.request_id;
            *self = next;

            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr,
                outcome,
            })
        }

        fn last_correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: self.last_request_id,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        fn validate_event_correlation(&self, corr: &CorrelationV1) -> Result<(), ErrorV1> {
            if corr.session_id == 0 || is_nil_id(&corr.document_id) || corr.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*corr),
                    FamilyFieldV1::Correlation,
                    "Cone: correlation identity must be nonzero/non-nil",
                    false,
                ));
            }
            if corr.session_id != self.session_id || corr.document_id != self.document_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*corr),
                    FamilyFieldV1::Correlation,
                    "Cone: event session_id or document_id does not match this session",
                    false,
                ));
            }
            if corr.document_revision != self.document_revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    Some(*corr),
                    FamilyFieldV1::DocumentRevision,
                    "Cone: event document_revision does not match session revision",
                    false,
                ));
            }
            let expected = self.last_request_id.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(*corr),
                    FamilyFieldV1::RequestId,
                    "Cone: request_id counter overflowed",
                    false,
                )
            })?;
            if corr.request_id <= self.last_request_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*corr),
                    FamilyFieldV1::RequestId,
                    "Cone: duplicate request_id",
                    false,
                ));
            }
            if corr.request_id != expected {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(*corr),
                    FamilyFieldV1::RequestId,
                    "Cone: request_id must be consecutive",
                    false,
                ));
            }
            Ok(())
        }

        fn await_current(&self, diagnostic: Option<ErrorV1>) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: self.prompt().unwrap_or(FamilyPromptV1::BaseCenter),
                diagnostic,
                actions: Vec::new(),
            }
        }

        fn retry(
            &self,
            corr: CorrelationV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: impl Into<String>,
        ) -> StepOutcomeV1 {
            self.await_current(Some(ErrorV1::new(
                code,
                Some(corr),
                field,
                diagnostic,
                true,
            )))
        }

        fn distance_base(&self) -> Option<Point3> {
            if let Some(frame) = self.resolved_frame {
                return Some(frame.origin);
            }
            if let Some(facts) = self.curve_facts {
                return Some(facts.point);
            }
            self.points.last().copied()
        }

        fn feed_parsed(
            &mut self,
            corr: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::AwaitService {
                return match parsed {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(ErrorV1::new(
                        ErrorCodeV1::ReplyMismatch,
                        Some(corr),
                        FamilyFieldV1::ServiceReply,
                        "Cone: awaiting a service reply; parsed input is not accepted",
                        false,
                    )),
                };
            }
            match parsed {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => self.on_enter(corr),
                ParsedInputV1::Point(pt) => self.on_point(corr, pt),
                ParsedInputV1::Scalar(val) => self.on_scalar(corr, val),
                ParsedInputV1::Text(text) => Ok(self.on_text(corr, &text)),
                ParsedInputV1::Select(ops) => self.on_select(corr, ops),
                ParsedInputV1::ConstructionMode(mode) => Ok(self.on_construction_mode(corr, mode)),
                ParsedInputV1::SizeMode(size) => Ok(self.on_size_mode(corr, size)),
                ParsedInputV1::BaseCenter(pt) => self.on_base_center(corr, pt),
                ParsedInputV1::Radius(val) => self.on_radius_typed(corr, val),
                ParsedInputV1::Height(val) => self.on_height_typed(corr, val),
                ParsedInputV1::CurveFacts(facts) => Ok(self.on_curve_facts(corr, facts)),
                ParsedInputV1::FitPoints(pts) => Ok(self.on_fit_points(corr, pts)),
            }
        }

        fn on_enter(&mut self, corr: CorrelationV1) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::Size => {
                    if self.construction == ConstructionModeV1::AroundCurve
                        || self.size_mode == SizeModeV1::Radius
                    {
                        self.accept_raw_size_value(corr, self.sticky_radius)
                    } else {
                        Ok(StepOutcomeV1::Cancelled)
                    }
                }
                StageV1::VerticalRadius => Ok(self.await_current(None)),
                StageV1::Height => self.accept_height(corr, self.sticky_height),
                StageV1::AroundCurveSelect => {
                    if let Some(first) = self.selected_operands.first().copied() {
                        self.selected_operands = vec![first];
                        self.stage = StageV1::AroundCurvePoint;
                        Ok(self.await_current(None))
                    } else {
                        Ok(self.retry(
                            corr,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Operand,
                            "Nothing selected",
                        ))
                    }
                }
                StageV1::FitPointsSelect => {
                    if !self.points.is_empty() {
                        match solve_fit_circle(&self.points) {
                            Ok(pf) => {
                                self.fit_operands.clear();
                                self.resolved_frame = Some(frame_from_primitive(pf));
                                self.resolved_radius = Some(pf.radius);
                                self.stage = StageV1::Height;
                                Ok(self.await_current(None))
                            }
                            Err(_) => Ok(self.retry(
                                corr,
                                ErrorCodeV1::NonPositiveRadius,
                                FamilyFieldV1::Points,
                                "Cone: FitPoints requires at least 3 non-collinear points",
                            )),
                        }
                    } else if !self.selected_operands.is_empty() {
                        self.issue_resolve_fit_points(corr, self.selected_operands.clone())
                    } else {
                        Ok(self.retry(
                            corr,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Operand,
                            "Nothing selected",
                        ))
                    }
                }
                _ => Ok(StepOutcomeV1::Cancelled),
            }
        }

        fn on_text(&mut self, corr: CorrelationV1, text: &str) -> StepOutcomeV1 {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Text,
                    "Cone: empty text is not an option; use Enter to confirm",
                );
            }
            for mode in [
                ConstructionModeV1::Default,
                ConstructionModeV1::TwoPoint,
                ConstructionModeV1::ThreePoint,
                ConstructionModeV1::Vertical,
                ConstructionModeV1::AroundCurve,
                ConstructionModeV1::FitPoints,
                ConstructionModeV1::Tangent,
                ConstructionModeV1::ProjectOsnap,
            ] {
                if trimmed.eq_ignore_ascii_case(mode.name()) {
                    return self.on_construction_mode(corr, mode);
                }
            }
            for size in [
                SizeModeV1::Radius,
                SizeModeV1::Diameter,
                SizeModeV1::Circumference,
                SizeModeV1::Area,
            ] {
                if trimmed.eq_ignore_ascii_case(size.option_name()) {
                    return self.on_size_mode(corr, size);
                }
            }
            let diag = if trimmed.len() <= 256 {
                format!("Cone: unknown option {trimmed}")
            } else {
                "Cone: unknown option".to_string()
            };
            self.retry(
                corr,
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                diag,
            )
        }

        /// OURS: Switching between supported `ConstructionModeV1` modes before completion
        /// discards all mode-local point, locked-radius, curve-fact, and cached-frame
        /// answers and restarts at step 0 of the selected mode. Unimplemented modes
        /// (`Tangent`, `ProjectOsnap`) always refuse explicitly by name without discarding
        /// the current mode.
        fn on_construction_mode(
            &mut self,
            corr: CorrelationV1,
            mode: ConstructionModeV1,
        ) -> StepOutcomeV1 {
            if !mode.supported() {
                return StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::UnsupportedConstruction,
                        Some(corr),
                        FamilyFieldV1::Construction,
                        format!("Cone: the {} option is not implemented yet", mode.name()),
                        true,
                    ),
                    terminal: false,
                };
            }
            self.construction = mode;
            self.points.clear();
            self.raw_size = None;
            self.locked_radius = None;
            self.resolved_radius = None;
            self.resolved_frame = None;
            self.selected_operands.clear();
            self.fit_operands.clear();
            self.curve_facts = None;
            self.stage = first_stage_for(mode);
            self.resume_stage = self.stage;
            self.await_current(None)
        }

        fn on_size_mode(&mut self, corr: CorrelationV1, size: SizeModeV1) -> StepOutcomeV1 {
            if self.construction.fixes_size_by_points() {
                return StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(corr),
                        FamilyFieldV1::SizeMode,
                        format!(
                            "Cone: {} sets the size of a centre-and-radius cone; in {} mode the points fix the size",
                            size.option_name(),
                            self.construction.name()
                        ),
                        true,
                    ),
                    terminal: false,
                };
            }
            if matches!(
                self.construction,
                ConstructionModeV1::Vertical | ConstructionModeV1::AroundCurve
            ) && self.stage == StageV1::Height
            {
                return StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(corr),
                        FamilyFieldV1::SizeMode,
                        format!(
                            "Cone: {} is chosen before the radius is committed",
                            size.option_name()
                        ),
                        true,
                    ),
                    terminal: false,
                };
            }
            if self.construction == ConstructionModeV1::Default {
                if let Some(raw) = self.raw_size {
                    let converted = size.radius_from(raw);
                    if !converted.is_finite() || converted <= 0.0 {
                        return self.retry(
                            corr,
                            ErrorCodeV1::NonPositiveRadius,
                            FamilyFieldV1::SizeMode,
                            "Radius and height must be positive",
                        );
                    }
                    self.resolved_radius = Some(converted);
                }
            }
            self.size_mode = size;
            self.await_current(None)
        }

        fn on_base_center(
            &mut self,
            corr: CorrelationV1,
            pt: Point3,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::BaseCenter | StageV1::VerticalCenter => self.on_point(corr, pt),
                _ => Ok(self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::BaseCenter,
                    "Cone: base center is not expected at the current prompt",
                )),
            }
        }

        fn on_radius_typed(
            &mut self,
            corr: CorrelationV1,
            val: f64,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::Size | StageV1::VerticalRadius => self.on_scalar(corr, val),
                _ => Ok(self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Radius,
                    "Cone: radius is not expected at the current prompt",
                )),
            }
        }

        fn on_height_typed(
            &mut self,
            corr: CorrelationV1,
            val: f64,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::Height {
                return Ok(self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Height,
                    "Cone: height is not expected at the current prompt",
                ));
            }
            self.accept_height(corr, val)
        }

        fn on_select(
            &mut self,
            corr: CorrelationV1,
            ops: Vec<OperandRefV1>,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::AroundCurveSelect => {
                    let Some(first) = ops.first().copied() else {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Operand,
                            "Nothing selected",
                        ));
                    };
                    if ops.len() > 1 {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Operand,
                            "Cone: select a single curve for AroundCurve",
                        ));
                    }
                    self.selected_operands = vec![first];
                    self.stage = StageV1::AroundCurvePoint;
                    Ok(self.await_current(None))
                }
                StageV1::FitPointsSelect => {
                    if ops.is_empty() {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Operand,
                            "Nothing selected",
                        ));
                    }
                    self.selected_operands = ops.clone();
                    self.issue_resolve_fit_points(corr, ops)
                }
                _ => Ok(self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Operand,
                    "Cone: selection is not expected at this prompt",
                )),
            }
        }

        fn on_curve_facts(
            &mut self,
            corr: CorrelationV1,
            facts: CurveFrameFactsV1,
        ) -> StepOutcomeV1 {
            if self.stage != StageV1::AroundCurvePoint {
                return self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::CurveFacts,
                    "Cone: curve frame facts are only accepted at the AroundCurve point prompt",
                );
            }
            if let Some(selected) = self.selected_operands.first() {
                if *selected != facts.curve {
                    return self.retry(
                        corr,
                        ErrorCodeV1::InvalidIdentity,
                        FamilyFieldV1::CurveFacts,
                        "Cone: curve frame facts do not match the selected curve",
                    );
                }
            } else {
                self.selected_operands = vec![facts.curve];
            }
            self.curve_facts = Some(facts);
            self.points = vec![facts.point];
            self.stage = StageV1::Size;
            self.await_current(None)
        }

        fn on_fit_points(&mut self, corr: CorrelationV1, pts: Vec<Point3>) -> StepOutcomeV1 {
            if self.stage != StageV1::FitPointsSelect {
                return self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Points,
                    "Cone: fit points are only accepted at the FitPoints selection prompt",
                );
            }
            match solve_fit_circle(&pts) {
                Ok(pf) => {
                    let frame = frame_from_primitive(pf);
                    self.points = pts;
                    self.fit_operands.clear();
                    self.resolved_frame = Some(frame);
                    self.resolved_radius = Some(pf.radius);
                    self.stage = StageV1::Height;
                    self.await_current(None)
                }
                Err(_) => self.retry(
                    corr,
                    ErrorCodeV1::NonPositiveRadius,
                    FamilyFieldV1::Points,
                    "Cone: FitPoints requires at least 3 non-collinear points",
                ),
            }
        }

        fn on_point(&mut self, corr: CorrelationV1, pt: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::BaseCenter => {
                    self.points = vec![pt];
                    self.stage = StageV1::Size;
                    Ok(self.await_current(None))
                }
                StageV1::Size => {
                    let Some(base) = self.distance_base() else {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::OutOfOrderRequest,
                            FamilyFieldV1::BaseCenter,
                            "Cone: there is no reference point to measure that distance from",
                        ));
                    };
                    let d = dist3(base, pt);
                    if !d.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(corr),
                            FamilyFieldV1::Radius,
                            "Cone: derived radius distance is not finite",
                            false,
                        ));
                    }
                    let r = self.size_mode.radius_from(d);
                    let _ = r;
                    self.accept_raw_size_value(corr, d)
                }
                StageV1::Height => {
                    let Some(base) = self.distance_base() else {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::OutOfOrderRequest,
                            FamilyFieldV1::BaseCenter,
                            "Cone: there is no reference point to measure that distance from",
                        ));
                    };
                    let d = dist3(base, pt);
                    if !d.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(corr),
                            FamilyFieldV1::Height,
                            "Cone: derived height distance is not finite",
                            false,
                        ));
                    }
                    self.accept_height(corr, d)
                }
                StageV1::TwoPointStart => {
                    self.points = vec![pt];
                    self.stage = StageV1::TwoPointEnd;
                    Ok(self.await_current(None))
                }
                StageV1::TwoPointEnd => {
                    let Some(&p1) = self.points.first() else {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::OutOfOrderRequest,
                            FamilyFieldV1::Points,
                            "Cone: start of diameter is missing",
                        ));
                    };
                    match solve_2point(p1, pt, self.cplane.x_axis, self.cplane.y_axis) {
                        Ok(pf) => {
                            self.points.push(pt);
                            self.resolved_frame = Some(frame_from_primitive(pf));
                            self.resolved_radius = Some(pf.radius);
                            self.stage = StageV1::Height;
                            Ok(self.await_current(None))
                        }
                        Err(_) => Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::NonPositiveRadius,
                                Some(corr),
                                FamilyFieldV1::Points,
                                "Cone: 2Point diameter endpoints must be distinct",
                                false,
                            ),
                            terminal: true,
                        }),
                    }
                }
                StageV1::ThreePointFirst => {
                    self.points = vec![pt];
                    self.stage = StageV1::ThreePointSecond;
                    Ok(self.await_current(None))
                }
                StageV1::ThreePointSecond => {
                    self.points.push(pt);
                    self.stage = StageV1::ThreePointThird;
                    Ok(self.await_current(None))
                }
                StageV1::ThreePointThird => {
                    let (Some(&p1), Some(&p2)) = (self.points.first(), self.points.get(1)) else {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::OutOfOrderRequest,
                            FamilyFieldV1::Points,
                            "Cone: earlier 3Point corners are missing",
                        ));
                    };
                    match solve_3point(p1, p2, pt) {
                        Ok(pf) => {
                            self.points.push(pt);
                            self.resolved_frame = Some(frame_from_primitive(pf));
                            self.resolved_radius = Some(pf.radius);
                            self.stage = StageV1::Height;
                            Ok(self.await_current(None))
                        }
                        Err(_) => Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::NonPositiveRadius,
                                Some(corr),
                                FamilyFieldV1::Points,
                                "Cone: 3Point points must be non-collinear",
                                false,
                            ),
                            terminal: true,
                        }),
                    }
                }
                StageV1::VerticalCenter => {
                    self.points = vec![pt];
                    self.stage = StageV1::VerticalRadius;
                    Ok(self.await_current(None))
                }
                StageV1::VerticalRadius => {
                    let Some(&center) = self.points.first() else {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::OutOfOrderRequest,
                            FamilyFieldV1::BaseCenter,
                            "Cone: pick the base center first",
                        ));
                    };
                    let raw = if let Some(v) = self.locked_radius {
                        v
                    } else {
                        let d = dist3(center, pt);
                        if !d.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(corr),
                                FamilyFieldV1::Radius,
                                "Cone: derived radius distance is not finite",
                                false,
                            ));
                        }
                        d
                    };
                    let radius = self.size_mode.radius_from(raw);
                    if !radius.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(corr),
                            FamilyFieldV1::Radius,
                            "Cone: converted radius is not finite",
                            false,
                        ));
                    }
                    if radius <= ZERO_TOLERANCE {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::NonPositiveRadius,
                            FamilyFieldV1::Radius,
                            "Cone: pick away from the centre to set the radius",
                        ));
                    }
                    // Cone Vertical keeps the base circle in the active CPlane so the
                    // cone axis runs along the CPlane normal (matching ConeCmd._vertical_axis_frame).
                    self.points.push(pt);
                    self.resolved_frame = Some(CPlaneFrameV1 {
                        origin: center,
                        x_axis: self.cplane.x_axis,
                        y_axis: self.cplane.y_axis,
                        z_axis: self.cplane.z_axis,
                    });
                    self.resolved_radius = Some(radius);
                    self.stage = StageV1::Height;
                    Ok(self.await_current(None))
                }
                StageV1::AroundCurvePoint => {
                    let Some(curve) = self.selected_operands.first().copied() else {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::OutOfOrderRequest,
                            FamilyFieldV1::Operand,
                            "Cone: select a curve first",
                        ));
                    };
                    self.issue_resolve_curve_frame(corr, curve, pt)
                }
                StageV1::FitPointsSelect => {
                    if self.points.len() >= MAX_RECORDS_V1 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(corr),
                            FamilyFieldV1::Points,
                            "Cone: point count exceeds V1 record limit",
                            false,
                        ));
                    }
                    self.points.push(pt);
                    Ok(self.await_current(None))
                }
                StageV1::AroundCurveSelect => Ok(self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Operand,
                    "Cone: select a curve first",
                )),
                StageV1::AwaitService | StageV1::Closed => Ok(self.await_current(None)),
            }
        }

        fn on_scalar(&mut self, corr: CorrelationV1, val: f64) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::Size => {
                    if val <= 0.0 {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::NonPositiveRadius,
                            FamilyFieldV1::Radius,
                            "Radius and height must be positive",
                        ));
                    }
                    self.accept_raw_size_value(corr, val)
                }
                StageV1::VerticalRadius => {
                    if val <= 0.0 {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::NonPositiveRadius,
                            FamilyFieldV1::Radius,
                            "Radius must be positive",
                        ));
                    }
                    let converted = self.size_mode.radius_from(val);
                    if !converted.is_finite() || converted <= ZERO_TOLERANCE {
                        return Ok(self.retry(
                            corr,
                            ErrorCodeV1::NonPositiveRadius,
                            FamilyFieldV1::Radius,
                            "Radius must be positive",
                        ));
                    }
                    self.locked_radius = Some(val);
                    Ok(self.await_current(None))
                }
                StageV1::Height => self.accept_height(corr, val),
                _ => Ok(self.retry(
                    corr,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Scalar,
                    "Cone: a scalar value is not accepted at this prompt",
                )),
            }
        }

        fn accept_raw_size_value(
            &mut self,
            corr: CorrelationV1,
            raw_val: f64,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if !raw_val.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(corr),
                    FamilyFieldV1::Radius,
                    "Cone: radius is not finite",
                    false,
                ));
            }
            if raw_val <= 0.0 {
                return Ok(self.retry(
                    corr,
                    ErrorCodeV1::NonPositiveRadius,
                    FamilyFieldV1::Radius,
                    "Radius and height must be positive",
                ));
            }
            let radius = self.size_mode.radius_from(raw_val);
            if !radius.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(corr),
                    FamilyFieldV1::Radius,
                    "Cone: converted radius is not finite",
                    false,
                ));
            }
            if radius <= 0.0 {
                return Ok(self.retry(
                    corr,
                    ErrorCodeV1::NonPositiveRadius,
                    FamilyFieldV1::Radius,
                    "Radius and height must be positive",
                ));
            }
            if self.construction == ConstructionModeV1::AroundCurve {
                if radius <= ZERO_TOLERANCE {
                    return Ok(self.retry(
                        corr,
                        ErrorCodeV1::NonPositiveRadius,
                        FamilyFieldV1::Radius,
                        "Radius must be positive",
                    ));
                }
                let Some(facts) = self.curve_facts else {
                    return Ok(self.retry(
                        corr,
                        ErrorCodeV1::OutOfOrderRequest,
                        FamilyFieldV1::CurveFacts,
                        "Cone: curve facts are missing",
                    ));
                };
                let Some(unit_tangent) = normalize3(facts.tangent) else {
                    return Ok(StepOutcomeV1::Refused {
                        error: ErrorV1::new(
                            ErrorCodeV1::NonPositiveRadius,
                            Some(corr),
                            FamilyFieldV1::CurveFacts,
                            "Cone: invalid AroundCurve tangent",
                            false,
                        ),
                        terminal: true,
                    });
                };
                match solve_around_curve(facts.point, unit_tangent, radius, self.cplane.z_axis) {
                    Ok(pf) => {
                        self.raw_size = Some(raw_val);
                        self.resolved_frame = Some(frame_from_primitive(pf));
                        self.resolved_radius = Some(pf.radius);
                    }
                    Err(_) => {
                        return Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::NonPositiveRadius,
                                Some(corr),
                                FamilyFieldV1::Radius,
                                "Cone: invalid AroundCurve radius or tangent",
                                false,
                            ),
                            terminal: true,
                        });
                    }
                }
            } else {
                let Some(&base_center) = self.points.first() else {
                    return Ok(self.retry(
                        corr,
                        ErrorCodeV1::OutOfOrderRequest,
                        FamilyFieldV1::BaseCenter,
                        "Cone: pick the base center first",
                    ));
                };
                self.raw_size = Some(raw_val);
                self.resolved_frame = Some(CPlaneFrameV1 {
                    origin: base_center,
                    x_axis: self.cplane.x_axis,
                    y_axis: self.cplane.y_axis,
                    z_axis: self.cplane.z_axis,
                });
                self.resolved_radius = Some(radius);
            }
            self.stage = StageV1::Height;
            Ok(self.await_current(None))
        }

        /// Final positive-height and positive-radius admission before emitting a
        /// `ResolveConeFrame` service request.
        fn accept_height(
            &mut self,
            corr: CorrelationV1,
            height: f64,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if !height.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(corr),
                    FamilyFieldV1::Height,
                    "Cone: height is not finite",
                    false,
                ));
            }
            let Some(radius) = self.resolved_radius else {
                return Ok(self.retry(
                    corr,
                    ErrorCodeV1::OutOfOrderRequest,
                    FamilyFieldV1::Radius,
                    "Cone: base radius must be resolved before height",
                ));
            };
            if !radius.is_finite() || radius <= 0.0 {
                return Ok(StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::NonPositiveRadius,
                        Some(corr),
                        FamilyFieldV1::Radius,
                        "Radius and height must be positive",
                        false,
                    ),
                    terminal: true,
                });
            }
            // Final height > 0 admission guard (matches ConeCmd.execute).
            if height <= 0.0 {
                return Ok(StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::NonPositiveHeight,
                        Some(corr),
                        FamilyFieldV1::Height,
                        "Radius and height must be positive",
                        false,
                    ),
                    terminal: true,
                });
            }
            let req = FamilyServiceRequestV1::ResolveConeFrame {
                construction: self.construction,
                cplane: self.cplane,
                points: self.points.clone(),
                radius_intent: radius,
                height_intent: height,
                curve_facts: self.curve_facts,
            };
            self.issue_service(corr, StageV1::Height, req)
        }

        fn issue_resolve_curve_frame(
            &mut self,
            corr: CorrelationV1,
            curve: OperandRefV1,
            pick: Point3,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let req = FamilyServiceRequestV1::ResolveCurveFrame { curve, pick };
            self.issue_service(corr, StageV1::AroundCurvePoint, req)
        }

        fn issue_resolve_fit_points(
            &mut self,
            corr: CorrelationV1,
            operands: Vec<OperandRefV1>,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let req = FamilyServiceRequestV1::ResolveFitPoints {
                operands,
                cplane: self.cplane,
            };
            self.issue_service(corr, StageV1::FitPointsSelect, req)
        }

        fn issue_service(
            &mut self,
            corr: CorrelationV1,
            resume_stage: StageV1,
            payload: FamilyServiceRequestV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(corr),
                    FamilyFieldV1::ServiceRequestId,
                    "Cone: service request counter exhausted",
                    false,
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.document_revision,
                    kind: payload.kind(),
                },
                request: payload,
            };
            request.validate()?;
            self.resume_stage = resume_stage;
            self.stage = StageV1::AwaitService;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn feed_service_reply(
            &mut self,
            corr: CorrelationV1,
            reply: ServiceReplyV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(pending) = self.pending.clone() else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnexpectedService,
                    Some(corr),
                    FamilyFieldV1::ServiceReply,
                    "Cone: unexpected service reply when no service request is pending",
                    false,
                ));
            };
            if reply.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(corr),
                    FamilyFieldV1::SchemaVersion,
                    "Cone: unsupported service reply schema_version",
                    false,
                ));
            }
            if reply.correlation.session_id != pending.correlation.session_id
                || reply.correlation.document_id != pending.correlation.document_id
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(corr),
                    FamilyFieldV1::ServiceCorrelation,
                    "Cone: service reply session or document does not match pending request",
                    false,
                ));
            }
            if reply.correlation.base_revision != pending.correlation.base_revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    Some(corr),
                    FamilyFieldV1::DocumentRevision,
                    "Cone: service reply base_revision is stale",
                    false,
                ));
            }
            if reply.correlation.service_request_id != pending.correlation.service_request_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    Some(corr),
                    FamilyFieldV1::ServiceRequestId,
                    "Cone: service reply request ID does not match pending request",
                    false,
                ));
            }
            if reply.correlation.kind != pending.correlation.kind {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    Some(corr),
                    FamilyFieldV1::ServiceKind,
                    "Cone: service reply kind does not match pending request",
                    false,
                ));
            }

            validate_reply_payload_kind(pending.correlation.kind, &reply.result, Some(corr))?;
            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                    if let Some(err_corr) = refusal.error.correlation {
                        if err_corr.session_id != self.session_id
                            || err_corr.document_id != self.document_id
                            || err_corr.document_revision != self.document_revision
                        {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                Some(corr),
                                FamilyFieldV1::ServiceReply,
                                "Cone: service refusal correlation does not match session",
                                false,
                            ));
                        }
                    }
                    let terminal = !refusal.error.retryable;
                    if !terminal {
                        self.stage = self.resume_stage;
                        self.pending = None;
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal,
                    })
                }
                FamilyServiceResultV1::CurveFrameResolved { facts } => {
                    if pending.correlation.kind != FamilyServiceKindV1::ResolveCurveFrame {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            Some(corr),
                            FamilyFieldV1::ServiceKind,
                            "Cone: unexpected CurveFrameResolved for non-curve request",
                            false,
                        ));
                    }
                    facts.validate()?;
                    if let Some(selected) = self.selected_operands.first() {
                        if *selected != facts.curve {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                Some(corr),
                                FamilyFieldV1::CurveFacts,
                                "Cone: resolved curve frame does not match requested curve",
                                false,
                            ));
                        }
                    }
                    self.pending = None;
                    self.curve_facts = Some(facts);
                    self.points = vec![facts.point];
                    self.stage = StageV1::Size;
                    Ok(self.await_current(None))
                }
                FamilyServiceResultV1::FitPointsResolved { points } => {
                    if pending.correlation.kind != FamilyServiceKindV1::ResolveFitPoints {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            Some(corr),
                            FamilyFieldV1::ServiceKind,
                            "Cone: unexpected FitPointsResolved for non-fit request",
                            false,
                        ));
                    }
                    match solve_fit_circle(&points) {
                        Ok(pf) => {
                            self.pending = None;
                            self.points = points;
                            self.fit_operands = self.selected_operands.clone();
                            self.resolved_frame = Some(frame_from_primitive(pf));
                            self.resolved_radius = Some(pf.radius);
                            self.stage = StageV1::Height;
                            Ok(self.await_current(None))
                        }
                        Err(_) => Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::NonPositiveRadius,
                                Some(corr),
                                FamilyFieldV1::Points,
                                "Cone: FitPoints requires at least 3 non-collinear points",
                                false,
                            ),
                            terminal: true,
                        }),
                    }
                }
                FamilyServiceResultV1::ConeResolved {
                    frame,
                    radius,
                    height,
                } => {
                    if pending.correlation.kind != FamilyServiceKindV1::ResolveConeFrame {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            Some(corr),
                            FamilyFieldV1::ServiceKind,
                            "Cone: unexpected ConeResolved for non-cone request",
                            false,
                        ));
                    }
                    if !frame.is_finite() || !radius.is_finite() || !height.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(corr),
                            FamilyFieldV1::ServiceReply,
                            "Cone: resolved cone contains non-finite values",
                            false,
                        ));
                    }
                    if !frame.has_valid_basis() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            Some(corr),
                            FamilyFieldV1::CPlane,
                            "Cone: resolved frame basis must be linearly independent",
                            false,
                        ));
                    }
                    if radius <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonPositiveRadius,
                            Some(corr),
                            FamilyFieldV1::Radius,
                            "Cone: resolved radius must be positive",
                            false,
                        ));
                    }
                    if height <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonPositiveHeight,
                            Some(corr),
                            FamilyFieldV1::Height,
                            "Cone: resolved height must be positive",
                            false,
                        ));
                    }
                    let FamilyServiceRequestV1::ResolveConeFrame {
                        radius_intent,
                        height_intent,
                        ..
                    } = pending.request
                    else {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            Some(corr),
                            FamilyFieldV1::ServiceKind,
                            "Cone: unexpected ConeResolved for non-cone request",
                            false,
                        ));
                    };
                    if radius != radius_intent || height != height_intent {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            Some(corr),
                            FamilyFieldV1::ServiceReply,
                            "Cone: resolved radius or height disagrees with requested dimensions",
                            false,
                        ));
                    }
                    if let Some(expected_frame) = self.resolved_frame {
                        if frame.origin != expected_frame.origin {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                Some(corr),
                                FamilyFieldV1::CPlane,
                                "Cone: resolved base origin disagrees with accepted base center",
                                false,
                            ));
                        }
                    }
                    if self.construction == ConstructionModeV1::Default {
                        self.sticky_radius = radius.abs();
                        self.sticky_height = height.abs();
                    }
                    let expected_operands = match self.construction {
                        ConstructionModeV1::AroundCurve => self.selected_operands.clone(),
                        ConstructionModeV1::FitPoints => self.fit_operands.clone(),
                        _ => Vec::new(),
                    };
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: corr,
                        expected_operands,
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::Cone {
                            base_center: frame.origin,
                            frame,
                            radius,
                            height,
                            producer: ConeProducerV1::ExactCappedCone,
                        },
                    };
                    plan.validate()?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
            }
        }
    }

    fn first_stage_for(mode: ConstructionModeV1) -> StageV1 {
        match mode {
            ConstructionModeV1::Default => StageV1::BaseCenter,
            ConstructionModeV1::TwoPoint => StageV1::TwoPointStart,
            ConstructionModeV1::ThreePoint => StageV1::ThreePointFirst,
            ConstructionModeV1::Vertical => StageV1::VerticalCenter,
            ConstructionModeV1::AroundCurve => StageV1::AroundCurveSelect,
            ConstructionModeV1::FitPoints => StageV1::FitPointsSelect,
            ConstructionModeV1::Tangent | ConstructionModeV1::ProjectOsnap => StageV1::BaseCenter,
        }
    }

    fn is_nil_id(id: &[u8; 16]) -> bool {
        id.iter().all(|b| *b == 0)
    }

    #[inline]
    fn all_finite3(v: Point3) -> bool {
        v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
    }

    #[inline]
    fn norm3(v: Point3) -> f64 {
        use narwhal_pure_core::detmath::DetMath;
        v[0].dhypot(v[1]).dhypot(v[2])
    }

    fn normalize3(v: Point3) -> Option<Point3> {
        if !all_finite3(v) {
            return None;
        }
        let len = norm3(v);
        if !len.is_finite() || len <= ZERO_TOLERANCE {
            return None;
        }
        let out = [v[0] / len, v[1] / len, v[2] / len];
        all_finite3(out).then_some(out)
    }

    #[inline]
    fn dot3(a: Point3, b: Point3) -> f64 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    #[inline]
    fn cross3(a: Point3, b: Point3) -> Point3 {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    }

    #[inline]
    fn dist3(a: Point3, b: Point3) -> f64 {
        norm3([b[0] - a[0], b[1] - a[1], b[2] - a[2]])
    }

    fn frame_from_primitive(pf: PrimitiveFrame) -> CPlaneFrameV1 {
        CPlaneFrameV1 {
            origin: pf.center,
            x_axis: pf.xaxis,
            y_axis: pf.yaxis,
            z_axis: pf.zaxis,
        }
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

    fn validate_correlation_identity(corr: &CorrelationV1) -> Result<(), ErrorV1> {
        if corr.session_id == 0 || corr.request_id == 0 || is_nil_id(&corr.document_id) {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(*corr),
                FamilyFieldV1::Correlation,
                "Cone: correlation identity must be nonzero/non-nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_service_correlation(corr: &ServiceCorrelationV1) -> Result<(), ErrorV1> {
        if corr.session_id == 0 || corr.service_request_id == 0 || is_nil_id(&corr.document_id) {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                None,
                FamilyFieldV1::ServiceCorrelation,
                "Cone: service correlation identity must be nonzero/non-nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(
        op: &OperandRefV1,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if is_nil_id(&op.object_id) {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                corr,
                field,
                "Cone: operand object_id must not be nil",
                false,
            ));
        }
        if let Some(comp) = &op.component {
            if is_nil_id(&comp.owner_id) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    field,
                    "Cone: component owner_id must not be nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_reply_payload_kind(
        kind: FamilyServiceKindV1,
        result: &FamilyServiceResultV1,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let matches = match result {
            FamilyServiceResultV1::ConeResolved { .. } => {
                kind == FamilyServiceKindV1::ResolveConeFrame
            }
            FamilyServiceResultV1::CurveFrameResolved { .. } => {
                kind == FamilyServiceKindV1::ResolveCurveFrame
            }
            FamilyServiceResultV1::FitPointsResolved { .. } => {
                kind == FamilyServiceKindV1::ResolveFitPoints
            }
            FamilyServiceResultV1::NamedRefusal(_) => true,
        };
        if !matches {
            return Err(ErrorV1::new(
                ErrorCodeV1::ReplyMismatch,
                corr,
                FamilyFieldV1::ServiceKind,
                "Cone: service reply payload does not match correlation kind",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand_list(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let op_records = operand_records(operands).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                "Cone: operand record count overflows",
                false,
            )
        })?;
        if op_records > MAX_RECORDS_V1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                "Cone: operands exceed V1 record limit",
                false,
            ));
        }
        let mut seen_revs: BTreeMap<ObjectIdV1, u64> = BTreeMap::new();
        for op in operands {
            validate_operand(op, corr, field)?;
            if let Some(&prev) = seen_revs.get(&op.object_id) {
                if prev != op.revision {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        field,
                        "Cone: conflicting revisions for the same operand object_id",
                        false,
                    ));
                }
            } else {
                seen_revs.insert(op.object_id, op.revision);
            }
        }
        Ok(())
    }

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION_V1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                Some(input.correlation),
                FamilyFieldV1::SchemaVersion,
                "Cone: unsupported input schema_version",
                false,
            ));
        }
        validate_correlation_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "Cone: begin requires request_id == 1",
                false,
            ));
        }
        validate_operand_list(
            &input.operands,
            Some(input.correlation),
            FamilyFieldV1::Operand,
        )?;
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "Cone: construction plane is not finite",
                false,
            ));
        }
        if !input.family.cplane.has_valid_basis() {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "Cone: construction plane basis must be linearly independent",
                false,
            ));
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Cone: input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Cone: input frame disagrees with family cplane",
                    false,
                ));
            }
        }
        let defaults = input.family.defaults;
        if !defaults.radius.is_finite() || !defaults.height.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::Family,
                "Cone: defaults must be finite",
                false,
            ));
        }
        if defaults.radius <= 0.0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonPositiveRadius,
                Some(input.correlation),
                FamilyFieldV1::Radius,
                "Cone: default radius must be positive",
                false,
            ));
        }
        if defaults.height <= 0.0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonPositiveHeight,
                Some(input.correlation),
                FamilyFieldV1::Height,
                "Cone: default height must be positive",
                false,
            ));
        }
        let construction = input.family.options.construction;
        if !construction.supported() {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedConstruction,
                Some(input.correlation),
                FamilyFieldV1::Construction,
                format!(
                    "Cone: the {} option is not implemented yet",
                    construction.name()
                ),
                false,
            ));
        }
        match input.family.operation {
            ConeOperationV1::Cone => {}
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let corr = Some(event.correlation);
        match &event.value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Text(text) => {
                    if text.len() > MAX_TEXT_BYTES_V1 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Text,
                            "Cone: text exceeds V1 text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(ops) => {
                    validate_operand_list(ops, corr, FamilyFieldV1::Operand)?;
                }
                ParsedInputV1::Point(pt) | ParsedInputV1::BaseCenter(pt) => {
                    if !all_finite3(*pt) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::Point,
                            "Cone: point is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Scalar(val)
                | ParsedInputV1::Radius(val)
                | ParsedInputV1::Height(val) => {
                    if !val.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::Scalar,
                            "Cone: scalar is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::CurveFacts(facts) => {
                    facts.validate()?;
                }
                ParsedInputV1::FitPoints(pts) => {
                    if pts.len() > MAX_RECORDS_V1 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Points,
                            "Cone: fit points exceed V1 record limit",
                            false,
                        ));
                    }
                    for &pt in pts {
                        if !all_finite3(pt) {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                corr,
                                FamilyFieldV1::Points,
                                "Cone: fit point is not finite",
                                false,
                            ));
                        }
                    }
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::ConstructionMode(_)
                | ParsedInputV1::SizeMode(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION_V1 {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        corr,
                        FamilyFieldV1::SchemaVersion,
                        "Cone: unsupported service reply schema_version",
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::ConeResolved {
                        frame,
                        radius,
                        height,
                    } => {
                        if !frame.is_finite() || !radius.is_finite() || !height.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "Cone: service reply contains non-finite values",
                                false,
                            ));
                        }
                    }
                    FamilyServiceResultV1::CurveFrameResolved { facts } => {
                        facts.validate()?;
                    }
                    FamilyServiceResultV1::FitPointsResolved { points } => {
                        if points.len() > MAX_RECORDS_V1 {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::Points,
                                "Cone: service reply points exceed V1 record limit",
                                false,
                            ));
                        }
                        for &pt in points {
                            if !all_finite3(pt) {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::NonFinite,
                                    corr,
                                    FamilyFieldV1::Points,
                                    "Cone: service reply point is not finite",
                                    false,
                                ));
                            }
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
}
