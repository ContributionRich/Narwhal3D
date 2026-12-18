//! Offline Torus command-state and request planning (#708).
//!
//! Compatibility source (READ, MEASURED): `narwhal3d/solid_commands.py` `TorusCmd`
//! (steps `"Center of torus:"`, `"Radius:"`, `"Second radius:"`; declared
//! unimplemented options `Vertical`, `AroundCurve`, `2Point`, `3Point`,
//! `Tangent`, `FitPoints`, `Diameter`, `DirectionConstraint`, and
//! `FixInnerDimension`) and `narwhal3d/bridge.py` `make_torus` (the exact
//! service builds one toroidal analytic face with `0 < minor < major`).
//!
//! This module is a Rust-only V1 library contract. It is not a runtime ABI, a C
//! export, a production command ID, a geometry store, or an effect
//! acknowledgement. It never touches Python, a host pointer, or a document:
//! parsed scalar/point answers and exact-service results are owned values
//! supplied by the caller.
//!
//! # State machine
//!
//! `Session::begin` validates the initial snapshot, freezes the construction
//! plane frame, and asks for the torus centre. Each accepted `Session::feed`
//! advances one stage:
//!
//! ```text
//! Center -> MajorRadius -> MinorRadius -> AwaitService (ResolveTorusRadii) -> Ready
//! ```
//!
//! The two radius prompts keep distinct roles (`RadiusRoleV1::Major` for the
//! first `"Radius:"` prompt and `RadiusRoleV1::Minor` for the second
//! `"Second radius:"` prompt). Second-circle pick-distance math is NOT
//! reimplemented here: the session emits `ResolveTorusRadii { center,
//! major_intent, minor_intent, cplane }` and validates `TorusResolved {
//! center, major, minor, frame }` or `NamedRefusal` from the existing service.
//!
//! # OURS choices
//!
//! - The V1 record shapes, correlation/request rules, service correlation
//!   matching, and resource limits are this project's contract, not
//!   reference-CAD limits.
//! - A non-positive scalar radius is re-prompted at its own radius stage
//!   (`InvalidMajorRadius` / `InvalidMinorRadius`, retryable). A non-finite
//!   scalar, point, or frame payload is a malformed envelope rejected
//!   (`NonFinite`, not retryable) without advancing the request watermark so the
//!   caller can resend a corrected event at the same `request_id`.
//! - When `ResolveTorusRadii` returns a retryable `NamedRefusal` (failed radius
//!   resolution), the minor prompt remains active with no minor value consumed
//!   and no pending service request. Non-retryable `NamedRefusal` is terminal.
//! - `InputV1.frame`, when supplied, must match `FamilyInputV1.cplane`; the
//!   captured frame is frozen for the life of the session.
//! - Declared construction modes (`Vertical`, `AroundCurve`, `2Point`, `3Point`,
//!   `Tangent`, `FitPoints`, `DirectionConstraint`) refuse with
//!   `UnsupportedConstruction`; `Diameter` and `FixInnerDimension` refuse with
//!   `UnsupportedRoute`. All declared options preserve non-terminal refusal at
//!   the active prompt (`"Torus: the <name> option is not implemented yet"`).
//! - `Text` never parses a number or point; it only resolves declared options
//!   via `protocol::Descriptor` / `Protocol::match_mode_option`. `Select` has
//!   no step in this family.
//! - `Enter` on any fixed prompt cancels, as in the base protocol. `Cancel`
//!   closes the session at every live stage, including while awaiting service.

pub mod v1 {
    //! The versioned, family-local Torus API. Every record crossing this API
    //! carries `schema_version == 1`; any other version is rejected with
    //! `UnsupportedVersion` before interpretation.
    //!
    //! Identity fields are opaque, non-nil references. `CorrelationV1` is
    //! caller-supplied and session-local: a nonzero `session_id`, a nonzero
    //! `document_id`, and a `request_id` starting at `1` and increasing by `1`
    //! per accepted event. Rejected envelopes change neither state nor the
    //! accepted-request watermark.

