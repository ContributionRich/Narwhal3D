//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `Dim` command-state and request planning (#958).
//!
//! Creates a linear dimension measuring the horizontal (CPlane X) or vertical
//! (CPlane Y) distance between two extension-line origins in the current
//! construction plane, formatted through `unitformat` at display time while
//! preserving the exact unrounded `f64` measurement.
//!
//! This module is a Rust-only V1 library contract following the offline
//! `other_commands` session pattern (`Session::begin` / `Session::feed`). It
//! never allocates a host command ID, mutates a document directly, or derives
//! measurements from display meshes.
//!
//! # State machine
//!
//! ```text
//! FirstExtensionOrigin --(Point)--> SecondExtensionOrigin --(Point)--> DimensionLineLocation --(Point)--> Ready
//!         |                                                                      ^
//!         +--(Option::Object)--> SelectObject --(ExactObject | Select+Reply)-----+
//! ```
//!
//! `AnnotationStyle` may be invoked at any live input prompt to choose a style
//! by name from the document's `AnnotationStyleTable`; the chosen style persists
//! in the session state across subsequent prompts. `Cancel` (or `Enter` on a
//! fixed prompt) closes the session as `Cancelled` with no document change.

pub mod v1 {
    use narwhal_pure_core::dim_linear::{
        compute_linear_dimension, extract_exact_endpoints, AnnotationStyle, AnnotationStyleTable,
        DimLinearError, DimPlane, ExactObjectSource, LinearDimension,
    };
    use std::sync::Arc;

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/action/plan lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate payload bytes.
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

    /// A typed sub-object reference: owner identity, kind, occurrence, and revision.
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

    /// A captured construction plane.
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

        /// True when every coordinate is finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }

        /// Convert and validate into a `DimPlane`.
        pub fn to_dim_plane(self) -> Result<DimPlane, DimLinearError> {
            DimPlane::new(self.origin, self.x_axis, self.y_axis, self.z_axis)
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

    /// Typed error codes for `Dim`.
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
        InvalidPlane,
        UnknownStyle,
        InvalidExactGeometry,
        TessellationNotAllowed,
    }

