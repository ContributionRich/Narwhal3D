//! Offline Ellipsoid three-axis input-role session and request planning (#709).
//!
//! Compatibility source (READ, MEASURED): `narwhal3d/solid_commands.py`
//! `EllipsoidCmd` (steps `"Ellipsoid center:"`, `"End of first axis:"`,
//! `"End of second axis:"`, `"End of third axis:"`; first axis is a picked
//! point projected into the active CPlane, second and third axes are
//! half-lengths along the perpendicular in-plane axis and CPlane normal;
//! `Corner`, `Diameter`, `FromFoci`, `Vertical`, `AroundCurve` and `MarkFoci`
//! are declared and refused by name) and `narwhal3d/bridge.py`
//! `make_ellipsoid` (positive half-axes `[a, b, c]` in the resolved frame).
//!
//! This module is a Rust-only V1 library contract. It is not a runtime ABI, a C
//! export, a production command ID, a geometry store or an effect acknowledgement.
//! It never touches Python, a host pointer or a document: parsed scalars/points
//! and exact-service results are owned values supplied by the caller.
//!
//! # State machine
//!
//! `Session::begin` admits the initial snapshot and asks for the ellipsoid
//! centre. Each accepted non-retry `Session::feed` advances one stage (while
//! accepted retries consume a request ID and keep the active prompt):
//!
//! ```text
//! Center -> FirstAxisEndpoint -> SecondHalfLength -> ThirdHalfLength -> AwaitService -> Ready
//! ```
//!
//! The three axis inputs retain their distinct roles (`center`,
//! `first_endpoint`, `second_half_length`, `third_half_length`) without
//! treating half-lengths as diameters or emitting any request/plan before the
//! third half-length is admitted. Frame projection and exact-axis validation
//! belong to the existing `EllipsoidCmd._make` / `bridge.make_ellipsoid`
//! boundary: the session sends
//! `ResolveEllipsoidAxes { center, first_endpoint, second_half_length, third_half_length, cplane }`
//! and consumes `EllipsoidResolved { frame, semiaxes }` or `NamedRefusal`.
//!
//! # OURS choices
//!
//! - The V1 record shapes, correlation/request rules, service correlation
//!   matching and resource limits are this project's contract, not
//!   reference-CAD limits.
//! - A non-positive second or third half-length is re-prompted
//!   (`InvalidSemiaxis`). A non-finite scalar/point payload — including a
//!   derived point distance that overflows — is a malformed envelope: it is
//!   rejected (`NonFinite`, not retryable) without advancing the request
//!   watermark, so the same `request_id` can be resent corrected.
//! - First-axis projection onto the CPlane is NOT duplicated here; a
//!   first-axis endpoint with zero CPlane projection is refused via the
//!   `ResolveEllipsoidAxes` service (`ZeroProjectedFirstAxis`) without any
//!   `Ready` packet.
//! - `InputV1.frame`, when supplied, must agree with `FamilyInputV1.cplane`;
//!   the family cplane is the construction plane.
//! - `Text` never parses a number or a point here. It only names a declared
//!   option via `protocol::Protocol`; anything else is a retryable refusal.
//!   `Select` has no step in this family.
//! - `Enter` on a fixed step cancels, as in the base Python protocol. `Cancel`
//!   is accepted at every live stage, including while a service reply is pending.

pub mod v1 {
    //! The versioned, family-local Ellipsoid API. Every record that crosses this
    //! API carries `schema_version == 1`; a different version is refused with
    //! `UnsupportedVersion` before it is interpreted.
    //!
    //! Identity fields are opaque, non-nil references. `CorrelationV1` is
    //! caller-supplied and session-local: a nonzero `session_id`, a nonzero
    //! `document_id`, and a `request_id` that starts at 1 and increases by
    //! exactly one per accepted event. A rejected version, identity, revision
    //! or bound changes neither the session nor that watermark.
    //! `ServiceCorrelationV1` additionally binds one outstanding service request
    //! by its local `service_request_id`, `base_revision` and `kind`.

