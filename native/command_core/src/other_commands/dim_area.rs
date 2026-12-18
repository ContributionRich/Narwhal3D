//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `DimArea` command-state and request planning (Issue #955).
//!
//! Annotates the exact area of a closed planar curve, surface, polysurface,
//! polysurface face, hatch, or explicit mesh as a live field. Exact area
//! integration is delegated to [`narwhal_pure_core::dim_area`] (which reuses
//! `planar_area` and `surface_mass` exact quadrature and strictly ignores
//! attached coarse display proxy meshes).
//!
//! This module follows the `other_commands` V1 Rust-only library contract
//! pattern: it is not a runtime ABI, C export, or host dispatch registration.
//! Production `NATIVE` catalog registration in `catalog.rs` stays deferred
//! until `DimArea` is added to the host registry, menubar, and UI content.
//!
//! # State machine
//!
//! ```text
//! SelectTarget -> AwaitService (ResolveAreaTarget) -> PlaceTextPoint (if Type=Text) -> Ready
//!                                                  -> PlaceArrowPoint -> PlaceLeaderPoint (until Enter, if Type=Leader) -> Ready
//! ```
//!
//! Options (`Type=Leader|Text`, `AnnotationStyle`) persist in the session state
//! across retries and prompt transitions. Cancelling at any prompt (or while
//! awaiting a service reply) returns `StepOutcomeV1::Cancelled` without emitting
//! a plan or changing the document.

pub mod v1 {
    use narwhal_pure_core::dim_area::{
        compute_area, AnnotationStyle, AreaError, AreaField, AreaGeometry, AreaSourceKind,
        AreaTargetRef, ComponentKind, ComponentRef, DimAreaPlacement, FieldStatus,
    };

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across operand/leader-point/plan lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;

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

    impl From<ComponentKindV1> for ComponentKind {
        fn from(value: ComponentKindV1) -> Self {
            match value {
                ComponentKindV1::Face => Self::Face,
                ComponentKindV1::Edge => Self::Edge,
                ComponentKindV1::Vertex => Self::Vertex,
            }
        }
    }

    /// A typed sub-object reference: owner identity, kind, occurrence, and revision.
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

    impl OperandRefV1 {
        /// Converts this command-layer operand reference into a pure-core [`AreaTargetRef`].
        pub fn to_area_target(self) -> AreaTargetRef {
            AreaTargetRef {
                object_id: self.object_id,
                revision: self.revision,
                component: self.component.map(|c| ComponentRef {
                    owner_id: c.owner_id,
                    kind: c.kind.into(),
                    occurrence: c.occurrence,
                    revision: c.revision,
                }),
            }
        }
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

    /// Typed error alternatives for `DimArea`.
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
        InvalidSelection,
        CurveNotClosed,
        CurveNotPlanar,
        InvalidGeometry,
        InvalidStyle,
        InvalidPlacement,
    }

