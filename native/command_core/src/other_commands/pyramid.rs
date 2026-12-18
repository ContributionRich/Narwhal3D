//! Offline Pyramid command-state and request planning (#712).
//!
//! Compatibility source (READ, MEASURED): `narwhal3d/solid_commands.py` `PyramidCmd`
//! (steps `"Center of inscribed pyramid:"` / `"Center of circumscribed pyramid:"`,
//! `"Corner of pyramid:"`, `"End of pyramid:"`; `NumSides` default `5` requiring a
//! whole number `>= 3` and restoring the default on invalid values; `Inscribed` /
//! `Circumscribed` base modes; `Solid` toggle default `true`; unimplemented modes
//! `DirectionConstraint`, `Vertical`, `AroundCurve`, `Star` refused by name;
//! typed-radius lock at the corner prompt that keeps the prompt until a corner
//! pick sets rotation or `Enter` accepts the locked radius at default rotation)
//! and `narwhal3d/bridge.py` `make_pyramid`.
//!
//! This module is a Rust-only V1 library contract. It is not a runtime ABI, a C
//! export, a production command ID, a geometry store or an effect acknowledgement.
//! It never touches Python, a host pointer or a document: parsed scalars/points and
//! exact-service results are owned values supplied by the caller.
//!
//! # State machine
//!
//! `Session::begin` validates the initial snapshot and starts at the base-centre
//! prompt (`StageV1::Center`):
//!
//! ```text
//! Center -> Corner (optional typed-radius lock stays at Corner) -> Height -> Service -> Closed
//! ```
//!
//! At `Corner`, typing a positive radius (`RadiusLock` or `Scalar`) locks
//! `locked_radius` and **remains at `Corner`** with no service request or plan
//! emitted. A subsequent `Enter` (or `CornerOrEnter(None)`) accepts that locked
//! radius at the default rotation (`corner = None`) and advances to `Height`; a
//! subsequent `Point` (or `CornerOrEnter(Some(p))`) keeps the locked radius and
//! records `corner = Some(p)` for rotation, advancing to `Height`. Without a
//! locked radius, `Point` computes `dist(center, p)` and records `corner = Some(p)`,
//! while `Enter` cancels (the base fixed-step rule).
//!
//! At `Height`, a finite non-zero height (`Height`, `Scalar`, or `Point` measured
//! from `center`) transitions to `AwaitService` with `ResolvePyramidBase`. An
//! exactly matching `PyramidBaseResolved` reply emits one immutable `PlanV1`
//! (`Ready`) and closes the session.
//!
//! # OURS choices
//!
//! - The V1 record shapes, correlation/request rules, service correlation matching
//!   and resource limits are this project's contract, not reference-CAD limits.
//! - Non-finite scalar/point/frame payloads — including a derived point distance
//!   that overflows `f64` — are rejected (`Err(NonFinite)`, not retryable) without
//!   advancing the request watermark, so the same `request_id` can be resent
//!   corrected.
//! - Invalid finite values (`radius <= 0.0`, `height == 0.0`, `num_sides < 3` or
//!   non-integer) produce a retryable diagnostic at the current prompt; an invalid
//!   `NumSides` also restores the declared default count (`5` by default),
//!   matching `PyramidCmd.on_option_set`.
//! - `InputV1.frame`, when supplied, must agree with `FamilyInputV1.cplane`; the
//!   family cplane is the construction plane.
//! - `Text` never parses a number or a point here. It only names a declared
//!   option (`Inscribed`, `Circumscribed`, `DirectionConstraint`, `Vertical`,
//!   `AroundCurve`, `Star`); anything else is a retryable refusal. `Select` has
//!   no step in this family.
//! - `Cancel` is accepted at every live stage, including while a service reply
//!   is pending.

pub mod v1 {
    //! The versioned, family-local Pyramid API. Every record that crosses this
    //! API carries `schema_version == 1`; a different version is refused with
    //! `UnsupportedVersion` before it is interpreted.
    //!
    //! Identity fields are opaque, non-nil references. `CorrelationV1` is
    //! caller-supplied and session-local: a nonzero `session_id`, a nonzero
    //! `document_id`, and a `request_id` that starts at 1 and increases by
    //! exactly one per accepted event. A rejected version, identity, revision or
    //! bound changes neither the session nor that watermark.
    //! `ServiceCorrelationV1` additionally binds one outstanding service request by
    //! its local `service_request_id`, `base_revision` and `kind`.

