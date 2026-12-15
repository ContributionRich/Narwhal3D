//! `EdgeSrf` family-local command state (#716).
//!
//! This is the offline V1 foundation for the `EdgeSrf` command: it admits
//! resolved exact edge records, keeps the pick order and edge occurrence IDs,
//! and emits exactly one exact-surface request. It does not create or edit
//! curves, run the Coons solver, generate previews or mutate a document, and
//! it does not activate any runtime dispatch (no `CommandId`, catalog entry,
//! protocol route or C ABI record is added).
//!
//! Compatibility source (READ, not modified): `narwhal3d/commands.py`
//! `EdgeSrfCmd` ("Select 2, 3, or 4 open curves", `cancel_on_empty_set`,
//! only curves can be edges) and `narwhal3d/bridge.py` `make_edge_srf`
//! (2/3/4 curves, open curves only). The session only decides whether a
//! boundary set may be sent to that exact service and which exact curves, in
//! pick order, the request carries. Exact curve and surface identities are
//! owned `ExactRefV1` values from the existing exact-service boundary: no
//! Python object, borrowed SDK pointer, display name or callback is retained.
//!
//! The common V1 envelope (required by #716 even for this offline
//! deliverable) is implemented here, family-locally:
//!
//! - Every input, event, step, error, service request/reply and plan carries
//!   `schema_version` exactly 1.
//! - `begin` consumes correlation request 1 for a nonzero session on a
//!   non-nil document at a fixed revision; accepted feed events must carry
//!   the next consecutive request ID. Rejected malformed, version,
//!   correlation, bounds or reply events change neither the collected
//!   boundaries nor the accepted-request watermark, so the corrected event
//!   at the same request ID still works. Each `Session` owns its counters.
//! - A service reply must exactly match the one outstanding
//!   `ServiceCorrelationV1` (session, service request ID, document, base
//!   revision, kind). Another session's, a duplicate, unsolicited,
//!   out-of-order, wrong-kind or stale-revision reply is refused before its
//!   payload is used, and leaves the pending request intact.
//! - Boundary facts must be exact curves (`is_curve`, `Curve` geometry, an
//!   authority that can produce that kind, a valid recipe, a non-empty bounded
//!   token) whose component references, when present, are `Edge` components
//!   owned by the operand at its revision; the created surface must be an exact
//!   `Surface`/`Polysurface` with a compatible authority and a valid recipe.
//!   A stale object name or arbitrary string can never stand in for these.
//! - `PlanV1::validate` re-checks the version, correlation, bounds, expected
//!   operands, the `consume_ids == []` EdgeSrf invariant and every boundary
//!   and surface fact before a plan can be treated as complete.
//!   `StepV1::validate` additionally cross-checks the nested plan, service
//!   request and error correlations against the step correlation, and
//!   `ServiceReplyV1::validate` cross-checks a `NamedRefusal` correlation
//!   against the reply's service correlation.
//!
//! OURS (not documented by the reference): the typed records, the
//! request/reply correlation, the authority/geometry-kind compatibility
//! table (a planar authority denotes a planar surface, a NURBS authority a
//! curve/surface/polysurface, an OCCT master any exact kind), the resource
//! limits (at most 65,536 records, 16,384 bytes per text field, 33,554,432
//! aggregate text/token bytes), the "no state change on refusal" rule, and
//! confirming a preselection instead of running it at once (Python's
//! `OBJECTS_MULTI` step executes immediately when a preselection filled it).

pub mod v1 {
    use std::fmt;