    use crate::protocol::{CPlane, Descriptor, OptionKind, OptionSpec, Protocol, StepKind};
    use crate::text;
    use std::sync::Arc;

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/component/plan lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate text/blob/token payload bytes.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    const FRAME_TOL: f64 = 1e-5;

    /// A world point in model units.
    pub type Point3 = [f64; 3];

    /// A stable 16-byte object identity. All-zero is never valid.
    pub type ObjectIdV1 = [u8; 16];

    /// A stable 16-byte group identity. All-zero is never valid.
    pub type GroupIdV1 = [u8; 16];

    /// A stable 16-byte layer identity. All-zero is never valid.
    pub type LayerIdV1 = [u8; 16];

    /// Sub-object kind on an operand reference.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Typed sub-object reference preserving owner identity, kind, occurrence,
    /// and revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Object (or sub-object) reference at an exact revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane frame facts validated by existing frame
    /// services.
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

        /// True when all origin and axis coordinates are finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }

        /// True when all coordinates are finite and `(x_axis, y_axis, z_axis)`
        /// forms an orthonormal right-handed basis (`z_axis == x_axis x y_axis`).
        pub fn is_valid(&self) -> bool {
            if !self.is_finite() {
                return false;
            }
            let lx = dot_vec(self.x_axis, self.x_axis);
            let ly = dot_vec(self.y_axis, self.y_axis);
            let lz = dot_vec(self.z_axis, self.z_axis);
            let cross = cross_vec(self.x_axis, self.y_axis);
            let dz = [
                cross[0] - self.z_axis[0],
                cross[1] - self.z_axis[1],
                cross[2] - self.z_axis[2],
            ];
            (lx - 1.0).abs() <= FRAME_TOL
                && (ly - 1.0).abs() <= FRAME_TOL
                && (lz - 1.0).abs() <= FRAME_TOL
                && dot_vec(self.x_axis, self.y_axis).abs() <= FRAME_TOL
                && dot_vec(self.x_axis, self.z_axis).abs() <= FRAME_TOL
                && dot_vec(self.y_axis, self.z_axis).abs() <= FRAME_TOL
                && dot_vec(dz, dz) <= FRAME_TOL * FRAME_TOL
        }

        /// Convert to the shared generic-protocol `CPlane` representation.
        pub fn to_cplane(self) -> CPlane {
            CPlane {
                origin: self.origin,
                x: self.x_axis,
                y: self.y_axis,
                z: self.z_axis,
            }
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

    /// Typed error codes, including Torus-family additions.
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
        InvalidMajorRadius,
        InvalidMinorRadius,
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
        Center,
        MajorRadius,
        MinorRadius,
        Point,
        Scalar,
        CPlane,
        Construction,
        Option,
        Operand,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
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
            // Do not attach a nil correlation to an emitted error record so
            // every returned ErrorV1 passes `ErrorV1::validate()`.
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

        /// Validate schema version, diagnostic byte budget, and optional identity.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "Torus: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "Torus: the error diagnostic exceeds the text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// The command operation this family implements.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TorusOperationV1 {
        Torus,
    }

    impl TorusOperationV1 {
        /// Build the source-compatible `protocol::Descriptor` for `TorusCmd`
        /// (`Center of torus:`, `Radius:`, `Second radius:`, plus all nine
        /// declared unimplemented mode options).
        pub fn descriptor(self) -> Descriptor {
            let mode = |name: &str| OptionSpec {
                name: name.to_owned(),
                kind: OptionKind::Mode,
                default: None,
            };
            Descriptor {
                name: "Torus".to_owned(),
                steps: vec![
                    (FamilyPromptV1::Center.text().to_owned(), StepKind::Point),
                    (
                        FamilyPromptV1::MajorRadius.text().to_owned(),
                        StepKind::Distance,
                    ),
                    (
                        FamilyPromptV1::MinorRadius.text().to_owned(),
                        StepKind::Distance,
                    ),
                ],
                variable_points: false,
                options: TorusOptionV1::ALL
                    .iter()
                    .map(|opt| mode(opt.name()))
                    .collect(),
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Supported construction modes in V1. Only `Default` is implemented.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ConstructionModeV1 {
        Default,
    }

    /// Family options admitted at `Session::begin`. `FixInnerDimension` has no
    /// support here and is refused via `UnsupportedMode` / `Text`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct TorusOptionsV1 {
        pub construction: ConstructionModeV1,
    }

    impl Default for TorusOptionsV1 {
        fn default() -> Self {
            Self {
                construction: ConstructionModeV1::Default,
            }
        }
    }

    /// Explicit role tag distinguishing the first (major) radius from the
    /// cross-section (minor) radius.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum RadiusRoleV1 {
        Major,
        Minor,
    }