    use crate::protocol::{Descriptor, OptionKind, OptionSpec, Protocol, StepKind};
    use std::sync::Arc;

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/component/result/action lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate text/blob/token payload bytes.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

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
    }

    /// Session-local identity for one event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error alternatives. The last three are Ellipsoid-family additions.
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
        ZeroProjectedFirstAxis,
        InvalidSemiaxis,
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
        FirstAxisEndpoint,
        SecondHalfLength,
        ThirdHalfLength,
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
        Semiaxes,
        Family,
    }

    /// A typed, bounded error. `retryable` means the command can continue at
    /// its current prompt; a rejected event is never retryable.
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
                    "Ellipsoid: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES || self.diagnostic.len() > MAX_PAYLOAD_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "Ellipsoid: the error diagnostic exceeds the text limit",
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
    pub enum EllipsoidOperationV1 {
        Ellipsoid,
    }

    impl EllipsoidOperationV1 {
        /// Canonical command name, MEASURED from `EllipsoidCmd.name`.
        pub const fn command_name(self) -> &'static str {
            "Ellipsoid"
        }

        /// Builds the `protocol::Descriptor` for Ellipsoid so the four prompts
        /// and six declared unimplemented mode options reuse the existing
        /// protocol descriptor contract.
        pub fn descriptor(self) -> Descriptor {
            let options = EllipsoidOptionV1::ALL
                .iter()
                .map(|option| OptionSpec {
                    name: option.name().to_owned(),
                    kind: OptionKind::Mode,
                    default: None,
                })
                .collect();
            Descriptor {
                name: self.command_name().to_owned(),
                steps: vec![
                    (FamilyPromptV1::Center.text().to_owned(), StepKind::Point),
                    (
                        FamilyPromptV1::FirstAxisEndpoint.text().to_owned(),
                        StepKind::Point,
                    ),
                    (
                        FamilyPromptV1::SecondHalfLength.text().to_owned(),
                        StepKind::Distance,
                    ),
                    (
                        FamilyPromptV1::ThirdHalfLength.text().to_owned(),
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

    /// Declared construction modes. Only `Default` is implemented; the
    /// alternate modes belong to excluded construction feature work and refuse
    /// with `UnsupportedConstruction`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ConstructionModeV1 {
        Default,
        Corner,
        Diameter,
        FromFoci,
        Vertical,
        AroundCurve,
        MarkFoci,
    }

    impl ConstructionModeV1 {
        pub fn name(self) -> &'static str {
            match self {
                Self::Default => "Default",
                Self::Corner => "Corner",
                Self::Diameter => "Diameter",
                Self::FromFoci => "FromFoci",
                Self::Vertical => "Vertical",
                Self::AroundCurve => "AroundCurve",
                Self::MarkFoci => "MarkFoci",
            }
        }
    }

    /// Command options. `construction` is the only accepted option here.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct EllipsoidOptionsV1 {
        pub construction: ConstructionModeV1,
    }

    impl Default for EllipsoidOptionsV1 {
        fn default() -> Self {
            Self {
                construction: ConstructionModeV1::Default,
            }
        }
    }

    /// The family half of the initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: EllipsoidOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: EllipsoidOptionsV1,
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

    /// A declared option from `EllipsoidCmd.options` that raises the
    /// `UnsupportedConstruction` refusal.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum EllipsoidOptionV1 {
        Corner,
        Diameter,
        FromFoci,
        Vertical,
        AroundCurve,
        MarkFoci,
    }

    impl EllipsoidOptionV1 {
        const ALL: [Self; 6] = [
            Self::Corner,
            Self::Diameter,
            Self::FromFoci,
            Self::Vertical,
            Self::AroundCurve,
            Self::MarkFoci,
        ];

        pub fn name(self) -> &'static str {
            match self {
                Self::Corner => "Corner",
                Self::Diameter => "Diameter",
                Self::FromFoci => "FromFoci",
                Self::Vertical => "Vertical",
                Self::AroundCurve => "AroundCurve",
                Self::MarkFoci => "MarkFoci",
            }
        }

        pub fn from_name(name: &str) -> Option<Self> {
            match name {
                "Corner" => Some(Self::Corner),
                "Diameter" => Some(Self::Diameter),
                "FromFoci" => Some(Self::FromFoci),
                "Vertical" => Some(Self::Vertical),
                "AroundCurve" => Some(Self::AroundCurve),
                "MarkFoci" => Some(Self::MarkFoci),
                _ => None,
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
        Center(Point3),
        FirstAxisEndpoint(Point3),
        SecondHalfLength(f64),
        ThirdHalfLength(f64),
        Option(EllipsoidOptionV1),
    }

    /// A typed service refusal. Its error is validated before it is accepted.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// The service request for this family.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        /// Ask the existing exact-frame / ellipsoid service to project the first
        /// axis into `cplane` and return the oriented frame and ordered
        /// semiaxes `[a, b, c]`.
        ResolveEllipsoidAxes {
            center: Point3,
            first_endpoint: Point3,
            second_half_length: f64,
            third_half_length: f64,
            cplane: CPlaneFrameV1,
        },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveEllipsoidAxes { .. } => FamilyServiceKindV1::ResolveEllipsoidAxes,
            }
        }
    }

    /// The service result for this family.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        EllipsoidResolved {
            frame: CPlaneFrameV1,
            semiaxes: [f64; 3],
        },
        NamedRefusal(NamedRefusal),
    }

    /// Which service a correlation names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveEllipsoidAxes,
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

    /// Declared source-compatible session actions. Ellipsoid declares none.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

    /// The prompt an `AwaitInput` step is waiting on.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        Center,
        FirstAxisEndpoint,
        SecondHalfLength,
        ThirdHalfLength,
    }

    impl FamilyPromptV1 {
        /// The source-compatible prompt label, MEASURED from `EllipsoidCmd.steps`.
        pub fn text(self) -> &'static str {
            match self {
                Self::Center => "Ellipsoid center:",
                Self::FirstAxisEndpoint => "End of first axis:",
                Self::SecondHalfLength => "End of second axis:",
                Self::ThirdHalfLength => "End of third axis:",
            }
        }
    }

    /// Why an accepted event produced no change. Ellipsoid never produces one.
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

    /// The Undo intent of a plan. Ellipsoid creates one object in the existing record.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// How the planned exact ellipsoid solid is produced.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum EllipsoidProducerV1 {
        ExactEllipsoid,
    }

    /// Operation-specific plan data.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Ellipsoid {
            center: Point3,
            frame: CPlaneFrameV1,
            semiaxes: [f64; 3],
            producer: EllipsoidProducerV1,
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
                    "Ellipsoid: unsupported plan schema version",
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
                    "Ellipsoid: the plan record count overflows",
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
                        "Ellipsoid: the plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Ellipsoid: the plan exceeds the record limit",
                    false,
                ));
            }
            let output_instances = 1usize;
            if output_instances > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Ellipsoid: the plan exceeds the output-instance limit",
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
                        "Ellipsoid: a consumed object identity is nil",
                        false,
                    ));
                }
            }
            match &self.family {
                FamilyPlanV1::Ellipsoid {
                    center,
                    frame,
                    semiaxes,
                    producer: _,
                } => {
                    if !self.consume_ids.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            correlation,
                            FamilyFieldV1::ConsumeIds,
                            "Ellipsoid: creation plans do not consume existing objects",
                            false,
                        ));
                    }
                    if !center.iter().all(|v| v.is_finite())
                        || !frame.is_finite()
                        || !semiaxes.iter().all(|v| v.is_finite())
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Plan,
                            "Ellipsoid: the plan contains a non-finite value",
                            false,
                        ));
                    }
                    let [a, b, c] = *semiaxes;
                    if a <= 0.0 || b <= 0.0 || c <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidSemiaxis,
                            correlation,
                            FamilyFieldV1::Semiaxes,
                            "Ellipsoid: every half-axis must be positive",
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
                "Ellipsoid: the correlation identity is nil",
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
                "Ellipsoid: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "Ellipsoid: a component owner identity is nil",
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

    fn validate_text_budget(
        text: &str,
        correlation: CorrelationV1,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        if text.len() > MAX_TEXT_BYTES || text.len() > MAX_PAYLOAD_BYTES {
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
        FirstAxisEndpoint,
        SecondHalfLength,
        ThirdHalfLength,
        Service,
        Closed,
    }

    /// One independent Ellipsoid session. It owns its counters and answers;
    /// sessions share no mutable state.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        frame: CPlaneFrameV1,
        protocol: Protocol,
        center: Option<Point3>,
        first_endpoint: Option<Point3>,
        second_half_length: Option<f64>,
        third_half_length: Option<f64>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate the complete initial snapshot, then start at the center
        /// prompt. A refused snapshot creates no session.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let descriptor = input.family.operation.descriptor();
            descriptor.validate().map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(input.correlation),
                    FamilyFieldV1::Family,
                    "Ellipsoid: invalid command descriptor",
                    false,
                )
            })?;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                frame: input.family.cplane,
                protocol: Protocol::new(Arc::new(descriptor)),
                center: None,
                first_endpoint: None,
                second_half_length: None,
                third_half_length: None,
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

        /// The prompt the session is waiting on, if any.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::Center => Some(FamilyPromptV1::Center),
                StageV1::FirstAxisEndpoint => Some(FamilyPromptV1::FirstAxisEndpoint),
                StageV1::SecondHalfLength => Some(FamilyPromptV1::SecondHalfLength),
                StageV1::ThirdHalfLength => Some(FamilyPromptV1::ThirdHalfLength),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// The underlying protocol descriptor reused for prompts and option names.
        pub fn descriptor(&self) -> &Descriptor {
            self.protocol.descriptor()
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
                    "Ellipsoid: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Ellipsoid: unsupported event schema version",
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
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(prompt) = self.prompt() else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    field,
                    "Ellipsoid: no prompt is active",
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

        fn next_prompt_outcome(&self) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(prompt) = self.prompt() else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Ellipsoid: no prompt is active",
                ));
            };
            Ok(StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: None,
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
                    "Ellipsoid: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "Ellipsoid: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Ellipsoid: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Ellipsoid: the request was already accepted",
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
                    "Ellipsoid: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn option_refusal(&self, option: EllipsoidOptionV1) -> StepOutcomeV1 {
            StepOutcomeV1::Refused {
                error: ErrorV1::new(
                    ErrorCodeV1::UnsupportedConstruction,
                    Some(self.correlation),
                    FamilyFieldV1::Option,
                    &format!(
                        "Ellipsoid: the {} option is not implemented yet",
                        option.name()
                    ),
                    false,
                ),
                terminal: false,
            }
        }

        fn text(&self, text: &str) -> Result<StepOutcomeV1, ErrorV1> {
            match self.protocol.match_mode_option(text) {
                Some(Ok(name)) => {
                    if let Some(option) = EllipsoidOptionV1::from_name(name) {
                        return Ok(self.option_refusal(option));
                    }
                    self.retry(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Option,
                        "Ellipsoid: unknown option",
                    )
                }
                Some(Err(message)) => self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Option,
                    &message,
                ),
                None => self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Text,
                    "Ellipsoid: text input is not supported at this prompt",
                ),
            }
        }

        fn select(&self) -> Result<StepOutcomeV1, ErrorV1> {
            self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Selection,
                "Ellipsoid: there is no selection step",
            )
        }

        fn accept_center(&mut self, point: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            self.center = Some(point);
            self.stage = StageV1::FirstAxisEndpoint;
            self.next_prompt_outcome()
        }

        fn accept_first_endpoint(&mut self, point: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            self.first_endpoint = Some(point);
            self.stage = StageV1::SecondHalfLength;
            self.next_prompt_outcome()
        }

        fn accept_second_half_length(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            if !value.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::SecondHalfLength,
                    "Ellipsoid: the second half-length is not finite",
                ));
            }
            if value <= 0.0 {
                return self.retry(
                    ErrorCodeV1::InvalidSemiaxis,
                    FamilyFieldV1::SecondHalfLength,
                    "Ellipsoid: every half-axis must be positive",
                );
            }
            self.second_half_length = Some(value);
            self.stage = StageV1::ThirdHalfLength;
            self.next_prompt_outcome()
        }

        fn accept_third_half_length(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            if !value.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::ThirdHalfLength,
                    "Ellipsoid: the third half-length is not finite",
                ));
            }
            if value <= 0.0 {
                return self.retry(
                    ErrorCodeV1::InvalidSemiaxis,
                    FamilyFieldV1::ThirdHalfLength,
                    "Ellipsoid: every half-axis must be positive",
                );
            }
            let (Some(center), Some(first_endpoint), Some(second_half_length)) =
                (self.center, self.first_endpoint, self.second_half_length)
            else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Ellipsoid: earlier axis stages are incomplete",
                ));
            };
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "Ellipsoid: the service request counter is exhausted",
                )
            })?;
            self.third_half_length = Some(value);
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ResolveEllipsoidAxes,
                },
                request: FamilyServiceRequestV1::ResolveEllipsoidAxes {
                    center,
                    first_endpoint,
                    second_half_length,
                    third_half_length: value,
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
                        "Ellipsoid: a service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Enter | ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Option(option) => Ok(self.option_refusal(option)),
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
                            "Ellipsoid: the center was already given",
                        )
                    }
                }
                ParsedInputV1::FirstAxisEndpoint(point) => {
                    if self.stage == StageV1::FirstAxisEndpoint {
                        self.point(point)
                    } else {
                        self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::FirstAxisEndpoint,
                            "Ellipsoid: the first-axis endpoint is not the current prompt",
                        )
                    }
                }
                ParsedInputV1::SecondHalfLength(value) => {
                    if self.stage == StageV1::SecondHalfLength {
                        self.accept_second_half_length(value)
                    } else {
                        self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::SecondHalfLength,
                            "Ellipsoid: the second half-length is not the current prompt",
                        )
                    }
                }
                ParsedInputV1::ThirdHalfLength(value) => {
                    if self.stage == StageV1::ThirdHalfLength {
                        self.accept_third_half_length(value)
                    } else {
                        self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::ThirdHalfLength,
                            "Ellipsoid: the third half-length is not the current prompt",
                        )
                    }
                }
            }
        }

        fn point(&mut self, point: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            let field = match self.stage {
                StageV1::Center => FamilyFieldV1::Center,
                StageV1::FirstAxisEndpoint => FamilyFieldV1::FirstAxisEndpoint,
                StageV1::SecondHalfLength => FamilyFieldV1::SecondHalfLength,
                StageV1::ThirdHalfLength => FamilyFieldV1::ThirdHalfLength,
                StageV1::Service | StageV1::Closed => {
                    return Err(self.error(
                        ErrorCodeV1::OutOfOrderRequest,
                        Some(self.correlation),
                        FamilyFieldV1::Point,
                        "Ellipsoid: no point prompt is active",
                    ));
                }
            };
            if !point.iter().all(|v| v.is_finite()) {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    field,
                    "Ellipsoid: the point is not finite",
                ));
            }
            match self.stage {
                StageV1::Center => self.accept_center(point),
                StageV1::FirstAxisEndpoint => self.accept_first_endpoint(point),
                StageV1::SecondHalfLength | StageV1::ThirdHalfLength => {
                    let Some(center) = self.center else {
                        return self.retry(
                            ErrorCodeV1::OutOfOrderRequest,
                            FamilyFieldV1::Center,
                            "Ellipsoid: pick the center first",
                        );
                    };
                    let distance = crate::text::dist(center, point);
                    if self.stage == StageV1::SecondHalfLength {
                        self.accept_second_half_length(distance)
                    } else {
                        self.accept_third_half_length(distance)
                    }
                }
                StageV1::Service | StageV1::Closed => Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    field,
                    "Ellipsoid: no point prompt is active",
                )),
            }
        }

        fn scalar(&mut self, value: f64) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::Center => self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Center,
                    "Ellipsoid: a number cannot answer the center prompt",
                ),
                StageV1::FirstAxisEndpoint => self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::FirstAxisEndpoint,
                    "Ellipsoid: a number cannot answer the first-axis endpoint prompt",
                ),
                StageV1::SecondHalfLength => self.accept_second_half_length(value),
                StageV1::ThirdHalfLength => self.accept_third_half_length(value),
                StageV1::Service | StageV1::Closed => Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Scalar,
                    "Ellipsoid: no scalar prompt is active",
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
                    "Ellipsoid: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "Ellipsoid: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "Ellipsoid: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "Ellipsoid: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "Ellipsoid: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "Ellipsoid: the service reply has the wrong kind",
                ));
            }
            match reply.result {
                FamilyServiceResultV1::NamedRefusal(mut refusal) => {
                    refusal.error.validate()?;
                    if let Some(error_correlation) = refusal.error.correlation {
                        if error_correlation.session_id != self.session_id
                            || error_correlation.document_id != self.document_id
                        {
                            return Err(self.error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "Ellipsoid: the service refusal belongs to another session or document",
                            ));
                        }
                    }
                    refusal.error.retryable = false;
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::EllipsoidResolved { frame, semiaxes } => {
                    let plan = self.plan(*event, frame, semiaxes)?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
            }
        }

        fn plan(
            &self,
            correlation: CorrelationV1,
            frame: CPlaneFrameV1,
            semiaxes: [f64; 3],
        ) -> Result<PlanV1, ErrorV1> {
            let Some(center) = self.center else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(correlation),
                    FamilyFieldV1::Center,
                    "Ellipsoid: center is missing",
                ));
            };
            let (Some(requested_second), Some(requested_third)) =
                (self.second_half_length, self.third_half_length)
            else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(correlation),
                    FamilyFieldV1::Family,
                    "Ellipsoid: half-lengths are incomplete",
                ));
            };
            if !frame.is_finite() {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::CPlane,
                    "Ellipsoid: the resolved frame is not finite",
                ));
            }
            if !semiaxes.iter().all(|v| v.is_finite()) {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "Ellipsoid: the resolved semiaxes are not finite",
                ));
            }
            let [a, b, c] = semiaxes;
            if a <= 0.0 || b <= 0.0 || c <= 0.0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidSemiaxis,
                    Some(correlation),
                    FamilyFieldV1::Semiaxes,
                    "Ellipsoid: every resolved half-axis must be positive",
                ));
            }
            if b != requested_second || c != requested_third {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::Semiaxes,
                    "Ellipsoid: the service changed the requested second or third half-length",
                ));
            }
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                expected_operands: Vec::new(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::Ellipsoid {
                    center,
                    frame,
                    semiaxes,
                    producer: EllipsoidProducerV1::ExactEllipsoid,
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
                "Ellipsoid: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "Ellipsoid: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "Ellipsoid: the operand list exceeds the record limit",
        )?;
        for operand in &input.operands {
            validate_operand(operand)?;
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "Ellipsoid: the construction plane is not finite",
                false,
            ));
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Ellipsoid: the input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Ellipsoid: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        match input.family.operation {
            EllipsoidOperationV1::Ellipsoid => {}
        }
        if input.family.options.construction != ConstructionModeV1::Default {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedConstruction,
                Some(input.correlation),
                FamilyFieldV1::Construction,
                &format!(
                    "Ellipsoid: the {} construction mode is not implemented yet",
                    input.family.options.construction.name()
                ),
                false,
            ));
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = event.correlation;
        match &event.value {
            EventValueV1::Parsed(input) => match input {
                ParsedInputV1::Text(text) => validate_text_budget(
                    text,
                    correlation,
                    FamilyFieldV1::Text,
                    "Ellipsoid: the text exceeds the text limit",
                )?,
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "Ellipsoid: the selection exceeds the record limit",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::Point(point) => validate_finite_point(
                    *point,
                    correlation,
                    FamilyFieldV1::Point,
                    "Ellipsoid: the point is not finite",
                )?,
                ParsedInputV1::Scalar(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::Scalar,
                    "Ellipsoid: the scalar is not finite",
                )?,
                ParsedInputV1::Center(point) => validate_finite_point(
                    *point,
                    correlation,
                    FamilyFieldV1::Center,
                    "Ellipsoid: the center is not finite",
                )?,
                ParsedInputV1::FirstAxisEndpoint(point) => validate_finite_point(
                    *point,
                    correlation,
                    FamilyFieldV1::FirstAxisEndpoint,
                    "Ellipsoid: the first-axis endpoint is not finite",
                )?,
                ParsedInputV1::SecondHalfLength(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::SecondHalfLength,
                    "Ellipsoid: the second half-length is not finite",
                )?,
                ParsedInputV1::ThirdHalfLength(value) => validate_finite_scalar(
                    *value,
                    correlation,
                    FamilyFieldV1::ThirdHalfLength,
                    "Ellipsoid: the third half-length is not finite",
                )?,
                ParsedInputV1::Enter | ParsedInputV1::Cancel | ParsedInputV1::Option(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "Ellipsoid: unsupported service reply schema version",
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::EllipsoidResolved { frame, semiaxes } => {
                        if !frame.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(correlation),
                                FamilyFieldV1::CPlane,
                                "Ellipsoid: the resolved frame is not finite",
                                false,
                            ));
                        }
                        if !semiaxes.iter().all(|v| v.is_finite()) {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "Ellipsoid: the resolved semiaxes are not finite",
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
