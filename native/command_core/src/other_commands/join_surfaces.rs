//! `Join` / `JoinCopy` surfaces offline V1 session (#717): exact-group
//! publication planning.
//!
//! # What this is
//!
//! A callable, family-local Rust contract in `other_commands::join_surfaces::v1`.
//! It ports only the Python-owned surface/polysurface command state, ordered
//! selection, surface tolerance doubling (`2 * absolute_tolerance`),
//! first-input layer inheritance, consume-versus-copy policy, and preflighted
//! group publication plan of `JoinCmd` and `JoinCopyCmd`
//! (`narwhal3d/commands.py`).
//!
//! Curve joining (`bridge.join_curves`), mixed curve execution, and shared
//! `_add_and_consume` edits are explicitly excluded from this module: surface-only
//! packets reject curve operands with [`ErrorCodeV1::MixedCurveRouteExcluded`].
//! Exact surface sewing remains behind the `JoinSurfaceGroups` service boundary
//! (the offline stand-in for `JoinCmd._join_surface_groups` /
//! `bridge.join_breps`); no sewing engine or document store is implemented here.
//!
//! This is **not** a runtime ABI, C export, production `CommandId`, geometry
//! store, or effect acknowledgement. No outcome is named `Applied`, and no
//! `Ready` step claims a document mutation occurred. Production activation
//! and Python retirement remain deferred.
//!
//! # State trace (literal)
//!
//! ```text
//! begin(request 1, JoinSurfaces, [F0..F5] on layer A, absolute_tolerance = 0.01)
//!   -> AwaitInput { prompt: ConfirmSurfaceSelection, diagnostic: None }
//! feed(ConfirmSelection, request 2)
//!   -> AwaitService { JoinSurfaceGroups { ordered_operands: [F0..F5],
//!        surface_tolerance: 0.02 }, service_request_id: 1 }
//! feed(ServiceReply(SurfaceGroupsJoined {
//!        groups: [JoinGroupV1 { consumed_ids: [F0..F5], result: R, first_input_layer: A }],
//!        leftover_ids: [] }), request 3)
//!   -> Ready { plan: PlanV1 { consume_ids: [F0..F5],
//!        family: SurfaceJoin { groups: [...], leftover_ids: [], copy: false } } }
//! ```
//!
//! For `JoinCopySurfaces`, `plan.consume_ids` is `[]` while each group still
//! records its participating input IDs (`consumed_ids`) and `first_input_layer`.
//!
//! # MEASURED vs OURS
//!
//! MEASURED (from `narwhal3d/commands.py` and `narwhal3d/bridge.py`):
//! - `JoinCmd._surface_tolerance`: `2.0 * absolute_tolerance` (commands/join.htm:
//!   "edges are within 2x tolerance").
//! - `JoinCmd` consumes joined group inputs; `JoinCopyCmd` keeps all inputs
//!   (commands/join.htm: "The only difference is JoinCopy does not delete input objects.").
//! - Result layer is the layer of the first input in selection order belonging to
//!   the joined group (`_add_and_consume`: `_layer_index_of(ctx, keys[0])`).
//! - Disjoint/unjoined surfaces are kept as `leftover_ids` and never consumed.
//! - `cancel_on_empty_set`: `Enter` on an empty selection cancels.
//! - `bridge.join_breps`: only connected groups consuming at least two distinct
//!   inputs are returned; refusals reject the whole operation with no partial change.
//!
//! OURS (compatibility choices not documented by the reference application):
//! - The versioned V1 Rust envelope types, `CorrelationV1` / `ServiceCorrelationV1`
//!   watermarks, and `PlanV1::validate` invariants.
//! - Resource limits ([`MAX_TOTAL_RECORDS_V1`], [`MAX_OUTPUT_INSTANCES_V1`],
//!   [`MAX_TEXT_BYTES_V1`], [`MAX_PAYLOAD_BYTES_V1`]).
//! - Local selection undo stack (`LocalSelectionUndo`) bounded to
//!   [`MAX_SELECTION_HISTORY_V1`] snapshots within a live session.
//! - Retryable [`ErrorCodeV1::TooFewSurfaces`] diagnostic on confirming a single
//!   surface so the caller can supply a corrected `SurfaceSelection`.
//! - Closing `NoChange` outcomes for explicit empty `ConfirmSelection` or when
//!   `SurfaceGroupsJoined` reports zero joined groups (no shared edges within
//!   `surface_tolerance`).

pub mod v1 {
    use std::collections::{BTreeMap, BTreeSet, VecDeque};

    /// Schema version required by every V1 envelope (`InputV1`, `EventV1`,
    /// `ServiceRequestV1`, `ServiceReplyV1`, `StepV1`, `PlanV1`, `ErrorV1`).
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS resource limit: maximum total records across nested operand,
    /// component, group, consumed-ID, leftover-ID, and action lists.
    pub const MAX_TOTAL_RECORDS_V1: usize = 65_536;

    /// OURS resource limit: maximum planned output instances in one reply/plan.
    pub const MAX_OUTPUT_INSTANCES_V1: usize = 65_536;

    /// OURS resource limit: maximum UTF-8 byte length of any single text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;

    /// OURS resource limit: maximum aggregate byte length of text/token
    /// payloads in one envelope.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// MEASURED: `JoinCmd._surface_tolerance` multiplies the document absolute
    /// tolerance by 2.0 (`narwhal3d/commands.py`).
    pub const SURFACE_TOLERANCE_MULTIPLIER_V1: f64 = 2.0;

