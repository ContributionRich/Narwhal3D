//! `PlanarSrf` offline V1 session (#715): native surface operand admission and
//! batch plan.
//!
//! # What this is
//!
//! A callable, family-local Rust contract in `other_commands::planarsrf::v1`.
//! It ports only the Python-owned command state/admission of `PlanarSrfCmd`
//! (`narwhal3d/commands.py:7945-7977`): resolved boundary inputs arrive as
//! immutable [`BoundaryFactV1`] records, the exact planar-face producer stays
//! behind the `BuildPlanarSurfaces` service request (the offline stand-in for
//! `bridge.make_planar_srf`, `narwhal3d/bridge.py:8185-8221`), and the exact
//! outcome is mapped into one immutable [`PlanV1`] staged before `Ready`.
//! Loop containment/validity geometry is the backend service's job, not this
//! planner's; no loop math is copied here.
//!
//! This is **not** a runtime ABI, C export, production command ID, geometry
//! store, or effect acknowledgement. No outcome is named `Applied` and no
//! `Ready` step claims a document mutation happened. Production activation
//! (catalog admission, observer/adapter runtime, host dispatch) is deferred
//! to a later, separately qualified change; the Python command remains the
//! production route and is only the named retirement target.
//!
//! # State trace (literal)
//!
//! ```text
//! begin(request 1, one closed curve fact)
//!   -> AwaitInput { prompt: ConfirmBoundarySelection, diagnostic: None }
//! feed(ConfirmSelection, request 2)
//!   -> AwaitService { BuildPlanarSurfaces { boundaries: [that curve],
//!        absolute_tolerance: 1e-7 }, service_request_id: 1 }
//! feed(ServiceReply(PlanarSurfacesBuilt { results: [R], ignored_ids: [] }),
//!      request 3)
//!   -> Ready { plan: PlanV1 { consume_ids: [], family: PlanarSurfaces {
//!        ordered_results: [R], retained_boundary_ids: [input id],
//!        ignored_ids: [] } } }
//! ```
//!
//! An all-open boundary set never reaches `Ready`: `begin` answers
//! `AwaitInput` with a retryable [`ErrorCodeV1::NoClosedBoundary`]
//! diagnostic (the source text of `PlanarSrfCmd`, MEASURED), and a corrected
//! `BoundarySelection` event at the next request ID recovers the session.
//!
//! # MEASURED vs OURS
//!
//! MEASURED (from the named Python/bridge/protocol sources): the prompt text
//! source posture (one multi-object selection step, preselection fills it),
//! "No faces were made. Curve must be closed and planar." for an all-open
//! set, noncurve selections are recorded as ignored rather than failing the
//! batch, empty Enter cancels (`cancel_on_empty_set`, cf.
//! `protocol.rs`), and the bridge's 1e-7 coplanarity tolerance
//! (`bridge.py:8211`) behind [`ABSOLUTE_TOLERANCE_V1`].
//!
//! OURS (compatibility choices not documented by any reference application,
//! labeled as such): the versioned record/envelope shapes themselves; the
//! resource limits ([`MAX_TOTAL_RECORDS_V1`] and friends, explicitly not
//! reference-CAD limits); a retryable diagnostic (instead of the Python
//! execute-and-finish message) when a live session is confirmed with curves
//! but none closed, so the selection can be corrected; `NoChange` for an
//! explicit confirm of an empty boundary list; `ExistingSingleRecordOnApply`
//! as the history intent of a `Ready` plan; merging planner-side noncurve
//! omissions ahead of service-reported `ignored_ids`; accepting
//! `Surface`/`Polysurface` exact results (the bridge's `_piece_geometry`
//! output kinds) and rejecting other kinds/authority/recipe facts.
//! Service-boundary selection sends every selected *curve* fact (open ones
//! included) to the exact service, mirroring the bridge refusing a batch
//! containing an open curve instead of silently dropping it; see
//! [`Session::feed`].

pub mod v1 {
    /// Schema version of every V1 envelope (`InputV1`, `EventV1`,
    /// `ServiceRequestV1`, `ServiceReplyV1`, `StepV1`, `PlanV1`, `ErrorV1`).
    pub const SCHEMA_VERSION_V1: u32 = 1;
    /// OURS resource limit: total records across the nested
    /// operand/component/result/action lists of one message. Not a
    /// reference-CAD limit.
    pub const MAX_TOTAL_RECORDS_V1: usize = 65_536;
    /// OURS resource limit: planned output instances in one plan/reply.
    pub const MAX_OUTPUT_INSTANCES_V1: usize = 65_536;
    /// OURS resource limit: bytes of any single UTF-8 text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;
    /// OURS resource limit: aggregate text/blob/token payload bytes of one
    /// message.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;
    /// MEASURED: `bridge.make_planar_srf` refuses curves deviating from the
    /// first curve's plane by more than 1e-7 (`bridge.py:8211`). The planner
    /// forwards this as the service request's absolute tolerance; it does
    /// not itself test coplanarity.
    pub const ABSOLUTE_TOLERANCE_V1: f64 = 1e-7;

    /// A document/object identity. Nonnil is enforced by validation, not by
    /// the type.
    pub type ObjectIdV1 = [u8; 16];
    /// A group identity in its own typed domain (unused by this family).
    pub type GroupIdV1 = [u8; 16];
    /// A layer identity in its own typed domain (unused by this family).
    pub type LayerIdV1 = [u8; 16];
    /// A 3D point/vector as supplied by existing services.
    pub type Point3 = [f64; 3];