    /// Which typed field an error concerns.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        RequestId,
        DocumentRevision,
        FirstOrigin,
        SecondOrigin,
        DimensionLocation,
        Point,
        CPlane,
        AnnotationStyle,
        LayerName,
        Operand,
        ExactObject,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Option,
        Text,
        Selection,
        Plan,
        ConsumeIds,
        Family,
    }

    /// A typed, bounded error.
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
                    "Dim: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "Dim: the error diagnostic exceeds the text limit",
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
    pub enum DimOperationV1 {
        Dim,
    }

    /// Initial options for `Dim`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct DimOptionsV1 {
        pub annotation_style: String,
        pub layer_name: String,
    }

    impl Default for DimOptionsV1 {
        fn default() -> Self {
            Self {
                annotation_style: AnnotationStyle::default_style().name,
                layer_name: "Default".to_owned(),
            }
        }
    }

    /// The family half of the initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: DimOperationV1,
        pub cplane: CPlaneFrameV1,
        pub styles: AnnotationStyleTable,
        pub options: DimOptionsV1,
    }

    /// The complete initial snapshot. Validated before a session is created.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Command options available during `Dim`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum DimOptionV1 {
        /// Select an annotation style by name (or enter interactive style prompt if None).
        AnnotationStyle(Option<String>),
        /// Select an exact line or edge object whose endpoints provide both origins.
        Object,
    }

    /// Parsed user inputs fed to `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Text(String),
        Select(Vec<OperandRefV1>),
        ExactObject {
            operand: Option<OperandRefV1>,
            source: ExactObjectSource,
        },
        Option(DimOptionV1),
    }

    /// A typed service refusal.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Service request emitted when `Select` chooses an object ID whose exact
    /// curve/edge definition must be fetched from the exact geometry host.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveObjectEndpoints { operand: OperandRefV1 },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveObjectEndpoints { .. } => FamilyServiceKindV1::ResolveObjectEndpoints,
            }
        }
    }

    /// Service result for resolving exact curve/edge geometry.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        ObjectEndpointsResolved { source: ExactObjectSource },
        NamedRefusal(NamedRefusal),
    }

    /// Which service a correlation names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveObjectEndpoints,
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

    /// Bounded service request.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Bounded service reply.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Event payload.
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

    /// Session actions available at the current prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        AnnotationStyle,
        Object,
    }

    /// Prompt that an `AwaitInput` step is waiting on.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        FirstExtensionOrigin,
        SecondExtensionOrigin,
        DimensionLineLocation,
        SelectObject,
        AnnotationStyleName,
    }

    impl FamilyPromptV1 {
        /// Prompt label shown to the user.
        pub fn text(self) -> &'static str {
            match self {
                Self::FirstExtensionOrigin => "First extension line origin:",
                Self::SecondExtensionOrigin => "Second extension line origin:",
                Self::DimensionLineLocation => "Dimension line location:",
                Self::SelectObject => "Select line or edge to dimension:",
                Self::AnnotationStyleName => "Annotation style name:",
            }
        }
    }

    /// Unused no-change reason enum kept for V1 shape parity.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Outcome of one step.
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

    /// One reply step.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Undo intent: one linear dimension object added in the active Undo record.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Producer tag for the emitted linear dimension.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimProducerV1 {
        ExactLinearDimension,
    }

    /// Operation-specific plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        LinearDimension {
            dimension: LinearDimension,
            producer: DimProducerV1,
        },
    }

    /// Immutable command plan ready for host application.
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
        /// Validate structural, version, identity, bound, and dimension invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "Dim: unsupported plan schema version",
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
                    "Dim: the plan record count overflows",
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
                        "Dim: the plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Dim: the plan exceeds the record limit",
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
                    "Dim: linear dimension plans do not consume existing objects",
                    false,
                ));
            }
            match &self.family {
                FamilyPlanV1::LinearDimension {
                    dimension,
                    producer: DimProducerV1::ExactLinearDimension,
                } => {
                    dimension.validate().map_err(|e| {
                        ErrorV1::new(
                            map_dim_error_code(&e),
                            correlation,
                            FamilyFieldV1::Plan,
                            &format!("Dim: invalid dimension plan: {e:?}"),
                            false,
                        )
                    })?;
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        FirstExtensionOrigin,
        SecondExtensionOrigin,
        DimensionLineLocation,
        SelectObject,
        AnnotationStyleName,
        Service,
        Closed,
    }

    /// Independent `Dim` command session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        plane: DimPlane,
        styles: Arc<AnnotationStyleTable>,
        active_style_name: String,
        layer_name: String,
        first_origin: Option<Point3>,
        second_origin: Option<Point3>,
        expected_operands: Vec<OperandRefV1>,
        stage: StageV1,
        return_stage: Option<StageV1>,
        pending: Option<ServiceRequestV1>,
        pending_operand: Option<OperandRefV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate initial snapshot and prompt for the first extension-line origin.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let plane = validate_input(&input)?;
            let correlation = input.correlation;
            let active_style_name = input
                .family
                .styles
                .get_by_name(&input.family.options.annotation_style)
                .map(|s| s.name.clone())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::UnknownStyle,
                        Some(correlation),
                        FamilyFieldV1::AnnotationStyle,
                        "Dim: initial annotation style not found",
                        false,
                    )
                })?;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                plane,
                styles: Arc::new(input.family.styles),
                active_style_name,
                layer_name: input.family.options.layer_name,
                first_origin: None,
                second_origin: None,
                expected_operands: Vec::new(),
                stage: StageV1::FirstExtensionOrigin,
                return_stage: None,
                pending: None,
                pending_operand: None,
                next_service_id: 1,
            };
            let actions = session.actions_for_stage(StageV1::FirstExtensionOrigin);
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::FirstExtensionOrigin,
                    diagnostic: None,
                    actions,
                },
            };
            Ok((session, step))
        }

        /// Current prompt, if awaiting user input.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::FirstExtensionOrigin => Some(FamilyPromptV1::FirstExtensionOrigin),
                StageV1::SecondExtensionOrigin => Some(FamilyPromptV1::SecondExtensionOrigin),
                StageV1::DimensionLineLocation => Some(FamilyPromptV1::DimensionLineLocation),
                StageV1::SelectObject => Some(FamilyPromptV1::SelectObject),
                StageV1::AnnotationStyleName => Some(FamilyPromptV1::AnnotationStyleName),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// True once the session is finished (Ready or Cancelled).
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Currently selected annotation style name (persisted across prompts).
        pub fn active_style_name(&self) -> &str {
            &self.active_style_name
        }

        /// Session's annotation style table.
        pub fn style_table(&self) -> &AnnotationStyleTable {
            &self.styles
        }

        /// Outstanding service request, if awaiting exact geometry resolution.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Last accepted correlation.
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
                    "Dim: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    valid_correlation_opt(&event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Dim: unsupported event schema version",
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
                    next.pending_operand = None;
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

        fn actions_for_stage(&self, stage: StageV1) -> Vec<ActionV1> {
            match stage {
                StageV1::FirstExtensionOrigin => {
                    vec![ActionV1::AnnotationStyle, ActionV1::Object]
                }
                StageV1::SecondExtensionOrigin | StageV1::DimensionLineLocation => {
                    vec![ActionV1::AnnotationStyle]
                }
                StageV1::SelectObject
                | StageV1::AnnotationStyleName
                | StageV1::Service
                | StageV1::Closed => Vec::new(),
            }
        }

        fn await_current(&self, diagnostic: Option<ErrorV1>) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(prompt) = self.prompt() else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Dim: session is not at an input prompt",
                ));
            };
            let actions = self.actions_for_stage(self.stage);
            Ok(StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic,
                actions,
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
            self.await_current(Some(ErrorV1::new(
                code,
                Some(self.correlation),
                field,
                diagnostic,
                true,
            )))
        }

        fn admit(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    valid_correlation_opt(correlation),
                    FamilyFieldV1::Correlation,
                    "Dim: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "Dim: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::RequestId,
                    "Dim: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Dim: the request was already accepted",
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
                    "Dim: requests must be consecutive",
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
                        "Dim: a service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => {
                    if self.stage == StageV1::AnnotationStyleName {
                        self.stage = self
                            .return_stage
                            .take()
                            .unwrap_or(StageV1::FirstExtensionOrigin);
                        self.await_current(None)
                    } else {
                        Ok(StepOutcomeV1::Cancelled)
                    }
                }
                ParsedInputV1::Option(opt) => self.handle_option(opt),
                ParsedInputV1::Text(text) => self.handle_text(&text),
                ParsedInputV1::Point(point) => self.handle_point(point),
                ParsedInputV1::Select(operands) => self.handle_select(operands),
                ParsedInputV1::ExactObject { operand, source } => {
                    self.handle_exact_object(operand, source)
                }
            }
        }

        fn handle_option(&mut self, opt: DimOptionV1) -> Result<StepOutcomeV1, ErrorV1> {
            match opt {
                DimOptionV1::AnnotationStyle(Some(name)) => self.apply_style_name(&name),
                DimOptionV1::AnnotationStyle(None) => {
                    if self.stage == StageV1::AnnotationStyleName {
                        return self.await_current(None);
                    }
                    self.return_stage = Some(self.stage);
                    self.stage = StageV1::AnnotationStyleName;
                    self.await_current(None)
                }
                DimOptionV1::Object => {
                    if self.stage != StageV1::FirstExtensionOrigin {
                        return self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Option,
                            "Dim: Object option is only available at the first origin prompt",
                        );
                    }
                    self.stage = StageV1::SelectObject;
                    self.await_current(None)
                }
            }
        }

        fn apply_style_name(&mut self, name: &str) -> Result<StepOutcomeV1, ErrorV1> {
            let trimmed = name.trim();
            if let Some(style) = self.styles.get_by_name(trimmed) {
                self.active_style_name = style.name.clone();
                if self.stage == StageV1::AnnotationStyleName {
                    self.stage = self
                        .return_stage
                        .take()
                        .unwrap_or(StageV1::FirstExtensionOrigin);
                }
                self.await_current(None)
            } else {
                let preview = truncate_utf8(trimmed, 128);
                let suffix = if preview.len() < trimmed.len() {
                    "..."
                } else {
                    ""
                };
                self.retry(
                    ErrorCodeV1::UnknownStyle,
                    FamilyFieldV1::AnnotationStyle,
                    &format!("Dim: unknown annotation style '{preview}{suffix}'"),
                )
            }
        }

        fn handle_text(&mut self, text: &str) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::AnnotationStyleName {
                return self.apply_style_name(text);
            }
            let trimmed = text.trim();
            if trimmed.eq_ignore_ascii_case("Object") {
                return self.handle_option(DimOptionV1::Object);
            }
            if trimmed.eq_ignore_ascii_case("AnnotationStyle") {
                return self.handle_option(DimOptionV1::AnnotationStyle(None));
            }
            if let Some((prefix, rest)) = trimmed.split_once('=') {
                if prefix.trim().eq_ignore_ascii_case("AnnotationStyle") {
                    return self.apply_style_name(rest);
                }
            }
            self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "Dim: unrecognized text input at this prompt",
            )
        }

        fn handle_point(&mut self, point: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::FirstExtensionOrigin => {
                    self.first_origin = Some(point);
                    self.second_origin = None;
                    self.expected_operands.clear();
                    self.stage = StageV1::SecondExtensionOrigin;
                    self.await_current(None)
                }
                StageV1::SecondExtensionOrigin => {
                    self.second_origin = Some(point);
                    self.stage = StageV1::DimensionLineLocation;
                    self.await_current(None)
                }
                StageV1::DimensionLineLocation => self.finish_dimension(point),
                StageV1::SelectObject | StageV1::AnnotationStyleName => self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Point,
                    "Dim: a point cannot answer this prompt",
                ),
                StageV1::Service | StageV1::Closed => Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Dim: point received outside an input prompt",
                )),
            }
        }

        fn handle_select(&mut self, operands: Vec<OperandRefV1>) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::FirstExtensionOrigin && self.stage != StageV1::SelectObject {
                return self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "Dim: object selection is not active at this prompt",
                );
            }
            if operands.len() != 1 {
                return self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "Dim: select exactly one line or edge object",
                );
            }
            let Some(operand) = operands.into_iter().next() else {
                return self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "Dim: select exactly one line or edge object",
                );
            };
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "Dim: the service request counter is exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ResolveObjectEndpoints,
                },
                request: FamilyServiceRequestV1::ResolveObjectEndpoints {
                    operand: operand.clone(),
                },
            };
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            self.pending_operand = Some(operand);
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn handle_exact_object(
            &mut self,
            operand: Option<OperandRefV1>,
            source: ExactObjectSource,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::FirstExtensionOrigin && self.stage != StageV1::SelectObject {
                return self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::ExactObject,
                    "Dim: object input is only accepted at first origin or SelectObject",
                );
            }
            match extract_exact_endpoints(&source) {
                Ok((p1, p2)) => {
                    self.first_origin = Some(p1);
                    self.second_origin = Some(p2);
                    self.expected_operands = operand.into_iter().collect();
                    // Prompt 2 is skipped when Object supplies both exact endpoints.
                    self.stage = StageV1::DimensionLineLocation;
                    self.await_current(None)
                }
                Err(DimLinearError::TessellationNotAllowed) => Ok(StepOutcomeV1::Refused {
                    error: self.error(
                        ErrorCodeV1::TessellationNotAllowed,
                        Some(self.correlation),
                        FamilyFieldV1::ExactObject,
                        "Dim: exact curve or master edge required; display mesh proxies are refused",
                    ),
                    terminal: false,
                }),
                Err(err) => self.retry(
                    map_dim_error_code(&err),
                    FamilyFieldV1::ExactObject,
                    &format!("Dim: invalid exact object geometry: {err:?}"),
                ),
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
                    "Dim: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "Dim: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "Dim: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "Dim: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "Dim: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "Dim: the service reply has the wrong kind",
                ));
            }
            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::ObjectEndpointsResolved { source } => {
                    let (p1, p2) = extract_exact_endpoints(&source).map_err(|err| {
                        self.error(
                            map_dim_error_code(&err),
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            &format!("Dim: service returned invalid object endpoints: {err:?}"),
                        )
                    })?;
                    self.pending = None;
                    self.first_origin = Some(p1);
                    self.second_origin = Some(p2);
                    if let Some(op) = self.pending_operand.take() {
                        self.expected_operands = vec![op];
                    }
                    self.stage = StageV1::DimensionLineLocation;
                    self.await_current(None)
                }
            }
        }

        fn finish_dimension(&mut self, location: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            let (Some(p1), Some(p2)) = (self.first_origin, self.second_origin) else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Dim: extension-line origins are incomplete",
                ));
            };
            let style = self
                .styles
                .get_by_name(&self.active_style_name)
                .ok_or_else(|| {
                    self.error(
                        ErrorCodeV1::UnknownStyle,
                        Some(self.correlation),
                        FamilyFieldV1::AnnotationStyle,
                        "Dim: active annotation style is missing",
                    )
                })?;
            let dimension =
                compute_linear_dimension(&self.plane, p1, p2, location, style, &self.layer_name)
                    .map_err(|err| {
                        self.error(
                            map_dim_error_code(&err),
                            Some(self.correlation),
                            FamilyFieldV1::DimensionLocation,
                            &format!("Dim: failed to compute linear dimension: {err:?}"),
                        )
                    })?;
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands: self.expected_operands.clone(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::LinearDimension {
                    dimension,
                    producer: DimProducerV1::ExactLinearDimension,
                },
            };
            plan.validate()?;
            Ok(StepOutcomeV1::Ready { plan })
        }
    }

    fn map_dim_error_code(err: &DimLinearError) -> ErrorCodeV1 {
        match err {
            DimLinearError::NonFiniteInput(_) => ErrorCodeV1::NonFinite,
            DimLinearError::DegeneratePlane(_)
            | DimLinearError::NonOrthonormalPlane
            | DimLinearError::LeftHandedPlane => ErrorCodeV1::InvalidPlane,
            DimLinearError::TessellationNotAllowed => ErrorCodeV1::TessellationNotAllowed,
            DimLinearError::UnknownStyle(_) => ErrorCodeV1::UnknownStyle,
            DimLinearError::LimitExceeded(_) => ErrorCodeV1::LimitExceeded,
            DimLinearError::InvalidExactCurve(_)
            | DimLinearError::InvalidStyle(_)
            | DimLinearError::DuplicateStyle(_)
            | DimLinearError::FormatFailed(_)
            | DimLinearError::CorruptRecord(_) => ErrorCodeV1::InvalidExactGeometry,
        }
    }

    fn valid_correlation_opt(correlation: &CorrelationV1) -> Option<CorrelationV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || correlation.document_id == [0; 16]
        {
            None
        } else {
            Some(*correlation)
        }
    }

    fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
        if s.len() <= max_bytes {
            return s;
        }
        let mut end = max_bytes;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        &s[..end]
    }

    fn validate_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || correlation.document_id == [0; 16]
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                None,
                FamilyFieldV1::Correlation,
                "Dim: the correlation identity is nil",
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
                "Dim: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "Dim: a component owner identity is nil",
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

    fn validate_input(input: &InputV1) -> Result<DimPlane, ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "Dim: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "Dim: begin uses request 1",
                false,
            ));
        }
        let records = operand_records(&input.operands).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::Operand,
                "Dim: the operand list overflows",
                false,
            )
        })?;
        if records > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::Operand,
                "Dim: the operand list exceeds the record limit",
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
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Dim: the input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Dim: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "Dim: the construction plane is not finite",
                false,
            ));
        }
        let plane = input.family.cplane.to_dim_plane().map_err(|err| {
            ErrorV1::new(
                map_dim_error_code(&err),
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                &format!("Dim: invalid construction plane: {err:?}"),
                false,
            )
        })?;
        if input.family.options.layer_name.trim().is_empty()
            || input.family.options.layer_name.len() > MAX_TEXT_BYTES
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(input.correlation),
                FamilyFieldV1::LayerName,
                "Dim: invalid current layer name",
                false,
            ));
        }
        let mut total_payload = input
            .family
            .options
            .annotation_style
            .len()
            .checked_add(input.family.options.layer_name.len())
            .ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(input.correlation),
                    FamilyFieldV1::Family,
                    "Dim: initial payload size overflows",
                    false,
                )
            })?;
        for style in input.family.styles.styles() {
            let style_bytes = style
                .name
                .len()
                .checked_add(style.prefix.len())
                .and_then(|n| n.checked_add(style.suffix.len()))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(input.correlation),
                        FamilyFieldV1::AnnotationStyle,
                        "Dim: style table payload size overflows",
                        false,
                    )
                })?;
            total_payload = total_payload.checked_add(style_bytes).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(input.correlation),
                    FamilyFieldV1::AnnotationStyle,
                    "Dim: style table payload size overflows",
                    false,
                )
            })?;
        }
        if total_payload > MAX_PAYLOAD_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::Family,
                "Dim: initial payload exceeds MAX_PAYLOAD_BYTES",
                false,
            ));
        }
        match input.family.operation {
            DimOperationV1::Dim => {}
        }
        Ok(plane)
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = valid_correlation_opt(&event.correlation);
        match &event.value {
            EventValueV1::Parsed(input) => match input {
                ParsedInputV1::Text(text) => {
                    if text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Text,
                            "Dim: the text exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    let records = operand_records(operands).ok_or_else(|| {
                        ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Operand,
                            "Dim: the selection overflows",
                            false,
                        )
                    })?;
                    if records > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Operand,
                            "Dim: the selection exceeds the record limit",
                            false,
                        ));
                    }
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::Point(point) => {
                    if !point.iter().all(|v| v.is_finite()) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Point,
                            "Dim: the point is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::ExactObject { operand, source: _ } => {
                    if let Some(op) = operand {
                        validate_operand(op)?;
                    }
                }
                ParsedInputV1::Option(DimOptionV1::AnnotationStyle(Some(name))) => {
                    if name.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::AnnotationStyle,
                            "Dim: the style name exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Option(DimOptionV1::AnnotationStyle(None))
                | ParsedInputV1::Option(DimOptionV1::Object) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        correlation,
                        FamilyFieldV1::SchemaVersion,
                        "Dim: unsupported service reply schema version",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }
}
