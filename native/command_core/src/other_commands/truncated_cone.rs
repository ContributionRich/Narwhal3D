//! Offline TruncatedCone command-state and request planning (#710).
//!
//! Compatibility source (READ, MEASURED): `narwhal3d/solid_commands.py`
//! `TruncatedConeCmd` (steps `"Base of truncated cone:"`, `"Radius at base:"`,
//! `"Top of truncated cone:"`, `"Radius at top:"`; `Solid` toggle defaulting to
//! `true`; alternate construction modes declared and refused by name) and
//! `narwhal3d/bridge.py` `make_truncated_cone` (closed `{CONE: 1, PLANE: 2}` vs
//! open `{CONE: 1}` lateral conical face when `Solid=No`).
//!
//! This module is a Rust-only V1 library contract under [`v1`]
//! (`other_commands::truncated_cone::v1`). It is not a runtime ABI, a C export,
//! a production command ID, a geometry store, or an effect acknowledgement.
//! Parsed scalars/points and exact-service results are owned Rust values
//! supplied by the caller.
//!
//! # State machine
//!
//! `Session::begin` validates the complete initial snapshot and prompts for the
//! base centre. Accepted `Session::feed` events progress through the four input
//! stages:
//!
//! ```text
//! BaseCenter -> BaseRadius -> Height -> EndRadius -> AwaitService -> Ready
//! ```
//!
//! Once signed height is accepted, the session computes and stores the
//! top-circle measurement origin (`TopCircleOriginV1`) as its own typed resolved
//! fact — distinct from `base_center`. A point pick at `EndRadius` is measured
//! from that `TopCircleOriginV1`, never from `base_center`; an already-resolved
//! scalar `EndRadius(r)` is kept as `r`. `Solid(bool)` may be toggled at any
//! input stage (including `EndRadius`, the last input stage) and sets both
//! `solid: bool` and `producer: ExactClosedFrustum | ExactOpenConicalSurface` in
//! `FamilyPlanV1::TruncatedCone`.
//!
//! # OURS choices
//!
//! - The V1 record shapes, correlation/request rules, service correlation
//!   matching, `TopCircleOriginV1` typed wrapper, and resource limits (65,536
//!   records, 65,536 output instances, 16,384 UTF-8 bytes per text field,
//!   33,554,432 aggregate payload bytes) are this project's contract, not
//!   reference-CAD limits.
//! - Non-positive base/end radii (`<= 0.0`) re-prompt with retryable
//!   `InvalidBaseRadius` / `InvalidEndRadius`. Height is signed along
//!   `cplane.z_axis`: zero or sub-epsilon height (`|h| <= ZERO_HEIGHT_EPS`)
//!   re-prompts with retryable `ZeroHeight`, while negative height is admitted
//!   so `top_circle_origin = base_center + height * z_axis` and the exact
//!   service decides kernel admission via `FrustumResolved` or `NamedRefusal`.
//! - Non-finite scalars, points, frames, or overflowing derived distances /
//!   end centres are rejected as `NonFinite` without advancing state or the
//!   request watermark.
//! - `InputV1.frame`, when supplied, must agree with `FamilyInputV1.cplane`.
//! - `Text` never parses numbers or points; it only handles the `Solid` toggle
//!   or declared construction mode names (refused non-terminally with
//!   `UnsupportedConstruction`). `Select` has no step in this family.
//! - `Enter` on a fixed prompt cancels, matching `TruncatedConeCmd`; `Cancel`
//!   closes the session as `Cancelled` at every live stage including pending
//!   service wait.

pub mod v1 {
    //! The versioned, family-local `TruncatedCone` V1 API.

    use crate::protocol::{Descriptor, OptionKind, OptionSpec, StepKind, Value};

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/component/action/plan lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances. `TruncatedCone` emits one object.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate text/blob/token payload bytes in one envelope.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;
    /// OURS: tolerance below which signed height is treated as zero (`preview_compute_truncatedcone`).
    pub const ZERO_HEIGHT_EPS: f64 = 1e-12;

    /// A world point or unit axis vector in model coordinates.
    pub type Point3 = [f64; 3];
    /// Stable 16-byte object identity (non-nil).
    pub type ObjectIdV1 = [u8; 16];
    /// Stable 16-byte group identity in its own typed domain (unused here).
    pub type GroupIdV1 = [u8; 16];
    /// Stable 16-byte layer identity in its own typed domain (unused here).
    pub type LayerIdV1 = [u8; 16];

