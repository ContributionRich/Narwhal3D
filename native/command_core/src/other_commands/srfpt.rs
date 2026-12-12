//! SrfPt offline V1 session (#714): surface from three or four corner points.
//!
//! Public source authority: `narwhal3d/surface_commands.py` (`SrfPtCmd`),
//! `narwhal3d/bridge.py::make_srf_pt`, and
//! `native/command_core/src/protocol.rs` (`Descriptor`).
//!
//! Behaviour preserved from the Python source:
//! - Four prompts in order: first, second, third, fourth corner.
//! - At the fourth prompt, empty input (Enter) creates a *triangle* from the
//!   three staged corners instead of cancelling (the fourth-point Enter
//!   exception, `SrfPtCmd._feed` when `step_index == 3`).
//! - Empty input at any earlier prompt follows the generic fixed-prompt
//!   cancellation rule and closes the session as `Cancelled`.
//! - An explicit fourth corner yields a four-corner bilinear surface; never
//!   triangulated into two document faces.
//!
//! Production activation is deferred: this module defines only the offline
//! Rust library contract under [`v1`] (`other_commands::srfpt::v1`). It does
//! not allocate a production `CommandId`, set `Executor::Native`, register a
//! C ABI export, or mutate any document. A completed corner set is sent to
//! the typed `ValidateCornerSurface` service and only an exactly matching
//! validated reply emits an immutable `Ready` [`v1::PlanV1`]; no outcome
//! claims a document effect was applied.

/// Version 1 offline Rust contract for `SrfPt`.
pub mod v1 {
    use crate::protocol::{Descriptor, StepKind};
    use std::collections::BTreeMap;

    /// Supported V1 schema version for all envelopes in this module.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum total
    /// records across nested operand/component/result/action lists.
    pub const MAX_RECORDS_V1: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum planned
    /// output instances emitted by a single [`PlanV1`]. SrfPt emits one
    /// surface, far below this bound; the tighter family bound is 4 corners.
    pub const MAX_OUTPUT_INSTANCES_V1: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum UTF-8 byte
    /// length for any single text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum aggregate
    /// text/blob/token payload bytes across a single envelope.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// Corner prompts, MEASURED from `SrfPtCmd.steps` in
    /// `narwhal3d/surface_commands.py`.
    pub const CORNER_PROMPTS_V1: [&str; 4] = [
        "First corner of surface:",
        "Second corner of surface:",
        "Third corner of surface:",
        "Fourth corner of surface:",
    ];

    /// Fixed 16-byte object identifier (must be non-nil).
    pub type ObjectIdV1 = [u8; 16];

    /// Three-dimensional point `[x, y, z]`.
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

    /// Sub-object component reference.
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

    /// Captured construction-plane frame facts (validated by frame services;
    /// this module only checks finiteness).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    /// The `SrfPt` operation. This family has no command options.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SrfPtOperationV1;

    impl SrfPtOperationV1 {
        /// Canonical command name, MEASURED from `SrfPtCmd.name`.
        pub const fn command_name(self) -> &'static str {
            "SrfPt"
        }

        /// Builds the `protocol::Descriptor` for SrfPt so the four corner
        /// prompts reuse the existing protocol descriptor contract. The
        /// fourth-prompt Enter exception is family-local and handled by the
        /// session, not by generic empty-input cancellation.
        pub fn descriptor(self) -> Descriptor {
            Descriptor {
                name: self.command_name().to_string(),
                steps: CORNER_PROMPTS_V1
                    .iter()
                    .map(|prompt| (prompt.to_string(), StepKind::Point))
                    .collect(),
                variable_points: false,
                options: Vec::new(),
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Family-specific initial snapshot. The ordered corner collection always
    /// begins empty; corners arrive only via `Corner` events.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: SrfPtOperationV1,
    }

    /// Versioned session-begin input envelope.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Family-typed events: an actual corner point, or Enter (whose meaning
    /// depends on the prompt stage: Triangle at the fourth, cancellation
    /// earlier).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum FamilyOptionActionV1 {
        Corner(Point3),
        Enter,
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
        Family(FamilyOptionActionV1),
    }