    /// Per-session correlation. `session_id` is a nonzero caller-supplied,
    /// session-local ID; `document_id` is a nonnil document identity at
    /// `document_revision`. `begin` uses request 1; each accepted feed must
    /// be the next consecutive request ID.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// A subobject reference preserving owner identity and its own revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: [u8; 16],
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// An operand reference preserving source object identity/revision (and
    /// the subobject selection, if any). No lookup by display label happens
    /// anywhere in this module.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: [u8; 16],
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane facts, validated by existing frame
    /// services; this planner checks only finiteness.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    /// Already-resolved curve facts for consumers that need a curve point
    /// and tangent. No curve solver is assigned to this family; the record
    /// exists so resolved facts cross the boundary as owned values.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    impl CurveFrameFactsV1 {
        pub fn validate(&self) -> Result<(), ErrorV1> {
            validate_operand(&self.curve, None, FamilyFieldV1::Operands)?;
            if !self
                .point
                .iter()
                .chain(self.tangent.iter())
                .all(|v| v.is_finite())
            {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::Point,
                    "curve frame point/tangent must be finite",
                    false,
                ));
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// An owned, bounded exact-service reference plus typed facts. A token
    /// is never treated as proof of exactness by itself: each family checks
    /// geometry kind, authority facts and `recipe_valid` before use.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    /// One resolved boundary record: the selected operand, its exact
    /// geometry reference, and the curve/closure facts the existing
    /// resolution boundary already established. Subobject identity may be
    /// carried by `operand.component`, by `component`, or by both (which
    /// must then agree); admission normalizes it onto the operand.
    #[derive(Clone, Debug, PartialEq)]
    pub struct BoundaryFactV1 {
        pub operand: OperandRefV1,
        pub geometry_ref: ExactRefV1,
        pub is_curve: bool,
        pub is_closed: bool,
        pub component: Option<ComponentRefV1>,
    }

    impl BoundaryFactV1 {
        /// The effective subobject selection (fact-level wins; the two must
        /// agree when both are present, enforced at admission).
        pub fn effective_component(&self) -> Option<ComponentRefV1> {
            self.component.or(self.operand.component)
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum OperationV1 {
        PlanarSrf,
    }

    /// Family input: the operation plus the ordered resolved boundary
    /// records. There are no loop-solver options in this family.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: OperationV1,
        pub boundaries: Vec<BoundaryFactV1>,
    }

    /// Complete initial snapshot for [`Session::begin`]. Validated in full
    /// before any session is constructed.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        /// Source prompt: "Select planar curves to build surface:".
        SelectPlanarCurves,
        /// A usable selection is already resolved; confirm it (or replace
        /// it). Reached from preselected input and after a valid
        /// `BoundarySelection`.
        ConfirmBoundarySelection,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        /// The user explicitly confirmed an empty boundary list; the
        /// command ends with no plan and no history record.
        EmptySelectionConfirmed,
    }