    /// Which sub-object of an owner a component reference names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// A stable sub-object reference preserving owner identity and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// An object (or one component of it) at an exact revision.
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
        /// Default World Top construction plane.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        /// True when every coordinate of origin and axes is finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }
    }

    /// Geometry kind carried by an [`ExactRefV1`] token.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    /// Exact-geometry authority backing an [`ExactRefV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// Bounded opaque service reference plus typed exactness facts.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    impl ExactRefV1 {
        /// Validate non-empty bounded token and valid recipe facts.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.token.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Family,
                    "TruncatedCone: exact reference token must not be empty",
                    false,
                ));
            }
            if self.token.len() > MAX_PAYLOAD_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    None,
                    FamilyFieldV1::Family,
                    "TruncatedCone: exact reference token exceeds payload limit",
                    false,
                ));
            }
            if !self.recipe_valid {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    None,
                    FamilyFieldV1::Family,
                    "TruncatedCone: exact reference requires a valid recipe",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Already-resolved curve point/tangent facts (unused by TruncatedCone's default flow).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    impl CurveFrameFactsV1 {
        /// Validate finite point/tangent and non-nil operand identities.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            validate_operand(&self.curve)?;
            if !self
                .point
                .iter()
                .chain(&self.tangent)
                .all(|v| v.is_finite())
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::Point,
                    "TruncatedCone: curve frame facts must be finite",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Session-local identity for one input/event/step/plan envelope.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error codes, including the TruncatedCone family additions.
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
        InvalidBaseRadius,
        InvalidEndRadius,
        ZeroHeight,
        UnsupportedConstruction,
    }

    /// Typed field discriminator for diagnostics (never a display label).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        BaseCenter,
        BaseRadius,
        Height,
        TopCircleOrigin,
        EndRadius,
        Solid,
        Point,
        Scalar,
        CPlane,
        Construction,
        Operand,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Option,
        Text,
        Selection,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Family,
    }

    /// Typed, bounded error record.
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

        /// Structural validation of a received error record.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "TruncatedCone: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "TruncatedCone: the error diagnostic exceeds the text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// The operation this family-local session implements.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TruncatedConeOperationV1 {
        TruncatedCone,
    }

    impl TruncatedConeOperationV1 {
        /// Canonical command name, MEASURED from `TruncatedConeCmd.name`.
        pub const fn command_name(self) -> &'static str {
            "TruncatedCone"
        }

        /// Builds the `protocol::Descriptor` for `TruncatedCone` so prompts and
        /// declared options reuse the existing descriptor validation contract.
        pub fn descriptor(self) -> Descriptor {
            let mode = |name: &str| OptionSpec {
                name: name.to_owned(),
                kind: OptionKind::Mode,
                default: None,
            };
            let mut options = vec![OptionSpec {
                name: "Solid".to_owned(),
                kind: OptionKind::Toggle,
                default: Some(Value::Bool(true)),
            }];
            for name in UNSUPPORTED_MODES {
                options.push(mode(name));
            }
            Descriptor {
                name: self.command_name().to_owned(),
                steps: vec![
                    (
                        FamilyPromptV1::BaseCenter.text().to_owned(),
                        StepKind::Point,
                    ),
                    (
                        FamilyPromptV1::BaseRadius.text().to_owned(),
                        StepKind::Distance,
                    ),
                    (FamilyPromptV1::Height.text().to_owned(), StepKind::Distance),
                    (
                        FamilyPromptV1::EndRadius.text().to_owned(),
                        StepKind::Distance,
                    ),
                ],
                variable_points: false,
                options,
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    const UNSUPPORTED_MODES: [&str; 8] = [
        "Vertical",
        "AroundCurve",
        "2Point",
        "3Point",
        "Tangent",
        "FitPoints",
        "Diameter",
        "DirectionConstraint",
    ];

    /// Construction modes declared by `TruncatedConeCmd`. Only `Default` is
    /// implemented; the others preserve the source's named refusal.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ConstructionModeV1 {
        Default,
        Vertical,
        AroundCurve,
        TwoPoint,
        ThreePoint,
        Tangent,
        FitPoints,
        Diameter,
        DirectionConstraint,
    }

    impl ConstructionModeV1 {
        /// Source-compatible option name.
        pub const fn name(self) -> &'static str {
            match self {
                Self::Default => "Default",
                Self::Vertical => "Vertical",
                Self::AroundCurve => "AroundCurve",
                Self::TwoPoint => "2Point",
                Self::ThreePoint => "3Point",
                Self::Tangent => "Tangent",
                Self::FitPoints => "FitPoints",
                Self::Diameter => "Diameter",
                Self::DirectionConstraint => "DirectionConstraint",
            }
        }

        fn from_text(word: &str) -> Option<Self> {
            match word {
                _ if word.eq_ignore_ascii_case("Vertical") => Some(Self::Vertical),
                _ if word.eq_ignore_ascii_case("AroundCurve") => Some(Self::AroundCurve),
                _ if word.eq_ignore_ascii_case("2Point") => Some(Self::TwoPoint),
                _ if word.eq_ignore_ascii_case("3Point") => Some(Self::ThreePoint),
                _ if word.eq_ignore_ascii_case("Tangent") => Some(Self::Tangent),
                _ if word.eq_ignore_ascii_case("FitPoints") => Some(Self::FitPoints),
                _ if word.eq_ignore_ascii_case("Diameter") => Some(Self::Diameter),
                _ if word.eq_ignore_ascii_case("DirectionConstraint") => {
                    Some(Self::DirectionConstraint)
                }
                _ => None,
            }
        }
    }

    /// Command options carried by `FamilyInputV1`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct TruncatedConeOptionsV1 {
        pub solid: bool,
        pub construction: ConstructionModeV1,
    }

    impl Default for TruncatedConeOptionsV1 {
        fn default() -> Self {
            Self {
                solid: true,
                construction: ConstructionModeV1::Default,
            }
        }
    }

    /// Typed resolved fact holding the top-circle measurement origin once the
    /// signed height is accepted. Separate from `base_center` so end-radius
    /// picks are never remeasured from the base centre.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct TopCircleOriginV1 {
        pub center: Point3,
    }

    /// Base-radius intent measured about `base_center`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct BaseRadiusIntentV1 {
        pub radius: f64,
        pub origin: Point3,
    }

    /// Signed height intent along `cplane.z_axis` establishing `top_origin`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct SignedHeightIntentV1 {
        pub signed_height: f64,
        pub base_center: Point3,
        pub top_origin: TopCircleOriginV1,
    }

    /// End-radius intent measured about `measurement_origin` (`TopCircleOriginV1`).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct EndRadiusIntentV1 {
        pub radius: f64,
        pub measurement_origin: TopCircleOriginV1,
    }

    /// Family half of the initial snapshot. Base/end radius roles and signed
    /// height have distinct typed fields (`None` at fresh command `begin`).
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: TruncatedConeOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: TruncatedConeOptionsV1,
        pub base_radius: Option<BaseRadiusIntentV1>,
        pub signed_height: Option<SignedHeightIntentV1>,
        pub end_radius: Option<EndRadiusIntentV1>,
    }

    impl FamilyInputV1 {
        /// Fresh command snapshot with `Solid=Yes`, `Default` construction, and empty roles.
        pub fn new(cplane: CPlaneFrameV1) -> Self {
            Self {
                operation: TruncatedConeOperationV1::TruncatedCone,
                cplane,
                options: TruncatedConeOptionsV1::default(),
                base_radius: None,
                signed_height: None,
                end_radius: None,
            }
        }
    }

    impl Default for FamilyInputV1 {
        fn default() -> Self {
            Self::new(CPlaneFrameV1::WORLD_TOP)
        }
    }

    /// Complete initial snapshot validated before constructing a session.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed user input (or family-typed option/stage event).
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        BaseCenter(Point3),
        BaseRadius(f64),
        Height(f64),
        EndRadius(f64),
        Solid(bool),
        ConstructionMode(ConstructionModeV1),
    }

    /// Typed service refusal.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Service kind discriminator for `ServiceCorrelationV1`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveFrustum,
        /// OURS: distinct kind discriminator for wrong-kind reply refusal tests.
        UnexpectedKindControl,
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

    /// Service request emitted once all four inputs are collected.
    ///
    /// Carries the geometry intents (`ResolveFrustum`) specified by V1; `solid`
    /// stays owned by the session and is carried in `PlanV1`, so producer-specific
    /// kernel admission is finalized at apply time.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveFrustum {
            base_center: Point3,
            base_radius_intent: BaseRadiusIntentV1,
            height_intent: SignedHeightIntentV1,
            end_radius_intent: EndRadiusIntentV1,
            cplane: CPlaneFrameV1,
        },
    }

    impl FamilyServiceRequestV1 {
        /// Matching service kind for correlation.
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveFrustum { .. } => FamilyServiceKindV1::ResolveFrustum,
            }
        }
    }

    /// Versioned service request.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    impl ServiceRequestV1 {
        /// Structural, version, identity, and finiteness validation.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "TruncatedCone: unsupported service request schema version",
                    false,
                ));
            }
            if self.correlation.session_id == 0
                || self.correlation.service_request_id == 0
                || self.correlation.document_id == [0; 16]
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Correlation,
                    "TruncatedCone: service request correlation identity is nil",
                    false,
                ));
            }
            if self.correlation.kind != self.request.kind() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    None,
                    FamilyFieldV1::ServiceKind,
                    "TruncatedCone: service request kind disagrees with payload",
                    false,
                ));
            }
            let FamilyServiceRequestV1::ResolveFrustum {
                base_center,
                base_radius_intent,
                height_intent,
                end_radius_intent,
                cplane,
            } = &self.request;
            if !cplane.is_finite()
                || !base_center.iter().all(|v| v.is_finite())
                || !base_radius_intent.radius.is_finite()
                || !base_radius_intent.origin.iter().all(|v| v.is_finite())
                || !height_intent.signed_height.is_finite()
                || !height_intent.base_center.iter().all(|v| v.is_finite())
                || !height_intent
                    .top_origin
                    .center
                    .iter()
                    .all(|v| v.is_finite())
                || !end_radius_intent.radius.is_finite()
                || !end_radius_intent
                    .measurement_origin
                    .center
                    .iter()
                    .all(|v| v.is_finite())
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::Family,
                    "TruncatedCone: service request contains a non-finite value",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Service result returned by the frustum resolution service.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        FrustumResolved {
            frame: CPlaneFrameV1,
            base_radius: f64,
            height: f64,
            end_radius: f64,
            end_center: Point3,
        },
        NamedRefusal(NamedRefusal),
    }

    /// Versioned service reply fed back into `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    impl ServiceReplyV1 {
        /// Structural, version, identity, and payload validation.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "TruncatedCone: unsupported service reply schema version",
                    false,
                ));
            }
            if self.correlation.session_id == 0
                || self.correlation.service_request_id == 0
                || self.correlation.document_id == [0; 16]
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Correlation,
                    "TruncatedCone: service reply correlation identity is nil",
                    false,
                ));
            }
            match &self.result {
                FamilyServiceResultV1::FrustumResolved {
                    frame,
                    base_radius,
                    height,
                    end_radius,
                    end_center,
                } => {
                    if !frame.is_finite()
                        || !end_center.iter().all(|v| v.is_finite())
                        || !base_radius.is_finite()
                        || !height.is_finite()
                        || !end_radius.is_finite()
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::ServiceReply,
                            "TruncatedCone: the resolved frustum is not finite",
                            false,
                        ));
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

    /// Versioned event fed to `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Declared source-compatible session actions (none for `TruncatedCone`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

    /// Active prompt when waiting for user input.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        BaseCenter,
        BaseRadius,
        Height,
        EndRadius,
    }

    impl FamilyPromptV1 {
        /// Source-compatible prompt text (`narwhal3d/solid_commands.py::TruncatedConeCmd`).
        pub const fn text(self) -> &'static str {
            match self {
                Self::BaseCenter => "Base of truncated cone:",
                Self::BaseRadius => "Radius at base:",
                Self::Height => "Top of truncated cone:",
                Self::EndRadius => "Radius at top:",
            }
        }
    }

    /// No-change reason (TruncatedCone has no reachable no-change outcome).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Typed outcome of one accepted step.
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)] // V1 contract fixes these records by value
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

    /// Versioned step reply. Always schema version 1.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    impl StepV1 {
        /// Structural, version, identity, and nested-record validation.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(self.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "TruncatedCone: unsupported step schema version",
                    false,
                ));
            }
            validate_identity(&self.correlation)?;
            match &self.outcome {
                StepOutcomeV1::AwaitInput {
                    diagnostic,
                    actions,
                    ..
                } => {
                    if actions.len() > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(self.correlation),
                            FamilyFieldV1::Family,
                            "TruncatedCone: step action count exceeds limit",
                            false,
                        ));
                    }
                    if let Some(err) = diagnostic {
                        err.validate()?;
                    }
                }
                StepOutcomeV1::AwaitService { request } => request.validate()?,
                StepOutcomeV1::Ready { plan } => plan.validate()?,
                StepOutcomeV1::Refused { error, .. } => error.validate()?,
                StepOutcomeV1::NoChange { .. } | StepOutcomeV1::Cancelled => {}
            }
            Ok(())
        }
    }

    /// Undo intent of a plan.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Exact producer pinned by `Solid`: closed frustum or open conical lateral face.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TruncatedConeProducerV1 {
        ExactClosedFrustum,
        ExactOpenConicalSurface,
    }

    /// Operation-specific plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        TruncatedCone {
            frame: CPlaneFrameV1,
            base_radius: f64,
            height: f64,
            end_radius: f64,
            end_center: Point3,
            solid: bool,
            producer: TruncatedConeProducerV1,
        },
    }

    /// Immutable execution intent. Carries no allocated production ID and is
    /// not a publication or a new Undo owner.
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
        /// Re-checks structural, version, identity, resource-bound, and
        /// TruncatedCone family invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "TruncatedCone: unsupported plan schema version",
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
                    "TruncatedCone: the plan record count overflows",
                    false,
                )
            })?;
            let records = operands
                .checked_add(self.consume_ids.len())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "TruncatedCone: the plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "TruncatedCone: the plan exceeds the record limit",
                    false,
                ));
            }
            let output_instances = 1usize;
            if output_instances > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "TruncatedCone: the plan exceeds the output-instance limit",
                    false,
                ));
            }
            for operand in &self.expected_operands {
                validate_operand(operand)?;
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "TruncatedCone creates a new object and consumes no operands",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::HistoryIntent,
                    "TruncatedCone plan requires ExistingSingleRecordOnApply",
                    false,
                ));
            }
            match &self.family {
                FamilyPlanV1::TruncatedCone {
                    frame,
                    base_radius,
                    height,
                    end_radius,
                    end_center,
                    solid,
                    producer,
                } => {
                    if !frame.is_finite()
                        || !end_center.iter().all(|v| v.is_finite())
                        || !base_radius.is_finite()
                        || !height.is_finite()
                        || !end_radius.is_finite()
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Plan,
                            "TruncatedCone: the plan contains a non-finite value",
                            false,
                        ));
                    }
                    if *base_radius <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidBaseRadius,
                            correlation,
                            FamilyFieldV1::BaseRadius,
                            "TruncatedCone: the base radius must be positive",
                            false,
                        ));
                    }
                    if *end_radius <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidEndRadius,
                            correlation,
                            FamilyFieldV1::EndRadius,
                            "TruncatedCone: the end radius must be positive",
                            false,
                        ));
                    }
                    if height.abs() <= ZERO_HEIGHT_EPS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ZeroHeight,
                            correlation,
                            FamilyFieldV1::Height,
                            "TruncatedCone: the height must be nonzero",
                            false,
                        ));
                    }
                    let expected_producer = if *solid {
                        TruncatedConeProducerV1::ExactClosedFrustum
                    } else {
                        TruncatedConeProducerV1::ExactOpenConicalSurface
                    };
                    if *producer != expected_producer {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            correlation,
                            FamilyFieldV1::Solid,
                            "TruncatedCone: solid flag and producer kind disagree",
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
        BaseCenter,
        BaseRadius,
        Height,
        EndRadius,
        Service,
        Closed,
    }

    /// One independent TruncatedCone planning session. Sessions share no mutable state.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        frame: CPlaneFrameV1,
        solid: bool,
        base_center: Option<Point3>,
        base_radius: Option<BaseRadiusIntentV1>,
        signed_height: Option<SignedHeightIntentV1>,
        top_circle_origin: Option<TopCircleOriginV1>,
        end_radius: Option<EndRadiusIntentV1>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate the complete initial snapshot and start at `BaseCenter`.
        /// A refused snapshot returns `Err` and constructs no session.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                frame: input.family.cplane,
                solid: input.family.options.solid,
                base_center: None,
                base_radius: None,
                signed_height: None,
                top_circle_origin: None,
                end_radius: None,
                stage: StageV1::BaseCenter,
                pending: None,
                next_service_id: 1,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::BaseCenter,
                    diagnostic: None,
                    actions: Vec::new(),
                },
            };
            Ok((session, step))
        }

        /// The active input prompt, or `None` while awaiting service or closed.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::BaseCenter => Some(FamilyPromptV1::BaseCenter),
                StageV1::BaseRadius => Some(FamilyPromptV1::BaseRadius),
                StageV1::Height => Some(FamilyPromptV1::Height),
                StageV1::EndRadius => Some(FamilyPromptV1::EndRadius),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// True once the session has finished (`Ready`, `Cancelled`, or terminal `Refused`).
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Current `Solid` toggle setting for this session.
        pub fn solid(&self) -> bool {
            self.solid
        }

        /// Resolved top-circle measurement origin once signed height was accepted.
        pub fn top_circle_origin(&self) -> Option<TopCircleOriginV1> {
            self.top_circle_origin
        }

        /// Outstanding service request, if awaiting `ResolveFrustum`.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Advance the session by one event. On `Err`, prior state and request
        /// watermarks remain completely unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "TruncatedCone: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "TruncatedCone: unsupported event schema version",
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
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: self.prompt().unwrap_or(FamilyPromptV1::BaseCenter),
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

        fn await_current_prompt(&self) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: self.prompt().unwrap_or(FamilyPromptV1::BaseCenter),
                diagnostic: None,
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
                    "TruncatedCone: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "TruncatedCone: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "TruncatedCone: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "TruncatedCone: the request was already accepted",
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
                    "TruncatedCone: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn construction_refusal(&self, mode: ConstructionModeV1) -> StepOutcomeV1 {
            if mode == ConstructionModeV1::Default {
                return self.await_current_prompt();
            }
            StepOutcomeV1::Refused {
                error: ErrorV1::new(
                    ErrorCodeV1::UnsupportedConstruction,
                    Some(self.correlation),
                    FamilyFieldV1::Construction,
                    &format!(
                        "TruncatedCone: the {} option is not implemented yet",
                        mode.name()
                    ),
                    false,
                ),
                terminal: false,
            }
        }

        fn text(&mut self, text: &str) -> StepOutcomeV1 {
            let word = text.trim();
            if let Some(mode) = ConstructionModeV1::from_text(word) {
                return self.construction_refusal(mode);
            }
            if let Some(solid_cmd) = parse_solid_text(word, self.solid) {
                return match solid_cmd {
                    Ok(value) => {
                        self.solid = value;
                        self.await_current_prompt()
                    }
                    Err(msg) => {
                        self.retry(ErrorCodeV1::UnsupportedRoute, FamilyFieldV1::Solid, msg)
                    }
                };
            }
            self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "TruncatedCone: text input is not supported at this prompt",
            )
        }

        fn select(&self) -> StepOutcomeV1 {
            self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Selection,
                "TruncatedCone: there is no selection step",
            )
        }

        fn accept_base_center(&mut self, point: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            validate_finite_point(
                point,
                self.correlation,
                FamilyFieldV1::BaseCenter,
                "TruncatedCone: the base centre is not finite",
            )?;
            self.base_center = Some(point);
            self.stage = StageV1::BaseRadius;
            Ok(self.await_current_prompt())
        }

        fn accept_base_radius(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            validate_finite_scalar(
                value,
                self.correlation,
                FamilyFieldV1::BaseRadius,
                "TruncatedCone: the base radius is not finite",
            )?;
            if value <= 0.0 {
                return Ok(self.retry(
                    ErrorCodeV1::InvalidBaseRadius,
                    FamilyFieldV1::BaseRadius,
                    "TruncatedCone: the base radius must be positive",
                ));
            }
            let Some(base_center) = self.base_center else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::BaseCenter,
                    "TruncatedCone: pick the base centre first",
                ));
            };
            self.base_radius = Some(BaseRadiusIntentV1 {
                radius: value,
                origin: base_center,
            });
            self.stage = StageV1::Height;
            Ok(self.await_current_prompt())
        }

        fn accept_height(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            validate_finite_scalar(
                value,
                self.correlation,
                FamilyFieldV1::Height,
                "TruncatedCone: the height is not finite",
            )?;
            if value.abs() <= ZERO_HEIGHT_EPS {
                return Ok(self.retry(
                    ErrorCodeV1::ZeroHeight,
                    FamilyFieldV1::Height,
                    "TruncatedCone: the height must be nonzero",
                ));
            }
            let Some(base_center) = self.base_center else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::BaseCenter,
                    "TruncatedCone: pick the base centre first",
                ));
            };
            let z = self.frame.z_axis;
            let end_center = [
                base_center[0] + value * z[0],
                base_center[1] + value * z[1],
                base_center[2] + value * z[2],
            ];
            validate_finite_point(
                end_center,
                self.correlation,
                FamilyFieldV1::TopCircleOrigin,
                "TruncatedCone: the top-circle centre is not finite",
            )?;
            let top_origin = TopCircleOriginV1 { center: end_center };
            self.top_circle_origin = Some(top_origin);
            self.signed_height = Some(SignedHeightIntentV1 {
                signed_height: value,
                base_center,
                top_origin,
            });
            self.stage = StageV1::EndRadius;
            Ok(self.await_current_prompt())
        }

        fn accept_end_radius(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            validate_finite_scalar(
                value,
                self.correlation,
                FamilyFieldV1::EndRadius,
                "TruncatedCone: the end radius is not finite",
            )?;
            if value <= 0.0 {
                return Ok(self.retry(
                    ErrorCodeV1::InvalidEndRadius,
                    FamilyFieldV1::EndRadius,
                    "TruncatedCone: the end radius must be positive",
                ));
            }
            let (
                Some(base_center),
                Some(base_radius_intent),
                Some(height_intent),
                Some(top_origin),
            ) = (
                self.base_center,
                self.base_radius,
                self.signed_height,
                self.top_circle_origin,
            )
            else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "TruncatedCone: prior stages are incomplete",
                ));
            };
            let end_radius_intent = EndRadiusIntentV1 {
                radius: value,
                measurement_origin: top_origin,
            };
            self.end_radius = Some(end_radius_intent);
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "TruncatedCone: the service request counter is exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ResolveFrustum,
                },
                request: FamilyServiceRequestV1::ResolveFrustum {
                    base_center,
                    base_radius_intent,
                    height_intent,
                    end_radius_intent,
                    cplane: self.frame,
                },
            };
            request.validate()?;
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::Service {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "TruncatedCone: a service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Enter | ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Solid(value) => {
                    self.solid = value;
                    Ok(self.await_current_prompt())
                }
                ParsedInputV1::ConstructionMode(mode) => Ok(self.construction_refusal(mode)),
                ParsedInputV1::Text(text) => Ok(self.text(&text)),
                ParsedInputV1::Select(_) => Ok(self.select()),
                ParsedInputV1::Point(point) => self.point(point),
                ParsedInputV1::Scalar(value) => self.scalar(value),
                ParsedInputV1::BaseCenter(point) => {
                    if self.stage == StageV1::BaseCenter {
                        self.accept_base_center(point)
                    } else {
                        Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::BaseCenter,
                            "TruncatedCone: the base centre was already given",
                        ))
                    }
                }
                ParsedInputV1::BaseRadius(value) => {
                    if self.stage == StageV1::BaseRadius {
                        self.accept_base_radius(value)
                    } else {
                        Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::BaseRadius,
                            "TruncatedCone: the base radius is not the current prompt",
                        ))
                    }
                }
                ParsedInputV1::Height(value) => {
                    if self.stage == StageV1::Height {
                        self.accept_height(value)
                    } else {
                        Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Height,
                            "TruncatedCone: the height is not the current prompt",
                        ))
                    }
                }
                ParsedInputV1::EndRadius(value) => {
                    if self.stage == StageV1::EndRadius {
                        self.accept_end_radius(value)
                    } else {
                        Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::EndRadius,
                            "TruncatedCone: the end radius is not the current prompt",
                        ))
                    }
                }
            }
        }

        fn point(&mut self, point: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            let field = match self.stage {
                StageV1::BaseCenter => FamilyFieldV1::BaseCenter,
                StageV1::BaseRadius => FamilyFieldV1::BaseRadius,
                StageV1::Height => FamilyFieldV1::Height,
                StageV1::EndRadius => FamilyFieldV1::EndRadius,
                StageV1::Service | StageV1::Closed => unreachable!("handled by feed_parsed"),
            };
            validate_finite_point(
                point,
                self.correlation,
                field,
                "TruncatedCone: the point is not finite",
            )?;
            match self.stage {
                StageV1::BaseCenter => self.accept_base_center(point),
                StageV1::BaseRadius => {
                    let Some(base) = self.base_center else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(self.correlation),
                            FamilyFieldV1::BaseCenter,
                            "TruncatedCone: pick the base centre first",
                        ));
                    };
                    let radius = crate::text::dist(base, point);
                    self.accept_base_radius(radius)
                }
                StageV1::Height => {
                    let Some(base) = self.base_center else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(self.correlation),
                            FamilyFieldV1::BaseCenter,
                            "TruncatedCone: pick the base centre first",
                        ));
                    };
                    let dx = point[0] - base[0];
                    let dy = point[1] - base[1];
                    let dz = point[2] - base[2];
                    if !dx.is_finite() || !dy.is_finite() || !dz.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::Height,
                            "TruncatedCone: the derived height is not finite",
                        ));
                    }
                    let z = self.frame.z_axis;
                    let signed_height = py_sum3([dx * z[0], dy * z[1], dz * z[2]]);
                    self.accept_height(signed_height)
                }
                StageV1::EndRadius => {
                    // Measure exclusively from the resolved top-circle origin, never base_center.
                    let Some(top_origin) = self.top_circle_origin else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(self.correlation),
                            FamilyFieldV1::TopCircleOrigin,
                            "TruncatedCone: resolve height before end radius",
                        ));
                    };
                    let radius = crate::text::dist(top_origin.center, point);
                    self.accept_end_radius(radius)
                }
                StageV1::Service | StageV1::Closed => unreachable!("handled above"),
            }
        }

        fn scalar(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::BaseCenter => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::BaseCenter,
                    "TruncatedCone: a number cannot answer the base centre prompt",
                )),
                StageV1::BaseRadius => self.accept_base_radius(value),
                StageV1::Height => self.accept_height(value),
                StageV1::EndRadius => self.accept_end_radius(value),
                StageV1::Service | StageV1::Closed => unreachable!("handled by feed_parsed"),
            }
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
                    "TruncatedCone: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "TruncatedCone: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "TruncatedCone: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "TruncatedCone: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "TruncatedCone: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "TruncatedCone: the service reply has the wrong kind",
                ));
            }
            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                    if let Some(error_correlation) = refusal.error.correlation {
                        if error_correlation.session_id != self.session_id
                            || error_correlation.document_id != self.document_id
                        {
                            return Err(self.error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "TruncatedCone: the service refusal belongs to another session or document",
                            ));
                        }
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::FrustumResolved {
                    frame,
                    base_radius,
                    height,
                    end_radius,
                    end_center,
                } => {
                    let plan =
                        self.plan(*event, frame, base_radius, height, end_radius, end_center)?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
            }
        }

        fn plan(
            &self,
            correlation: CorrelationV1,
            frame: CPlaneFrameV1,
            base_radius: f64,
            height: f64,
            end_radius: f64,
            end_center: Point3,
        ) -> Result<PlanV1, ErrorV1> {
            if !frame.is_finite()
                || !end_center.iter().all(|v| v.is_finite())
                || !base_radius.is_finite()
                || !height.is_finite()
                || !end_radius.is_finite()
            {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "TruncatedCone: the resolved frustum is not finite",
                ));
            }
            let (
                Some(base_center),
                Some(requested_base),
                Some(requested_height),
                Some(requested_end),
                Some(expected_top),
            ) = (
                self.base_center,
                self.base_radius,
                self.signed_height,
                self.end_radius,
                self.top_circle_origin,
            )
            else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(correlation),
                    FamilyFieldV1::Family,
                    "TruncatedCone: session parameters are incomplete",
                ));
            };
            if frame.origin != base_center
                || frame.x_axis != self.frame.x_axis
                || frame.y_axis != self.frame.y_axis
                || frame.z_axis != self.frame.z_axis
            {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::CPlane,
                    "TruncatedCone: the service changed the frustum placement frame",
                ));
            }
            if base_radius <= 0.0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidBaseRadius,
                    Some(correlation),
                    FamilyFieldV1::BaseRadius,
                    "TruncatedCone: the resolved base radius must be positive",
                ));
            }
            if end_radius <= 0.0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidEndRadius,
                    Some(correlation),
                    FamilyFieldV1::EndRadius,
                    "TruncatedCone: the resolved end radius must be positive",
                ));
            }
            if height.abs() <= ZERO_HEIGHT_EPS {
                return Err(self.error(
                    ErrorCodeV1::ZeroHeight,
                    Some(correlation),
                    FamilyFieldV1::Height,
                    "TruncatedCone: the resolved height must be nonzero",
                ));
            }
            if base_radius != requested_base.radius {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::BaseRadius,
                    "TruncatedCone: the service changed the requested base radius",
                ));
            }
            if height != requested_height.signed_height {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::Height,
                    "TruncatedCone: the service changed the requested height",
                ));
            }
            if end_radius != requested_end.radius {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::EndRadius,
                    "TruncatedCone: the service changed the requested end radius",
                ));
            }
            if end_center != expected_top.center {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::TopCircleOrigin,
                    "TruncatedCone: the service changed the top-circle centre",
                ));
            }
            let producer = if self.solid {
                TruncatedConeProducerV1::ExactClosedFrustum
            } else {
                TruncatedConeProducerV1::ExactOpenConicalSurface
            };
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                expected_operands: Vec::new(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::TruncatedCone {
                    frame,
                    base_radius,
                    height,
                    end_radius,
                    end_center,
                    solid: self.solid,
                    producer,
                },
            };
            plan.validate()?;
            Ok(plan)
        }
    }

    fn py_sum3(values: [f64; 3]) -> f64 {
        let (mut total, mut correction) = (0.0_f64, 0.0_f64);
        for value in values {
            let sum = total + value;
            correction += if total.abs() >= value.abs() {
                (total - sum) + value
            } else {
                (value - sum) + total
            };
            total = sum;
        }
        if correction != 0.0 && correction.is_finite() {
            total + correction
        } else {
            total
        }
    }

    fn parse_solid_text(word: &str, current: bool) -> Option<Result<bool, &'static str>> {
        if word.eq_ignore_ascii_case("Solid") {
            return Some(Ok(!current));
        }
        let (lhs, rhs) = word.split_once('=')?;
        if !lhs.trim().eq_ignore_ascii_case("Solid") {
            return None;
        }
        let val = rhs.trim();
        if val.eq_ignore_ascii_case("Yes")
            || val.eq_ignore_ascii_case("True")
            || val.eq_ignore_ascii_case("On")
            || val == "1"
        {
            Some(Ok(true))
        } else if val.eq_ignore_ascii_case("No")
            || val.eq_ignore_ascii_case("False")
            || val.eq_ignore_ascii_case("Off")
            || val == "0"
        {
            Some(Ok(false))
        } else {
            Some(Err("TruncatedCone: Solid expects Yes or No"))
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
                "TruncatedCone: the correlation identity is nil",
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
                "TruncatedCone: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "TruncatedCone: a component owner identity is nil",
                    false,
                ));
            }
            if component.owner_id != operand.object_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "TruncatedCone: component owner identity must match operand object_id",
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

    fn validate_finite_scalar(
        value: f64,
        correlation: CorrelationV1,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        if !value.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(correlation),
                field,
                diagnostic,
                false,
            ));
        }
        Ok(())
    }

    fn validate_finite_point(
        point: Point3,
        correlation: CorrelationV1,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        if !point.iter().all(|value| value.is_finite()) {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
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
                None,
                FamilyFieldV1::SchemaVersion,
                "TruncatedCone: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "TruncatedCone: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "TruncatedCone: the operand list exceeds the record limit",
        )?;
        for operand in &input.operands {
            validate_operand(operand)?;
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "TruncatedCone: the input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "TruncatedCone: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "TruncatedCone: the construction plane is not finite",
                false,
            ));
        }
        match input.family.operation {
            TruncatedConeOperationV1::TruncatedCone => {}
        }
        if input.family.options.construction != ConstructionModeV1::Default {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedConstruction,
                Some(input.correlation),
                FamilyFieldV1::Construction,
                &format!(
                    "TruncatedCone: the {} option is not implemented yet",
                    input.family.options.construction.name()
                ),
                false,
            ));
        }
        if input.family.base_radius.is_some()
            || input.family.signed_height.is_some()
            || input.family.end_radius.is_some()
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::Family,
                "TruncatedCone: begin requires base_center before radius or height roles",
                false,
            ));
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = event.correlation;
        match &event.value {
            EventValueV1::Parsed(input) => match input {
                ParsedInputV1::Text(text) => {
                    if text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Text,
                            "TruncatedCone: the text exceeds the text limit",
                            false,
                        ));
                    }
                    if text.len() > MAX_PAYLOAD_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Text,
                            "TruncatedCone: the text exceeds the payload limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "TruncatedCone: the selection exceeds the record limit",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::Point(point) | ParsedInputV1::BaseCenter(point) => {
                    validate_finite_point(
                        *point,
                        correlation,
                        FamilyFieldV1::Point,
                        "TruncatedCone: the point is not finite",
                    )?;
                }
                ParsedInputV1::Scalar(value)
                | ParsedInputV1::BaseRadius(value)
                | ParsedInputV1::Height(value)
                | ParsedInputV1::EndRadius(value) => {
                    validate_finite_scalar(
                        *value,
                        correlation,
                        FamilyFieldV1::Scalar,
                        "TruncatedCone: the scalar is not finite",
                    )?;
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Solid(_)
                | ParsedInputV1::ConstructionMode(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "TruncatedCone: unsupported service reply schema version",
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::FrustumResolved {
                        frame,
                        base_radius,
                        height,
                        end_radius,
                        end_center,
                    } => {
                        if !frame.is_finite()
                            || !end_center.iter().all(|v| v.is_finite())
                            || !base_radius.is_finite()
                            || !height.is_finite()
                            || !end_radius.is_finite()
                        {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "TruncatedCone: the resolved frustum is not finite",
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
}