    /// Corner-surface kind: exactly 3 corners (Triangle, via fourth-prompt
    /// Enter) or exactly 4 corners (Bilinear, via an explicit fourth corner).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum CornerSurfaceKindV1 {
        Triangle,
        Bilinear,
    }

    impl CornerSurfaceKindV1 {
        /// Exact corner count this kind requires.
        pub const fn expected_corners(self) -> usize {
            match self {
                Self::Triangle => 3,
                Self::Bilinear => 4,
            }
        }
    }

    /// Exact producer pinned by the plan: the existing exact corner-surface
    /// producer semantics (`bridge.make_srf_pt`), never a triangulation.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum CornerSurfaceProducerV1 {
        ExactCornerSurface,
    }

    /// Typed service kind for `srfpt`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ValidateCornerSurface,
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
        ValidateCornerSurface {
            corners: Vec<Point3>,
            kind: CornerSurfaceKindV1,
        },
    }

    /// Versioned service request emitted by a session.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Family-specific service reply payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        CornerSurfaceValidated {
            corners: Vec<Point3>,
            kind: CornerSurfaceKindV1,
        },
        NamedRefusal { error: ErrorV1 },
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

    /// Prompt state while waiting for the next corner. `corners` are the
    /// actual staged points in order; `corner_index` is the prompt stage
    /// (0 = first corner … 3 = fourth corner).
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyPromptV1 {
        pub corner_index: usize,
        pub prompt: String,
        pub corners: Vec<Point3>,
    }

    /// Declared source-compatible session actions offered at a prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        PickCorner,
        /// Only offered at the fourth prompt: Enter creates the triangle.
        EnterCreatesTriangle,
        Cancel,
    }

    /// No-change completion reasons. SrfPt has no reachable no-change
    /// completion (earlier Enter is a cancellation, per source), so this
    /// family enum is intentionally empty; the generic
    /// [`StepOutcomeV1::NoChange`] variant remains part of the V1 envelope.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Document history intent for an emitted [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        CornerSurface {
            kind: CornerSurfaceKindV1,
            corners: Vec<Point3>,
            producer: CornerSurfaceProducerV1,
        },
    }

    /// Immutable versioned execution intent. Never claims host application
    /// and never triangulates a four-corner surface.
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
        /// the non-deletion invariant, and the exact corner-surface contract:
        /// Triangle = exactly 3 finite corners, Bilinear = exactly 4 finite
        /// corners, producer `ExactCornerSurface`, `consume_ids` empty.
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
            let FamilyPlanV1::CornerSurface {
                kind,
                corners,
                producer,
            } = &self.family;
            let operand_records =
                count_operand_records(&self.expected_operands, Some(self.correlation))?;
            let total_records = checked_sum(
                Some(self.correlation),
                &[operand_records, self.consume_ids.len(), corners.len()],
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
            if corners.len() > MAX_OUTPUT_INSTANCES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Corners,
                    format!(
                        "plan corner count {} exceeds V1 output limit {MAX_OUTPUT_INSTANCES_V1}",
                        corners.len()
                    ),
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::ConsumeIds,
                    "SrfPt creates a new surface and consumes no operands; consume_ids must be empty",
                    false,
                ));
            }
            validate_operands(&self.expected_operands, Some(self.correlation))?;
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "SrfPt plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }
            if *producer != CornerSurfaceProducerV1::ExactCornerSurface {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "SrfPt plan requires the ExactCornerSurface producer",
                    false,
                ));
            }
            if corners.len() < 3 {
                return Err(make_error(
                    ErrorCodeV1::InsufficientCorners,
                    Some(self.correlation),
                    FamilyFieldV1::Corners,
                    format!(
                        "CornerSurface plan requires at least 3 corners, got {}",
                        corners.len()
                    ),
                    false,
                ));
            }
            if corners.len() != kind.expected_corners() {
                return Err(make_error(
                    ErrorCodeV1::InvalidCornerConfiguration,
                    Some(self.correlation),
                    FamilyFieldV1::Corners,
                    format!(
                        "{kind:?} requires exactly {} corners, got {}",
                        kind.expected_corners(),
                        corners.len()
                    ),
                    false,
                ));
            }
            for corner in corners {
                validate_point(*corner, Some(self.correlation), FamilyFieldV1::Corners)?;
            }
            Ok(())
        }
    }

    /// Step outcome enum.
    #[derive(Clone, Debug, PartialEq)]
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

    /// Typed error codes for the V1 contract and the `srfpt` family.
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
        InsufficientCorners,
        InvalidCornerConfiguration,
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
        Corners,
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
        corners: Vec<Point3>,
        kind: CornerSurfaceKindV1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitInput,
        AwaitService,
        Closed,
    }

    /// Independent offline state machine for `SrfPt`. The session always
    /// begins empty; corners are appended only from actual `Corner`/`Point`
    /// event payloads, in order.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        operands: Vec<OperandRefV1>,
        corners: Vec<Point3>,
        pending: Option<PendingService>,
        phase: Phase,
    }

    impl Session {
        /// Validates the complete initial snapshot and constructs an
        /// independent session together with its first [`StepV1`]
        /// (`AwaitInput` at the first corner prompt, with no corners staged).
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
            if let Some(frame) = &input.frame {
                validate_frame(frame, Some(input.correlation))?;
            }
            let operand_records =
                count_operand_records(&input.operands, Some(input.correlation))?;
            if operand_records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(input.correlation),
                    FamilyFieldV1::Input,
                    format!(
                        "input operand record count {operand_records} exceeds V1 limit {MAX_RECORDS_V1}"
                    ),
                    false,
                ));
            }
            validate_operands(&input.operands, Some(input.correlation))?;

            // Conflicting revisions for one object ID are a stale snapshot.
            let mut operand_revisions: BTreeMap<ObjectIdV1, u64> = BTreeMap::new();
            for op in &input.operands {
                if let Some(&prev) = operand_revisions.get(&op.object_id) {
                    if prev != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            Some(input.correlation),
                            FamilyFieldV1::Operands,
                            "conflicting revisions for the same object ID in operands",
                            false,
                        ));
                    }
                } else {
                    operand_revisions.insert(op.object_id, op.revision);
                }
            }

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
                operands: input.operands,
                corners: Vec::new(),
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
        /// service reply. Any rejected event leaves session state and request
        /// watermarks completely unchanged.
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

        /// Returns whether the session has reached a terminal state (Ready,
        /// Refused, or Cancelled emitted; further feed is AlreadyComplete).
        pub fn is_closed(&self) -> bool {
            self.phase == Phase::Closed
        }

        /// Returns the last accepted request ID watermark.
        pub const fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Returns the actual corners staged so far, in order.
        pub fn corners(&self) -> &[Point3] {
            &self.corners
        }

        fn last_correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: self.last_request_id,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        fn prompt_snapshot(&self) -> FamilyPromptV1 {
            let corner_index = self.corners.len().min(CORNER_PROMPTS_V1.len() - 1);
            FamilyPromptV1 {
                corner_index,
                prompt: CORNER_PROMPTS_V1[corner_index].to_string(),
                corners: self.corners.clone(),
            }
        }

        fn prompt_actions(&self) -> Vec<ActionV1> {
            let mut actions = vec![ActionV1::PickCorner];
            if self.corners.len() == 3 {
                actions.push(ActionV1::EnterCreatesTriangle);
            }
            actions.push(ActionV1::Cancel);
            actions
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

        fn issue_service_request(
            &mut self,
            correlation: CorrelationV1,
            kind: CornerSurfaceKindV1,
        ) -> Result<StepV1, ErrorV1> {
            let service_request_id = self.next_service_request_id;
            let next_id = service_request_id.checked_add(1).ok_or_else(|| {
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
                kind: FamilyServiceKindV1::ValidateCornerSurface,
            };
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: service_correlation,
                request: FamilyServiceRequestV1::ValidateCornerSurface {
                    corners: self.corners.clone(),
                    kind,
                },
            };
            self.next_service_request_id = next_id;
            self.pending = Some(PendingService {
                correlation: service_correlation,
                corners: self.corners.clone(),
                kind,
            });
            self.phase = Phase::AwaitService;
            self.last_request_id = correlation.request_id;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitService { request },
            })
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

            match parsed {
                ParsedInputV1::Cancel => Ok(self.close_cancelled(correlation)),
                ParsedInputV1::Enter | ParsedInputV1::Family(FamilyOptionActionV1::Enter) => {
                    if self.corners.len() == 3 {
                        // Fourth-prompt Enter exception: dispatch the exact
                        // three-corner Triangle validation, never cancel.
                        self.issue_service_request(correlation, CornerSurfaceKindV1::Triangle)
                    } else if self.corners.len() < 3 {
                        // Fewer than three corners: cancel the session;
                        // do not fabricate a Created/Ready outcome.
                        Ok(self.close_cancelled(correlation))
                    } else {
                        // This branch is reachable only if corners.len() > 3,
                        // which should be impossible given the prompt logic, but
                        // treat it as a no-change refusal to be safe.
                        Err(make_error(
                            ErrorCodeV1::UnexpectedService,
                            Some(correlation),
                            FamilyFieldV1::Input,
                            "expected Enter at corner prompt with 0..3 corners to cancel or at 3 corners to create triangle",
                            false,
                        ))
                    }
                }
                ParsedInputV1::Point(point)
                | ParsedInputV1::Family(FamilyOptionActionV1::Corner(point)) => {
                    // Finite already enforced structurally in feed step 2.
                    self.corners.push(point);
                    if self.corners.len() == 4 {
                        self.issue_service_request(correlation, CornerSurfaceKindV1::Bilinear)
                    } else {
                        Ok(self.await_input_step(correlation, None))
                    }
                }
                ParsedInputV1::Scalar(_) | ParsedInputV1::Text(_) | ParsedInputV1::Select(_) => {
                    let diagnostic = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Input,
                        "expected a corner point, Enter at the fourth corner, or Cancel",
                        true,
                    );
                    Ok(self.await_input_step(correlation, Some(diagnostic)))
                }
            }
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
                    "service reply correlation does not match the pending service request",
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
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    self.pending = None;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Refused {
                            error,
                            terminal: true,
                        },
                    })
                }
                FamilyServiceResultV1::CornerSurfaceValidated { corners, kind } => {
                    if corners != pending.corners || kind != pending.kind {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "validated corners/kind do not exactly match the pending ValidateCornerSurface request",
                            false,
                        ));
                    }
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands: self.operands.clone(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::CornerSurface {
                            kind,
                            corners,
                            producer: CornerSurfaceProducerV1::ExactCornerSurface,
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
        id == [0u8; 16]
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

    fn checked_sum(
        correlation: Option<CorrelationV1>,
        parts: &[usize],
    ) -> Result<usize, ErrorV1> {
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

    fn validate_event_value(
        value: &EventValueV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Family(FamilyOptionActionV1::Enter) => Ok(()),
                ParsedInputV1::Point(point)
                | ParsedInputV1::Family(FamilyOptionActionV1::Corner(point)) => {
                    validate_point(*point, correlation, FamilyFieldV1::Input)
                }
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
                    validate_operands(operands, correlation)
                }
            },
            EventValueV1::ServiceReply(reply) => {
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
                    FamilyServiceResultV1::CornerSurfaceValidated { corners, .. } => {
                        if corners.len() > MAX_RECORDS_V1 {
                            return Err(make_error(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::ServiceReply,
                                format!(
                                    "validated corner count {} exceeds V1 limit {MAX_RECORDS_V1}",
                                    corners.len()
                                ),
                                false,
                            ));
                        }
                        for corner in corners {
                            validate_point(*corner, correlation, FamilyFieldV1::ServiceReply)?;
                        }
                        Ok(())
                    }
                    FamilyServiceResultV1::NamedRefusal { error } => {
                        if error.schema_version != SCHEMA_VERSION_V1 {
                            return Err(make_error(
                                ErrorCodeV1::UnsupportedVersion,
                                correlation,
                                FamilyFieldV1::ServiceReply,
                                format!(
                                    "unsupported nested refusal schema_version {}; expected {}",
                                    error.schema_version, SCHEMA_VERSION_V1
                                ),
                                false,
                            ));
                        }
                        if let Some(nested) = error.correlation {
                            if nested.session_id == 0
                                || nested.request_id == 0
                                || is_nil_id(nested.document_id)
                            {
                                return Err(make_error(
                                    ErrorCodeV1::InvalidIdentity,
                                    correlation,
                                    FamilyFieldV1::ServiceReply,
                                    "nested refusal correlation requires nonzero session_id, nonzero request_id, and nonnil document_id",
                                    false,
                                ));
                            }
                        }
                        validate_text_bounds(
                            &error.diagnostic,
                            correlation,
                            FamilyFieldV1::ServiceReply,
                        )
                    }
                }
            }
        }
    }
}