    /// The only schema version this module accepts and emits.
    pub const SCHEMA_VERSION_V1: u32 = 1;
    /// The smallest boundary set the exact surface service accepts.
    pub const MIN_BOUNDARIES_V1: usize = 2;
    /// The largest boundary set the exact surface service accepts.
    pub const MAX_BOUNDARIES_V1: usize = 4;
    /// OURS resource limit: total records across nested lists.
    pub const MAX_TOTAL_RECORDS_V1: usize = 65_536;
    /// OURS resource limit: planned output instances.
    pub const MAX_PLANNED_OUTPUTS_V1: usize = 65_536;
    /// OURS resource limit: bytes per UTF-8 text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;
    /// OURS resource limit: aggregate text/blob/token payload bytes.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// Session/document identity and the consecutive feed-request sequence.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct CorrelationV1 {
        /// Nonzero session-local ID supplied by the caller.
        pub session_id: u64,
        /// `begin` is request 1; each accepted feed event increments it.
        pub request_id: u64,
        /// Non-nil document identity (not a display name).
        pub document_id: [u8; 16],
        /// The document revision this session is pinned to.
        pub document_revision: u64,
    }

    /// Which part of an owner a component reference denotes.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Stable identity of one component of an owner object.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct ComponentRefV1 {
        pub owner_id: [u8; 16],
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// One source object (and optionally one of its components) by ID/revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct OperandRefV1 {
        pub object_id: [u8; 16],
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane facts, validated for finiteness here.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: [f64; 3],
        pub x_axis: [f64; 3],
        pub y_axis: [f64; 3],
        pub z_axis: [f64; 3],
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

    /// Owned, bounded reference to exact geometry plus its typed facts.
    ///
    /// The token is opaque bounded bytes, never a pointer or a display name.
    /// `recipe_valid` is the producing service's fact that the exact recipe
    /// behind the token is valid; a token alone is never assumed exact.
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    /// One resolved exact edge record, in pick order.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct EdgeFactV1 {
        /// Source object the picker resolved.
        pub operand: OperandRefV1,
        /// Exact curve the curve-input boundary resolved.
        pub geometry_ref: ExactRefV1,
        /// The picked edge occurrence, when the pick was a subobject.
        pub edge_occurrence: Option<ComponentRefV1>,
        /// Whether the resolved geometry is a curve (not a surface/noncurve).
        pub is_curve: bool,
    }

    /// The operation this family-local session implements.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum OperationV1 {
        EdgeSrf,
    }

    /// Alias matching the family-qualified naming used in the #716 contract.
    pub type FamilyOperationV1 = OperationV1;

    /// Family input: the ordered preselected boundary facts, no solver options.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: OperationV1,
        pub boundaries: Vec<EdgeFactV1>,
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

    /// Parsed (non-service) input. `BoundarySelection` and
    /// `ConfirmSelection` are the family-typed events; `Enter` confirms and
    /// `Cancel` cancels exactly as in the Python step. Point/scalar/text and
    /// bare `Select` operands carry no resolved exact edge facts, so this
    /// family refuses them as an unsupported (non-terminal) route.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point([f64; 3]),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        BoundarySelection(Vec<EdgeFactV1>),
        ConfirmSelection,
    }

    /// Correlation of the one outstanding typed service request.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// The family service kinds this session can issue.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum FamilyServiceKindV1 {
        BuildEdgeSurface,
    }

    /// The one exact surface request this session emits.
    ///
    /// It is a Rust library value only: it is not a runtime ABI record, a
    /// production command ID, a geometry store or an effect acknowledgement.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// The family service request payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        BuildEdgeSurface {
            /// Ordered boundary facts, occurrence IDs retained.
            boundaries: Vec<EdgeFactV1>,
        },
    }

    /// The exact surface service's answer to a pending request.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// The family service result payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        EdgeSurfaceBuilt {
            /// Exact surface the service built from the boundary.
            surface: ExactRefV1,
        },
        /// The service refused the boundary with a named typed error.
        NamedRefusal { error: ErrorV1 },
    }

    /// Prompt shown while collecting boundaries (the Python step text).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum FamilyPromptV1 {
        SelectBoundaries,
    }

    impl FamilyPromptV1 {
        pub fn text(self) -> &'static str {
            match self {
                Self::SelectBoundaries => "Select 2, 3, or 4 open curves:",
            }
        }
    }

    /// Why a step changed nothing (no plan is produced).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum FamilyNoChangeV1 {
        NoBoundariesSelected,
    }

    /// Declared source-compatible session actions. EdgeSrf declares no
    /// clear-selection or other host action in its Python step, so this
    /// session emits none; the type exists only as part of the V1 envelope.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ActionV1 {
        ClearSelection,
    }

    /// Typed outcome of one accepted transition.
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

    /// The typed state after one accepted transition; always schema v1.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Whether applying a plan would create a new history record.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Producer that built the exact surface.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ProducerV1 {
        ExactEdgePatch,
    }

    /// The family plan payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        EdgeSurface {
            /// Ordered boundary facts the service consumed, verbatim.
            ordered_boundary_refs: Vec<EdgeFactV1>,
            /// The exact surface the service built.
            surface: ExactRefV1,
            producer: ProducerV1,
        },
    }

    /// The immutable admitted plan: complete intent only, not publication.
    ///
    /// `consume_ids` is empty for EdgeSrf (boundaries are referenced, never
    /// consumed). The surface carries a service result reference with
    /// fresh-ID intent, not an allocated production ID.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<[u8; 16]>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        /// Re-checks every structural/version/bounds invariant of this plan.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let correlation = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    correlation,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "EdgeSrf: plan schema_version {} is not supported (expected 1)",
                        self.schema_version
                    ),
                    true,
                ));
            }
            validate_correlation_identity(&self.correlation)?;
            if !matches!(
                self.history_intent,
                HistoryIntentV1::ExistingSingleRecordOnApply
            ) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::HistoryIntent,
                    "EdgeSrf: an EdgeSurface plan must use ExistingSingleRecordOnApply",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "EdgeSrf: boundaries are referenced, never consumed (consume_ids must be [])",
                    false,
                ));
            }
            let FamilyPlanV1::EdgeSurface {
                ordered_boundary_refs,
                surface,
                producer: ProducerV1::ExactEdgePatch,
            } = &self.family;
            check_record_total(
                record_count_operands(&self.expected_operands).and_then(|n| {
                    record_count_facts(ordered_boundary_refs).and_then(|m| n.checked_add(m))
                }),
                correlation,
            )?;
            check_payload_total(
                payload_of_facts(ordered_boundary_refs)
                    .and_then(|n| n.checked_add(surface.token.len())),
                correlation,
            )?;
            // An EdgeSurface plan emits exactly one output instance.
            check_planned_outputs(1, correlation)?;
            if !(MIN_BOUNDARIES_V1..=MAX_BOUNDARIES_V1).contains(&ordered_boundary_refs.len()) {
                return Err(boundary_count_error(
                    correlation,
                    ordered_boundary_refs.len(),
                ));
            }
            if self.expected_operands.len() != ordered_boundary_refs.len()
                || self
                    .expected_operands
                    .iter()
                    .zip(ordered_boundary_refs.iter())
                    .any(|(expected, fact)| *expected != fact.operand)
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ExpectedOperands,
                    "EdgeSrf: expected_operands must be the ordered boundary operands",
                    false,
                ));
            }
            for operand in &self.expected_operands {
                validate_generic_operand(operand, correlation)?;
            }
            for fact in ordered_boundary_refs {
                validate_edge_fact(fact, correlation)?;
            }
            // No duplicate boundary occurrence may reach a plan.
            for (index, fact) in ordered_boundary_refs.iter().enumerate() {
                if ordered_boundary_refs[..index]
                    .iter()
                    .any(|held| occurrence_key(held) == occurrence_key(fact))
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::EdgeOccurrence,
                        "EdgeSrf: duplicate edge occurrence in plan boundary",
                        false,
                    ));
                }
            }
            validate_exact_surface(surface, correlation, ErrorCodeV1::InvalidIdentity)?;
            Ok(())
        }
    }

    impl StepV1 {
        /// Re-checks the envelope version and any nested plan/request, and
        /// rejects session actions: EdgeSrf declares none, so an `AwaitInput`
        /// step carrying actions is not a step this family can produce.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(self.correlation),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "EdgeSrf: step schema_version {} is not supported (expected 1)",
                        self.schema_version
                    ),
                    true,
                ));
            }
            validate_correlation_identity(&self.correlation)?;
            match &self.outcome {
                StepOutcomeV1::Ready { plan } => {
                    if plan.correlation != self.correlation {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            Some(self.correlation),
                            FamilyFieldV1::Correlation,
                            "EdgeSrf: plan correlation does not match the step correlation",
                            true,
                        ));
                    }
                    plan.validate()
                }
                StepOutcomeV1::AwaitService { request } => {
                    request.validate()?;
                    let service = &request.correlation;
                    if service.session_id != self.correlation.session_id
                        || service.document_id != self.correlation.document_id
                        || service.base_revision != self.correlation.document_revision
                    {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            Some(self.correlation),
                            FamilyFieldV1::ServiceCorrelation,
                            "EdgeSrf: service request correlation does not match the step correlation",
                            true,
                        ));
                    }
                    Ok(())
                }
                StepOutcomeV1::AwaitInput {
                    diagnostic,
                    actions,
                    ..
                } => {
                    check_record_total(Some(actions.len()), Some(self.correlation))?;
                    if !actions.is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            Some(self.correlation),
                            FamilyFieldV1::Actions,
                            "EdgeSrf: this family declares no session actions",
                            true,
                        ));
                    }
                    match diagnostic {
                        Some(diagnostic) => {
                            validate_error_envelope(diagnostic)?;
                            check_error_correlation_matches(diagnostic, &self.correlation)
                        }
                        None => Ok(()),
                    }
                }
                StepOutcomeV1::Refused { error, .. } => {
                    validate_error_envelope(error)?;
                    check_error_correlation_matches(error, &self.correlation)
                }
                _ => Ok(()),
            }
        }
    }

    impl ServiceRequestV1 {
        /// Re-checks version, correlation identity and boundary facts.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "EdgeSrf: service request schema_version {} is not supported (expected 1)",
                        self.schema_version
                    ),
                    true,
                ));
            }
            validate_service_correlation_identity(&self.correlation)?;
            let FamilyServiceRequestV1::BuildEdgeSurface { boundaries } = &self.request;
            check_record_total(record_count_facts(boundaries), None)?;
            check_payload_total(payload_of_facts(boundaries), None)?;
            validate_boundary_set(boundaries, None)?;
            Ok(())
        }
    }

    impl ServiceReplyV1 {
        /// Re-checks the nested version and result bounds/facts.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "EdgeSrf: service reply schema_version {} is not supported (expected 1)",
                        self.schema_version
                    ),
                    true,
                ));
            }
            validate_service_correlation_identity(&self.correlation)?;
            match &self.result {
                FamilyServiceResultV1::EdgeSurfaceBuilt { surface } => {
                    check_payload_total(Some(surface.token.len()), None)?;
                    validate_exact_surface(surface, None, ErrorCodeV1::ReplyMismatch)
                }
                FamilyServiceResultV1::NamedRefusal { error } => {
                    validate_named_refusal(error, None)?;
                    if let Some(correlation) = &error.correlation {
                        if correlation.session_id != self.correlation.session_id
                            || correlation.document_id != self.correlation.document_id
                            || correlation.document_revision != self.correlation.base_revision
                        {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                None,
                                FamilyFieldV1::NamedRefusal,
                                "EdgeSrf: named refusal correlation does not match the \
                                 service reply correlation",
                                true,
                            ));
                        }
                    }
                    Ok(())
                }
            }
        }
    }

    /// One input to a running session.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// A versioned session event.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Common V1 error codes plus the EdgeSrf family codes.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
        InvalidBoundaryCount,
        NotCurveBoundary,
        ExactBuildRefused,
    }

    /// The field a refusal or diagnostic refers to.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Session,
        Document,
        DocumentRevision,
        RequestId,
        Operands,
        Operand,
        Component,
        EdgeOccurrence,
        Boundary,
        Boundaries,
        GeometryRef,
        Surface,
        Frame,
        Text,
        Token,
        ServiceCorrelation,
        NamedRefusal,
        ExpectedOperands,
        ConsumeIds,
        HistoryIntent,
        Actions,
    }

    /// A structured, versioned refusal/diagnostic.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ErrorV1 {
        pub schema_version: u32,
        pub code: ErrorCodeV1,
        pub correlation: Option<CorrelationV1>,
        pub field: FamilyFieldV1,
        pub diagnostic: String,
        /// Whether the caller may correct the input and retry the session.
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
    }

    impl fmt::Display for ErrorV1 {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}", self.diagnostic)
        }
    }

    impl std::error::Error for ErrorV1 {}

    // -- validation helpers --------------------------------------------------

    fn is_nil(id: &[u8; 16]) -> bool {
        id.iter().all(|byte| *byte == 0)
    }

    fn make_error(
        code: ErrorCodeV1,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: impl Into<String>,
        retryable: bool,
    ) -> ErrorV1 {
        ErrorV1::new(code, correlation, field, diagnostic, retryable)
    }

    fn boundary_count_error(correlation: Option<CorrelationV1>, count: usize) -> ErrorV1 {
        make_error(
            ErrorCodeV1::InvalidBoundaryCount,
            correlation,
            FamilyFieldV1::Boundaries,
            format!("EdgeSrf: select 2, 3 or 4 open curves (got {count})"),
            true,
        )
    }

    fn validate_correlation_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0 {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::Session,
                "EdgeSrf: session_id must be nonzero",
                true,
            ));
        }
        if is_nil(&correlation.document_id) {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::Document,
                "EdgeSrf: document_id must be non-nil",
                true,
            ));
        }
        if correlation.request_id == 0 {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::RequestId,
                "EdgeSrf: request_id must be nonzero",
                true,
            ));
        }
        Ok(())
    }

    /// Service IDs are issued locally starting at 1, so zero, a zero
    /// session, or a nil document can never be a real correlation.
    fn validate_service_correlation_identity(
        correlation: &ServiceCorrelationV1,
    ) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.service_request_id == 0
            || is_nil(&correlation.document_id)
        {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                None,
                FamilyFieldV1::ServiceCorrelation,
                "EdgeSrf: service correlation needs a nonzero session, a nonzero \
                 service request ID and a non-nil document",
                false,
            ));
        }
        Ok(())
    }

    /// Version, diagnostic-size and correlation-identity checks for a
    /// nested `ErrorV1` carried by a step.
    fn validate_error_envelope(error: &ErrorV1) -> Result<(), ErrorV1> {
        if error.schema_version != SCHEMA_VERSION_V1 {
            return Err(make_error(
                ErrorCodeV1::UnsupportedVersion,
                error.correlation,
                FamilyFieldV1::SchemaVersion,
                "EdgeSrf: nested error schema_version is not supported (expected 1)",
                true,
            ));
        }
        check_text_len(
            error.diagnostic.len(),
            error.correlation,
            FamilyFieldV1::Text,
        )?;
        if let Some(correlation) = &error.correlation {
            validate_correlation_identity(correlation)?;
        }
        Ok(())
    }

    /// A nested error, when it carries a correlation, must name the same
    /// session, document and revision as the step that carries it.
    fn check_error_correlation_matches(
        error: &ErrorV1,
        expected: &CorrelationV1,
    ) -> Result<(), ErrorV1> {
        if let Some(correlation) = &error.correlation {
            if correlation.session_id != expected.session_id
                || correlation.document_id != expected.document_id
                || correlation.document_revision != expected.document_revision
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*expected),
                    FamilyFieldV1::Correlation,
                    "EdgeSrf: nested error correlation does not match the step correlation",
                    true,
                ));
            }
        }
        Ok(())
    }

    fn check_record_total(
        total: Option<usize>,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match total {
            Some(total) if total <= MAX_TOTAL_RECORDS_V1 => Ok(()),
            _ => Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::Boundaries,
                format!("EdgeSrf: record count exceeds the {MAX_TOTAL_RECORDS_V1} limit"),
                true,
            )),
        }
    }

    fn check_payload_total(
        total: Option<usize>,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match total {
            Some(total) if total <= MAX_PAYLOAD_BYTES_V1 => Ok(()),
            _ => Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::Token,
                format!(
                    "EdgeSrf: aggregate text/token payload exceeds the {MAX_PAYLOAD_BYTES_V1} byte limit"
                ),
                true,
            )),
        }
    }

    fn check_planned_outputs(
        count: usize,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if count > MAX_PLANNED_OUTPUTS_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::Boundaries,
                format!("EdgeSrf: planned output count exceeds the {MAX_PLANNED_OUTPUTS_V1} limit"),
                true,
            ));
        }
        Ok(())
    }

    fn check_text_len(
        len: usize,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if len > MAX_TEXT_BYTES_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                format!("EdgeSrf: text field exceeds the {MAX_TEXT_BYTES_V1} byte limit"),
                true,
            ));
        }
        Ok(())
    }

    fn record_count_component(component: &Option<ComponentRefV1>) -> usize {
        usize::from(component.is_some())
    }

    fn record_count_operands(operands: &[OperandRefV1]) -> Option<usize> {
        operands.iter().try_fold(0usize, |total, operand| {
            total
                .checked_add(1)?
                .checked_add(record_count_component(&operand.component))
        })
    }

    fn record_count_facts(facts: &[EdgeFactV1]) -> Option<usize> {
        facts.iter().try_fold(0usize, |total, fact| {
            let operand_records = record_count_operands(std::slice::from_ref(&fact.operand))?;
            total
                .checked_add(1)?
                .checked_add(operand_records)?
                .checked_add(record_count_component(&fact.edge_occurrence))
        })
    }

    fn payload_of_facts(facts: &[EdgeFactV1]) -> Option<usize> {
        facts.iter().try_fold(0usize, |total, fact| {
            total.checked_add(fact.geometry_ref.token.len())
        })
    }

    fn validate_generic_operand(
        operand: &OperandRefV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if is_nil(&operand.object_id) {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::Operand,
                "EdgeSrf: operand object_id must be non-nil",
                true,
            ));
        }
        if let Some(component) = &operand.component {
            if is_nil(&component.owner_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Component,
                    "EdgeSrf: component owner_id must be non-nil",
                    true,
                ));
            }
            if component.owner_id != operand.object_id {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Component,
                    "EdgeSrf: component owner_id must match the operand object_id",
                    true,
                ));
            }
        }
        Ok(())
    }

    /// Whether an exact authority can legitimately have produced a geometry
    /// kind. The authority is a typed service fact, never inferred from the
    /// opaque token: a planar authority denotes a planar surface, a NURBS
    /// authority denotes curve/surface/polysurface geometry, and an OCCT
    /// master authority can carry any exact kind.
    fn authority_supports_geometry(
        authority: ExactAuthorityV1,
        geometry_kind: GeometryKindV1,
    ) -> bool {
        match authority {
            ExactAuthorityV1::OcctMasterWithRecipe => true,
            ExactAuthorityV1::ExactNurbsWithRecipe => matches!(
                geometry_kind,
                GeometryKindV1::Curve | GeometryKindV1::Surface | GeometryKindV1::Polysurface
            ),
            ExactAuthorityV1::ExactPlanarWithRecipe => geometry_kind == GeometryKindV1::Surface,
        }
    }

    /// The occurrence a fact is picked by: its edge occurrence when present,
    /// else its operand component, else the whole operand object.
    fn effective_component(fact: &EdgeFactV1) -> Option<ComponentRefV1> {
        fact.edge_occurrence.or(fact.operand.component)
    }

    fn occurrence_key(fact: &EdgeFactV1) -> ([u8; 16], Option<ComponentRefV1>) {
        (fact.operand.object_id, effective_component(fact))
    }

    fn validate_edge_occurrence(
        component: &ComponentRefV1,
        operand: &OperandRefV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if is_nil(&component.owner_id) {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::EdgeOccurrence,
                "EdgeSrf: edge occurrence owner_id must be non-nil",
                true,
            ));
        }
        if component.owner_id != operand.object_id {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::EdgeOccurrence,
                "EdgeSrf: edge occurrence owner_id must match the operand object_id",
                true,
            ));
        }
        if component.kind != ComponentKindV1::Edge {
            return Err(make_error(
                ErrorCodeV1::NotCurveBoundary,
                correlation,
                FamilyFieldV1::EdgeOccurrence,
                "EdgeSrf: only curves can be edges (selected component is not an edge)",
                true,
            ));
        }
        if component.revision != operand.revision {
            return Err(make_error(
                ErrorCodeV1::StaleRevision,
                correlation,
                FamilyFieldV1::EdgeOccurrence,
                format!(
                    "EdgeSrf: edge occurrence revision {} is stale (operand revision {})",
                    component.revision, operand.revision
                ),
                true,
            ));
        }
        Ok(())
    }

    fn validate_edge_fact(
        fact: &EdgeFactV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        validate_generic_operand(&fact.operand, correlation)?;
        if let Some(component) = &fact.operand.component {
            validate_edge_occurrence(component, &fact.operand, correlation)?;
        }
        if let Some(component) = &fact.edge_occurrence {
            validate_edge_occurrence(component, &fact.operand, correlation)?;
        }
        // When both component spellings are present they must name the
        // same picked edge; contradictory picks have no single identity.
        if let (Some(operand_component), Some(edge_occurrence)) =
            (&fact.operand.component, &fact.edge_occurrence)
        {
            if operand_component != edge_occurrence {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::EdgeOccurrence,
                    "EdgeSrf: operand component and edge occurrence name different edges",
                    true,
                ));
            }
        }
        if !fact.is_curve {
            return Err(make_error(
                ErrorCodeV1::NotCurveBoundary,
                correlation,
                FamilyFieldV1::Boundary,
                "EdgeSrf: only curves can be edges",
                true,
            ));
        }
        let geometry = &fact.geometry_ref;
        if geometry.geometry_kind != GeometryKindV1::Curve {
            return Err(make_error(
                ErrorCodeV1::NotCurveBoundary,
                correlation,
                FamilyFieldV1::GeometryRef,
                "EdgeSrf: only curves can be edges (boundary geometry is not a curve)",
                true,
            ));
        }
        if !authority_supports_geometry(geometry.authority, geometry.geometry_kind) {
            return Err(make_error(
                ErrorCodeV1::NotCurveBoundary,
                correlation,
                FamilyFieldV1::GeometryRef,
                "EdgeSrf: exact authority cannot stand in for an edge curve",
                true,
            ));
        }
        if !geometry.recipe_valid {
            return Err(make_error(
                ErrorCodeV1::NotCurveBoundary,
                correlation,
                FamilyFieldV1::GeometryRef,
                "EdgeSrf: boundary exact reference has no valid recipe",
                true,
            ));
        }
        if geometry.token.is_empty() {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::GeometryRef,
                "EdgeSrf: boundary exact reference has no token",
                true,
            ));
        }
        check_payload_total(Some(geometry.token.len()), correlation)?;
        Ok(())
    }

    /// Full boundary-set validation used at `begin` and for service requests:
    /// every fact exact, no duplicate occurrence, and 2..=4 boundaries.
    fn validate_boundary_set(
        boundaries: &[EdgeFactV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for fact in boundaries {
            validate_edge_fact(fact, correlation)?;
        }
        for (index, fact) in boundaries.iter().enumerate() {
            if boundaries[..index]
                .iter()
                .any(|held| occurrence_key(held) == occurrence_key(fact))
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::EdgeOccurrence,
                    "EdgeSrf: duplicate edge occurrence",
                    true,
                ));
            }
        }
        if !(MIN_BOUNDARIES_V1..=MAX_BOUNDARIES_V1).contains(&boundaries.len()) {
            return Err(boundary_count_error(correlation, boundaries.len()));
        }
        Ok(())
    }

    fn validate_exact_surface(
        surface: &ExactRefV1,
        correlation: Option<CorrelationV1>,
        invalid_code: ErrorCodeV1,
    ) -> Result<(), ErrorV1> {
        if !matches!(
            surface.geometry_kind,
            GeometryKindV1::Surface | GeometryKindV1::Polysurface
        ) {
            return Err(make_error(
                invalid_code,
                correlation,
                FamilyFieldV1::Surface,
                "EdgeSrf: built exact geometry is not a surface",
                true,
            ));
        }
        if !authority_supports_geometry(surface.authority, surface.geometry_kind) {
            return Err(make_error(
                invalid_code,
                correlation,
                FamilyFieldV1::Surface,
                "EdgeSrf: exact authority cannot stand in for a surface",
                true,
            ));
        }
        if !surface.recipe_valid {
            return Err(make_error(
                invalid_code,
                correlation,
                FamilyFieldV1::Surface,
                "EdgeSrf: built surface exact reference has no valid recipe",
                true,
            ));
        }
        if surface.token.is_empty() {
            return Err(make_error(
                invalid_code,
                correlation,
                FamilyFieldV1::Surface,
                "EdgeSrf: built surface exact reference has no token",
                true,
            ));
        }
        Ok(())
    }

    fn validate_named_refusal(
        refusal: &ErrorV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if refusal.schema_version != SCHEMA_VERSION_V1 {
            return Err(make_error(
                ErrorCodeV1::UnsupportedVersion,
                correlation,
                FamilyFieldV1::SchemaVersion,
                "EdgeSrf: named refusal schema_version is not supported (expected 1)",
                true,
            ));
        }
        check_text_len(
            refusal.diagnostic.len(),
            correlation,
            FamilyFieldV1::NamedRefusal,
        )?;
        if let Some(inner) = &refusal.correlation {
            validate_correlation_identity(inner)?;
        }
        if refusal.code != ErrorCodeV1::ExactBuildRefused {
            return Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::NamedRefusal,
                "EdgeSrf: named refusal must carry the ExactBuildRefused code",
                true,
            ));
        }
        Ok(())
    }

    fn validate_frame(
        frame: &CPlaneFrameV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let axes = [frame.x_axis, frame.y_axis, frame.z_axis];
        if !frame
            .origin
            .iter()
            .chain(axes.iter().flatten())
            .all(|value| value.is_finite())
        {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::Frame,
                "EdgeSrf: construction-plane frame contains a non-finite value",
                true,
            ));
        }
        if axes
            .iter()
            .any(|axis| axis.iter().all(|value| *value == 0.0))
        {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::Frame,
                "EdgeSrf: construction-plane axes must be non-degenerate",
                true,
            ));
        }
        Ok(())
    }

    fn step(correlation: CorrelationV1, outcome: StepOutcomeV1) -> StepV1 {
        StepV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation,
            outcome,
        }
    }

    fn await_input(correlation: CorrelationV1, diagnostic: Option<ErrorV1>) -> StepV1 {
        step(
            correlation,
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::SelectBoundaries,
                diagnostic,
                actions: Vec::new(),
            },
        )
    }

    /// One `EdgeSrf` command session.
    ///
    /// `begin` validates the complete snapshot (envelope, identity, bounds,
    /// frame, operands and every preselected boundary fact) before
    /// constructing the session. `feed` is the only mutator; structural,
    /// correlation and reply rejections return `Err` and leave the session —
    /// including the accepted-request watermark — untouched, while retryable
    /// family diagnostics return an `AwaitInput` step at the same prompt.
    ///
    /// Transitions:
    ///
    /// - live + `BoundarySelection` of valid new edge facts appends them in
    ///   order and stays live at the select prompt, while an empty
    ///   selection finishes `NoChange` and closes the session;
    /// - live + `ConfirmSelection`/`Enter` with 2, 3 or 4 boundaries emits
    ///   the one `BuildEdgeSurface` service request (`AwaitService`);
    /// - confirm with no boundaries cancels (`cancel_on_empty_set`), with
    ///   one boundary it is a retryable `InvalidBoundaryCount` diagnostic;
    /// - live + `Cancel` cancels before any request is emitted;
    /// - awaiting + the exactly matching `EdgeSurfaceBuilt` reply finishes
    ///   `Ready` with a validated plan; the matching `NamedRefusal` finishes
    ///   terminally `Refused`; any other event is refused without advancing;
    /// - a closed session refuses every further event with
    ///   `AlreadyComplete`, checked before any other validation.
    #[derive(Clone, Debug)]
    pub struct Session {
        correlation: CorrelationV1,
        next_request_id: u64,
        next_service_id: u64,
        accepted: Vec<EdgeFactV1>,
        #[allow(dead_code)]
        operands: Vec<OperandRefV1>,
        #[allow(dead_code)]
        frame: Option<CPlaneFrameV1>,
        pending: Option<ServiceRequestV1>,
        closed: bool,
    }

    impl Session {
        /// The identity/revision this session is pinned to (request 1).
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// The next consecutive feed request ID this session will accept.
        pub fn next_request_id(&self) -> u64 {
            self.next_request_id
        }

        /// Boundary facts held so far, in pick order.
        pub fn accepted_boundaries(&self) -> &[EdgeFactV1] {
            &self.accepted
        }

        /// The outstanding service request, while awaiting its reply.
        pub fn pending_request(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        pub fn is_closed(&self) -> bool {
            self.closed
        }

        /// Validates `input` completely, then constructs the session.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let correlation = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    correlation,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "EdgeSrf: input schema_version {} is not supported (expected 1)",
                        input.schema_version
                    ),
                    true,
                ));
            }
            validate_correlation_identity(&input.correlation)?;
            if input.correlation.request_id != 1 {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    correlation,
                    FamilyFieldV1::RequestId,
                    format!(
                        "EdgeSrf: begin must use request_id 1 (got {})",
                        input.correlation.request_id
                    ),
                    true,
                ));
            }
            // Structural bounds before any family transition.
            let total_records = record_count_operands(&input.operands).and_then(|n| {
                record_count_facts(&input.family.boundaries).and_then(|m| n.checked_add(m))
            });
            check_record_total(total_records, correlation)?;
            check_payload_total(payload_of_facts(&input.family.boundaries), correlation)?;
            if let Some(frame) = &input.frame {
                validate_frame(frame, correlation)?;
            }
            for operand in &input.operands {
                validate_generic_operand(operand, correlation)?;
            }
            // The complete preselected boundary snapshot: at most four facts
            // may be held, each an exact curve, no duplicate occurrence.
            // (A snapshot of fewer than two is a live, incomplete collection;
            // confirm decides 0 = cancel / 1 = diagnostic / 2..=4 = service.)
            if input.family.boundaries.len() > MAX_BOUNDARIES_V1 {
                return Err(boundary_count_error(
                    correlation,
                    input.family.boundaries.len(),
                ));
            }
            for fact in &input.family.boundaries {
                validate_edge_fact(fact, correlation)?;
            }
            for (index, fact) in input.family.boundaries.iter().enumerate() {
                if input.family.boundaries[..index]
                    .iter()
                    .any(|held| occurrence_key(held) == occurrence_key(fact))
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::EdgeOccurrence,
                        "EdgeSrf: duplicate edge occurrence",
                        true,
                    ));
                }
            }
            let step = await_input(input.correlation, None);
            Ok((
                Self {
                    correlation: input.correlation,
                    next_request_id: 2,
                    next_service_id: 1,
                    accepted: input.family.boundaries,
                    operands: input.operands,
                    frame: input.frame,
                    pending: None,
                    closed: false,
                },
                step,
            ))
        }

        /// Performs one transition.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let correlation = Some(event.correlation);
            // A closed session is checked first, before any other validation.
            if self.closed {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    correlation,
                    FamilyFieldV1::Correlation,
                    "EdgeSrf: the command already finished",
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    correlation,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "EdgeSrf: event schema_version {} is not supported (expected 1)",
                        event.schema_version
                    ),
                    true,
                ));
            }
            self.check_event_bounds(&event)?;
            self.check_event_correlation(&event.correlation)?;
            match event.value {
                EventValueV1::ServiceReply(reply) => self.service(event.correlation, reply),
                EventValueV1::Parsed(parsed) => self.parsed(event.correlation, parsed),
            }
        }

        /// Version/bounds validation, before identity or any transition.
        fn check_event_bounds(&self, event: &EventV1) -> Result<(), ErrorV1> {
            let correlation = Some(event.correlation);
            match &event.value {
                EventValueV1::Parsed(parsed) => match parsed {
                    ParsedInputV1::Point(point) => {
                        if !point.iter().all(|value| value.is_finite()) {
                            return Err(make_error(
                                ErrorCodeV1::NonFinite,
                                correlation,
                                FamilyFieldV1::Boundary,
                                "EdgeSrf: point contains a non-finite value",
                                true,
                            ));
                        }
                    }
                    ParsedInputV1::Scalar(scalar) => {
                        if !scalar.is_finite() {
                            return Err(make_error(
                                ErrorCodeV1::NonFinite,
                                correlation,
                                FamilyFieldV1::Boundary,
                                "EdgeSrf: scalar is not finite",
                                true,
                            ));
                        }
                    }
                    ParsedInputV1::Text(text) => {
                        check_text_len(text.len(), correlation, FamilyFieldV1::Text)?;
                    }
                    ParsedInputV1::Select(operands) => {
                        let total = record_count_operands(operands).and_then(|n| {
                            record_count_facts(&self.accepted).and_then(|m| n.checked_add(m))
                        });
                        check_record_total(total, correlation)?;
                        for operand in operands {
                            validate_generic_operand(operand, correlation)?;
                        }
                    }
                    ParsedInputV1::BoundarySelection(facts) => {
                        let total = record_count_facts(facts).and_then(|n| {
                            record_count_facts(&self.accepted).and_then(|m| n.checked_add(m))
                        });
                        check_record_total(total, correlation)?;
                        let payload = payload_of_facts(facts).and_then(|n| {
                            payload_of_facts(&self.accepted).and_then(|m| n.checked_add(m))
                        });
                        check_payload_total(payload, correlation)?;
                    }
                    ParsedInputV1::Enter
                    | ParsedInputV1::Cancel
                    | ParsedInputV1::ConfirmSelection => {}
                },
                EventValueV1::ServiceReply(reply) => {
                    if reply.schema_version != SCHEMA_VERSION_V1 {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedVersion,
                            correlation,
                            FamilyFieldV1::SchemaVersion,
                            format!(
                                "EdgeSrf: service reply schema_version {} is not supported (expected 1)",
                                reply.schema_version
                            ),
                            true,
                        ));
                    }
                    match &reply.result {
                        FamilyServiceResultV1::EdgeSurfaceBuilt { surface } => {
                            check_payload_total(Some(surface.token.len()), correlation)?;
                        }
                        FamilyServiceResultV1::NamedRefusal { error } => {
                            if error.schema_version != SCHEMA_VERSION_V1 {
                                return Err(make_error(
                                    ErrorCodeV1::UnsupportedVersion,
                                    correlation,
                                    FamilyFieldV1::SchemaVersion,
                                    "EdgeSrf: named refusal schema_version is not supported (expected 1)",
                                    true,
                                ));
                            }
                            check_text_len(
                                error.diagnostic.len(),
                                correlation,
                                FamilyFieldV1::NamedRefusal,
                            )?;
                        }
                    }
                }
            }
            Ok(())
        }

        /// Identity/revision/sequence validation against this session.
        fn check_event_correlation(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            let wrapped = Some(*correlation);
            if correlation.session_id == 0 || correlation.session_id != self.correlation.session_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    wrapped,
                    FamilyFieldV1::Session,
                    "EdgeSrf: event session_id does not match this session",
                    true,
                ));
            }
            if correlation.document_id != self.correlation.document_id {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    wrapped,
                    FamilyFieldV1::Document,
                    "EdgeSrf: event document_id does not match this session",
                    true,
                ));
            }
            if correlation.document_revision != self.correlation.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    wrapped,
                    FamilyFieldV1::DocumentRevision,
                    format!(
                        "EdgeSrf: event document_revision {} is stale (session revision {})",
                        correlation.document_revision, self.correlation.document_revision
                    ),
                    true,
                ));
            }
            if correlation.request_id == 0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    wrapped,
                    FamilyFieldV1::RequestId,
                    "EdgeSrf: request_id must be nonzero",
                    true,
                ));
            }
            if correlation.request_id < self.next_request_id {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    wrapped,
                    FamilyFieldV1::RequestId,
                    format!(
                        "EdgeSrf: request {} was already accepted (next is {})",
                        correlation.request_id, self.next_request_id
                    ),
                    true,
                ));
            }
            if correlation.request_id > self.next_request_id {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    wrapped,
                    FamilyFieldV1::RequestId,
                    format!(
                        "EdgeSrf: request {} is out of order (expected {})",
                        correlation.request_id, self.next_request_id
                    ),
                    true,
                ));
            }
            Ok(())
        }

        /// Advances the accepted-request watermark by one (checked).
        fn accept(&mut self, correlation: CorrelationV1) -> Result<(), ErrorV1> {
            self.next_request_id = self.next_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::RequestId,
                    "EdgeSrf: request sequence exhausted",
                    false,
                )
            })?;
            Ok(())
        }

        fn parsed(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            if self.pending.is_some() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(correlation),
                    FamilyFieldV1::ServiceCorrelation,
                    "EdgeSrf: a service request is pending; only its matching reply is accepted",
                    true,
                ));
            }
            match parsed {
                ParsedInputV1::Enter | ParsedInputV1::ConfirmSelection => self.confirm(correlation),
                ParsedInputV1::Cancel => {
                    self.accept(correlation)?;
                    self.closed = true;
                    Ok(step(correlation, StepOutcomeV1::Cancelled))
                }
                ParsedInputV1::BoundarySelection(facts) => {
                    self.boundary_selection(correlation, facts)
                }
                // Generic point/scalar/text/operand inputs carry no resolved
                // exact edge facts; this family has no such route. The
                // refusal is non-terminal and leaves the prompt unchanged.
                other => {
                    self.accept(correlation)?;
                    let diagnostic = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Boundary,
                        format!(
                            "EdgeSrf: {} is not an EdgeSrf route; select 2, 3 or 4 open curves",
                            match &other {
                                ParsedInputV1::Point(_) => "a point",
                                ParsedInputV1::Scalar(_) => "a scalar",
                                ParsedInputV1::Text(_) => "text",
                                ParsedInputV1::Select(_) =>
                                    "bare operands without exact edge facts",
                                _ => "this input",
                            }
                        ),
                        true,
                    );
                    Ok(step(
                        correlation,
                        StepOutcomeV1::Refused {
                            error: diagnostic,
                            terminal: false,
                        },
                    ))
                }
            }
        }

        fn boundary_selection(
            &mut self,
            correlation: CorrelationV1,
            facts: Vec<EdgeFactV1>,
        ) -> Result<StepV1, ErrorV1> {
            if facts.is_empty() {
                self.accept(correlation)?;
                // The V1 contract closes the session on NoChange, like
                // Ready, terminal Refused and Cancelled.
                self.closed = true;
                return Ok(step(
                    correlation,
                    StepOutcomeV1::NoChange {
                        reason: FamilyNoChangeV1::NoBoundariesSelected,
                    },
                ));
            }
            // Validate the whole batch (against held facts too) before
            // touching the collection: a refused batch changes nothing.
            let diagnostic = facts
                .iter()
                .find_map(|fact| validate_edge_fact(fact, Some(correlation)).err())
                .or_else(|| {
                    facts.iter().enumerate().find_map(|(index, fact)| {
                        let duplicate = self
                            .accepted
                            .iter()
                            .chain(facts[..index].iter())
                            .any(|held| occurrence_key(held) == occurrence_key(fact));
                        duplicate.then(|| {
                            make_error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(correlation),
                                FamilyFieldV1::EdgeOccurrence,
                                "EdgeSrf: duplicate edge occurrence",
                                true,
                            )
                        })
                    })
                });
            if let Some(diagnostic) = diagnostic {
                self.accept(correlation)?;
                return Ok(await_input(correlation, Some(diagnostic)));
            }
            let offered = self.accepted.len() + facts.len();
            if offered > MAX_BOUNDARIES_V1 {
                self.accept(correlation)?;
                return Ok(await_input(
                    correlation,
                    Some(boundary_count_error(Some(correlation), offered)),
                ));
            }
            self.accept(correlation)?;
            self.accepted.extend(facts);
            Ok(await_input(correlation, None))
        }

        fn confirm(&mut self, correlation: CorrelationV1) -> Result<StepV1, ErrorV1> {
            if self.accepted.is_empty() {
                self.accept(correlation)?;
                self.closed = true;
                return Ok(step(correlation, StepOutcomeV1::Cancelled));
            }
            if self.accepted.len() < MIN_BOUNDARIES_V1 {
                self.accept(correlation)?;
                return Ok(await_input(
                    correlation,
                    Some(boundary_count_error(Some(correlation), self.accepted.len())),
                ));
            }
            let service_request_id = self.next_service_id;
            let next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::ServiceCorrelation,
                    "EdgeSrf: service request sequence exhausted",
                    false,
                )
            })?;
            self.accept(correlation)?;
            self.next_service_id = next_service_id;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: self.correlation.session_id,
                    service_request_id,
                    document_id: self.correlation.document_id,
                    base_revision: self.correlation.document_revision,
                    kind: FamilyServiceKindV1::BuildEdgeSurface,
                },
                request: FamilyServiceRequestV1::BuildEdgeSurface {
                    boundaries: self.accepted.clone(),
                },
            };
            self.pending = Some(request.clone());
            Ok(step(correlation, StepOutcomeV1::AwaitService { request }))
        }

        fn service(
            &mut self,
            correlation: CorrelationV1,
            reply: ServiceReplyV1,
        ) -> Result<StepV1, ErrorV1> {
            let wrapped = Some(correlation);
            let Some(pending) = self.pending.clone() else {
                return Err(make_error(
                    ErrorCodeV1::UnexpectedService,
                    wrapped,
                    FamilyFieldV1::ServiceCorrelation,
                    "EdgeSrf: service reply has no pending request",
                    true,
                ));
            };
            if reply.correlation != pending.correlation {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    wrapped,
                    FamilyFieldV1::ServiceCorrelation,
                    "EdgeSrf: service reply correlation does not match the pending request",
                    true,
                ));
            }
            // Validate the result payload before using it; a malformed reply
            // leaves the pending request (and watermark) intact.
            match &reply.result {
                FamilyServiceResultV1::EdgeSurfaceBuilt { surface } => {
                    validate_exact_surface(surface, wrapped, ErrorCodeV1::ReplyMismatch)?;
                }
                FamilyServiceResultV1::NamedRefusal { error: refusal } => {
                    validate_named_refusal(refusal, wrapped)?;
                    if let Some(refusal_correlation) = &refusal.correlation {
                        if refusal_correlation.session_id != self.correlation.session_id
                            || refusal_correlation.document_id != self.correlation.document_id
                            || refusal_correlation.document_revision
                                != self.correlation.document_revision
                        {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                wrapped,
                                FamilyFieldV1::NamedRefusal,
                                "EdgeSrf: named refusal correlation does not match this session",
                                true,
                            ));
                        }
                    }
                }
            }
            // Build and validate the outcome before advancing any state: a
            // rejected plan leaves the pending request and watermark intact.
            let outcome = match reply.result {
                FamilyServiceResultV1::EdgeSurfaceBuilt { surface } => {
                    let FamilyServiceRequestV1::BuildEdgeSurface { boundaries } = pending.request;
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands: boundaries.iter().map(|fact| fact.operand).collect(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::EdgeSurface {
                            ordered_boundary_refs: boundaries,
                            surface,
                            producer: ProducerV1::ExactEdgePatch,
                        },
                    };
                    plan.validate()?;
                    StepOutcomeV1::Ready { plan }
                }
                FamilyServiceResultV1::NamedRefusal { error } => StepOutcomeV1::Refused {
                    error,
                    terminal: true,
                },
            };
            self.accept(correlation)?;
            self.pending = None;
            self.closed = true;
            Ok(step(correlation, outcome))
        }
    }
}
