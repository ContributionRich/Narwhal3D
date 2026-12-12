//! Offline Tube command-state and request planning (#711).
//!
//! Compatibility source (READ, MEASURED): `narwhal3d/solid_commands.py` `TubeCmd`
//! (steps "Base of tube:", "Radius:", "Radius:", "End of tube:"; the two wall radii
//! may arrive in either order; equal radii are refused; `WallThickness`/`BothSides`
//! are declared and refused by name) and `narwhal3d/bridge.py` `make_tube` (the
//! exact service orders the pair as `max`/`min` and builds the annular solid).
//!
//! This module is a Rust-only V1 library contract. It is not a runtime ABI, a C
//! export, a production command ID, a geometry store or an effect acknowledgement.
//! It never touches Python, a host pointer or a document: parsed scalars/points and
//! exact-service results are owned values supplied by the caller.
//!
//! # State machine
//!
//! `Session::begin` admits the initial snapshot and asks for the base centre. Each
//! accepted `Session::feed` advances exactly one stage:
//!
//! ```text
//! BaseCenter -> FirstWallRadius -> SecondWallRadius -> Height -> AwaitService -> Ready
//! ```
//!
//! The two wall values keep their input roles (`wall_a` is the first radius,
//! `wall_b` the second) independently of which is the outer wall. Radius ordering
//! and exact geometry validity belong to the existing exact service: the session
//! sends `ResolveTube { base_center, wall_a, wall_b, height, cplane }` and consumes
//! `TubeResolved { frame, inner_radius, outer_radius, height }`. The session only
//! validates the typed facts it receives.
//!
//! # OURS choices
//!
//! - The V1 record shapes, correlation/request rules, service correlation matching
//!   and resource limits are this project's contract, not reference-CAD limits.
//! - A non-positive wall radius or height is re-prompted (`InvalidWallRadius`,
//!   `InvalidHeight`). A non-finite scalar/point payload — including a derived
//!   point distance that overflows — is a malformed envelope: it is rejected
//!   (`NonFinite`, not retryable) without advancing the request watermark, so
//!   the same `request_id` can be resent corrected. The Python command relies
//!   on the OCCT kernel to fail these later.
//! - Equal wall radii are refused terminally at height completion, exactly where
//!   `TubeCmd._make` refuses them, with its message. A service reply that resolves
//!   `inner_radius >= outer_radius` is rejected as an invalid reply instead.
//! - `InputV1.frame`, when supplied, must agree with `FamilyInputV1.cplane`; the
//!   family cplane is the construction plane.
//! - `Text` never parses a number or a point here. It only names a declared option;
//!   anything else is a retryable refusal. `Select` has no step in this family.
//! - `Enter` on a fixed step cancels, as in the base Python protocol. `Cancel` is
//!   accepted at every live stage, including while a service reply is pending.

pub mod v1 {
    //! The versioned, family-local Tube API. Every record that crosses this API
    //! carries `schema_version == 1`; a different version is refused with
    //! `UnsupportedVersion` before it is interpreted.
    //!
    //! Identity fields are opaque, non-nil references. `CorrelationV1` is
    //! caller-supplied and session-local: a nonzero `session_id`, a nonzero
    //! `document_id`, and a `request_id` that starts at 1 and increases by exactly
    //! one per accepted event. A rejected version, identity, revision or bound
    //! changes neither the session nor that watermark. `ServiceCorrelationV1`
    //! additionally binds one outstanding service request by its local
    //! `service_request_id`, `base_revision` and `kind`.

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/result/action/plan lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate text/blob/token payload bytes. Tube carries no
    /// token or blob payload, so this envelope bound is not reachable here.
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

    /// Typed error alternatives. The last four are Tube-family additions.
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
        EqualWallRadii,
        InvalidWallRadius,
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
        BaseCenter,
        FirstWallRadius,
        SecondWallRadius,
        Height,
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
                    "Tube: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "Tube: the error diagnostic exceeds the text limit",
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
    pub enum TubeOperationV1 {
        Tube,
    }