    use crate::protocol::{Descriptor, OptionKind, OptionSpec, StepKind, Value};

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// Default polygon side count, MEASURED from `PyramidCmd.options`.
    pub const DEFAULT_NUM_SIDES: u32 = 5;
    /// OURS: maximum total records across nested operand/result/action/plan lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate text/blob/token payload bytes.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    const ZERO_AXIS_TOLERANCE: f64 = 1e-12;

    /// A world point in model units.
    pub type Point3 = [f64; 3];

    /// A stable 16-byte object identity. The all-zero value is never an identity.
    pub type ObjectIdV1 = [u8; 16];

    /// A stable 16-byte group identity. The all-zero value is never an identity.
    pub type GroupIdV1 = [u8; 16];

    /// A stable 16-byte layer identity. The all-zero value is never an identity.
    pub type LayerIdV1 = [u8; 16];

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

        /// True when all three axis vectors are non-degenerate and linearly independent.
        pub fn has_valid_basis(&self) -> bool {
            let nx = norm(self.x_axis);
            let ny = norm(self.y_axis);
            let nz = norm(self.z_axis);
            if nx <= ZERO_AXIS_TOLERANCE || ny <= ZERO_AXIS_TOLERANCE || nz <= ZERO_AXIS_TOLERANCE {
                return false;
            }
            let det = dot(self.x_axis, cross(self.y_axis, self.z_axis)).abs();
            det > ZERO_AXIS_TOLERANCE * nx * ny * nz
        }
    }

    /// Geometry kind an `ExactRefV1` token denotes.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    /// Authority that produced the exact geometry behind a token.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// Owned, bounded exact-service reference plus its typed facts.
    ///
    /// A token is opaque bounded bytes, never a pointer or display name.
    /// `recipe_valid` is the producing service's fact that the exact recipe
    /// behind the token is valid; an opaque token alone is never assumed exact.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    /// Already-resolved curve facts. No curve solver lives in this module and
    /// Pyramid never consumes these.
    #[derive(Clone, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    impl CurveFrameFactsV1 {
        /// Validate finiteness, non-zero tangent, and operand identity.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if !self
                .point
                .iter()
                .chain(self.tangent.iter())
                .all(|v| v.is_finite())
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::Point,
                    "Pyramid: curve fact point and tangent must be finite",
                    false,
                ));
            }
            if norm(self.tangent) <= ZERO_AXIS_TOLERANCE {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Point,
                    "Pyramid: curve fact tangent must not be zero",
                    false,
                ));
            }
            validate_operand(&self.curve)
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

    /// Typed error alternatives. The last four are Pyramid-family additions.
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
        InvalidNumSides,
        NonPositiveRadius,
        InvalidHeight,
        UnsupportedConstruction,
    }

    /// Which typed field an error concerns. Never a display label.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        Center,
        RadiusLock,
        CornerOrEnter,
        Height,
        NumSides,
        BaseMode,
        Solid,
        Point,
        Scalar,
        CPlane,
        BaseRef,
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

    /// A typed, bounded error. `retryable` means the command can continue at its
    /// current prompt; a rejected event is never retryable.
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
            // Omit structurally nil correlations so every emitted ErrorV1 passes
            // `ErrorV1::validate()` while still preserving code, field, and text.
            let correlation = correlation
                .filter(|c| c.session_id != 0 && c.request_id != 0 && c.document_id != [0; 16]);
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
                    "Pyramid: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "Pyramid: the error diagnostic exceeds the text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// The one operation this family implements. `TruncatedPyramid` is excluded.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PyramidOperationV1 {
        Pyramid,
    }

    impl PyramidOperationV1 {
        /// Canonical command name, MEASURED from `PyramidCmd.name`.
        pub const fn command_name(self) -> &'static str {
            "Pyramid"
        }

        /// Builds the `protocol::Descriptor` for Pyramid so prompts, options,
        /// defaults, and validation reuse the existing protocol descriptor contract.
        pub fn descriptor(self, base_mode: BaseModeV1) -> Descriptor {
            let not_built = |name: &str| OptionSpec {
                name: name.to_owned(),
                kind: OptionKind::Mode,
                default: None,
            };
            Descriptor {
                name: self.command_name().to_owned(),
                steps: vec![
                    (
                        FamilyPromptV1::Center(base_mode).text().to_owned(),
                        StepKind::Point,
                    ),
                    (FamilyPromptV1::Corner.text().to_owned(), StepKind::Distance),
                    (FamilyPromptV1::Height.text().to_owned(), StepKind::Distance),
                ],
                variable_points: false,
                options: vec![
                    OptionSpec {
                        name: "NumSides".to_owned(),
                        kind: OptionKind::NumberValue,
                        default: Some(Value::Number(f64::from(DEFAULT_NUM_SIDES))),
                    },
                    OptionSpec {
                        name: "Inscribed".to_owned(),
                        kind: OptionKind::Mode,
                        default: None,
                    },
                    OptionSpec {
                        name: "Circumscribed".to_owned(),
                        kind: OptionKind::Mode,
                        default: None,
                    },
                    OptionSpec {
                        name: "Solid".to_owned(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(true)),
                    },
                    not_built("DirectionConstraint"),
                    not_built("Vertical"),
                    not_built("AroundCurve"),
                    not_built("Star"),
                ],
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Base polygon placement mode (`Inscribed` puts corners on the radius circle;
    /// `Circumscribed` puts side midpoints on the radius circle).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum BaseModeV1 {
        Inscribed,
        Circumscribed,
    }

    impl BaseModeV1 {
        /// Whether corners lie on the circle (`true` for `Inscribed`).
        pub const fn is_inscribed(self) -> bool {
            matches!(self, Self::Inscribed)
        }

        /// Canonical option name.
        pub const fn name(self) -> &'static str {
            match self {
                Self::Inscribed => "Inscribed",
                Self::Circumscribed => "Circumscribed",
            }
        }
    }

    /// Declared family defaults. `num_sides` defaults to `5` and must be `>= 3`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct PyramidDefaultsV1 {
        pub num_sides: u32,
    }

    impl Default for PyramidDefaultsV1 {
        fn default() -> Self {
            Self {
                num_sides: DEFAULT_NUM_SIDES,
            }
        }
    }

    /// Declared family options.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct PyramidOptionsV1 {
        pub base_mode: BaseModeV1,
        pub solid: bool,
    }

    impl Default for PyramidOptionsV1 {
        fn default() -> Self {
            Self {
                base_mode: BaseModeV1::Inscribed,
                solid: true,
            }
        }
    }

    /// The family half of the initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: PyramidOperationV1,
        pub cplane: CPlaneFrameV1,
        pub defaults: PyramidDefaultsV1,
        pub options: PyramidOptionsV1,
    }

    /// The complete initial snapshot. It is validated before a session exists.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Declared options that refuse by name (`"not implemented yet"`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum UnsupportedOptionV1 {
        DirectionConstraint,
        Vertical,
        AroundCurve,
        Star,
    }

    impl UnsupportedOptionV1 {
        pub const fn name(self) -> &'static str {
            match self {
                Self::DirectionConstraint => "DirectionConstraint",
                Self::Vertical => "Vertical",
                Self::AroundCurve => "AroundCurve",
                Self::Star => "Star",
            }
        }
    }

    /// A parsed answer or family option/action change. `Text` is never re-parsed
    /// as a number or a point.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        NumSides(f64),
        BaseMode(BaseModeV1),
        Solid(bool),
        Center(Point3),
        RadiusLock(f64),
        CornerOrEnter(Option<Point3>),
        Height(f64),
        UnsupportedOption(UnsupportedOptionV1),
    }

    /// A typed service refusal. Its error is validated before it is accepted.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// The service request for this family.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        /// Ask the existing polygon/frame service to resolve the base frame and
        /// exact base reference for the pyramid's center, optional rotation corner,
        /// resolved/locked radius, side count, base mode, and CPlane.
        ResolvePyramidBase {
            center: Point3,
            corner: Option<Point3>,
            locked_radius: f64,
            num_sides: u32,
            base_mode: BaseModeV1,
            cplane: CPlaneFrameV1,
        },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolvePyramidBase { .. } => FamilyServiceKindV1::ResolvePyramidBase,
            }
        }
    }

    /// The service result for this family.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        PyramidBaseResolved {
            frame: CPlaneFrameV1,
            base_ref: ExactRefV1,
        },
        NamedRefusal(NamedRefusal),
    }

    /// Which service a correlation names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolvePyramidBase,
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

    /// A bounded service request. Its correlation must be echoed exactly.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// A bounded service reply.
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

    /// Declared source-compatible session actions. Pyramid declares none.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

    /// The prompt an `AwaitInput` step is waiting on.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        Center(BaseModeV1),
        Corner,
        Height,
    }

    impl FamilyPromptV1 {
        /// The source-compatible prompt label.
        pub const fn text(self) -> &'static str {
            match self {
                Self::Center(BaseModeV1::Inscribed) => "Center of inscribed pyramid:",
                Self::Center(BaseModeV1::Circumscribed) => "Center of circumscribed pyramid:",
                Self::Corner => "Corner of pyramid:",
                Self::Height => "End of pyramid:",
            }
        }
    }

    /// Why an accepted event produced no change. Pyramid never produces one.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// The typed outcome of one step.
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)] // the V1 contract fixes these records by value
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

    /// The Undo intent of a plan. Pyramid creates one object in the existing record.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// How the planned exact pyramid is produced.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PyramidProducerV1 {
        ExactPyramid,
    }

    /// Operation-specific plan data.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Pyramid {
            center: Point3,
            frame: CPlaneFrameV1,
            base_ref: ExactRefV1,
            radius: f64,
            num_sides: u32,
            base_mode: BaseModeV1,
            height: f64,
            solid: bool,
            producer: PyramidProducerV1,
        },
    }

    /// An immutable intent. It carries no allocated production ID and is not a
    /// publication or a new Undo owner.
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
        /// Structural, version, identity, bound and family invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "Pyramid: unsupported plan schema version",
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
                    "Pyramid: the plan record count overflows",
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
                        "Pyramid: the plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Pyramid: the plan exceeds the record limit",
                    false,
                ));
            }
            let output_instances = 1usize;
            if output_instances > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Pyramid: the plan exceeds the output-instance limit",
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
                        "Pyramid: a consumed object identity is nil",
                        false,
                    ));
                }
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "Pyramid: consume_ids must be empty",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::HistoryIntent,
                    "Pyramid: plan history_intent must be ExistingSingleRecordOnApply",
                    false,
                ));
            }
            match &self.family {
                FamilyPlanV1::Pyramid {
                    center,
                    frame,
                    base_ref,
                    radius,
                    num_sides,
                    base_mode: _,
                    height,
                    solid: _,
                    producer: _,
                } => {
                    if !center.iter().all(|v| v.is_finite())
                        || !frame.is_finite()
                        || !radius.is_finite()
                        || !height.is_finite()
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Plan,
                            "Pyramid: the plan contains a non-finite value",
                            false,
                        ));
                    }
                    if !frame.has_valid_basis() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedConstruction,
                            correlation,
                            FamilyFieldV1::CPlane,
                            "Pyramid: the plan frame has a degenerate or dependent basis",
                            false,
                        ));
                    }
                    if (*num_sides as usize) > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::NumSides,
                            "Pyramid: NumSides exceeds the record limit",
                            false,
                        ));
                    }
                    if *num_sides < 3 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidNumSides,
                            correlation,
                            FamilyFieldV1::NumSides,
                            "Pyramid: NumSides must be a whole number >= 3",
                            false,
                        ));
                    }
                    if *radius <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonPositiveRadius,
                            correlation,
                            FamilyFieldV1::RadiusLock,
                            "Pyramid: the radius must be positive",
                            false,
                        ));
                    }
                    if *height == 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidHeight,
                            correlation,
                            FamilyFieldV1::Height,
                            "Pyramid: the height must be non-zero",
                            false,
                        ));
                    }
                    validate_base_ref(base_ref, correlation, ErrorCodeV1::UnsupportedConstruction)?;
                }
            }
            Ok(())
        }
    }

    fn dot(a: Point3, b: Point3) -> f64 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    fn cross(a: Point3, b: Point3) -> Point3 {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    }

    fn norm(v: Point3) -> f64 {
        dot(v, v).sqrt()
    }

    fn authority_supports_base(authority: ExactAuthorityV1, geometry_kind: GeometryKindV1) -> bool {
        match authority {
            ExactAuthorityV1::OcctMasterWithRecipe | ExactAuthorityV1::ExactNurbsWithRecipe => {
                matches!(
                    geometry_kind,
                    GeometryKindV1::Curve | GeometryKindV1::Surface
                )
            }
            ExactAuthorityV1::ExactPlanarWithRecipe => geometry_kind == GeometryKindV1::Surface,
        }
    }

    fn validate_base_ref(
        base_ref: &ExactRefV1,
        correlation: Option<CorrelationV1>,
        invalid_code: ErrorCodeV1,
    ) -> Result<(), ErrorV1> {
        if base_ref.token.len() > MAX_PAYLOAD_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::BaseRef,
                "Pyramid: the base reference token exceeds the payload limit",
                false,
            ));
        }
        if base_ref.token.is_empty() {
            return Err(ErrorV1::new(
                invalid_code,
                correlation,
                FamilyFieldV1::BaseRef,
                "Pyramid: the base exact reference token must not be empty",
                false,
            ));
        }
        if !matches!(
            base_ref.geometry_kind,
            GeometryKindV1::Curve | GeometryKindV1::Surface
        ) {
            return Err(ErrorV1::new(
                invalid_code,
                correlation,
                FamilyFieldV1::BaseRef,
                "Pyramid: the base exact reference must be a curve or planar surface",
                false,
            ));
        }
        if !authority_supports_base(base_ref.authority, base_ref.geometry_kind) {
            return Err(ErrorV1::new(
                invalid_code,
                correlation,
                FamilyFieldV1::BaseRef,
                "Pyramid: the exact authority does not support this base geometry kind",
                false,
            ));
        }
        if !base_ref.recipe_valid {
            return Err(ErrorV1::new(
                invalid_code,
                correlation,
                FamilyFieldV1::BaseRef,
                "Pyramid: the base exact reference has no valid recipe",
                false,
            ));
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
                "Pyramid: the correlation identity is nil",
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
                "Pyramid: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "Pyramid: a component owner identity is nil",
                    false,
                ));
            }
            if component.owner_id != operand.object_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "Pyramid: a component owner identity must match its operand object",
                    false,
                ));
            }
        }
        Ok(())
    }

    /// Count one operand record plus its optional nested component record.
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

    /// Where the session is in the source command flow.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        Center,
        Corner,
        Height,
        Service,
        Closed,
    }

    /// One independent Pyramid session. It owns its counters, options, and
    /// answers; sessions share no mutable state.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        cplane: CPlaneFrameV1,
        default_num_sides: u32,
        num_sides: u32,
        base_mode: BaseModeV1,
        solid: bool,
        center: Option<Point3>,
        locked_radius: Option<f64>,
        corner: Option<Point3>,
        radius: Option<f64>,
        height: Option<f64>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate the complete initial snapshot, then start at the centre
        /// prompt. A refused snapshot creates no session.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let base_mode = input.family.options.base_mode;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                cplane: input.family.cplane,
                default_num_sides: input.family.defaults.num_sides,
                num_sides: input.family.defaults.num_sides,
                base_mode,
                solid: input.family.options.solid,
                center: None,
                locked_radius: None,
                corner: None,
                radius: None,
                height: None,
                stage: StageV1::Center,
                pending: None,
                next_service_id: 1,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::Center(base_mode),
                    diagnostic: None,
                    actions: Vec::new(),
                },
            };
            Ok((session, step))
        }

        /// The prompt the session is waiting on, if any.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::Center => Some(FamilyPromptV1::Center(self.base_mode)),
                StageV1::Corner => Some(FamilyPromptV1::Corner),
                StageV1::Height => Some(FamilyPromptV1::Height),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// True once the session can no longer advance.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// The outstanding service request, if the session is waiting on one.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// The last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Current base placement mode (`Inscribed` or `Circumscribed`).
        pub fn base_mode(&self) -> BaseModeV1 {
            self.base_mode
        }

        /// Current polygon side count.
        pub fn num_sides(&self) -> u32 {
            self.num_sides
        }

        /// Current `Solid` toggle value.
        pub fn solid(&self) -> bool {
            self.solid
        }

        /// Currently locked corner radius, if one has been typed at `Corner`.
        pub fn locked_radius(&self) -> Option<f64> {
            self.locked_radius
        }

        /// Accepted base centre, if given.
        pub fn center(&self) -> Option<Point3> {
            self.center
        }

        /// Accepted rotation corner point, if given.
        pub fn corner(&self) -> Option<Point3> {
            self.corner
        }

        /// Accepted base radius, if the corner step has completed.
        pub fn radius(&self) -> Option<f64> {
            self.radius
        }

        /// Accepted pyramid height, if given.
        pub fn height(&self) -> Option<f64> {
            self.height
        }

        /// Progress the session by one event. On `Err` the session is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "Pyramid: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Pyramid: unsupported event schema version",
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

        fn stay_outcome(&self) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(prompt) = self.prompt() else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Pyramid: the session is not waiting at an input prompt",
                ));
            };
            Ok(StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: None,
                actions: Vec::new(),
            })
        }

        fn retry(
            &self,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(prompt) = self.prompt() else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Pyramid: a retry only happens at an input prompt",
                ));
            };
            Ok(StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: Vec::new(),
            })
        }

        fn admit(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "Pyramid: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "Pyramid: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Pyramid: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Pyramid: the request was already accepted",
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
                    "Pyramid: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn option_refusal(&self, option: UnsupportedOptionV1) -> StepOutcomeV1 {
            StepOutcomeV1::Refused {
                error: ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::Option,
                    &format!(
                        "Pyramid: the {} option is not implemented yet",
                        option.name()
                    ),
                    false,
                ),
                terminal: false,
            }
        }

        fn set_num_sides(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            if !value.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::NumSides,
                    "Pyramid: NumSides is not finite",
                ));
            }
            if value > MAX_RECORDS as f64 {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::NumSides,
                    "Pyramid: NumSides exceeds the record limit",
                ));
            }
            // Match `PyramidCmd.on_option_set`: invalid finite values restore the
            // declared default count and refuse retryably at the current prompt.
            if value < 3.0 || value.fract() != 0.0 {
                self.num_sides = self.default_num_sides;
                return self.retry(
                    ErrorCodeV1::InvalidNumSides,
                    FamilyFieldV1::NumSides,
                    "Pyramid: NumSides must be a whole number >= 3",
                );
            }
            self.num_sides = value as u32;
            self.stay_outcome()
        }

        fn set_base_mode(&mut self, mode: BaseModeV1) -> Result<StepOutcomeV1, ErrorV1> {
            self.base_mode = mode;
            self.stay_outcome()
        }

        fn set_solid(&mut self, solid: bool) -> Result<StepOutcomeV1, ErrorV1> {
            self.solid = solid;
            self.stay_outcome()
        }

        fn text(&mut self, text: &str) -> Result<StepOutcomeV1, ErrorV1> {
            let word = text.trim();
            if word.eq_ignore_ascii_case("Inscribed") {
                return self.set_base_mode(BaseModeV1::Inscribed);
            }
            if word.eq_ignore_ascii_case("Circumscribed") {
                return self.set_base_mode(BaseModeV1::Circumscribed);
            }
            if word.eq_ignore_ascii_case("DirectionConstraint") {
                return Ok(self.option_refusal(UnsupportedOptionV1::DirectionConstraint));
            }
            if word.eq_ignore_ascii_case("Vertical") {
                return Ok(self.option_refusal(UnsupportedOptionV1::Vertical));
            }
            if word.eq_ignore_ascii_case("AroundCurve") {
                return Ok(self.option_refusal(UnsupportedOptionV1::AroundCurve));
            }
            if word.eq_ignore_ascii_case("Star") {
                return Ok(self.option_refusal(UnsupportedOptionV1::Star));
            }
            self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "Pyramid: text input is not supported at this prompt",
            )
        }

        fn select(&self) -> Result<StepOutcomeV1, ErrorV1> {
            self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Selection,
                "Pyramid: there is no selection step",
            )
        }

        fn lock_radius(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            if !value.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::RadiusLock,
                    "Pyramid: the radius is not finite",
                ));
            }
            if value <= 0.0 {
                return self.retry(
                    ErrorCodeV1::NonPositiveRadius,
                    FamilyFieldV1::RadiusLock,
                    "Pyramid: the radius must be positive",
                );
            }
            // Typed-radius lock: stay at Corner until a point pick sets rotation
            // or Enter accepts the locked radius at default rotation.
            self.locked_radius = Some(value);
            self.stay_outcome()
        }

        fn accept_corner_or_enter(
            &mut self,
            corner: Option<Point3>,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(center) = self.center else {
                return self.retry(
                    ErrorCodeV1::OutOfOrderRequest,
                    FamilyFieldV1::Center,
                    "Pyramid: pick the base centre first",
                );
            };
            match corner {
                None => {
                    let Some(locked) = self.locked_radius else {
                        return Ok(StepOutcomeV1::Cancelled);
                    };
                    self.corner = None;
                    self.radius = Some(locked);
                    self.stage = StageV1::Height;
                    self.stay_outcome()
                }
                Some(point) => {
                    if !point.iter().all(|v| v.is_finite()) {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::CornerOrEnter,
                            "Pyramid: the corner point is not finite",
                        ));
                    }
                    if let Some(locked) = self.locked_radius {
                        // With a locked radius, the point pick sets only the rotation
                        // and keeps the locked radius unchanged.
                        self.corner = Some(point);
                        self.radius = Some(locked);
                        self.stage = StageV1::Height;
                        return self.stay_outcome();
                    }
                    let distance = crate::text::dist(center, point);
                    if !distance.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::CornerOrEnter,
                            "Pyramid: the derived radius is not finite",
                        ));
                    }
                    if distance <= 0.0 {
                        return self.retry(
                            ErrorCodeV1::NonPositiveRadius,
                            FamilyFieldV1::CornerOrEnter,
                            "Pyramid: the radius must be positive",
                        );
                    }
                    self.corner = Some(point);
                    self.radius = Some(distance);
                    self.stage = StageV1::Height;
                    self.stay_outcome()
                }
            }
        }

        fn accept_height(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            if !value.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Height,
                    "Pyramid: the height is not finite",
                ));
            }
            if value == 0.0 {
                return self.retry(
                    ErrorCodeV1::InvalidHeight,
                    FamilyFieldV1::Height,
                    "Pyramid: the height must be non-zero",
                );
            }
            let (Some(center), Some(radius)) = (self.center, self.radius) else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Pyramid: the base stages are incomplete",
                ));
            };
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "Pyramid: the service request counter is exhausted",
                )
            })?;
            self.height = Some(value);
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ResolvePyramidBase,
                },
                request: FamilyServiceRequestV1::ResolvePyramidBase {
                    center,
                    corner: self.corner,
                    locked_radius: radius,
                    num_sides: self.num_sides,
                    base_mode: self.base_mode,
                    cplane: self.cplane,
                },
            };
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
                        "Pyramid: a service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => {
                    if self.stage == StageV1::Corner && self.locked_radius.is_some() {
                        self.accept_corner_or_enter(None)
                    } else {
                        Ok(StepOutcomeV1::Cancelled)
                    }
                }
                ParsedInputV1::NumSides(value) => self.set_num_sides(value),
                ParsedInputV1::BaseMode(mode) => self.set_base_mode(mode),
                ParsedInputV1::Solid(solid) => self.set_solid(solid),
                ParsedInputV1::UnsupportedOption(option) => Ok(self.option_refusal(option)),
                ParsedInputV1::Text(text) => self.text(&text),
                ParsedInputV1::Select(_) => self.select(),
                ParsedInputV1::Point(point) => self.point(point),
                ParsedInputV1::Scalar(value) => self.scalar(value),
                ParsedInputV1::Center(point) => {
                    if self.stage == StageV1::Center {
                        self.point(point)
                    } else {
                        self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Center,
                            "Pyramid: the base centre was already given",
                        )
                    }
                }
                ParsedInputV1::RadiusLock(value) => {
                    if self.stage == StageV1::Corner {
                        self.lock_radius(value)
                    } else {
                        self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::RadiusLock,
                            "Pyramid: radius lock is only active at the corner prompt",
                        )
                    }
                }
                ParsedInputV1::CornerOrEnter(corner) => {
                    if self.stage == StageV1::Corner {
                        self.accept_corner_or_enter(corner)
                    } else {
                        self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::CornerOrEnter,
                            "Pyramid: corner input is only active at the corner prompt",
                        )
                    }
                }
                ParsedInputV1::Height(value) => {
                    if self.stage == StageV1::Height {
                        self.accept_height(value)
                    } else {
                        self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Height,
                            "Pyramid: the height is not the current prompt",
                        )
                    }
                }
            }
        }

        fn point(&mut self, point: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            if !point.iter().all(|v| v.is_finite()) {
                let field = match self.stage {
                    StageV1::Center => FamilyFieldV1::Center,
                    StageV1::Corner => FamilyFieldV1::CornerOrEnter,
                    StageV1::Height => FamilyFieldV1::Height,
                    StageV1::Service | StageV1::Closed => FamilyFieldV1::Point,
                };
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    field,
                    "Pyramid: the point is not finite",
                ));
            }
            match self.stage {
                StageV1::Center => {
                    self.center = Some(point);
                    self.stage = StageV1::Corner;
                    self.stay_outcome()
                }
                StageV1::Corner => self.accept_corner_or_enter(Some(point)),
                StageV1::Height => {
                    let Some(center) = self.center else {
                        return self.retry(
                            ErrorCodeV1::OutOfOrderRequest,
                            FamilyFieldV1::Center,
                            "Pyramid: pick the base centre first",
                        );
                    };
                    let distance = crate::text::dist(center, point);
                    if !distance.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::Height,
                            "Pyramid: the derived height is not finite",
                        ));
                    }
                    self.accept_height(distance)
                }
                StageV1::Service | StageV1::Closed => Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Point,
                    "Pyramid: the session is not accepting points",
                )),
            }
        }

        fn scalar(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::Center => self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Center,
                    "Pyramid: a number cannot answer the base centre prompt",
                ),
                StageV1::Corner => self.lock_radius(value),
                StageV1::Height => self.accept_height(value),
                StageV1::Service | StageV1::Closed => Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Scalar,
                    "Pyramid: the session is not accepting scalars",
                )),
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
                    "Pyramid: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "Pyramid: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "Pyramid: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "Pyramid: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "Pyramid: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "Pyramid: the service reply has the wrong kind",
                ));
            }
            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                    if refusal.error.retryable {
                        return Err(self.error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            "Pyramid: a terminal service refusal must not be retryable",
                        ));
                    }
                    if let Some(error_correlation) = refusal.error.correlation {
                        if error_correlation.session_id != self.session_id
                            || error_correlation.document_id != self.document_id
                        {
                            return Err(self.error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "Pyramid: the service refusal belongs to another session or document",
                            ));
                        }
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::PyramidBaseResolved { frame, base_ref } => {
                    let plan = self.plan(*event, frame, base_ref)?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
            }
        }

        fn plan(
            &self,
            correlation: CorrelationV1,
            frame: CPlaneFrameV1,
            base_ref: ExactRefV1,
        ) -> Result<PlanV1, ErrorV1> {
            let (Some(center), Some(radius), Some(height)) =
                (self.center, self.radius, self.height)
            else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(correlation),
                    FamilyFieldV1::Family,
                    "Pyramid: the session answers are incomplete",
                ));
            };
            if !frame.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::CPlane,
                    "Pyramid: the resolved frame is not finite",
                ));
            }
            if !frame.has_valid_basis() {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedConstruction,
                    Some(correlation),
                    FamilyFieldV1::CPlane,
                    "Pyramid: the resolved frame has a degenerate or dependent basis",
                ));
            }
            validate_base_ref(&base_ref, Some(correlation), ErrorCodeV1::ReplyMismatch)?;
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                expected_operands: Vec::new(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::Pyramid {
                    center,
                    frame,
                    base_ref,
                    radius,
                    num_sides: self.num_sides,
                    base_mode: self.base_mode,
                    height,
                    solid: self.solid,
                    producer: PyramidProducerV1::ExactPyramid,
                },
            };
            plan.validate()?;
            Ok(plan)
        }
    }

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "Pyramid: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "Pyramid: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "Pyramid: the operand list exceeds the record limit",
        )?;
        for operand in &input.operands {
            validate_operand(operand)?;
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "Pyramid: the construction plane is not finite",
                false,
            ));
        }
        if !input.family.cplane.has_valid_basis() {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedConstruction,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "Pyramid: the construction plane has a degenerate or dependent basis",
                false,
            ));
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Pyramid: the input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Pyramid: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        if (input.family.defaults.num_sides as usize) > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::NumSides,
                "Pyramid: NumSides exceeds the record limit",
                false,
            ));
        }
        if input.family.defaults.num_sides < 3 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidNumSides,
                Some(input.correlation),
                FamilyFieldV1::NumSides,
                "Pyramid: NumSides must be a whole number >= 3",
                false,
            ));
        }
        match input.family.operation {
            PyramidOperationV1::Pyramid => {}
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
                            "Pyramid: the text exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "Pyramid: the selection exceeds the record limit",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::Point(point) => validate_finite_point(
                    *point,
                    correlation,
                    FamilyFieldV1::Point,
                    "Pyramid: the point is not finite",
                )?,
                ParsedInputV1::Scalar(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::Scalar,
                    "Pyramid: the scalar is not finite",
                )?,
                ParsedInputV1::NumSides(value) => {
                    validate_finite_scalar(
                        *value,
                        correlation,
                        FamilyFieldV1::NumSides,
                        "Pyramid: NumSides is not finite",
                    )?;
                    if *value > MAX_RECORDS as f64 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::NumSides,
                            "Pyramid: NumSides exceeds the record limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Center(point) => validate_finite_point(
                    *point,
                    correlation,
                    FamilyFieldV1::Center,
                    "Pyramid: the base centre is not finite",
                )?,
                ParsedInputV1::RadiusLock(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::RadiusLock,
                    "Pyramid: the radius is not finite",
                )?,
                ParsedInputV1::CornerOrEnter(Some(point)) => validate_finite_point(
                    *point,
                    correlation,
                    FamilyFieldV1::CornerOrEnter,
                    "Pyramid: the corner point is not finite",
                )?,
                ParsedInputV1::Height(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::Height,
                    "Pyramid: the height is not finite",
                )?,
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::BaseMode(_)
                | ParsedInputV1::Solid(_)
                | ParsedInputV1::CornerOrEnter(None)
                | ParsedInputV1::UnsupportedOption(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "Pyramid: unsupported service reply schema version",
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::PyramidBaseResolved { frame, base_ref } => {
                        if !frame.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(correlation),
                                FamilyFieldV1::CPlane,
                                "Pyramid: the resolved frame is not finite",
                                false,
                            ));
                        }
                        if base_ref.token.len() > MAX_PAYLOAD_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                Some(correlation),
                                FamilyFieldV1::BaseRef,
                                "Pyramid: the base reference token exceeds the payload limit",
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