    /// Session actions offered at an input prompt. Declared here, never
    /// host-mutation callbacks.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        BoundarySelection,
        ConfirmSelection,
        Cancel,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        /// Family-typed: replace the resolved boundary selection with these
        /// already-resolved facts (no curve/input solving happens here).
        BoundarySelection(Vec<BoundaryFactV1>),
        /// Family-typed: confirm the current boundary selection and ask the
        /// exact service to build the surfaces.
        ConfirmSelection,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        BuildPlanarSurfaces,
    }

    /// Correlation of the one outstanding typed service request. Reply must
    /// match it exactly (session, service request ID, document, base
    /// revision, kind).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        BuildPlanarSurfaces {
            boundaries: Vec<BoundaryFactV1>,
            absolute_tolerance: f64,
        },
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Typed service refusal. The planner maps it to a terminal
    /// [`ErrorCodeV1::ExactBuildRefused`] step, preserving the diagnostic
    /// text; a refusal never becomes partial default output.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        PlanarSurfacesBuilt {
            results: Vec<ExactRefV1>,
            ignored_ids: Vec<ObjectIdV1>,
        },
        NamedRefusal(NamedRefusal),
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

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
        // Family codes.
        NoClosedBoundary,
        NoUsableCurves,
        ExactBuildRefused,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        Operands,
        OperandId,
        OperandRevision,
        Component,
        ComponentOwner,
        Frame,
        Point,
        Boundaries,
        BoundaryOperand,
        BoundaryGeometryRef,
        BoundaryComponent,
        Selection,
        AbsoluteTolerance,
        ServiceCorrelation,
        ServiceRequestId,
        ServiceRevision,
        ServiceKind,
        ServiceReply,
        Results,
        ResultToken,
        ResultGeometryKind,
        IgnoredIds,
        RetainedBoundaryIds,
        Text,
        Token,
        Payload,
        ConsumeIds,
        HistoryIntent,
    }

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
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Text,
                    "error diagnostic exceeds the text bound",
                    false,
                ));
            }
            if let Some(c) = self.correlation {
                validate_correlation_identity(&c)?;
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        PlanarSurfaces {
            /// Every exact result, in service order. Never truncated.
            ordered_results: Vec<ExactRefV1>,
            /// Boundary object IDs retained for the build, in input order.
            retained_boundary_ids: Vec<ObjectIdV1>,
            /// Planner-side noncurve omissions first, then service-reported
            /// ignored boundary IDs (OURS merge order).
            ignored_ids: Vec<ObjectIdV1>,
        },
    }

    /// Immutable publication intent. `Ready` emits this; it is not a
    /// publication and creates no Undo owner. `consume_ids` means deletion
    /// (this family always emits it empty: boundaries are retained, never
    /// consumed). New outputs carry service/local result references, not
    /// allocated production IDs.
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
        /// Structural/version/bounds invariants of a plan. The session runs
        /// this before emitting `Ready`; callers may re-run it on a received
        /// plan (e.g. a cloned plan with `schema_version` changed to 2 is
        /// refused with [`ErrorCodeV1::UnsupportedVersion`]).
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    "unsupported plan schema version",
                    false,
                ));
            }
            validate_correlation_identity(&self.correlation)?;
            if self.correlation.request_id == 0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::RequestId,
                    "plan request_id must be nonzero",
                    false,
                ));
            }
            let FamilyPlanV1::PlanarSurfaces {
                ordered_results,
                retained_boundary_ids,
                ignored_ids,
            } = &self.family;
            if ordered_results.len() > MAX_OUTPUT_INSTANCES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Results,
                    "planned output instances exceed the bound",
                    false,
                ));
            }
            let total = counted_total(
                &[
                    self.expected_operands.len(),
                    self.expected_operands
                        .iter()
                        .filter(|o| o.component.is_some())
                        .count(),
                    self.consume_ids.len(),
                    ordered_results.len(),
                    retained_boundary_ids.len(),
                    ignored_ids.len(),
                ],
                corr,
                FamilyFieldV1::Results,
            )?;
            let _ = total;
            let mut payload = 0usize;
            for r in ordered_results {
                validate_exact_result(r, corr)?;
                payload = payload.checked_add(r.token.len()).ok_or_else(|| {
                    limit_error(corr, FamilyFieldV1::Payload, "payload size overflow")
                })?;
            }
            if payload > MAX_PAYLOAD_BYTES_V1 {
                return Err(limit_error(
                    corr,
                    FamilyFieldV1::Payload,
                    "payload exceeds the bound",
                ));
            }
            for op in &self.expected_operands {
                validate_operand(op, corr, FamilyFieldV1::OperandId)?;
            }
            let mut seen_consume = std::collections::BTreeSet::new();
            for id in &self.consume_ids {
                if *id == [0; 16] || seen_consume.contains(id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ConsumeIds,
                        "consume_ids must be nonnil and distinct",
                        false,
                    ));
                }
                seen_consume.insert(*id);
            }
            validate_id_list(
                retained_boundary_ids,
                corr,
                FamilyFieldV1::RetainedBoundaryIds,
            )?;
            validate_id_list(ignored_ids, corr, FamilyFieldV1::IgnoredIds)?;
            if retained_boundary_ids
                .iter()
                .any(|id| ignored_ids.contains(id))
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::IgnoredIds,
                    "a boundary id cannot be both retained and ignored",
                    false,
                ));
            }
            let expected_ids: Vec<ObjectIdV1> =
                self.expected_operands.iter().map(|o| o.object_id).collect();
            if expected_ids != *retained_boundary_ids {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::RetainedBoundaryIds,
                    "retained_boundary_ids must match expected_operands in order",
                    false,
                ));
            }
            Ok(())
        }
    }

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

    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    // ---- helpers -----------------------------------------------------------

    fn make_error(
        code: ErrorCodeV1,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: &str,
        retryable: bool,
    ) -> ErrorV1 {
        ErrorV1 {
            schema_version: SCHEMA_VERSION_V1,
            code,
            correlation,
            field,
            diagnostic: diagnostic.to_owned(),
            retryable,
        }
    }

    fn limit_error(
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> ErrorV1 {
        make_error(
            ErrorCodeV1::LimitExceeded,
            correlation,
            field,
            diagnostic,
            true,
        )
    }

    fn validate_correlation_identity(c: &CorrelationV1) -> Result<(), ErrorV1> {
        if c.session_id == 0 {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                Some(*c),
                FamilyFieldV1::SessionId,
                "session_id must be nonzero",
                false,
            ));
        }
        if c.document_id == [0; 16] {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                Some(*c),
                FamilyFieldV1::DocumentId,
                "document_id must be nonnil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(
        op: &OperandRefV1,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if op.object_id == [0; 16] {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                field,
                "operand object_id must be nonnil",
                true,
            ));
        }
        validate_component_identity(op.component, op.object_id, correlation)?;
        Ok(())
    }

    fn validate_component_identity(
        component: Option<ComponentRefV1>,
        owner_object: [u8; 16],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if let Some(c) = component {
            if c.owner_id == [0; 16] {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ComponentOwner,
                    "component owner_id must be nonnil",
                    true,
                ));
            }
            if c.owner_id != owner_object {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ComponentOwner,
                    "component owner_id must equal the operand object_id",
                    true,
                ));
            }
        }
        Ok(())
    }

    fn counted_total(
        parts: &[usize],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<usize, ErrorV1> {
        let mut total = 0usize;
        for part in parts {
            total = total
                .checked_add(*part)
                .ok_or_else(|| limit_error(correlation, field, "record count overflow"))?;
        }
        if total > MAX_TOTAL_RECORDS_V1 {
            return Err(limit_error(
                correlation,
                field,
                "total records exceed the session bound",
            ));
        }
        Ok(total)
    }

    fn counted_payload(
        lens: &[usize],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let mut total = 0usize;
        for len in lens {
            total = total
                .checked_add(*len)
                .ok_or_else(|| limit_error(correlation, field, "payload size overflow"))?;
        }
        if total > MAX_PAYLOAD_BYTES_V1 {
            return Err(limit_error(correlation, field, "payload exceeds the bound"));
        }
        Ok(())
    }

    fn check_text(s: &str, correlation: Option<CorrelationV1>) -> Result<(), ErrorV1> {
        if s.len() > MAX_TEXT_BYTES_V1 {
            return Err(limit_error(
                correlation,
                FamilyFieldV1::Text,
                "text field exceeds the text bound",
            ));
        }
        Ok(())
    }

    fn validate_id_list(
        ids: &[ObjectIdV1],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let mut seen = std::collections::BTreeSet::new();
        for id in ids {
            if *id == [0; 16] || seen.contains(id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    field,
                    "ids must be nonnil and distinct",
                    false,
                ));
            }
            seen.insert(*id);
        }
        Ok(())
    }

    /// Structural (identity/bounds) validation of boundary facts, run before
    /// any state transition or service dispatch.
    fn validate_facts_structural(
        facts: &[BoundaryFactV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        counted_total(
            &[
                facts.len(),
                facts
                    .iter()
                    .filter(|f| f.operand.component.is_some())
                    .count(),
                facts.iter().filter(|f| f.component.is_some()).count(),
            ],
            correlation,
            FamilyFieldV1::Boundaries,
        )?;
        let token_lens: Vec<usize> = facts.iter().map(|f| f.geometry_ref.token.len()).collect();
        counted_payload(&token_lens, correlation, FamilyFieldV1::Token)?;
        let mut seen = std::collections::BTreeSet::new();
        for fact in facts {
            validate_operand(&fact.operand, correlation, FamilyFieldV1::BoundaryOperand)?;
            validate_component_identity(fact.component, fact.operand.object_id, correlation)?;
            if seen.contains(&fact.operand.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Boundaries,
                    "duplicate boundary object_id",
                    true,
                ));
            }
            seen.insert(fact.operand.object_id);
        }
        Ok(())
    }

    /// Semantic family validation of boundary facts: curve facts must carry
    /// curve geometry, every fact must carry a valid recipe, and the two
    /// component spellings must agree when both are present.
    fn validate_facts_semantic(
        facts: &[BoundaryFactV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for fact in facts {
            let r = &fact.geometry_ref;
            if r.token.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::BoundaryGeometryRef,
                    "boundary geometry_ref token must be nonempty",
                    true,
                ));
            }
            if !r.recipe_valid {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::BoundaryGeometryRef,
                    "boundary geometry_ref recipe_valid must be true",
                    true,
                ));
            }
            if fact.is_curve && r.geometry_kind != GeometryKindV1::Curve {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::BoundaryGeometryRef,
                    "a curve boundary must carry curve geometry",
                    true,
                ));
            }
            if !fact.is_curve && r.geometry_kind == GeometryKindV1::Curve {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::BoundaryGeometryRef,
                    "a noncurve boundary cannot carry curve geometry",
                    true,
                ));
            }
            if let (Some(fact_component), Some(operand_component)) =
                (fact.component, fact.operand.component)
            {
                if fact_component != operand_component {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::BoundaryComponent,
                        "boundary component and operand component disagree",
                        true,
                    ));
                }
            }
        }
        Ok(())
    }

    fn normalized_fact(fact: &BoundaryFactV1) -> BoundaryFactV1 {
        let mut out = fact.clone();
        out.operand.component = fact.effective_component();
        out
    }

    fn validate_exact_result(
        r: &ExactRefV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if r.token.is_empty() {
            return Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::ResultToken,
                "exact result token must be nonempty",
                true,
            ));
        }
        if !r.recipe_valid {
            return Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::Results,
                "exact result recipe_valid must be true",
                true,
            ));
        }
        match r.geometry_kind {
            GeometryKindV1::Surface | GeometryKindV1::Polysurface => Ok(()),
            other => Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::ResultGeometryKind,
                match other {
                    GeometryKindV1::Solid => "PlanarSrf results must be surfaces, not solids",
                    GeometryKindV1::Curve => "PlanarSrf results must be surfaces, not curves",
                    _ => "PlanarSrf results must be surfaces",
                },
                true,
            )),
        }
    }

    fn selection_diagnostic(
        boundaries: &[BoundaryFactV1],
        correlation: CorrelationV1,
    ) -> Option<ErrorV1> {
        if !boundaries.iter().any(|f| f.is_curve) {
            return Some(make_error(
                ErrorCodeV1::NoUsableCurves,
                Some(correlation),
                FamilyFieldV1::Boundaries,
                "PlanarSrf: select planar curves",
                true,
            ));
        }
        if !boundaries.iter().any(|f| f.is_curve && f.is_closed) {
            // MEASURED source text (`commands.py:7967`).
            return Some(make_error(
                ErrorCodeV1::NoClosedBoundary,
                Some(correlation),
                FamilyFieldV1::Boundaries,
                "No faces were made. Curve must be closed and planar.",
                true,
            ));
        }
        None
    }

    fn await_input_step(correlation: CorrelationV1, boundaries: &[BoundaryFactV1]) -> StepV1 {
        let diagnostic = selection_diagnostic(boundaries, correlation);
        let (prompt, actions) = if diagnostic.is_none() {
            (
                FamilyPromptV1::ConfirmBoundarySelection,
                vec![
                    ActionV1::ConfirmSelection,
                    ActionV1::BoundarySelection,
                    ActionV1::Cancel,
                ],
            )
        } else {
            (
                FamilyPromptV1::SelectPlanarCurves,
                vec![ActionV1::BoundarySelection, ActionV1::Cancel],
            )
        };
        StepV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation,
            outcome: StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic,
                actions,
            },
        }
    }

    #[derive(Debug)]
    struct PendingService {
        correlation: ServiceCorrelationV1,
        boundaries_sent: Vec<BoundaryFactV1>,
        planner_ignored_ids: Vec<ObjectIdV1>,
    }

    #[derive(Debug)]
    struct SnapshotEntry {
        object_id: ObjectIdV1,
        revision: u64,
        component: Option<ComponentRefV1>,
    }

    /// One `PlanarSrf` V1 session. Independent sessions share no mutable
    /// state: each owns its request watermark, selection, pending service
    /// request and service-ID counter.
    #[derive(Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        next_request_id: u64,
        next_service_id: u64,
        closed: bool,
        boundaries: Vec<BoundaryFactV1>,
        snapshot: Vec<SnapshotEntry>,
        pending: Option<PendingService>,
    }

    impl Session {
        /// Validates the complete initial snapshot before constructing a
        /// session. Structural/version/bounds/identity problems (including
        /// a stale subobject revision between `operands` and `family`
        /// records for the same object) return `Err` and no session.
        /// A structurally valid but unusable selection (no curves, or no
        /// closed curve) constructs a live session whose first step is
        /// `AwaitInput` with a retryable diagnostic.
        pub fn begin(input: InputV1) -> Result<(Session, StepV1), ErrorV1> {
            let corr = input.correlation;
            let corr_opt = Some(corr);
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr_opt,
                    FamilyFieldV1::SchemaVersion,
                    "unsupported input schema version",
                    false,
                ));
            }
            validate_correlation_identity(&corr)?;
            if corr.request_id == 0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr_opt,
                    FamilyFieldV1::RequestId,
                    "begin request_id must be 1",
                    false,
                ));
            }
            if corr.request_id != 1 {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr_opt,
                    FamilyFieldV1::RequestId,
                    "begin request_id must be 1",
                    false,
                ));
            }
            if let Some(frame) = &input.frame {
                let finite = frame
                    .origin
                    .iter()
                    .chain(frame.x_axis.iter())
                    .chain(frame.y_axis.iter())
                    .chain(frame.z_axis.iter())
                    .all(|v| v.is_finite());
                if !finite {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        corr_opt,
                        FamilyFieldV1::Frame,
                        "construction frame must be finite",
                        false,
                    ));
                }
            }
            counted_total(
                &[
                    input.operands.len(),
                    input
                        .operands
                        .iter()
                        .filter(|o| o.component.is_some())
                        .count(),
                    input.family.boundaries.len(),
                    input
                        .family
                        .boundaries
                        .iter()
                        .filter(|f| f.operand.component.is_some())
                        .count(),
                    input
                        .family
                        .boundaries
                        .iter()
                        .filter(|f| f.component.is_some())
                        .count(),
                ],
                corr_opt,
                FamilyFieldV1::Boundaries,
            )?;
            for op in &input.operands {
                validate_operand(op, corr_opt, FamilyFieldV1::Operands)?;
            }
            // Exact duplicate resolved operands are an inconsistent snapshot.
            for (i, a) in input.operands.iter().enumerate() {
                if input.operands[..i].contains(a) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr_opt,
                        FamilyFieldV1::Operands,
                        "duplicate operand in resolved snapshot",
                        false,
                    ));
                }
            }
            validate_facts_structural(&input.family.boundaries, corr_opt)?;
            validate_facts_semantic(&input.family.boundaries, corr_opt)?;
            // Cross-check: where an object appears in both the resolved
            // operand list and the boundary facts, revision and subobject
            // selection must agree. A disagreement is a stale snapshot and
            // refuses the whole begin (no partial admission).
            let operands_by_id: std::collections::BTreeMap<ObjectIdV1, &OperandRefV1> =
                input.operands.iter().map(|o| (o.object_id, o)).collect();
            for fact in &input.family.boundaries {
                if let Some(op) = operands_by_id.get(&fact.operand.object_id).copied() {
                    if op.revision != fact.operand.revision
                        || op.component != fact.effective_component()
                    {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr_opt,
                            FamilyFieldV1::OperandRevision,
                            "boundary revision does not match the resolved operand revision",
                            false,
                        ));
                    }
                }
            }
            let mut snapshot: Vec<SnapshotEntry> = Vec::new();
            let mut snapshot_ids = std::collections::BTreeSet::new();
            for op in &input.operands {
                snapshot_ids.insert(op.object_id);
                snapshot.push(SnapshotEntry {
                    object_id: op.object_id,
                    revision: op.revision,
                    component: op.component,
                });
            }
            for fact in &input.family.boundaries {
                if snapshot_ids.insert(fact.operand.object_id) {
                    snapshot.push(SnapshotEntry {
                        object_id: fact.operand.object_id,
                        revision: fact.operand.revision,
                        component: fact.effective_component(),
                    });
                }
            }
            let boundaries: Vec<BoundaryFactV1> = input
                .family
                .boundaries
                .iter()
                .map(normalized_fact)
                .collect();
            let session = Session {
                session_id: corr.session_id,
                document_id: corr.document_id,
                document_revision: corr.document_revision,
                next_request_id: 2,
                next_service_id: 1,
                closed: false,
                boundaries: boundaries.clone(),
                snapshot,
                pending: None,
            };
            let step = await_input_step(corr, &boundaries);
            Ok((session, step))
        }

        /// Whether this session has reached a closing outcome (`Ready`,
        /// `NoChange`, terminal `Refused`, or `Cancelled`).
        pub fn is_complete(&self) -> bool {
            self.closed
        }

        /// Current resolved boundary selection (normalized facts).
        pub fn boundaries(&self) -> &[BoundaryFactV1] {
            &self.boundaries
        }

        /// The next request ID `feed` will accept.
        pub fn next_request_id(&self) -> u64 {
            self.next_request_id
        }

        /// Correlation of the outstanding service request, if any.
        pub fn pending_service(&self) -> Option<&ServiceCorrelationV1> {
            self.pending.as_ref().map(|p| &p.correlation)
        }

        /// Performs one actual progression step.
        ///
        /// Order of checks on a live session: closed first
        /// (`AlreadyComplete`), then schema version and payload
        /// bounds/finiteness, then session/document identity, document
        /// revision and request sequence, then the pending-service match,
        /// then the family transition. Any rejected event returns `Err`
        /// without advancing state or the request watermark, so the
        /// corrected event at the same request ID still works. Accepted
        /// events (including retryable-diagnostic `AwaitInput` steps)
        /// advance the watermark.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = event.correlation;
            let corr_opt = Some(corr);
            if self.closed {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    corr_opt,
                    FamilyFieldV1::Correlation,
                    "session is already complete",
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr_opt,
                    FamilyFieldV1::SchemaVersion,
                    "unsupported event schema version",
                    false,
                ));
            }
            if corr.session_id != self.session_id {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr_opt,
                    FamilyFieldV1::SessionId,
                    "event session_id does not match this session",
                    true,
                ));
            }
            if corr.document_id != self.document_id {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr_opt,
                    FamilyFieldV1::DocumentId,
                    "event document_id does not match this session",
                    true,
                ));
            }
            if corr.document_revision != self.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr_opt,
                    FamilyFieldV1::DocumentRevision,
                    "event document_revision is stale for this session",
                    true,
                ));
            }
            if corr.request_id == self.next_request_id - 1 {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    corr_opt,
                    FamilyFieldV1::RequestId,
                    "request_id was already accepted by this session",
                    true,
                ));
            }
            if corr.request_id != self.next_request_id {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr_opt,
                    FamilyFieldV1::RequestId,
                    "request_id is not the next consecutive ID",
                    true,
                ));
            }
            self.validate_payload_pre(&event.value, corr)?;
            let step = match &event.value {
                EventValueV1::Parsed(parsed) => {
                    if self.pending.is_some() {
                        return Err(make_error(
                            ErrorCodeV1::OutOfOrderRequest,
                            corr_opt,
                            FamilyFieldV1::ServiceReply,
                            "session is awaiting a service reply, not parsed input",
                            true,
                        ));
                    }
                    self.feed_parsed(parsed, corr)?
                }
                EventValueV1::ServiceReply(reply) => {
                    if self.pending.is_none() {
                        return Err(make_error(
                            ErrorCodeV1::UnexpectedService,
                            corr_opt,
                            FamilyFieldV1::ServiceReply,
                            "no service request is outstanding",
                            true,
                        ));
                    }
                    self.feed_reply(reply, corr)?
                }
            };
            self.next_request_id = corr.request_id.saturating_add(1).max(2);
            Ok(step)
        }

        /// Bounds/finite/identity pre-validation of an event payload, run
        /// before the pending-service match so an oversized or nonfinite
        /// payload is refused before it is used or cloned into a step.
        fn validate_payload_pre(
            &self,
            value: &EventValueV1,
            corr: CorrelationV1,
        ) -> Result<(), ErrorV1> {
            let corr_opt = Some(corr);
            match value {
                EventValueV1::Parsed(parsed) => match parsed {
                    ParsedInputV1::Point(p) => {
                        if !p.iter().all(|v| v.is_finite()) {
                            return Err(make_error(
                                ErrorCodeV1::NonFinite,
                                corr_opt,
                                FamilyFieldV1::Point,
                                "point must be finite",
                                true,
                            ));
                        }
                        Ok(())
                    }
                    ParsedInputV1::Scalar(s) => {
                        if !s.is_finite() {
                            return Err(make_error(
                                ErrorCodeV1::NonFinite,
                                corr_opt,
                                FamilyFieldV1::Point,
                                "scalar must be finite",
                                true,
                            ));
                        }
                        Ok(())
                    }
                    ParsedInputV1::Text(t) => check_text(t, corr_opt),
                    ParsedInputV1::Select(ops) => {
                        counted_total(
                            &[
                                ops.len(),
                                ops.iter().filter(|o| o.component.is_some()).count(),
                            ],
                            corr_opt,
                            FamilyFieldV1::Operands,
                        )?;
                        for op in ops.iter() {
                            validate_operand(op, corr_opt, FamilyFieldV1::Operands)?;
                        }
                        Ok(())
                    }
                    ParsedInputV1::BoundarySelection(facts) => {
                        validate_facts_structural(facts, corr_opt)
                    }
                    ParsedInputV1::Enter
                    | ParsedInputV1::Cancel
                    | ParsedInputV1::ConfirmSelection => Ok(()),
                },
                EventValueV1::ServiceReply(reply) => {
                    if reply.schema_version != SCHEMA_VERSION_V1 {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedVersion,
                            corr_opt,
                            FamilyFieldV1::SchemaVersion,
                            "unsupported service reply schema version",
                            true,
                        ));
                    }
                    match &reply.result {
                        FamilyServiceResultV1::PlanarSurfacesBuilt {
                            results,
                            ignored_ids,
                        } => {
                            if results.len() > MAX_OUTPUT_INSTANCES_V1 {
                                return Err(limit_error(
                                    corr_opt,
                                    FamilyFieldV1::Results,
                                    "planned output instances exceed the bound",
                                ));
                            }
                            counted_total(
                                &[results.len(), ignored_ids.len()],
                                corr_opt,
                                FamilyFieldV1::Results,
                            )?;
                            let token_lens: Vec<usize> =
                                results.iter().map(|r| r.token.len()).collect();
                            counted_payload(&token_lens, corr_opt, FamilyFieldV1::Token)?;
                            for id in ignored_ids {
                                if *id == [0; 16] {
                                    return Err(make_error(
                                        ErrorCodeV1::InvalidIdentity,
                                        corr_opt,
                                        FamilyFieldV1::IgnoredIds,
                                        "ignored_ids must be nonnil",
                                        true,
                                    ));
                                }
                            }
                            Ok(())
                        }
                        FamilyServiceResultV1::NamedRefusal(refusal) => {
                            refusal.error.validate().map_err(|mut e| {
                                e.correlation = Some(corr);
                                e.retryable = true;
                                e
                            })
                        }
                    }
                }
            }
        }

        fn feed_parsed(
            &mut self,
            parsed: &ParsedInputV1,
            corr: CorrelationV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr_opt = Some(corr);
            match parsed {
                ParsedInputV1::Cancel => {
                    self.closed = true;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: corr,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::Enter => {
                    if self.boundaries.is_empty() {
                        // MEASURED: `PlanarSrfCmd.cancel_on_empty_set` (cf.
                        // `protocol.rs` objects-multi empty Enter).
                        self.closed = true;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: corr,
                            outcome: StepOutcomeV1::Cancelled,
                        });
                    }
                    self.confirm(corr)
                }
                ParsedInputV1::ConfirmSelection => self.confirm(corr),
                ParsedInputV1::BoundarySelection(facts) => {
                    validate_facts_semantic(facts, corr_opt)?;
                    self.check_not_stale(facts, corr)?;
                    self.boundaries = facts.iter().map(normalized_fact).collect();
                    Ok(await_input_step(corr, &self.boundaries))
                }
                ParsedInputV1::Select(ops) => {
                    let mut selected: Vec<BoundaryFactV1> = Vec::new();
                    let mut seen: Vec<ObjectIdV1> = Vec::new();
                    for op in ops {
                        if seen.contains(&op.object_id) {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                corr_opt,
                                FamilyFieldV1::Selection,
                                "duplicate operand in selection",
                                true,
                            ));
                        }
                        seen.push(op.object_id);
                        match self
                            .boundaries
                            .iter()
                            .find(|f| f.operand.object_id == op.object_id)
                        {
                            None => {
                                return Err(make_error(
                                    ErrorCodeV1::InvalidIdentity,
                                    corr_opt,
                                    FamilyFieldV1::Selection,
                                    "selected operand is not in the resolved boundary records",
                                    true,
                                ));
                            }
                            Some(fact) => {
                                if fact.operand != *op
                                    && fact.operand.object_id == op.object_id
                                    && fact.operand.revision != op.revision
                                {
                                    return Err(make_error(
                                        ErrorCodeV1::StaleRevision,
                                        corr_opt,
                                        FamilyFieldV1::OperandRevision,
                                        "selected operand revision is stale",
                                        true,
                                    ));
                                }
                                if fact.operand.revision != op.revision
                                    || fact.effective_component() != op.component
                                {
                                    return Err(make_error(
                                        ErrorCodeV1::StaleRevision,
                                        corr_opt,
                                        FamilyFieldV1::OperandRevision,
                                        "selected operand revision/component is stale",
                                        true,
                                    ));
                                }
                                selected.push(fact.clone());
                            }
                        }
                    }
                    self.boundaries = selected;
                    Ok(await_input_step(corr, &self.boundaries))
                }
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Text(_) => {
                    // Retryable user-input diagnostic: the command stays at
                    // its current prompt with its selection intact.
                    let mut step = await_input_step(corr, &self.boundaries);
                    if let StepOutcomeV1::AwaitInput { diagnostic, .. } = &mut step.outcome {
                        *diagnostic = Some(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr_opt,
                            FamilyFieldV1::Selection,
                            "PlanarSrf takes a boundary selection, not a point/scalar/text answer",
                            true,
                        ));
                    }
                    Ok(step)
                }
            }
        }

        /// A replacement selection may introduce new object IDs, but an ID
        /// already pinned by the initial snapshot must keep its revision and
        /// subobject selection; otherwise the whole event is stale and the
        /// prior selection stays intact.
        fn check_not_stale(
            &self,
            facts: &[BoundaryFactV1],
            corr: CorrelationV1,
        ) -> Result<(), ErrorV1> {
            for fact in facts {
                if let Some(entry) = self
                    .snapshot
                    .iter()
                    .find(|s| s.object_id == fact.operand.object_id)
                {
                    if entry.revision != fact.operand.revision
                        || entry.component != fact.effective_component()
                    {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            Some(corr),
                            FamilyFieldV1::OperandRevision,
                            "boundary subobject revision is stale for this session",
                            true,
                        ));
                    }
                }
            }
            Ok(())
        }

        fn confirm(&mut self, corr: CorrelationV1) -> Result<StepV1, ErrorV1> {
            if self.boundaries.is_empty() {
                self.closed = true;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: corr,
                    outcome: StepOutcomeV1::NoChange {
                        reason: FamilyNoChangeV1::EmptySelectionConfirmed,
                    },
                });
            }
            if !self.boundaries.iter().any(|f| f.is_curve) {
                self.closed = true;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: corr,
                    outcome: StepOutcomeV1::Refused {
                        error: make_error(
                            ErrorCodeV1::NoUsableCurves,
                            Some(corr),
                            FamilyFieldV1::Boundaries,
                            "PlanarSrf: select planar curves",
                            false,
                        ),
                        terminal: true,
                    },
                });
            }
            if !self.boundaries.iter().any(|f| f.is_curve && f.is_closed) {
                // OURS: retryable diagnostic at the prompt (the selection
                // can be corrected), unlike Python's execute-and-finish.
                return Ok(await_input_step(corr, &self.boundaries));
            }
            let boundaries_sent: Vec<BoundaryFactV1> = self
                .boundaries
                .iter()
                .filter(|f| f.is_curve)
                .cloned()
                .collect();
            let planner_ignored_ids: Vec<ObjectIdV1> = self
                .boundaries
                .iter()
                .filter(|f| !f.is_curve)
                .map(|f| f.operand.object_id)
                .collect();
            let service_request_id = self.next_service_id;
            self.next_service_id = self.next_service_id.saturating_add(1).max(1);
            let correlation = ServiceCorrelationV1 {
                session_id: self.session_id,
                service_request_id,
                document_id: self.document_id,
                base_revision: self.document_revision,
                kind: FamilyServiceKindV1::BuildPlanarSurfaces,
            };
            self.pending = Some(PendingService {
                correlation,
                boundaries_sent: boundaries_sent.clone(),
                planner_ignored_ids,
            });
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr,
                outcome: StepOutcomeV1::AwaitService {
                    request: ServiceRequestV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        request: FamilyServiceRequestV1::BuildPlanarSurfaces {
                            boundaries: boundaries_sent,
                            absolute_tolerance: ABSOLUTE_TOLERANCE_V1,
                        },
                    },
                },
            })
        }

        fn feed_reply(
            &mut self,
            reply: &ServiceReplyV1,
            corr: CorrelationV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr_opt = Some(corr);
            let pending = self.pending.as_ref().expect("checked by caller");
            let sc = reply.correlation;
            if sc.session_id != self.session_id
                || sc.service_request_id != pending.correlation.service_request_id
                || sc.document_id != self.document_id
                || sc.kind != pending.correlation.kind
            {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    corr_opt,
                    FamilyFieldV1::ServiceCorrelation,
                    "service reply correlation does not match the outstanding request",
                    true,
                ));
            }
            if sc.base_revision != self.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr_opt,
                    FamilyFieldV1::ServiceRevision,
                    "service reply base revision is stale for this session",
                    true,
                ));
            }
            match &reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    let diagnostic = if refusal.error.diagnostic.is_empty() {
                        "exact planar surface build refused".to_owned()
                    } else {
                        refusal.error.diagnostic.clone()
                    };
                    self.pending = None;
                    self.closed = true;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: corr,
                        outcome: StepOutcomeV1::Refused {
                            error: make_error(
                                ErrorCodeV1::ExactBuildRefused,
                                corr_opt,
                                FamilyFieldV1::ServiceReply,
                                &diagnostic,
                                false,
                            ),
                            terminal: true,
                        },
                    })
                }
                FamilyServiceResultV1::PlanarSurfacesBuilt {
                    results,
                    ignored_ids,
                } => {
                    for r in results {
                        validate_exact_result(r, corr_opt)?;
                    }
                    let sent_ids: Vec<ObjectIdV1> = pending
                        .boundaries_sent
                        .iter()
                        .map(|f| f.operand.object_id)
                        .collect();
                    let mut seen_ignored: Vec<ObjectIdV1> = Vec::new();
                    for id in ignored_ids {
                        if !sent_ids.contains(id) || seen_ignored.contains(id) {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                corr_opt,
                                FamilyFieldV1::IgnoredIds,
                                "ignored_id is not a sent boundary or is duplicated",
                                true,
                            ));
                        }
                        seen_ignored.push(*id);
                    }
                    if results.is_empty() {
                        self.pending = None;
                        self.closed = true;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: corr,
                            outcome: StepOutcomeV1::Refused {
                                error: make_error(
                                    ErrorCodeV1::NoUsableCurves,
                                    corr_opt,
                                    FamilyFieldV1::Results,
                                    "exact service built no surfaces",
                                    false,
                                ),
                                terminal: true,
                            },
                        });
                    }
                    let retained_facts: Vec<&BoundaryFactV1> = pending
                        .boundaries_sent
                        .iter()
                        .filter(|f| !ignored_ids.contains(&f.operand.object_id))
                        .collect();
                    let mut all_ignored: Vec<ObjectIdV1> = pending.planner_ignored_ids.clone();
                    for id in ignored_ids {
                        if !all_ignored.contains(id) {
                            all_ignored.push(*id);
                        }
                    }
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: corr,
                        expected_operands: retained_facts.iter().map(|f| f.operand).collect(),
                        consume_ids: Vec::new(),
                        // OURS: one existing history record on (future) apply.
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::PlanarSurfaces {
                            ordered_results: results.clone(),
                            retained_boundary_ids: retained_facts
                                .iter()
                                .map(|f| f.operand.object_id)
                                .collect(),
                            ignored_ids: all_ignored,
                        },
                    };
                    // Validate before publishing; a failure leaves the
                    // pending request (and watermark) untouched.
                    plan.validate()?;
                    self.pending = None;
                    self.closed = true;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: corr,
                        outcome: StepOutcomeV1::Ready { plan },
                    })
                }
            }
        }
    }
}