    /// Declared construction modes. Only the default flow is implemented; the
    /// alternate modes belong to the excluded construction feature work.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ConstructionModeV1 {
        Default,
    }

    /// Command options. `construction` is the only accepted option here.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct TubeOptionsV1 {
        pub construction: ConstructionModeV1,
    }

    impl Default for TubeOptionsV1 {
        fn default() -> Self {
            Self {
                construction: ConstructionModeV1::Default,
            }
        }
    }

    /// The family half of the initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: TubeOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: TubeOptionsV1,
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

    /// A declared option that raises the unsupported-route refusal.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TubeOptionV1 {
        WallThickness,
        BothSides,
    }

    impl TubeOptionV1 {
        pub fn name(self) -> &'static str {
            match self {
                Self::WallThickness => "WallThickness",
                Self::BothSides => "BothSides",
            }
        }
    }

    /// A parsed answer. `Text` is never re-parsed as a number or a point.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        BaseCenter(Point3),
        FirstWallRadius(f64),
        SecondWallRadius(f64),
        Height(f64),
        Option(TubeOptionV1),
    }

    /// A typed service refusal. Its error is validated before it is accepted.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// The service request for this family.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        /// Ask the existing exact service to order the two wall radii and confirm
        /// the annular solid. `wall_a`/`wall_b` keep their input roles.
        ResolveTube {
            base_center: Point3,
            wall_a: f64,
            wall_b: f64,
            height: f64,
            cplane: CPlaneFrameV1,
        },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveTube { .. } => FamilyServiceKindV1::ResolveTube,
            }
        }
    }

    /// The service result for this family.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        TubeResolved {
            frame: CPlaneFrameV1,
            inner_radius: f64,
            outer_radius: f64,
            height: f64,
        },
        NamedRefusal(NamedRefusal),
    }

    /// Which service a correlation names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveTube,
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

    /// Declared source-compatible session actions. Tube declares none.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

    /// The prompt a `AwaitInput` step is waiting on.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        BaseCenter,
        FirstWallRadius,
        SecondWallRadius,
        Height,
    }

    impl FamilyPromptV1 {
        /// The source-compatible prompt label.
        pub fn text(self) -> &'static str {
            match self {
                Self::BaseCenter => "Base of tube:",
                Self::FirstWallRadius | Self::SecondWallRadius => "Radius:",
                Self::Height => "End of tube:",
            }
        }
    }

    /// Why an accepted event produced no change. Tube never produces one.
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

    /// The Undo intent of a plan. Tube creates one object in the existing record.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// How the planned annular solid is produced.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TubeProducerV1 {
        ExactAnnularSolid,
    }

    /// Operation-specific plan data.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Tube {
            frame: CPlaneFrameV1,
            inner_radius: f64,
            outer_radius: f64,
            height: f64,
            producer: TubeProducerV1,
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
                    "Tube: unsupported plan schema version",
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
                    "Tube: the plan record count overflows",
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
                        "Tube: the plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Tube: the plan exceeds the record limit",
                    false,
                ));
            }
            let output_instances = 1usize;
            if output_instances > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Tube: the plan exceeds the output-instance limit",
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
                        "Tube: a consumed object identity is nil",
                        false,
                    ));
                }
            }
            match &self.family {
                FamilyPlanV1::Tube {
                    frame,
                    inner_radius,
                    outer_radius,
                    height,
                    producer: _,
                } => {
                    if !frame.is_finite()
                        || !inner_radius.is_finite()
                        || !outer_radius.is_finite()
                        || !height.is_finite()
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Plan,
                            "Tube: the plan contains a non-finite value",
                            false,
                        ));
                    }
                    if *inner_radius <= 0.0 || *outer_radius <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidWallRadius,
                            correlation,
                            FamilyFieldV1::Plan,
                            "Tube: a wall radius must be positive",
                            false,
                        ));
                    }
                    if *height <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidHeight,
                            correlation,
                            FamilyFieldV1::Height,
                            "Tube: the height must be positive",
                            false,
                        ));
                    }
                    if inner_radius >= outer_radius {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::EqualWallRadii,
                            correlation,
                            FamilyFieldV1::Plan,
                            "Tube: the two walls have the same radius -- a tube needs a wall",
                            false,
                        ));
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
                "Tube: the correlation identity is nil",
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
                "Tube: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "Tube: a component owner identity is nil",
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
        BaseCenter,
        FirstWallRadius,
        SecondWallRadius,
        Height,
        Service,
        Closed,
    }

    /// One independent Tube session. It owns its counters and answers; sessions
    /// share no mutable state.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        frame: CPlaneFrameV1,
        base_center: Option<Point3>,
        wall_a: Option<f64>,
        wall_b: Option<f64>,
        height: Option<f64>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate the complete initial snapshot, then start at the base-centre
        /// prompt. A refused snapshot creates no session.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                frame: input.family.cplane,
                base_center: None,
                wall_a: None,
                wall_b: None,
                height: None,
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

        /// The prompt the session is waiting on, if any.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::BaseCenter => Some(FamilyPromptV1::BaseCenter),
                StageV1::FirstWallRadius => Some(FamilyPromptV1::FirstWallRadius),
                StageV1::SecondWallRadius => Some(FamilyPromptV1::SecondWallRadius),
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

        /// Progress the session by one event. On `Err` the session is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "Tube: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Tube: unsupported event schema version",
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
                prompt: self.prompt().expect("a retry only happens at a prompt"),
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
                    "Tube: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "Tube: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Tube: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Tube: the request was already accepted",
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
                    "Tube: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn option_refusal(&self, option: TubeOptionV1) -> StepOutcomeV1 {
            StepOutcomeV1::Refused {
                error: ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::Option,
                    &format!("Tube: the {} option is not implemented yet", option.name()),
                    false,
                ),
                terminal: false,
            }
        }

        fn text(&self, text: &str) -> StepOutcomeV1 {
            let word = text.trim();
            if word.eq_ignore_ascii_case("WallThickness") {
                return self.option_refusal(TubeOptionV1::WallThickness);
            }
            if word.eq_ignore_ascii_case("BothSides") {
                return self.option_refusal(TubeOptionV1::BothSides);
            }
            self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "Tube: text input is not supported at this prompt",
            )
        }

        fn select(&self) -> StepOutcomeV1 {
            self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Selection,
                "Tube: there is no selection step",
            )
        }

        fn radius(&mut self, value: f64, field: FamilyFieldV1) -> Result<StepOutcomeV1, ErrorV1> {
            if !value.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    field,
                    "Tube: the wall radius is not finite",
                ));
            }
            if value <= 0.0 {
                return Ok(self.retry(
                    ErrorCodeV1::InvalidWallRadius,
                    field,
                    "Tube: a wall radius must be positive",
                ));
            }
            match field {
                FamilyFieldV1::FirstWallRadius => {
                    self.wall_a = Some(value);
                    self.stage = StageV1::SecondWallRadius;
                }
                FamilyFieldV1::SecondWallRadius => {
                    self.wall_b = Some(value);
                    self.stage = StageV1::Height;
                }
                _ => unreachable!("only the two wall prompts take a radius"),
            }
            Ok(StepOutcomeV1::AwaitInput {
                prompt: self.prompt().expect("a radius stage has a next prompt"),
                diagnostic: None,
                actions: Vec::new(),
            })
        }

        fn accept_height(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            if !value.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Height,
                    "Tube: the height is not finite",
                ));
            }
            if value <= 0.0 {
                return Ok(self.retry(
                    ErrorCodeV1::InvalidHeight,
                    FamilyFieldV1::Height,
                    "Tube: the height must be positive",
                ));
            }
            let (Some(base_center), Some(wall_a), Some(wall_b)) =
                (self.base_center, self.wall_a, self.wall_b)
            else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Tube: the wall stages are incomplete",
                ));
            };
            if wall_a == wall_b {
                return Ok(StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::EqualWallRadii,
                        Some(self.correlation),
                        FamilyFieldV1::SecondWallRadius,
                        "Tube: the two walls have the same radius -- a tube needs a wall",
                        false,
                    ),
                    terminal: true,
                });
            }
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "Tube: the service request counter is exhausted",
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
                    kind: FamilyServiceKindV1::ResolveTube,
                },
                request: FamilyServiceRequestV1::ResolveTube {
                    base_center,
                    wall_a,
                    wall_b,
                    height: value,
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
                        "Tube: a service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Enter | ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Option(option) => Ok(self.option_refusal(option)),
                ParsedInputV1::Text(text) => Ok(self.text(&text)),
                ParsedInputV1::Select(_) => Ok(self.select()),
                ParsedInputV1::Point(point) => self.point(point),
                ParsedInputV1::Scalar(value) => self.scalar(value),
                ParsedInputV1::BaseCenter(point) => {
                    if self.stage == StageV1::BaseCenter {
                        self.point(point)
                    } else {
                        Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::BaseCenter,
                            "Tube: the base centre was already given",
                        ))
                    }
                }
                ParsedInputV1::FirstWallRadius(value) => {
                    if self.stage == StageV1::FirstWallRadius {
                        self.radius(value, FamilyFieldV1::FirstWallRadius)
                    } else {
                        Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::FirstWallRadius,
                            "Tube: the first wall radius is not the current prompt",
                        ))
                    }
                }
                ParsedInputV1::SecondWallRadius(value) => {
                    if self.stage == StageV1::SecondWallRadius {
                        self.radius(value, FamilyFieldV1::SecondWallRadius)
                    } else {
                        Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::SecondWallRadius,
                            "Tube: the second wall radius is not the current prompt",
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
                            "Tube: the height is not the current prompt",
                        ))
                    }
                }
            }
        }

        fn point(&mut self, point: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            let field = match self.stage {
                StageV1::BaseCenter => FamilyFieldV1::BaseCenter,
                StageV1::FirstWallRadius => FamilyFieldV1::FirstWallRadius,
                StageV1::SecondWallRadius => FamilyFieldV1::SecondWallRadius,
                StageV1::Height => FamilyFieldV1::Height,
                StageV1::Service | StageV1::Closed => unreachable!("handled by feed_parsed"),
            };
            if !point.iter().all(|v| v.is_finite()) {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    field,
                    "Tube: the point is not finite",
                ));
            }
            if self.stage == StageV1::BaseCenter {
                self.base_center = Some(point);
                self.stage = StageV1::FirstWallRadius;
                return Ok(StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::FirstWallRadius,
                    diagnostic: None,
                    actions: Vec::new(),
                });
            }
            let Some(base) = self.base_center else {
                return Ok(self.retry(
                    ErrorCodeV1::OutOfOrderRequest,
                    FamilyFieldV1::BaseCenter,
                    "Tube: pick the base centre first",
                ));
            };
            let distance = crate::text::dist(base, point);
            match self.stage {
                StageV1::FirstWallRadius | StageV1::SecondWallRadius => {
                    self.radius(distance, field)
                }
                StageV1::Height => self.accept_height(distance),
                StageV1::BaseCenter | StageV1::Service | StageV1::Closed => {
                    unreachable!("handled above")
                }
            }
        }

        fn scalar(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::BaseCenter => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::BaseCenter,
                    "Tube: a number cannot answer the base centre prompt",
                )),
                StageV1::FirstWallRadius => self.radius(value, FamilyFieldV1::FirstWallRadius),
                StageV1::SecondWallRadius => self.radius(value, FamilyFieldV1::SecondWallRadius),
                StageV1::Height => self.accept_height(value),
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
                    "Tube: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "Tube: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "Tube: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "Tube: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "Tube: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "Tube: the service reply has the wrong kind",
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
                                "Tube: the service refusal belongs to another session or document",
                            ));
                        }
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::TubeResolved {
                    frame,
                    inner_radius,
                    outer_radius,
                    height,
                } => {
                    let plan = self.plan(*event, frame, inner_radius, outer_radius, height)?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
            }
        }

        fn plan(
            &self,
            correlation: CorrelationV1,
            frame: CPlaneFrameV1,
            inner_radius: f64,
            outer_radius: f64,
            height: f64,
        ) -> Result<PlanV1, ErrorV1> {
            let requested_height = self.height.unwrap_or(f64::NAN);
            if !frame.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::CPlane,
                    "Tube: the resolved frame is not finite",
                ));
            }
            if !inner_radius.is_finite() || !outer_radius.is_finite() || !height.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "Tube: the resolved solid is not finite",
                ));
            }
            if inner_radius <= 0.0 || outer_radius <= 0.0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidWallRadius,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "Tube: a resolved wall radius must be positive",
                ));
            }
            if inner_radius >= outer_radius {
                return Err(self.error(
                    ErrorCodeV1::EqualWallRadii,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "Tube: the two walls have the same radius -- a tube needs a wall",
                ));
            }
            if height <= 0.0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidHeight,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "Tube: the resolved height must be positive",
                ));
            }
            if height != requested_height {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::Height,
                    "Tube: the service changed the requested height",
                ));
            }
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                expected_operands: Vec::new(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::Tube {
                    frame,
                    inner_radius,
                    outer_radius,
                    height,
                    producer: TubeProducerV1::ExactAnnularSolid,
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
                "Tube: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "Tube: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "Tube: the operand list exceeds the record limit",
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
                    "Tube: the input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Tube: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "Tube: the construction plane is not finite",
                false,
            ));
        }
        match input.family.operation {
            TubeOperationV1::Tube => {}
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
                    if text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Text,
                            "Tube: the text exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "Tube: the selection exceeds the record limit",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::Point(point) => validate_finite_point(
                    *point,
                    correlation,
                    FamilyFieldV1::Point,
                    "Tube: the point is not finite",
                )?,
                ParsedInputV1::Scalar(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::Scalar,
                    "Tube: the scalar is not finite",
                )?,
                ParsedInputV1::BaseCenter(point) => validate_finite_point(
                    *point,
                    correlation,
                    FamilyFieldV1::BaseCenter,
                    "Tube: the base centre is not finite",
                )?,
                ParsedInputV1::FirstWallRadius(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::FirstWallRadius,
                    "Tube: the wall radius is not finite",
                )?,
                ParsedInputV1::SecondWallRadius(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::SecondWallRadius,
                    "Tube: the wall radius is not finite",
                )?,
                ParsedInputV1::Height(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::Height,
                    "Tube: the height is not finite",
                )?,
                ParsedInputV1::Enter | ParsedInputV1::Cancel | ParsedInputV1::Option(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "Tube: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::TubeResolved {
                    frame,
                    inner_radius,
                    outer_radius,
                    height,
                } = &reply.result
                {
                    if !frame.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::CPlane,
                            "Tube: the resolved frame is not finite",
                            false,
                        ));
                    }
                    if !inner_radius.is_finite() || !outer_radius.is_finite() || !height.is_finite()
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "Tube: the resolved solid is not finite",
                            false,
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}