    /// Which typed field an error concerns.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        RequestId,
        DocumentRevision,
        CPlane,
        Operand,
        Selection,
        Option,
        AnnotationStyle,
        Point,
        Scalar,
        Text,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Plan,
        ConsumeIds,
        Family,
    }

    /// A typed, bounded error.
    #[derive(Clone, Debug, PartialEq, Eq)]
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
                    "DimArea: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "DimArea: the error diagnostic exceeds the text limit",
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
    pub enum DimAreaOperationV1 {
        DimArea,
    }

    /// Placement type option (`Type=Leader|Text`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum AnnotationTypeV1 {
        Leader,
        Text,
    }

    /// Persistent `DimArea` command options.
    #[derive(Clone, Debug, PartialEq)]
    pub struct DimAreaOptionsV1 {
        pub annotation_type: AnnotationTypeV1,
        pub annotation_style: AnnotationStyle,
    }

    impl Default for DimAreaOptionsV1 {
        fn default() -> Self {
            Self {
                annotation_type: AnnotationTypeV1::Leader,
                annotation_style: AnnotationStyle::default(),
            }
        }
    }

    /// The family half of the initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: DimAreaOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: DimAreaOptionsV1,
    }

    /// The complete initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Option mutation events supported by `DimArea`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum DimAreaOptionV1 {
        Type(AnnotationTypeV1),
        AnnotationStyle(AnnotationStyle),
    }

    /// A parsed answer at a `DimArea` prompt.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        Option(DimAreaOptionV1),
    }

    /// A typed service refusal.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Which service a correlation names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveAreaTarget,
    }

    /// The service request for `DimArea`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ResolveAreaTarget { target: OperandRefV1 },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveAreaTarget { .. } => FamilyServiceKindV1::ResolveAreaTarget,
            }
        }
    }

    /// The service reply payload for `DimArea`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        TargetGeometry {
            target: OperandRefV1,
            geometry: AreaGeometry,
        },
        NamedRefusal(NamedRefusal),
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

    /// A bounded service request.
    #[derive(Clone, Debug, PartialEq, Eq)]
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

    /// One event payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// One bounded session event.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Declared session actions. `DimArea` declares none.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

    /// Prompts exposed by `DimArea`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectTarget,
        PlaceTextPoint,
        PlaceArrowPoint,
        PlaceLeaderPoint,
    }

    impl FamilyPromptV1 {
        /// Prompt text presented to the caller.
        pub fn text(self) -> &'static str {
            match self {
                Self::SelectTarget => {
                    "Select closed planar curve, surface, polysurface, face, hatch or mesh:"
                }
                Self::PlaceTextPoint => "Text location:",
                Self::PlaceArrowPoint => "Leader arrow point:",
                Self::PlaceLeaderPoint => "Next leader point (Enter when done):",
            }
        }
    }

    /// Why an accepted event produced no change. Unused by `DimArea`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// The typed outcome of one step.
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

    /// One reply step. Always schema version 1.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// The Undo intent of a plan. `DimArea` creates one live annotation in one Undo record.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// How the planned area annotation is produced.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimAreaProducerV1 {
        LiveAreaField,
    }

    /// Operation-specific plan data.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        DimArea {
            annotation_type: AnnotationTypeV1,
            field: AreaField,
            producer: DimAreaProducerV1,
        },
    }

    /// An immutable intent ready for single-Undo application by the host.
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
        /// Structural, version, identity, bound, and family invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "DimArea: unsupported plan schema version",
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
                    "DimArea: the plan record count overflows",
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
                        "DimArea: the plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimArea: the plan exceeds the record limit",
                    false,
                ));
            }
            if 1 > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimArea: the plan exceeds the output-instance limit",
                    false,
                ));
            }
            if self.expected_operands.len() != 1 || !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidSelection,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimArea: plan must reference exactly one target and consume no geometry",
                    false,
                ));
            }
            for operand in &self.expected_operands {
                validate_operand(operand)?;
            }
            match &self.family {
                FamilyPlanV1::DimArea {
                    annotation_type,
                    field,
                    producer: _,
                } => {
                    let placement_records = match &field.placement {
                        DimAreaPlacement::Text { .. } => 0usize,
                        DimAreaPlacement::Leader { leader_points, .. } => leader_points.len(),
                    };
                    let total_records =
                        records.checked_add(placement_records).ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::Plan,
                                "DimArea: the plan record count overflows",
                                false,
                            )
                        })?;
                    if total_records > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimArea: the plan exceeds the record limit",
                            false,
                        ));
                    }
                    if field.style.name.len() > MAX_TEXT_BYTES
                        || field.style.unit_suffix.len() > MAX_TEXT_BYTES
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::AnnotationStyle,
                            "DimArea: annotation style text exceeds the text limit",
                            false,
                        ));
                    }
                    if field.target != self.expected_operands[0].to_area_target() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidSelection,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimArea: area field target disagrees with expected operand",
                            false,
                        ));
                    }
                    field.style.validate().map_err(|_| {
                        ErrorV1::new(
                            ErrorCodeV1::InvalidStyle,
                            correlation,
                            FamilyFieldV1::AnnotationStyle,
                            "DimArea: invalid annotation style",
                            false,
                        )
                    })?;
                    field.placement.validate().map_err(|_| {
                        ErrorV1::new(
                            ErrorCodeV1::InvalidPlacement,
                            correlation,
                            FamilyFieldV1::Point,
                            "DimArea: invalid annotation placement",
                            false,
                        )
                    })?;
                    let placement_matches = matches!(
                        (*annotation_type, &field.placement),
                        (AnnotationTypeV1::Text, DimAreaPlacement::Text { .. })
                            | (AnnotationTypeV1::Leader, DimAreaPlacement::Leader { .. })
                    );
                    if !placement_matches {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidPlacement,
                            correlation,
                            FamilyFieldV1::Option,
                            "DimArea: annotation placement disagrees with Type option",
                            false,
                        ));
                    }
                    let Some(area) = field.exact_area else {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidGeometry,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimArea: area field must hold a valid exact area",
                            false,
                        ));
                    };
                    if !area.is_finite() || area <= 0.0 || field.status != FieldStatus::Valid {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidGeometry,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimArea: exact area must be positive and finite",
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
        SelectTarget,
        Service,
        PlaceTextPoint,
        PlaceArrowPoint,
        PlaceLeaderPoint,
        Closed,
    }

    /// One independent `DimArea` session. Owns persisted options, measured area,
    /// and placement state; sessions share no mutable state.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        #[allow(dead_code)]
        frame: CPlaneFrameV1,
        options: DimAreaOptionsV1,
        pending_target: Option<OperandRefV1>,
        selected_target: Option<OperandRefV1>,
        resolved_revision: Option<u64>,
        measured_area: Option<f64>,
        source_kind: Option<AreaSourceKind>,
        arrow_point: Option<Point3>,
        leader_points: Vec<Point3>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validates the initial snapshot and begins at `SelectTarget`.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                frame: input.family.cplane,
                options: input.family.options,
                pending_target: None,
                selected_target: None,
                resolved_revision: None,
                measured_area: None,
                source_kind: None,
                arrow_point: None,
                leader_points: Vec::new(),
                stage: StageV1::SelectTarget,
                pending: None,
                next_service_id: 1,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::SelectTarget,
                    diagnostic: None,
                    actions: Vec::new(),
                },
            };
            Ok((session, step))
        }

        /// Returns the prompt the session is waiting on, if any.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectTarget => Some(FamilyPromptV1::SelectTarget),
                StageV1::PlaceTextPoint => Some(FamilyPromptV1::PlaceTextPoint),
                StageV1::PlaceArrowPoint => Some(FamilyPromptV1::PlaceArrowPoint),
                StageV1::PlaceLeaderPoint => Some(FamilyPromptV1::PlaceLeaderPoint),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// Returns the persisted session options (`Type`, `AnnotationStyle`).
        pub fn options(&self) -> &DimAreaOptionsV1 {
            &self.options
        }

        /// Returns `true` once the session has terminated.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Returns the outstanding service request, if awaiting one.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Returns the last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Progresses the session by one event. On `Err`, the session is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "DimArea: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "DimArea: unsupported event schema version",
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;
            let correlation = event.correlation;
            if matches!(
                self.stage,
                StageV1::PlaceTextPoint | StageV1::PlaceArrowPoint | StageV1::PlaceLeaderPoint
            ) {
                if let Some(resolved_rev) = self.resolved_revision {
                    if correlation.document_revision != resolved_rev {
                        return Err(self.error(
                            ErrorCodeV1::StaleRevision,
                            Some(correlation),
                            FamilyFieldV1::DocumentRevision,
                            "DimArea: document revision changed after target resolution",
                        ));
                    }
                }
            }
            // Fast in-place path for leader point appends to avoid O(n^2) list cloning.
            if self.stage == StageV1::PlaceLeaderPoint {
                if let EventValueV1::Parsed(ParsedInputV1::Point(point)) = event.value {
                    self.check_leader_point_limit(correlation)?;
                    self.leader_points.push(point);
                    self.correlation = correlation;
                    self.revision = correlation.document_revision;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: FamilyPromptV1::PlaceLeaderPoint,
                            diagnostic: None,
                            actions: Vec::new(),
                        },
                    });
                }
            }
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

        fn check_leader_point_limit(&self, correlation: CorrelationV1) -> Result<(), ErrorV1> {
            let operand_recs: usize = self
                .selected_target
                .map(|t| {
                    if t.component.is_some() {
                        2usize
                    } else {
                        1usize
                    }
                })
                .unwrap_or(0);
            let next_total = operand_recs
                .checked_add(self.leader_points.len())
                .and_then(|n| n.checked_add(1));
            if next_total.is_none_or(|n| n > MAX_RECORDS) {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Point,
                    "DimArea: leader point count exceeds the record limit",
                ));
            }
            Ok(())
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
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::SelectTarget);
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
                    "DimArea: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "DimArea: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimArea: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimArea: the request was already accepted",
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
                    "DimArea: requests must be consecutive",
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
                        "DimArea: a service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => self.handle_enter(),
                ParsedInputV1::Option(opt) => Ok(self.apply_option(opt)),
                ParsedInputV1::Text(text) => Ok(self.handle_text(&text)),
                ParsedInputV1::Select(operands) => self.handle_select(operands),
                ParsedInputV1::Point(pt) => self.handle_point(pt),
                ParsedInputV1::Scalar(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Scalar,
                    "DimArea: numeric input is not valid at this prompt",
                )),
            }
        }

        fn handle_enter(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::PlaceLeaderPoint => {
                    if self.leader_points.is_empty() {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidPlacement,
                            FamilyFieldV1::Point,
                            "DimArea: pick at least one leader point before pressing Enter",
                        ));
                    }
                    let Some(arrow_point) = self.arrow_point else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(self.correlation),
                            FamilyFieldV1::Point,
                            "DimArea: arrow point is missing",
                        ));
                    };
                    let placement = DimAreaPlacement::Leader {
                        arrow_point,
                        leader_points: self.leader_points.clone(),
                    };
                    let plan = self.build_plan(placement)?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
                StageV1::SelectTarget | StageV1::PlaceTextPoint | StageV1::PlaceArrowPoint => {
                    Ok(StepOutcomeV1::Cancelled)
                }
                StageV1::Service | StageV1::Closed => Ok(StepOutcomeV1::Cancelled),
            }
        }

        fn apply_option(&mut self, opt: DimAreaOptionV1) -> StepOutcomeV1 {
            match opt {
                DimAreaOptionV1::Type(kind) => {
                    self.options.annotation_type = kind;
                    match (self.stage, kind) {
                        (
                            StageV1::PlaceArrowPoint | StageV1::PlaceLeaderPoint,
                            AnnotationTypeV1::Text,
                        ) => {
                            self.arrow_point = None;
                            self.leader_points.clear();
                            self.stage = StageV1::PlaceTextPoint;
                        }
                        (StageV1::PlaceTextPoint, AnnotationTypeV1::Leader) => {
                            self.arrow_point = None;
                            self.leader_points.clear();
                            self.stage = StageV1::PlaceArrowPoint;
                        }
                        _ => {}
                    }
                    StepOutcomeV1::AwaitInput {
                        prompt: self.prompt().unwrap_or(FamilyPromptV1::SelectTarget),
                        diagnostic: None,
                        actions: Vec::new(),
                    }
                }
                DimAreaOptionV1::AnnotationStyle(style) => {
                    if style.name.len() > MAX_TEXT_BYTES || style.unit_suffix.len() > MAX_TEXT_BYTES
                    {
                        return self.retry(
                            ErrorCodeV1::LimitExceeded,
                            FamilyFieldV1::AnnotationStyle,
                            "DimArea: annotation style text exceeds the text limit",
                        );
                    }
                    if style.validate().is_err() {
                        return self.retry(
                            ErrorCodeV1::InvalidStyle,
                            FamilyFieldV1::AnnotationStyle,
                            "DimArea: invalid annotation style",
                        );
                    }
                    self.options.annotation_style = style;
                    StepOutcomeV1::AwaitInput {
                        prompt: self.prompt().unwrap_or(FamilyPromptV1::SelectTarget),
                        diagnostic: None,
                        actions: Vec::new(),
                    }
                }
            }
        }

        fn handle_text(&mut self, text: &str) -> StepOutcomeV1 {
            let trimmed = text.trim();
            if trimmed.eq_ignore_ascii_case("Type=Leader") {
                return self.apply_option(DimAreaOptionV1::Type(AnnotationTypeV1::Leader));
            }
            if trimmed.eq_ignore_ascii_case("Type=Text") {
                return self.apply_option(DimAreaOptionV1::Type(AnnotationTypeV1::Text));
            }
            if let Some(rest) = trimmed
                .strip_prefix("AnnotationStyle=")
                .or_else(|| trimmed.strip_prefix("annotationstyle="))
            {
                let mut updated = self.options.annotation_style.clone();
                updated.name = rest.trim().to_owned();
                return self.apply_option(DimAreaOptionV1::AnnotationStyle(updated));
            }
            self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "DimArea: unrecognised option or text at this prompt",
            )
        }

        fn handle_select(&mut self, operands: Vec<OperandRefV1>) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::SelectTarget {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DimArea: target selection is already complete; pick placement point",
                ));
            }
            if operands.len() != 1 {
                return Ok(self.retry(
                    ErrorCodeV1::InvalidSelection,
                    FamilyFieldV1::Selection,
                    "DimArea: select one closed planar curve, surface, polysurface, face, hatch or mesh",
                ));
            }
            let target = operands[0];
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "DimArea: the service request counter is exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ResolveAreaTarget,
                },
                request: FamilyServiceRequestV1::ResolveAreaTarget { target },
            };
            self.pending_target = Some(target);
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn handle_point(&mut self, point: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::SelectTarget => Ok(self.retry(
                    ErrorCodeV1::InvalidSelection,
                    FamilyFieldV1::Selection,
                    "DimArea: select a geometry target before picking placement points",
                )),
                StageV1::PlaceTextPoint => {
                    let plan = self.build_plan(DimAreaPlacement::Text { text_point: point })?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
                StageV1::PlaceArrowPoint => {
                    self.arrow_point = Some(point);
                    self.leader_points.clear();
                    self.stage = StageV1::PlaceLeaderPoint;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1::PlaceLeaderPoint,
                        diagnostic: None,
                        actions: Vec::new(),
                    })
                }
                StageV1::PlaceLeaderPoint => {
                    self.check_leader_point_limit(self.correlation)?;
                    self.leader_points.push(point);
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1::PlaceLeaderPoint,
                        diagnostic: None,
                        actions: Vec::new(),
                    })
                }
                StageV1::Service | StageV1::Closed => Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "DimArea: point input is not valid in this stage",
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
                    "DimArea: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "DimArea: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "DimArea: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                self.pending = None;
                self.pending_target = None;
                self.stage = StageV1::SelectTarget;
                return Ok(StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::SelectTarget,
                    diagnostic: Some(ErrorV1::new(
                        ErrorCodeV1::StaleRevision,
                        Some(*event),
                        FamilyFieldV1::DocumentRevision,
                        "DimArea: the document changed while resolving target; re-select target",
                        true,
                    )),
                    actions: Vec::new(),
                });
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "DimArea: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "DimArea: the service reply has the wrong kind",
                ));
            }
            self.pending = None;
            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                    if refusal.error.retryable {
                        self.pending_target = None;
                        self.stage = StageV1::SelectTarget;
                        Ok(StepOutcomeV1::AwaitInput {
                            prompt: FamilyPromptV1::SelectTarget,
                            diagnostic: Some(refusal.error),
                            actions: Vec::new(),
                        })
                    } else {
                        Ok(StepOutcomeV1::Refused {
                            error: refusal.error,
                            terminal: true,
                        })
                    }
                }
                FamilyServiceResultV1::TargetGeometry { target, geometry } => {
                    validate_operand(&target)?;
                    if Some(target) != self.pending_target {
                        return Err(self.error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            "DimArea: service reply target does not match selected operand",
                        ));
                    }
                    self.pending_target = None;
                    match compute_area(&geometry) {
                        Ok(measured) => {
                            self.selected_target = Some(target);
                            self.resolved_revision = Some(event.document_revision);
                            self.measured_area = Some(measured.area);
                            self.source_kind = Some(measured.source_kind);
                            self.arrow_point = None;
                            self.leader_points.clear();
                            self.stage = match self.options.annotation_type {
                                AnnotationTypeV1::Text => StageV1::PlaceTextPoint,
                                AnnotationTypeV1::Leader => StageV1::PlaceArrowPoint,
                            };
                            Ok(StepOutcomeV1::AwaitInput {
                                prompt: self.prompt().unwrap_or(FamilyPromptV1::PlaceTextPoint),
                                diagnostic: None,
                                actions: Vec::new(),
                            })
                        }
                        Err(err) => {
                            self.stage = StageV1::SelectTarget;
                            let (code, msg) = map_area_error(&err);
                            Ok(StepOutcomeV1::AwaitInput {
                                prompt: FamilyPromptV1::SelectTarget,
                                diagnostic: Some(ErrorV1::new(
                                    code,
                                    Some(*event),
                                    FamilyFieldV1::Selection,
                                    msg,
                                    true,
                                )),
                                actions: Vec::new(),
                            })
                        }
                    }
                }
            }
        }

        fn build_plan(&self, placement: DimAreaPlacement) -> Result<PlanV1, ErrorV1> {
            let Some(target) = self.selected_target else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Selection,
                    "DimArea: no target has been resolved",
                ));
            };
            let Some(area) = self.measured_area else {
                return Err(self.error(
                    ErrorCodeV1::InvalidGeometry,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "DimArea: exact area has not been measured",
                ));
            };
            let Some(source_kind) = self.source_kind else {
                return Err(self.error(
                    ErrorCodeV1::InvalidGeometry,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "DimArea: area source kind is missing",
                ));
            };
            if let Err(err) = placement.validate() {
                let (code, msg) = map_area_error(&err);
                return Err(self.error(code, Some(self.correlation), FamilyFieldV1::Point, msg));
            }
            let field = AreaField {
                target: target.to_area_target(),
                style: self.options.annotation_style.clone(),
                placement,
                source_kind,
                exact_area: Some(area),
                status: FieldStatus::Valid,
            };
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands: vec![target],
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::DimArea {
                    annotation_type: self.options.annotation_type,
                    field,
                    producer: DimAreaProducerV1::LiveAreaField,
                },
            };
            plan.validate()?;
            Ok(plan)
        }
    }

    fn map_area_error(err: &AreaError) -> (ErrorCodeV1, &'static str) {
        match err {
            AreaError::CurveNotClosed => (
                ErrorCodeV1::CurveNotClosed,
                "DimArea: selected curve is open; a closed planar curve is required",
            ),
            AreaError::CurveNotPlanar => (
                ErrorCodeV1::CurveNotPlanar,
                "DimArea: selected curve is not planar",
            ),
            AreaError::NonCoplanarHole => (
                ErrorCodeV1::CurveNotPlanar,
                "DimArea: inner hole loop is not coplanar with outer loop",
            ),
            AreaError::DegenerateArea
            | AreaError::InvalidSurface
            | AreaError::InvalidMesh
            | AreaError::EmptyPolysurface
            | AreaError::UnrecognisedRecord => (
                ErrorCodeV1::InvalidGeometry,
                "DimArea: selected geometry has invalid or zero area",
            ),
            AreaError::NonFiniteInput => (
                ErrorCodeV1::NonFinite,
                "DimArea: geometry contains non-finite coordinates",
            ),
            AreaError::InvalidStyle | AreaError::FormatFailed => (
                ErrorCodeV1::InvalidStyle,
                "DimArea: invalid annotation style",
            ),
            AreaError::InvalidPlacement => (
                ErrorCodeV1::InvalidPlacement,
                "DimArea: invalid annotation placement",
            ),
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
                "DimArea: the correlation identity is nil",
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
                "DimArea: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "DimArea: a component owner identity is nil",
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

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "DimArea: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "DimArea: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "DimArea: the operand list exceeds the record limit",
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
                    "DimArea: the input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DimArea: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "DimArea: the construction plane is not finite",
                false,
            ));
        }
        if input.family.options.annotation_style.name.len() > MAX_TEXT_BYTES
            || input.family.options.annotation_style.unit_suffix.len() > MAX_TEXT_BYTES
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::AnnotationStyle,
                "DimArea: annotation style text exceeds the text limit",
                false,
            ));
        }
        if input.family.options.annotation_style.validate().is_err() {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidStyle,
                Some(input.correlation),
                FamilyFieldV1::AnnotationStyle,
                "DimArea: invalid initial annotation style",
                false,
            ));
        }
        match input.family.operation {
            DimAreaOperationV1::DimArea => {}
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
                            "DimArea: the text exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "DimArea: the selection exceeds the record limit",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::Point(point) => {
                    if !point.iter().all(|v| v.is_finite()) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::Point,
                            "DimArea: the point is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Scalar(value) => {
                    if !value.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::Scalar,
                            "DimArea: the scalar is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Enter | ParsedInputV1::Cancel => {}
                ParsedInputV1::Option(DimAreaOptionV1::Type(_)) => {}
                ParsedInputV1::Option(DimAreaOptionV1::AnnotationStyle(style)) => {
                    if style.name.len() > MAX_TEXT_BYTES || style.unit_suffix.len() > MAX_TEXT_BYTES
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::AnnotationStyle,
                            "DimArea: annotation style text exceeds the text limit",
                            false,
                        ));
                    }
                }
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "DimArea: unsupported service reply schema version",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }
}