    /// OURS: bounded depth of the per-session `LocalSelectionUndo` history stack.
    pub const MAX_SELECTION_HISTORY_V1: usize = 64;

    /// A 3D point or vector in model coordinates.
    pub type Point3 = [f64; 3];

    /// Non-nil stable object identity.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil stable group identity in its own typed domain.
    pub type GroupIdV1 = [u8; 16];

    /// Non-nil stable layer identity in its own typed domain.
    pub type LayerIdV1 = [u8; 16];

    /// Session-local correlation header carried by inputs, events, steps, and plans.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct CorrelationV1 {
        /// Nonzero caller-supplied, session-local identifier.
        pub session_id: u64,
        /// `begin` uses request 1; accepted `feed` events use consecutive IDs.
        pub request_id: u64,
        /// Non-nil document identity (never a display label).
        pub document_id: [u8; 16],
        /// Document revision pinned for this session.
        pub document_revision: u64,
    }

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Stable component reference preserving owner identity and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct ComponentRefV1 {
        pub owner_id: [u8; 16],
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable operand reference preserving object identity and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct OperandRefV1 {
        pub object_id: [u8; 16],
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane facts, validated by existing frame services.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    /// Already-resolved curve facts; no curve solver is assigned to this family.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    impl CurveFrameFactsV1 {
        /// Validates operand identity and finiteness of the curve point/tangent.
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

    /// Exact geometry kind discriminator carried by [`ExactRefV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    /// Authority backing an exact geometry token.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// Owned, bounded exact-service reference plus typed exactness facts.
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    /// Surface-join operation variant; fixed by [`InputV1`] for the session.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum OperationV1 {
        JoinSurfaces,
        JoinCopySurfaces,
    }

    /// One ordered surface/polysurface operand, its layer ID, and exact facts.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct SurfaceOperandV1 {
        pub operand: OperandRefV1,
        pub layer_id: LayerIdV1,
        pub geometry_ref: ExactRefV1,
    }

    /// Family input for `Join` / `JoinCopy` surfaces.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: OperationV1,
        pub ordered_operands: Vec<SurfaceOperandV1>,
        pub absolute_tolerance: f64,
    }

    /// Complete versioned initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Prompt emitted while awaiting user selection or confirmation.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        /// MEASURED: `JoinCmd` step `"Select objects to join:"`.
        SelectSurfacesToJoin,
        /// Two or more valid surfaces are staged; ready to confirm or edit.
        ConfirmSurfaceSelection,
    }

    /// Closing no-change reasons that emit no [`PlanV1`] and add no history.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        EmptySelectionConfirmed,
        NoSharedEdgesWithinTolerance,
    }

    /// Source-compatible session actions offered at [`StepOutcomeV1::AwaitInput`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        SurfaceSelection,
        ConfirmSelection,
        LocalSelectionUndo,
        Cancel,
    }

    /// Parsed user inputs accepted by [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        SurfaceSelection(Vec<SurfaceOperandV1>),
        ConfirmSelection,
        LocalSelectionUndo,
    }

    /// Service kind discriminator for [`ServiceCorrelationV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum FamilyServiceKindV1 {
        JoinSurfaceGroups,
        /// OURS: distinct kind for wrong-kind refusal control testing.
        UnexpectedKindControl,
    }

    /// Correlation binding one outstanding service request to its exact reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Family service request payload emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        JoinSurfaceGroups {
            ordered_operands: Vec<SurfaceOperandV1>,
            surface_tolerance: f64,
        },
    }

    /// Versioned service request envelope.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    impl ServiceRequestV1 {
        /// Validates request schema version, correlation, tolerance, and operands.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "unsupported service request schema version",
                    false,
                ));
            }
            if self.correlation.session_id == 0
                || self.correlation.document_id == [0; 16]
                || self.correlation.service_request_id == 0
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::ServiceCorrelation,
                    "invalid service request correlation identity",
                    false,
                ));
            }
            if self.correlation.kind != FamilyServiceKindV1::JoinSurfaceGroups {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    None,
                    FamilyFieldV1::ServiceKind,
                    "invalid service request kind",
                    false,
                ));
            }
            let FamilyServiceRequestV1::JoinSurfaceGroups {
                ordered_operands,
                surface_tolerance,
            } = &self.request;
            if !surface_tolerance.is_finite() {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::SurfaceTolerance,
                    "surface_tolerance must be finite",
                    false,
                ));
            }
            if *surface_tolerance <= 0.0 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    None,
                    FamilyFieldV1::SurfaceTolerance,
                    "surface_tolerance must be positive",
                    false,
                ));
            }
            validate_surface_operands_structural(ordered_operands, None)?;
            validate_surface_operands_semantic(ordered_operands, None)?;
            if ordered_operands.len() < 2 {
                return Err(make_error(
                    ErrorCodeV1::TooFewSurfaces,
                    None,
                    FamilyFieldV1::OrderedOperands,
                    "JoinSurfaceGroups requires at least two surface operands",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// One exact joined surface/polysurface group returned by the join service
    /// and carried into [`FamilyPlanV1::SurfaceJoin`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct JoinGroupV1 {
        pub consumed_ids: Vec<ObjectIdV1>,
        pub result: ExactRefV1,
        pub first_input_layer: LayerIdV1,
    }

    /// Typed service reply payload for surface group joining.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        SurfaceGroupsJoined {
            groups: Vec<JoinGroupV1>,
            leftover_ids: Vec<ObjectIdV1>,
        },
        NamedRefusal {
            error: ErrorV1,
        },
    }

    /// Versioned service reply envelope fed into [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    impl ServiceReplyV1 {
        /// Validates reply schema version, correlation identity, and payload bounds.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "unsupported service reply schema version",
                    true,
                ));
            }
            if self.correlation.session_id == 0
                || self.correlation.document_id == [0; 16]
                || self.correlation.service_request_id == 0
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::ServiceCorrelation,
                    "invalid service reply correlation identity",
                    true,
                ));
            }
            validate_service_result_pre(&self.result, None)
        }
    }

    /// Event payload distinguishing parsed user input from a typed service reply.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// Versioned event envelope fed into [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Typed error codes covering the V1 envelope and `Join` / `JoinCopy` surface errors.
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
        TooFewSurfaces,
        MixedCurveRouteExcluded,
        ExactJoinRefused,
    }

    /// Field discriminator identifying which input/plan/service field failed validation.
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
        OrderedOperands,
        LayerId,
        GeometryRef,
        AbsoluteTolerance,
        SurfaceTolerance,
        Selection,
        ServiceCorrelation,
        ServiceRequestId,
        ServiceRevision,
        ServiceKind,
        ServiceReply,
        Groups,
        ConsumedIds,
        LeftoverIds,
        FirstInputLayer,
        ResultToken,
        ResultGeometryKind,
        Text,
        Token,
        Payload,
        ConsumeIds,
        HistoryIntent,
        Plan,
        NamedRefusal,
    }

    /// Versioned diagnostic/error envelope.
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
        /// Validates schema version, text bound, and optional correlation identity.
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
            check_text(&self.diagnostic, self.correlation)?;
            if let Some(c) = self.correlation {
                validate_correlation_identity(&c)?;
            }
            Ok(())
        }
    }

    /// Undo-record intent attached to a [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable publication plan for `Join` / `JoinCopy` surfaces.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        SurfaceJoin {
            groups: Vec<JoinGroupV1>,
            leftover_ids: Vec<ObjectIdV1>,
            copy: bool,
        },
    }

    /// Complete immutable publication intent emitted on [`StepOutcomeV1::Ready`].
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
        /// Validates schema version, correlation, resource bounds, expected
        /// operands, group disjointness, leftover separation, and consume policy.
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
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "surface join plan requires ExistingSingleRecordOnApply",
                    false,
                ));
            }
            let FamilyPlanV1::SurfaceJoin {
                groups,
                leftover_ids,
                copy,
            } = &self.family;
            if groups.len() > MAX_OUTPUT_INSTANCES_V1 {
                return Err(limit_error(
                    corr,
                    FamilyFieldV1::Groups,
                    "planned output instances exceed the bound",
                ));
            }
            let mut total_group_consumed = 0usize;
            for g in groups {
                total_group_consumed = total_group_consumed
                    .checked_add(g.consumed_ids.len())
                    .ok_or_else(|| {
                        limit_error(corr, FamilyFieldV1::ConsumedIds, "record count overflow")
                    })?;
            }
            let expected_components = self
                .expected_operands
                .iter()
                .filter(|o| o.component.is_some())
                .count();
            counted_total(
                &[
                    self.expected_operands.len(),
                    expected_components,
                    self.consume_ids.len(),
                    groups.len(),
                    total_group_consumed,
                    leftover_ids.len(),
                ],
                corr,
                FamilyFieldV1::Plan,
            )?;

            let mut payload = 0usize;
            for g in groups {
                payload = payload.checked_add(g.result.token.len()).ok_or_else(|| {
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

            let mut expected_set = BTreeSet::new();
            for op in &self.expected_operands {
                validate_operand(op, corr, FamilyFieldV1::Operands)?;
                if !expected_set.insert(op.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "duplicate expected operand object_id",
                        false,
                    ));
                }
            }
            if groups.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Groups,
                    "Ready plan must contain at least one joined group",
                    false,
                ));
            }

            let mut all_group_consumed_ordered = Vec::new();
            let mut consumed_set = BTreeSet::new();
            for g in groups {
                validate_exact_result(&g.result, corr, false)?;
                if g.first_input_layer == [0; 16] {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::FirstInputLayer,
                        "first_input_layer must be nonnil",
                        false,
                    ));
                }
                if g.consumed_ids.len() < 2 {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ConsumedIds,
                        "each joined group must reference at least two distinct inputs",
                        false,
                    ));
                }
                for id in &g.consumed_ids {
                    if *id == [0; 16] {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::ConsumedIds,
                            "group consumed_ids must be nonnil",
                            false,
                        ));
                    }
                    if !expected_set.contains(id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::ConsumedIds,
                            "group consumed_id is not in expected_operands",
                            false,
                        ));
                    }
                    if !consumed_set.insert(*id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::ConsumedIds,
                            "group consumed_ids must be disjoint across groups",
                            false,
                        ));
                    }
                    all_group_consumed_ordered.push(*id);
                }
            }

            let mut leftover_set = BTreeSet::new();
            for id in leftover_ids {
                if *id == [0; 16] || !leftover_set.insert(*id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::LeftoverIds,
                        "leftover_ids must be nonnil and distinct",
                        false,
                    ));
                }
                if !expected_set.contains(id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::LeftoverIds,
                        "leftover_id is not in expected_operands",
                        false,
                    ));
                }
                if consumed_set.contains(id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::LeftoverIds,
                        "a leftover surface cannot also be consumed by a group",
                        false,
                    ));
                }
            }
            if consumed_set.len() + leftover_set.len() != expected_set.len() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::LeftoverIds,
                    "expected_operands must partition cleanly into group inputs and leftovers",
                    false,
                ));
            }

            if *copy {
                if !self.consume_ids.is_empty() {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ConsumeIds,
                        "JoinCopy plan must have empty consume_ids",
                        false,
                    ));
                }
            } else {
                let mut seen_consume = BTreeSet::new();
                for id in &self.consume_ids {
                    if *id == [0; 16] || !seen_consume.insert(*id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::ConsumeIds,
                            "consume_ids must be nonnil and distinct",
                            false,
                        ));
                    }
                    if leftover_set.contains(id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::ConsumeIds,
                            "leftover surface cannot appear in consume_ids",
                            false,
                        ));
                    }
                }
                if self.consume_ids != all_group_consumed_ordered {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ConsumeIds,
                        "Join plan consume_ids must equal the union of group consumed_ids",
                        false,
                    ));
                }
            }
            Ok(())
        }
    }

    /// Outcome emitted by [`StepV1`]. No outcome is named `Applied`.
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

    /// Versioned step output returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    impl StepV1 {
        /// Validates step envelope version, correlation, and nested outcome invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    "unsupported step schema version",
                    false,
                ));
            }
            validate_correlation_identity(&self.correlation)?;
            match &self.outcome {
                StepOutcomeV1::AwaitInput {
                    diagnostic,
                    actions,
                    ..
                } => {
                    counted_total(&[actions.len()], corr, FamilyFieldV1::Selection)?;
                    if let Some(err) = diagnostic {
                        err.validate()?;
                    }
                    Ok(())
                }
                StepOutcomeV1::AwaitService { request } => {
                    request.validate()?;
                    if request.correlation.session_id != self.correlation.session_id
                        || request.correlation.document_id != self.correlation.document_id
                        || request.correlation.base_revision != self.correlation.document_revision
                    {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::ServiceCorrelation,
                            "step service request correlation disagrees with step correlation",
                            false,
                        ));
                    }
                    Ok(())
                }
                StepOutcomeV1::Ready { plan } => {
                    plan.validate()?;
                    if plan.correlation != self.correlation {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Correlation,
                            "step plan correlation disagrees with step correlation",
                            false,
                        ));
                    }
                    Ok(())
                }
                StepOutcomeV1::Refused { error, .. } => error.validate(),
                StepOutcomeV1::NoChange { .. } | StepOutcomeV1::Cancelled => Ok(()),
            }
        }
    }

    // ---- Validation helpers ------------------------------------------------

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
        if let Some(c) = op.component {
            if c.owner_id == [0; 16] {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ComponentOwner,
                    "component owner_id must be nonnil",
                    true,
                ));
            }
            if c.owner_id != op.object_id {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ComponentOwner,
                    "component owner_id must equal operand object_id",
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

    fn validate_surface_operands_structural(
        operands: &[SurfaceOperandV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        counted_total(
            &[
                operands.len(),
                operands
                    .iter()
                    .filter(|op| op.operand.component.is_some())
                    .count(),
            ],
            correlation,
            FamilyFieldV1::OrderedOperands,
        )?;
        let token_lens: Vec<usize> = operands
            .iter()
            .map(|op| op.geometry_ref.token.len())
            .collect();
        counted_payload(&token_lens, correlation, FamilyFieldV1::Token)?;
        let mut seen = BTreeSet::new();
        for op in operands {
            validate_operand(&op.operand, correlation, FamilyFieldV1::OperandId)?;
            if op.layer_id == [0; 16] {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::LayerId,
                    "surface operand layer_id must be nonnil",
                    true,
                ));
            }
            if !seen.insert(op.operand.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::OrderedOperands,
                    "duplicate surface operand object_id",
                    true,
                ));
            }
        }
        Ok(())
    }

    fn validate_surface_operands_semantic(
        operands: &[SurfaceOperandV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            if let Some(c) = op.operand.component {
                if c.kind != ComponentKindV1::Face {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        correlation,
                        FamilyFieldV1::Component,
                        "JoinSurfaces admits whole surface/polysurface objects or Face components only",
                        true,
                    ));
                }
            }
            let g = &op.geometry_ref;
            if g.geometry_kind == GeometryKindV1::Curve {
                return Err(make_error(
                    ErrorCodeV1::MixedCurveRouteExcluded,
                    correlation,
                    FamilyFieldV1::GeometryRef,
                    "JoinSurfaces excludes curve operands; mixed curve execution is outside this module",
                    true,
                ));
            }
            if g.geometry_kind == GeometryKindV1::Solid {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::GeometryRef,
                    "JoinSurfaces requires open surfaces or polysurfaces, not closed solids",
                    true,
                ));
            }
            if g.token.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::GeometryRef,
                    "surface geometry_ref token must be nonempty",
                    true,
                ));
            }
            if !g.recipe_valid {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::GeometryRef,
                    "surface geometry_ref recipe_valid must be true",
                    true,
                ));
            }
            if !authority_supports_geometry(g.authority, g.geometry_kind) {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::GeometryRef,
                    "surface authority does not support the declared geometry_kind",
                    true,
                ));
            }
        }
        Ok(())
    }

    fn validate_exact_result(
        r: &ExactRefV1,
        correlation: Option<CorrelationV1>,
        retryable: bool,
    ) -> Result<(), ErrorV1> {
        if r.token.is_empty() {
            return Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::ResultToken,
                "exact join result token must be nonempty",
                retryable,
            ));
        }
        if r.geometry_kind == GeometryKindV1::Curve {
            return Err(make_error(
                ErrorCodeV1::MixedCurveRouteExcluded,
                correlation,
                FamilyFieldV1::ResultGeometryKind,
                "surface join result cannot be a curve",
                retryable,
            ));
        }
        if !r.recipe_valid {
            return Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::Groups,
                "exact join result recipe_valid must be true",
                retryable,
            ));
        }
        if !authority_supports_geometry(r.authority, r.geometry_kind) {
            return Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::ResultGeometryKind,
                "exact join result authority does not support its geometry_kind",
                retryable,
            ));
        }
        Ok(())
    }

    fn validate_service_result_pre(
        result: &FamilyServiceResultV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match result {
            FamilyServiceResultV1::SurfaceGroupsJoined {
                groups,
                leftover_ids,
            } => {
                if groups.len() > MAX_OUTPUT_INSTANCES_V1 {
                    return Err(limit_error(
                        correlation,
                        FamilyFieldV1::Groups,
                        "planned output instances exceed the bound",
                    ));
                }
                let mut total_consumed = 0usize;
                for g in groups {
                    total_consumed = total_consumed
                        .checked_add(g.consumed_ids.len())
                        .ok_or_else(|| {
                            limit_error(
                                correlation,
                                FamilyFieldV1::ConsumedIds,
                                "record count overflow",
                            )
                        })?;
                }
                counted_total(
                    &[groups.len(), total_consumed, leftover_ids.len()],
                    correlation,
                    FamilyFieldV1::Groups,
                )?;
                let token_lens: Vec<usize> = groups.iter().map(|g| g.result.token.len()).collect();
                counted_payload(&token_lens, correlation, FamilyFieldV1::Token)?;
                for g in groups {
                    if g.first_input_layer == [0; 16] {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            correlation,
                            FamilyFieldV1::FirstInputLayer,
                            "group first_input_layer must be nonnil",
                            true,
                        ));
                    }
                    for id in &g.consumed_ids {
                        if *id == [0; 16] {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                correlation,
                                FamilyFieldV1::ConsumedIds,
                                "group consumed_ids must be nonnil",
                                true,
                            ));
                        }
                    }
                }
                for id in leftover_ids {
                    if *id == [0; 16] {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            correlation,
                            FamilyFieldV1::LeftoverIds,
                            "leftover_ids must be nonnil",
                            true,
                        ));
                    }
                }
                Ok(())
            }
            FamilyServiceResultV1::NamedRefusal { error } => error.validate().map_err(|mut e| {
                e.correlation = correlation;
                e.retryable = true;
                e
            }),
        }
    }

    fn too_few_surfaces_diagnostic(count: usize, correlation: CorrelationV1) -> ErrorV1 {
        let msg = if count == 1 {
            "Join: a single surface joins nothing (select at least two objects that touch)"
        } else {
            "Join: select at least two objects to join"
        };
        make_error(
            ErrorCodeV1::TooFewSurfaces,
            Some(correlation),
            FamilyFieldV1::OrderedOperands,
            msg,
            true,
        )
    }

    fn await_input_step(
        correlation: CorrelationV1,
        operands: &[SurfaceOperandV1],
        has_local_undo: bool,
        explicit_diagnostic: Option<ErrorV1>,
    ) -> StepV1 {
        let (prompt, diagnostic, mut actions) = if operands.len() >= 2 {
            (
                FamilyPromptV1::ConfirmSurfaceSelection,
                explicit_diagnostic,
                vec![ActionV1::ConfirmSelection, ActionV1::SurfaceSelection],
            )
        } else {
            let diag = explicit_diagnostic.or_else(|| {
                if operands.len() == 1 {
                    Some(too_few_surfaces_diagnostic(1, correlation))
                } else {
                    None
                }
            });
            (
                FamilyPromptV1::SelectSurfacesToJoin,
                diag,
                vec![ActionV1::SurfaceSelection],
            )
        };
        if has_local_undo {
            actions.push(ActionV1::LocalSelectionUndo);
        }
        actions.push(ActionV1::Cancel);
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
        sent_operands: Vec<SurfaceOperandV1>,
    }

    #[derive(Debug)]
    struct SnapshotEntry {
        object_id: ObjectIdV1,
        revision: u64,
        component: Option<ComponentRefV1>,
    }

    /// Callable V1 command-state session for `JoinSurfaces` / `JoinCopySurfaces`.
    ///
    /// Independent sessions own separate counters, selection history, snapshots,
    /// and pending service correlation; no mutable state is shared.
    #[derive(Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        operation: OperationV1,
        surface_tolerance: f64,
        next_request_id: u64,
        next_service_id: u64,
        closed: bool,
        ordered_operands: Vec<SurfaceOperandV1>,
        selection_history: VecDeque<Vec<SurfaceOperandV1>>,
        snapshot: Vec<SnapshotEntry>,
        pending: Option<PendingService>,
    }

    impl Session {
        /// Validates the complete initial snapshot before constructing a session.
        ///
        /// Structural, version, identity, tolerance, curve-exclusion, and
        /// operand-revision failures return `Err` without creating a session.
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
            if !input.family.absolute_tolerance.is_finite() {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    corr_opt,
                    FamilyFieldV1::AbsoluteTolerance,
                    "absolute_tolerance must be finite",
                    false,
                ));
            }
            if input.family.absolute_tolerance <= 0.0 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr_opt,
                    FamilyFieldV1::AbsoluteTolerance,
                    "absolute_tolerance must be positive",
                    false,
                ));
            }
            let surface_tolerance =
                input.family.absolute_tolerance * SURFACE_TOLERANCE_MULTIPLIER_V1;
            if !surface_tolerance.is_finite() {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    corr_opt,
                    FamilyFieldV1::SurfaceTolerance,
                    "surface_tolerance overflowed to non-finite",
                    false,
                ));
            }

            // Envelope resource limits across both input.operands and family.ordered_operands.
            counted_total(
                &[
                    input.operands.len(),
                    input
                        .operands
                        .iter()
                        .filter(|o| o.component.is_some())
                        .count(),
                    input.family.ordered_operands.len(),
                    input
                        .family
                        .ordered_operands
                        .iter()
                        .filter(|op| op.operand.component.is_some())
                        .count(),
                ],
                corr_opt,
                FamilyFieldV1::OrderedOperands,
            )?;

            let mut seen_operands = BTreeSet::new();
            for op in &input.operands {
                validate_operand(op, corr_opt, FamilyFieldV1::Operands)?;
                if !seen_operands.insert(op.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr_opt,
                        FamilyFieldV1::Operands,
                        "duplicate operand object_id in resolved snapshot",
                        false,
                    ));
                }
            }

            validate_surface_operands_structural(&input.family.ordered_operands, corr_opt)?;
            validate_surface_operands_semantic(&input.family.ordered_operands, corr_opt)?;

            // Cross-check revisions/components between `input.operands` and `family.ordered_operands`.
            let operands_by_id: BTreeMap<ObjectIdV1, &OperandRefV1> =
                input.operands.iter().map(|o| (o.object_id, o)).collect();
            for sop in &input.family.ordered_operands {
                if let Some(op) = operands_by_id.get(&sop.operand.object_id).copied() {
                    if op.revision != sop.operand.revision || op.component != sop.operand.component
                    {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr_opt,
                            FamilyFieldV1::OperandRevision,
                            "surface operand revision does not match the resolved operand revision",
                            false,
                        ));
                    }
                }
            }

            let mut snapshot = Vec::new();
            let mut snapshot_ids = BTreeSet::new();
            for op in &input.operands {
                if snapshot_ids.insert(op.object_id) {
                    snapshot.push(SnapshotEntry {
                        object_id: op.object_id,
                        revision: op.revision,
                        component: op.component,
                    });
                }
            }
            for sop in &input.family.ordered_operands {
                if snapshot_ids.insert(sop.operand.object_id) {
                    snapshot.push(SnapshotEntry {
                        object_id: sop.operand.object_id,
                        revision: sop.operand.revision,
                        component: sop.operand.component,
                    });
                }
            }

            let step = await_input_step(corr, &input.family.ordered_operands, false, None);
            let session = Session {
                session_id: corr.session_id,
                document_id: corr.document_id,
                document_revision: corr.document_revision,
                operation: input.family.operation,
                surface_tolerance,
                next_request_id: 2,
                next_service_id: 1,
                closed: false,
                ordered_operands: input.family.ordered_operands,
                selection_history: VecDeque::new(),
                snapshot,
                pending: None,
            };
            Ok((session, step))
        }

        /// Returns whether the session has reached a terminal state.
        pub fn is_complete(&self) -> bool {
            self.closed
        }

        /// Fixed surface-join operation mode (`JoinSurfaces` or `JoinCopySurfaces`).
        pub fn operation(&self) -> OperationV1 {
            self.operation
        }

        /// Current ordered surface/polysurface selection.
        pub fn ordered_operands(&self) -> &[SurfaceOperandV1] {
            &self.ordered_operands
        }

        /// Qualified surface sewing tolerance (`2.0 * absolute_tolerance`).
        pub fn surface_tolerance(&self) -> f64 {
            self.surface_tolerance
        }

        /// Next consecutive request ID expected by [`Session::feed`].
        pub fn next_request_id(&self) -> u64 {
            self.next_request_id
        }

        /// Correlation of the outstanding service request, if any.
        pub fn pending_service(&self) -> Option<&ServiceCorrelationV1> {
            self.pending.as_ref().map(|p| &p.correlation)
        }

        /// Returns whether [`ParsedInputV1::LocalSelectionUndo`] has a prior snapshot.
        pub fn can_local_undo(&self) -> bool {
            !self.selection_history.is_empty()
        }

        /// Advances the session by one versioned event.
        ///
        /// Order of checks: closed session (`AlreadyComplete`), schema version
        /// (`UnsupportedVersion`), session/document identity (`InvalidIdentity`),
        /// document revision (`StaleRevision`), duplicate/out-of-order request ID,
        /// structural payload bounds/finiteness pre-validation, pending-service
        /// match, and family transition. Any `Err` leaves state and watermark
        /// completely unchanged.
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
            if corr.request_id == self.next_request_id.saturating_sub(1) {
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
                        for op in ops {
                            validate_operand(op, corr_opt, FamilyFieldV1::Operands)?;
                        }
                        Ok(())
                    }
                    ParsedInputV1::SurfaceSelection(operands) => {
                        validate_surface_operands_structural(operands, corr_opt)
                    }
                    ParsedInputV1::Enter
                    | ParsedInputV1::Cancel
                    | ParsedInputV1::ConfirmSelection
                    | ParsedInputV1::LocalSelectionUndo => Ok(()),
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
                    validate_service_result_pre(&reply.result, corr_opt)
                }
            }
        }

        fn push_selection_history(&mut self, previous: Vec<SurfaceOperandV1>) {
            if self.selection_history.len() >= MAX_SELECTION_HISTORY_V1 {
                self.selection_history.pop_front();
            }
            self.selection_history.push_back(previous);
        }

        fn check_not_stale(
            &self,
            operands: &[SurfaceOperandV1],
            corr: CorrelationV1,
        ) -> Result<(), ErrorV1> {
            for sop in operands {
                if let Some(entry) = self
                    .snapshot
                    .iter()
                    .find(|s| s.object_id == sop.operand.object_id)
                {
                    if entry.revision != sop.operand.revision
                        || entry.component != sop.operand.component
                    {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            Some(corr),
                            FamilyFieldV1::OperandRevision,
                            "surface operand revision is stale for this session",
                            true,
                        ));
                    }
                }
            }
            Ok(())
        }

        fn record_snapshot_entries(&mut self, operands: &[SurfaceOperandV1]) {
            for sop in operands {
                if !self
                    .snapshot
                    .iter()
                    .any(|s| s.object_id == sop.operand.object_id)
                {
                    self.snapshot.push(SnapshotEntry {
                        object_id: sop.operand.object_id,
                        revision: sop.operand.revision,
                        component: sop.operand.component,
                    });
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
                    if self.ordered_operands.is_empty() {
                        // MEASURED: `JoinCmd.cancel_on_empty_set = True`.
                        self.closed = true;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: corr,
                            outcome: StepOutcomeV1::Cancelled,
                        });
                    }
                    self.confirm(corr)
                }
                ParsedInputV1::ConfirmSelection => {
                    if self.ordered_operands.is_empty() {
                        self.closed = true;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: corr,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::EmptySelectionConfirmed,
                            },
                        });
                    }
                    self.confirm(corr)
                }
                ParsedInputV1::SurfaceSelection(operands) => {
                    validate_surface_operands_semantic(operands, corr_opt)?;
                    self.check_not_stale(operands, corr)?;
                    let previous = std::mem::replace(&mut self.ordered_operands, operands.clone());
                    self.push_selection_history(previous);
                    self.record_snapshot_entries(&self.ordered_operands.clone());
                    Ok(await_input_step(
                        corr,
                        &self.ordered_operands,
                        self.can_local_undo(),
                        None,
                    ))
                }
                ParsedInputV1::LocalSelectionUndo => {
                    if let Some(previous) = self.selection_history.pop_back() {
                        self.ordered_operands = previous;
                        Ok(await_input_step(
                            corr,
                            &self.ordered_operands,
                            self.can_local_undo(),
                            None,
                        ))
                    } else {
                        let diag = make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr_opt,
                            FamilyFieldV1::Selection,
                            "Join: no prior local selection to undo",
                            true,
                        );
                        Ok(await_input_step(
                            corr,
                            &self.ordered_operands,
                            false,
                            Some(diag),
                        ))
                    }
                }
                ParsedInputV1::Select(ops) => {
                    let mut selected = Vec::with_capacity(ops.len());
                    let mut seen = BTreeSet::new();
                    for op in ops {
                        if !seen.insert(op.object_id) {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                corr_opt,
                                FamilyFieldV1::Selection,
                                "duplicate operand in selection",
                                true,
                            ));
                        }
                        match self
                            .ordered_operands
                            .iter()
                            .find(|s| s.operand.object_id == op.object_id)
                        {
                            None => {
                                return Err(make_error(
                                    ErrorCodeV1::InvalidIdentity,
                                    corr_opt,
                                    FamilyFieldV1::Selection,
                                    "selected operand is not in the resolved surface operands",
                                    true,
                                ));
                            }
                            Some(existing) => {
                                if existing.operand.revision != op.revision
                                    || existing.operand.component != op.component
                                {
                                    return Err(make_error(
                                        ErrorCodeV1::StaleRevision,
                                        corr_opt,
                                        FamilyFieldV1::OperandRevision,
                                        "selected operand revision/component is stale",
                                        true,
                                    ));
                                }
                                selected.push(existing.clone());
                            }
                        }
                    }
                    let previous = std::mem::replace(&mut self.ordered_operands, selected);
                    self.push_selection_history(previous);
                    Ok(await_input_step(
                        corr,
                        &self.ordered_operands,
                        self.can_local_undo(),
                        None,
                    ))
                }
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Text(_) => {
                    let diag = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr_opt,
                        FamilyFieldV1::Selection,
                        "JoinSurfaces takes surface selections, not a point/scalar/text answer",
                        true,
                    );
                    Ok(await_input_step(
                        corr,
                        &self.ordered_operands,
                        self.can_local_undo(),
                        Some(diag),
                    ))
                }
            }
        }

        fn confirm(&mut self, corr: CorrelationV1) -> Result<StepV1, ErrorV1> {
            if self.ordered_operands.len() < 2 {
                let diag = too_few_surfaces_diagnostic(self.ordered_operands.len(), corr);
                return Ok(await_input_step(
                    corr,
                    &self.ordered_operands,
                    self.can_local_undo(),
                    Some(diag),
                ));
            }
            let service_request_id = self.next_service_id;
            self.next_service_id = self.next_service_id.saturating_add(1).max(1);
            let correlation = ServiceCorrelationV1 {
                session_id: self.session_id,
                service_request_id,
                document_id: self.document_id,
                base_revision: self.document_revision,
                kind: FamilyServiceKindV1::JoinSurfaceGroups,
            };
            let sent_operands = self.ordered_operands.clone();
            self.pending = Some(PendingService {
                correlation,
                sent_operands: sent_operands.clone(),
            });
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr,
                outcome: StepOutcomeV1::AwaitService {
                    request: ServiceRequestV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        request: FamilyServiceRequestV1::JoinSurfaceGroups {
                            ordered_operands: sent_operands,
                            surface_tolerance: self.surface_tolerance,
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
            let Some(pending) = self.pending.as_ref() else {
                return Err(make_error(
                    ErrorCodeV1::UnexpectedService,
                    corr_opt,
                    FamilyFieldV1::ServiceReply,
                    "no service request is outstanding",
                    true,
                ));
            };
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
                FamilyServiceResultV1::NamedRefusal { error } => {
                    let diagnostic = if error.diagnostic.is_empty() {
                        "exact surface join refused".to_owned()
                    } else {
                        error.diagnostic.clone()
                    };
                    self.pending = None;
                    self.closed = true;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: corr,
                        outcome: StepOutcomeV1::Refused {
                            error: make_error(
                                ErrorCodeV1::ExactJoinRefused,
                                corr_opt,
                                FamilyFieldV1::ServiceReply,
                                &diagnostic,
                                false,
                            ),
                            terminal: true,
                        },
                    })
                }
                FamilyServiceResultV1::SurfaceGroupsJoined {
                    groups,
                    leftover_ids,
                } => {
                    let sent_ids: BTreeSet<ObjectIdV1> = pending
                        .sent_operands
                        .iter()
                        .map(|op| op.operand.object_id)
                        .collect();

                    let mut consumed_all = BTreeSet::new();
                    let mut normalized_groups = Vec::with_capacity(groups.len());
                    for group in groups {
                        validate_exact_result(&group.result, corr_opt, true)?;
                        if group.consumed_ids.len() < 2 {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                corr_opt,
                                FamilyFieldV1::ConsumedIds,
                                "each joined group must consume at least two distinct inputs",
                                true,
                            ));
                        }
                        let mut group_set = BTreeSet::new();
                        for id in &group.consumed_ids {
                            if !sent_ids.contains(id) {
                                return Err(make_error(
                                    ErrorCodeV1::ReplyMismatch,
                                    corr_opt,
                                    FamilyFieldV1::ConsumedIds,
                                    "group consumed_id was not in the sent operands",
                                    true,
                                ));
                            }
                            if !group_set.insert(*id) || !consumed_all.insert(*id) {
                                return Err(make_error(
                                    ErrorCodeV1::ReplyMismatch,
                                    corr_opt,
                                    FamilyFieldV1::ConsumedIds,
                                    "group consumed_ids must be distinct and disjoint across groups",
                                    true,
                                ));
                            }
                        }
                        // Order consumed IDs in selection order and verify first-input layer.
                        let ordered_group_consumed: Vec<ObjectIdV1> = pending
                            .sent_operands
                            .iter()
                            .filter(|op| group_set.contains(&op.operand.object_id))
                            .map(|op| op.operand.object_id)
                            .collect();
                        let expected_first_layer = pending
                            .sent_operands
                            .iter()
                            .find(|op| group_set.contains(&op.operand.object_id))
                            .map(|op| op.layer_id)
                            .ok_or_else(|| {
                                make_error(
                                    ErrorCodeV1::ReplyMismatch,
                                    corr_opt,
                                    FamilyFieldV1::ConsumedIds,
                                    "group has no matching sent operand",
                                    true,
                                )
                            })?;
                        if group.first_input_layer != expected_first_layer {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                corr_opt,
                                FamilyFieldV1::FirstInputLayer,
                                "group first_input_layer does not match first ordered input's layer",
                                true,
                            ));
                        }
                        normalized_groups.push(JoinGroupV1 {
                            consumed_ids: ordered_group_consumed,
                            result: group.result.clone(),
                            first_input_layer: expected_first_layer,
                        });
                    }

                    let mut seen_leftover = BTreeSet::new();
                    for id in leftover_ids {
                        if !sent_ids.contains(id) {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                corr_opt,
                                FamilyFieldV1::LeftoverIds,
                                "leftover_id was not in the sent operands",
                                true,
                            ));
                        }
                        if !seen_leftover.insert(*id) {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                corr_opt,
                                FamilyFieldV1::LeftoverIds,
                                "duplicate leftover_id in service reply",
                                true,
                            ));
                        }
                        if consumed_all.contains(id) {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                corr_opt,
                                FamilyFieldV1::LeftoverIds,
                                "leftover_id cannot overlap group consumed_ids",
                                true,
                            ));
                        }
                    }

                    if normalized_groups.is_empty() {
                        self.pending = None;
                        self.closed = true;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: corr,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::NoSharedEdgesWithinTolerance,
                            },
                        });
                    }

                    let ordered_leftovers: Vec<ObjectIdV1> = pending
                        .sent_operands
                        .iter()
                        .filter(|op| !consumed_all.contains(&op.operand.object_id))
                        .map(|op| op.operand.object_id)
                        .collect();
                    let copy = matches!(self.operation, OperationV1::JoinCopySurfaces);
                    let consume_ids = if copy {
                        Vec::new()
                    } else {
                        normalized_groups
                            .iter()
                            .flat_map(|g| g.consumed_ids.iter().copied())
                            .collect()
                    };
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: corr,
                        expected_operands: pending
                            .sent_operands
                            .iter()
                            .map(|op| op.operand)
                            .collect(),
                        consume_ids,
                        // OURS: one existing history record on future host apply.
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::SurfaceJoin {
                            groups: normalized_groups,
                            leftover_ids: ordered_leftovers,
                            copy,
                        },
                    };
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