    /// Family-specific initial configuration.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: TorusOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: TorusOptionsV1,
    }

    /// Complete initial snapshot validated before constructing a `Session`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Declared `TorusCmd` options that remain unimplemented in this slice.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TorusOptionV1 {
        Vertical,
        AroundCurve,
        TwoPoint,
        ThreePoint,
        Tangent,
        FitPoints,
        Diameter,
        DirectionConstraint,
        FixInnerDimension,
    }

    impl TorusOptionV1 {
        /// Every declared option in `TorusCmd.options` order.
        pub const ALL: [Self; 9] = [
            Self::Vertical,
            Self::AroundCurve,
            Self::TwoPoint,
            Self::ThreePoint,
            Self::Tangent,
            Self::FitPoints,
            Self::Diameter,
            Self::DirectionConstraint,
            Self::FixInnerDimension,
        ];

        /// Exact source option name.
        pub fn name(self) -> &'static str {
            match self {
                Self::Vertical => "Vertical",
                Self::AroundCurve => "AroundCurve",
                Self::TwoPoint => "2Point",
                Self::ThreePoint => "3Point",
                Self::Tangent => "Tangent",
                Self::FitPoints => "FitPoints",
                Self::Diameter => "Diameter",
                Self::DirectionConstraint => "DirectionConstraint",
                Self::FixInnerDimension => "FixInnerDimension",
            }
        }

        /// Resolve an option from its canonical source name.
        pub fn from_name(name: &str) -> Option<Self> {
            Self::ALL
                .iter()
                .copied()
                .find(|opt| opt.name().eq_ignore_ascii_case(name))
        }

        /// True for declared alternative construction modes; false for
        /// `Diameter` and `FixInnerDimension`.
        pub fn is_construction(self) -> bool {
            !matches!(self, Self::Diameter | Self::FixInnerDimension)
        }
    }

    /// Parsed user inputs and family-typed option/mode events.
    ///
    /// `Text` is never parsed into a number or a point; it only resolves
    /// declared option names.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        Center(Point3),
        MajorRadius(f64),
        MinorRadius(f64),
        UnsupportedMode(TorusOptionV1),
    }

    /// Measurement supplied for a radius prompt (resolved scalar distance or
    /// picked world point for the existing numeric radius service).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum RadiusMeasurementV1 {
        Scalar(f64),
        PickedPoint(Point3),
    }

    /// Tagged radius intent pairing its measurement with its explicit role.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct RadiusIntentV1 {
        pub role: RadiusRoleV1,
        pub measurement: RadiusMeasurementV1,
    }

    /// Typed service refusal payload.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Family service request emitted once centre, major intent, and minor
    /// intent are collected.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        /// Ask the existing radius/geometry service to resolve both radii from
        /// the frozen CPlane and inputs without reimplementing second-circle
        /// pick math here.
        ResolveTorusRadii {
            center: Point3,
            major_intent: RadiusIntentV1,
            minor_intent: RadiusIntentV1,
            cplane: CPlaneFrameV1,
        },
    }

    impl FamilyServiceRequestV1 {
        /// Kind discriminator for `ServiceCorrelationV1`.
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveTorusRadii { .. } => FamilyServiceKindV1::ResolveTorusRadii,
            }
        }
    }

    /// Family service reply variants.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        TorusResolved {
            center: Point3,
            major: f64,
            minor: f64,
            frame: CPlaneFrameV1,
        },
        NamedRefusal(NamedRefusal),
    }

    /// Service kind tag for `ServiceCorrelationV1`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveTorusRadii,
    }

    /// Identity binding one outstanding service request to its reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Bounded service request emitted by `Session`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Bounded service reply delivered by the caller.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Event payload: parsed input or service reply.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// Bounded event envelope passed to `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Declared session actions. Torus declares none.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

    /// Active prompt in the three-step Torus flow.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        Center,
        MajorRadius,
        MinorRadius,
    }

    impl FamilyPromptV1 {
        /// Exact source-compatible prompt label from `TorusCmd.steps`.
        pub fn text(self) -> &'static str {
            match self {
                Self::Center => "Center of torus:",
                Self::MajorRadius => "Radius:",
                Self::MinorRadius => "Second radius:",
            }
        }

        /// Radius role expected at this prompt, if any.
        pub fn radius_role(self) -> Option<RadiusRoleV1> {
            match self {
                Self::Center => None,
                Self::MajorRadius => Some(RadiusRoleV1::Major),
                Self::MinorRadius => Some(RadiusRoleV1::Minor),
            }
        }
    }

    /// No-change reason enum. Torus never emits `NoChange`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Typed outcome of a single `Session::begin` or `Session::feed` step.
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)] // V1 contract fixes StepOutcomeV1 values inline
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

    /// Versioned step result returned by `Session::begin` and `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Undo transaction intent of a completed plan.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Exact producer tag for the emitted torus solid.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TorusProducerV1 {
        ExactTorus,
    }

    /// Torus-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Torus {
            center: Point3,
            major: f64,
            minor: f64,
            frame: CPlaneFrameV1,
            producer: TorusProducerV1,
        },
    }

    /// Complete immutable command intent (not publication or Undo ownership).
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
        /// Validate schema version, identities, V1 resource limits, and torus
        /// geometric invariants (`0 < minor < major`, finite coordinates, valid
        /// frame).
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "Torus: unsupported plan schema version",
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
                    "Torus: the plan record count overflows",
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
                        "Torus: the plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Torus: the plan exceeds the record limit",
                    false,
                ));
            }
            let output_instances = 1usize;
            if output_instances > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Torus: the plan exceeds the output-instance limit",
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
                        "Torus: a consumed object identity is nil",
                        false,
                    ));
                }
            }
            match &self.family {
                FamilyPlanV1::Torus {
                    center,
                    major,
                    minor,
                    frame,
                    producer: _,
                } => {
                    if !center.iter().all(|v| v.is_finite())
                        || !major.is_finite()
                        || !minor.is_finite()
                        || !frame.is_finite()
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Plan,
                            "Torus: the plan contains a non-finite value",
                            false,
                        ));
                    }
                    if !frame.is_valid() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            correlation,
                            FamilyFieldV1::CPlane,
                            "Torus: the plan frame has a degenerate axis",
                            false,
                        ));
                    }
                    if *major <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidMajorRadius,
                            correlation,
                            FamilyFieldV1::MajorRadius,
                            "Torus: major radius must be positive",
                            false,
                        ));
                    }
                    if *minor <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidMinorRadius,
                            correlation,
                            FamilyFieldV1::MinorRadius,
                            "Torus: minor radius must be positive",
                            false,
                        ));
                    }
                    if *minor >= *major {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidMinorRadius,
                            correlation,
                            FamilyFieldV1::MinorRadius,
                            "Torus: minor radius must be smaller than major radius",
                            false,
                        ));
                    }
                }
            }
            Ok(())
        }
    }

    fn dot_vec(a: Point3, b: Point3) -> f64 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    fn cross_vec(a: Point3, b: Point3) -> Point3 {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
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
                "Torus: the correlation identity is nil",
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
                "Torus: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "Torus: a component owner identity is nil",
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
        if !point.iter().all(|v| v.is_finite()) {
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

    fn validate_frame(
        frame: &CPlaneFrameV1,
        correlation: CorrelationV1,
        diagnostic_nonfinite: &str,
        diagnostic_degenerate: &str,
    ) -> Result<(), ErrorV1> {
        if !frame.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(correlation),
                FamilyFieldV1::CPlane,
                diagnostic_nonfinite,
                false,
            ));
        }
        if !frame.is_valid() {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(correlation),
                FamilyFieldV1::CPlane,
                diagnostic_degenerate,
                false,
            ));
        }
        Ok(())
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        Center,
        MajorRadius,
        MinorRadius,
        Service,
        Closed,
    }

    /// One independent Torus session. Owns its own correlation counters, frozen
    /// CPlane frame, and staged answers; independent sessions share no mutable
    /// state.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        frame: CPlaneFrameV1,
        descriptor: Arc<Descriptor>,
        center: Option<Point3>,
        major_intent: Option<RadiusIntentV1>,
        minor_intent: Option<RadiusIntentV1>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate the complete initial snapshot and start at `Center of torus:`.
        /// A refused snapshot constructs no `Session`.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let descriptor = input.family.operation.descriptor();
            if descriptor.validate().is_err() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(input.correlation),
                    FamilyFieldV1::Family,
                    "Torus: command descriptor validation failed",
                    false,
                ));
            }
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                frame: input.family.cplane,
                descriptor: Arc::new(descriptor),
                center: None,
                major_intent: None,
                minor_intent: None,
                stage: StageV1::Center,
                pending: None,
                next_service_id: 1,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::Center,
                    diagnostic: None,
                    actions: Vec::new(),
                },
            };
            Ok((session, step))
        }

        /// The active input prompt, if the session is awaiting user input.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::Center => Some(FamilyPromptV1::Center),
                StageV1::MajorRadius => Some(FamilyPromptV1::MajorRadius),
                StageV1::MinorRadius => Some(FamilyPromptV1::MinorRadius),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// The radius role currently active, if at a radius prompt.
        pub fn active_radius_role(&self) -> Option<RadiusRoleV1> {
            self.prompt().and_then(FamilyPromptV1::radius_role)
        }

        /// True once the session is closed (`Ready`, terminal `Refused`, or `Cancelled`).
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// The outstanding service request, if awaiting a service reply.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// The last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// The frozen construction-plane frame captured at `begin`.
        pub fn frame(&self) -> CPlaneFrameV1 {
            self.frame
        }

        /// Progress the session by one event. On `Err`, both session state and
        /// the request watermark remain unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "Torus: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Torus: unsupported event schema version",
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
                    "Torus: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "Torus: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Torus: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Torus: the request was already accepted",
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
                    "Torus: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn option_refusal(&self, option: TorusOptionV1) -> StepOutcomeV1 {
            let code = if option.is_construction() {
                ErrorCodeV1::UnsupportedConstruction
            } else {
                ErrorCodeV1::UnsupportedRoute
            };
            let field = if option.is_construction() {
                FamilyFieldV1::Construction
            } else {
                FamilyFieldV1::Option
            };
            StepOutcomeV1::Refused {
                error: ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    &format!("Torus: the {} option is not implemented yet", option.name()),
                    false,
                ),
                terminal: false,
            }
        }

        fn text(&self, raw: &str) -> StepOutcomeV1 {
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::Center);
            let word = raw.trim();
            if word.is_empty() {
                return StepOutcomeV1::Cancelled;
            }
            let numeric_wins = matches!(self.stage, StageV1::MajorRadius | StageV1::MinorRadius)
                && text::parse_number(word, "Millimeters").is_ok();
            if !numeric_wins {
                let protocol = Protocol::new(Arc::clone(&self.descriptor));
                if let Some(matched) = protocol.match_mode_option(word) {
                    return match matched {
                        Ok(name) => {
                            if let Some(opt) = TorusOptionV1::from_name(name) {
                                self.option_refusal(opt)
                            } else {
                                self.retry(
                                    prompt,
                                    ErrorCodeV1::UnsupportedRoute,
                                    FamilyFieldV1::Option,
                                    &format!("Torus: the {name} option is not implemented yet"),
                                )
                            }
                        }
                        Err(ambiguity) => self.retry(
                            prompt,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Text,
                            &ambiguity,
                        ),
                    };
                }
            }
            self.retry(
                prompt,
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "Torus: text input is not supported at this prompt",
            )
        }

        fn select(&self) -> StepOutcomeV1 {
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::Center);
            self.retry(
                prompt,
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Selection,
                "Torus: there is no selection step",
            )
        }

        fn accept_center(&mut self, point: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            if !point.iter().all(|v| v.is_finite()) {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Center,
                    "Torus: the center point is not finite",
                ));
            }
            self.center = Some(point);
            self.stage = StageV1::MajorRadius;
            Ok(StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::MajorRadius,
                diagnostic: None,
                actions: Vec::new(),
            })
        }

        fn accept_major(
            &mut self,
            measurement: RadiusMeasurementV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match measurement {
                RadiusMeasurementV1::Scalar(value) => {
                    if !value.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::MajorRadius,
                            "Torus: the major radius is not finite",
                        ));
                    }
                    if value <= 0.0 {
                        return Ok(self.retry(
                            FamilyPromptV1::MajorRadius,
                            ErrorCodeV1::InvalidMajorRadius,
                            FamilyFieldV1::MajorRadius,
                            "Torus: major radius must be positive",
                        ));
                    }
                }
                RadiusMeasurementV1::PickedPoint(point) => {
                    if !point.iter().all(|v| v.is_finite()) {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::MajorRadius,
                            "Torus: the major radius point is not finite",
                        ));
                    }
                }
            }
            self.major_intent = Some(RadiusIntentV1 {
                role: RadiusRoleV1::Major,
                measurement,
            });
            self.stage = StageV1::MinorRadius;
            Ok(StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::MinorRadius,
                diagnostic: None,
                actions: Vec::new(),
            })
        }

        fn accept_minor(
            &mut self,
            measurement: RadiusMeasurementV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match measurement {
                RadiusMeasurementV1::Scalar(value) => {
                    if !value.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::MinorRadius,
                            "Torus: the minor radius is not finite",
                        ));
                    }
                    if value <= 0.0 {
                        return Ok(self.retry(
                            FamilyPromptV1::MinorRadius,
                            ErrorCodeV1::InvalidMinorRadius,
                            FamilyFieldV1::MinorRadius,
                            "Torus: minor radius must be positive",
                        ));
                    }
                }
                RadiusMeasurementV1::PickedPoint(point) => {
                    if !point.iter().all(|v| v.is_finite()) {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::MinorRadius,
                            "Torus: the minor radius point is not finite",
                        ));
                    }
                }
            }
            let (Some(center), Some(major_intent)) = (self.center, self.major_intent) else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Torus: center and major radius must be collected before minor radius",
                ));
            };
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "Torus: the service request counter is exhausted",
                )
            })?;
            let minor_intent = RadiusIntentV1 {
                role: RadiusRoleV1::Minor,
                measurement,
            };
            self.minor_intent = Some(minor_intent);
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ResolveTorusRadii,
                },
                request: FamilyServiceRequestV1::ResolveTorusRadii {
                    center,
                    major_intent,
                    minor_intent,
                    cplane: self.frame,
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
                        "Torus: a service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Enter | ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::UnsupportedMode(option) => Ok(self.option_refusal(option)),
                ParsedInputV1::Text(text) => Ok(self.text(&text)),
                ParsedInputV1::Select(_) => Ok(self.select()),
                ParsedInputV1::Point(point) => match self.stage {
                    StageV1::Center => self.accept_center(point),
                    StageV1::MajorRadius => {
                        self.accept_major(RadiusMeasurementV1::PickedPoint(point))
                    }
                    StageV1::MinorRadius => {
                        self.accept_minor(RadiusMeasurementV1::PickedPoint(point))
                    }
                    StageV1::Service | StageV1::Closed => Err(self.error(
                        ErrorCodeV1::AlreadyComplete,
                        Some(self.correlation),
                        FamilyFieldV1::Family,
                        "Torus: the session cannot accept a point in this stage",
                    )),
                },
                ParsedInputV1::Scalar(value) => match self.stage {
                    StageV1::Center => Ok(self.retry(
                        FamilyPromptV1::Center,
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Center,
                        "Torus: a number cannot answer the center prompt",
                    )),
                    StageV1::MajorRadius => self.accept_major(RadiusMeasurementV1::Scalar(value)),
                    StageV1::MinorRadius => self.accept_minor(RadiusMeasurementV1::Scalar(value)),
                    StageV1::Service | StageV1::Closed => Err(self.error(
                        ErrorCodeV1::AlreadyComplete,
                        Some(self.correlation),
                        FamilyFieldV1::Family,
                        "Torus: the session cannot accept a scalar in this stage",
                    )),
                },
                ParsedInputV1::Center(point) => {
                    if self.stage == StageV1::Center {
                        self.accept_center(point)
                    } else {
                        let prompt = self.prompt().unwrap_or(FamilyPromptV1::MajorRadius);
                        Ok(self.retry(
                            prompt,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Center,
                            "Torus: the center was already given",
                        ))
                    }
                }
                ParsedInputV1::MajorRadius(value) => {
                    if self.stage == StageV1::MajorRadius {
                        self.accept_major(RadiusMeasurementV1::Scalar(value))
                    } else {
                        let prompt = self.prompt().unwrap_or(FamilyPromptV1::Center);
                        Ok(self.retry(
                            prompt,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::MajorRadius,
                            "Torus: major radius is not the active prompt",
                        ))
                    }
                }
                ParsedInputV1::MinorRadius(value) => {
                    if self.stage == StageV1::MinorRadius {
                        self.accept_minor(RadiusMeasurementV1::Scalar(value))
                    } else {
                        let prompt = self.prompt().unwrap_or(FamilyPromptV1::Center);
                        Ok(self.retry(
                            prompt,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::MinorRadius,
                            "Torus: minor radius is not the active prompt",
                        ))
                    }
                }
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
                    "Torus: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "Torus: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "Torus: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "Torus: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "Torus: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "Torus: the service reply has the wrong kind",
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
                                "Torus: the service refusal belongs to another session or document",
                            ));
                        }
                        if error_correlation.document_revision != self.revision {
                            return Err(self.error(
                                ErrorCodeV1::StaleRevision,
                                Some(*event),
                                FamilyFieldV1::DocumentRevision,
                                "Torus: the service refusal revision is stale",
                            ));
                        }
                        if error_correlation.request_id != event.request_id {
                            return Err(self.error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "Torus: the service refusal request_id mismatches the reply event",
                            ));
                        }
                    }
                    self.pending = None;
                    self.minor_intent = None;
                    if refusal.error.retryable {
                        if refusal.error.code == ErrorCodeV1::InvalidMajorRadius {
                            self.major_intent = None;
                            self.stage = StageV1::MajorRadius;
                        } else {
                            self.stage = StageV1::MinorRadius;
                        }
                        Ok(StepOutcomeV1::Refused {
                            error: refusal.error,
                            terminal: false,
                        })
                    } else {
                        self.stage = StageV1::Closed;
                        Ok(StepOutcomeV1::Refused {
                            error: refusal.error,
                            terminal: true,
                        })
                    }
                }
                FamilyServiceResultV1::TorusResolved {
                    center,
                    major,
                    minor,
                    frame,
                } => {
                    let plan = self.plan(*event, center, major, minor, frame)?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
            }
        }

        fn plan(
            &self,
            correlation: CorrelationV1,
            center: Point3,
            major: f64,
            minor: f64,
            frame: CPlaneFrameV1,
        ) -> Result<PlanV1, ErrorV1> {
            let Some(requested_center) = self.center else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(correlation),
                    FamilyFieldV1::Center,
                    "Torus: no center was staged for this reply",
                ));
            };
            validate_finite_point(
                center,
                correlation,
                FamilyFieldV1::Center,
                "Torus: the resolved center is not finite",
            )?;
            validate_frame(
                &frame,
                correlation,
                "Torus: the resolved frame is not finite",
                "Torus: the resolved frame has a degenerate axis",
            )?;
            if center != requested_center {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::Center,
                    "Torus: the service changed the requested center",
                ));
            }
            if frame != self.frame {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::CPlane,
                    "Torus: the service changed the frozen CPlane frame",
                ));
            }
            if !major.is_finite() || !minor.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "Torus: the resolved radii are not finite",
                ));
            }
            if major <= 0.0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidMajorRadius,
                    Some(correlation),
                    FamilyFieldV1::MajorRadius,
                    "Torus: major radius must be positive",
                ));
            }
            if minor <= 0.0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidMinorRadius,
                    Some(correlation),
                    FamilyFieldV1::MinorRadius,
                    "Torus: minor radius must be positive",
                ));
            }
            if minor >= major {
                return Err(self.error(
                    ErrorCodeV1::InvalidMinorRadius,
                    Some(correlation),
                    FamilyFieldV1::MinorRadius,
                    "Torus: minor radius must be smaller than major radius",
                ));
            }
            if let Some(RadiusIntentV1 {
                measurement: RadiusMeasurementV1::Scalar(expected_major),
                ..
            }) = self.major_intent
            {
                if major != expected_major {
                    return Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(correlation),
                        FamilyFieldV1::MajorRadius,
                        "Torus: the service changed the requested major radius",
                    ));
                }
            }
            if let Some(RadiusIntentV1 {
                measurement: RadiusMeasurementV1::Scalar(expected_minor),
                ..
            }) = self.minor_intent
            {
                if minor != expected_minor {
                    return Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(correlation),
                        FamilyFieldV1::MinorRadius,
                        "Torus: the service changed the requested minor radius",
                    ));
                }
            }
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                expected_operands: Vec::new(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::Torus {
                    center,
                    major,
                    minor,
                    frame,
                    producer: TorusProducerV1::ExactTorus,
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
                "Torus: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "Torus: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "Torus: the operand list exceeds the record limit",
        )?;
        for operand in &input.operands {
            validate_operand(operand)?;
        }
        validate_frame(
            &input.family.cplane,
            input.correlation,
            "Torus: the construction plane is not finite",
            "Torus: the construction plane has a degenerate axis",
        )?;
        if let Some(frame) = input.frame {
            validate_frame(
                &frame,
                input.correlation,
                "Torus: the input frame is not finite",
                "Torus: the input frame has a degenerate axis",
            )?;
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Torus: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        match input.family.operation {
            TorusOperationV1::Torus => {}
        }
        match input.family.options.construction {
            ConstructionModeV1::Default => {}
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = event.correlation;
        match &event.value {
            EventValueV1::Parsed(input) => match input {
                ParsedInputV1::Text(text) => {
                    if text.len() > MAX_TEXT_BYTES || text.len() > MAX_PAYLOAD_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Text,
                            "Torus: the text exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "Torus: the selection exceeds the record limit",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::Point(point) => validate_finite_point(
                    *point,
                    correlation,
                    FamilyFieldV1::Point,
                    "Torus: the point is not finite",
                )?,
                ParsedInputV1::Scalar(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::Scalar,
                    "Torus: the scalar is not finite",
                )?,
                ParsedInputV1::Center(point) => validate_finite_point(
                    *point,
                    correlation,
                    FamilyFieldV1::Center,
                    "Torus: the center point is not finite",
                )?,
                ParsedInputV1::MajorRadius(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::MajorRadius,
                    "Torus: the major radius is not finite",
                )?,
                ParsedInputV1::MinorRadius(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::MinorRadius,
                    "Torus: the minor radius is not finite",
                )?,
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::UnsupportedMode(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "Torus: unsupported service reply schema version",
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::TorusResolved {
                        center,
                        major,
                        minor,
                        frame,
                    } => {
                        validate_finite_point(
                            *center,
                            correlation,
                            FamilyFieldV1::Center,
                            "Torus: the resolved center is not finite",
                        )?;
                        validate_frame(
                            frame,
                            correlation,
                            "Torus: the resolved frame is not finite",
                            "Torus: the resolved frame has a degenerate axis",
                        )?;
                        if !major.is_finite() || !minor.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "Torus: the resolved radii are not finite",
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
