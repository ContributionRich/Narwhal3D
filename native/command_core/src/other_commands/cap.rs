//! `Cap` offline V1 session (#719): exact-result classification and in-place
//! replacement plan.
//!
//! # What this is
//!
//! A callable, family-local Rust contract in `other_commands::cap::v1`.
//! It ports only the Python-owned command state, operand classification,
//! exact-outcome verification, and in-place replacement planning of `CapCmd`
//! (`narwhal3d/solid_commands.py:1173-1234`): resolved operand facts arrive as
//! owned [`CapOperandV1`] records, the exact planar-hole capping producer
//! stays behind the `CapExactOpenings` service request (the offline stand-in
//! for `bridge.cap_planar_holes_occt`, `narwhal3d/bridge.py:9061-9096`), and
//! only verified airtight exact results produce [`InPlaceExactReplacementV1`]
//! entries inside an immutable [`PlanV1`].
//!
//! This is **not** a runtime ABI, C export, production command ID, geometry
//! store, or effect acknowledgement. No outcome is named `Applied`, no mesh
//! cap fallback exists, and `Ready` stages an immutable intent without
//! creating an Undo record or mutating any document. Production activation and
//! Python retirement remain deferred.
//!
//! # State trace (literal)
//!
//! ```text
//! begin(request 1, [A(closed), B(open/cappable), C(mesh)])
//!   -> AwaitInput { prompt: ConfirmObjectSelection, diagnostic: None }
//! feed(ConfirmSelection, request 2)
//!   -> AwaitService { CapExactOpenings { operands: [B], absolute_tolerance } }
//! feed(ServiceReply(CapOutcomes { items: [Capped { id: B, result, airtight: true }] }), request 3)
//!   -> Ready { plan: PlanV1 { consume_ids: [], expected_operands: [B],
//!        history_intent: ExistingSingleRecordOnApply,
//!        family: Cap { replacements: [B -> result], closed_ids: [A], refusals: [C -> MeshCapUnsupported] } } }
//! ```
//!
//! # MEASURED vs OURS
//!
//! MEASURED (`narwhal3d/solid_commands.py`, `narwhal3d/bridge.py`, `protocol.rs`):
//! `CapCmd` prompt `"Select objects to cap:"`, `preselect_names = 1`,
//! `cancel_on_empty_set = true`, no command-line options; mesh operands refuse
//! with `"capping a mesh is not implemented yet"`; non-Brep/non-Extrusion
//! operands refuse with `"not a surface or polysurface"`; already-closed
//! cappable operands report closed without invoking exact capping or adding an
//! Undo record; non-airtight outcomes produce no replacement (`"the result was
//! not closed"` / `_exact_or_none`); `bridge.cap_planar_holes_occt` default
//! absolute tolerance `1e-6` ([`DEFAULT_CAP_TOLERANCE_V1`]); in-place
//! replacement preserves object identity/attributes (`consume_ids == []`).
//!
//! OURS (compatibility choices not documented by the reference application,
//! marked explicitly): the versioned V1 record/envelope shapes, request/reply
//! correlation, resource limits ([`MAX_TOTAL_RECORDS_V1`],
//! [`MAX_OUTPUT_INSTANCES_V1`], [`MAX_TEXT_BYTES_V1`],
//! [`MAX_PAYLOAD_BYTES_V1`]), explicit `NoChange` when all inputs are already
//! closed or an empty selection is confirmed, terminal `Refused` when all
//! non-closed inputs fail/refuse with zero replacements, and `SelectObjectsToCap`
//! / `ConfirmObjectSelection` confirmation step instead of running preselection
//! immediately without a confirm event.

pub mod v1 {
    use crate::protocol::{Descriptor, StepKind};
    use std::collections::{BTreeMap, BTreeSet};

    /// Schema version of every V1 envelope in this module.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS resource limit: maximum total records across nested operand,
    /// component, outcome, replacement, refusal, and action lists of one
    /// message. Not a reference-CAD limit.
    pub const MAX_TOTAL_RECORDS_V1: usize = 65_536;

    /// OURS resource limit: maximum planned output instances in one reply/plan.
    pub const MAX_OUTPUT_INSTANCES_V1: usize = 65_536;

    /// OURS resource limit: maximum UTF-8 bytes of any single text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;

    /// OURS resource limit: maximum aggregate text/blob/token payload bytes of
    /// one message.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// MEASURED (`narwhal3d/bridge.py:9061`): historical compatibility default
    /// absolute tolerance for `cap_planar_holes_occt` when document tolerance
    /// is not otherwise specified.
    pub const DEFAULT_CAP_TOLERANCE_V1: f64 = 1e-6;

    /// MEASURED (`narwhal3d/solid_commands.py:1183`): `CapCmd` selection prompt.
    pub const PROMPT_SELECT_OBJECTS: &str = "Select objects to cap:";

    /// MEASURED (`narwhal3d/solid_commands.py:1199`): mesh refusal text.
    pub const MSG_MESH_CAP_UNSUPPORTED: &str = "capping a mesh is not implemented yet";

    /// MEASURED (`narwhal3d/solid_commands.py:1203`): non-surface refusal text.
    pub const MSG_UNSUPPORTED_OBJECT_KIND: &str = "not a surface or polysurface";

    /// MEASURED (`narwhal3d/solid_commands.py:1216`): fallback non-closed reason.
    pub const MSG_RESULT_NOT_CLOSED: &str = "the result was not closed";

    /// MEASURED (`narwhal3d/bridge.py:9078`): missing master/recipe reason.
    pub const MSG_NO_EXACT_AUTHORITY: &str =
        "the shape has no registered master and no rebuildable recipe";

    /// A non-nil document/object identity (enforced by validation).
    pub type ObjectIdV1 = [u8; 16];
    /// A group identity in its own typed domain (unused by this family).
    pub type GroupIdV1 = [u8; 16];
    /// A layer identity in its own typed domain (unused by this family).
    pub type LayerIdV1 = [u8; 16];
    /// A 3D point or vector in model coordinates.
    pub type Point3 = [f64; 3];

    /// Per-session correlation header. `session_id` is nonzero, `document_id`
    /// is non-nil, `begin` uses `request_id == 1`, and each accepted `feed`
    /// consumes the next consecutive `request_id`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Sub-object reference preserving owner identity and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct ComponentRefV1 {
        pub owner_id: [u8; 16],
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Source operand reference preserving object ID, revision, and optional
    /// sub-object component. No lookup by display label occurs here.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct OperandRefV1 {
        pub object_id: [u8; 16],
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane frame facts (validated by frame services;
    /// this module enforces finiteness).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    /// Already-resolved curve facts for callers passing typed curve context.
    /// No curve solver is assigned to this family.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    impl CurveFrameFactsV1 {
        /// Validates identity and finiteness of the resolved curve frame facts.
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

    /// Geometry kind denoted by an [`ExactRefV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    /// Exact kernel authority behind an [`ExactRefV1`] token.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// Owned, bounded reference to exact geometry plus typed authority facts.
    /// An opaque token alone is never treated as proof of exactness or
    /// airtightness.
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    /// Authoritative operand kind classified by the host boundary.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum CapObjectKindV1 {
        Surface,
        Polysurface,
        Extrusion,
        Mesh,
        Curve,
        Other,
    }

    impl CapObjectKindV1 {
        /// True when this kind is a cappable surface/polysurface/extrusion
        /// (`r3.Brep` / `r3.Extrusion` in `CapCmd`).
        pub const fn is_cappable_kind(self) -> bool {
            matches!(self, Self::Surface | Self::Polysurface | Self::Extrusion)
        }
    }

    /// Ordered operand fact supplied to `Cap`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct CapOperandV1 {
        pub operand: OperandRefV1,
        pub kind: CapObjectKindV1,
        pub already_closed: bool,
        pub authority: Option<ExactRefV1>,
    }

    /// Operation selector for this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum OperationV1 {
        Cap,
    }

    /// Alias matching family-qualified naming across sibling modules.
    pub type FamilyOperationV1 = OperationV1;

    impl OperationV1 {
        /// Canonical command name (`CapCmd.name`).
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::Cap => "Cap",
            }
        }

        /// Reuses `protocol::Descriptor` for command prompt, preselection, and
        /// empty-set cancellation posture.
        pub fn descriptor(self) -> Descriptor {
            Descriptor {
                name: self.command_name().to_owned(),
                steps: vec![(PROMPT_SELECT_OBJECTS.to_owned(), StepKind::ObjectsMulti)],
                variable_points: false,
                options: Vec::new(),
                preselect_names: 1,
                cancel_on_empty_set: true,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Family input for `Session::begin`: operation, ordered operand facts,
    /// and positive finite document absolute tolerance.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: OperationV1,
        pub operands: Vec<CapOperandV1>,
        pub absolute_tolerance: f64,
    }

    /// Complete initial snapshot validated before constructing a [`Session`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Prompt state while waiting on user selection or confirmation.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum FamilyPromptV1 {
        /// Source prompt: `"Select objects to cap:"`.
        SelectObjectsToCap,
        /// OURS: confirm a non-empty operand selection (or replace it).
        ConfirmObjectSelection,
    }

    impl FamilyPromptV1 {
        /// Human-readable prompt string (`CapCmd.steps`).
        pub const fn text(self) -> &'static str {
            match self {
                Self::SelectObjectsToCap | Self::ConfirmObjectSelection => PROMPT_SELECT_OBJECTS,
            }
        }
    }

    /// Reason a session closed without producing a replacement [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum FamilyNoChangeV1 {
        /// Caller explicitly confirmed an empty selection.
        EmptySelectionConfirmed,
        /// Every cappable operand was already closed and zero refusals occurred.
        AllOperandsAlreadyClosed,
    }

    /// Source-compatible actions offered at an input prompt (not callbacks).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ActionV1 {
        ObjectSelection,
        ConfirmSelection,
        Cancel,
    }

    /// Parsed non-service input event payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        /// Family-typed: replace the resolved operand facts.
        ObjectSelection(Vec<CapOperandV1>),
        /// Family-typed: confirm the current operand facts for classification
        /// and exact capping.
        ConfirmSelection,
    }

    /// Service discriminator for `ServiceCorrelationV1`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum FamilyServiceKindV1 {
        CapExactOpenings,
        /// OURS: distinct kind for wrong-kind reply refusal controls.
        UnexpectedKindControl,
    }

    /// Correlation binding one outstanding service request to its single
    /// matching reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Service request payload emitted via `StepOutcomeV1::AwaitService`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        CapExactOpenings {
            operands: Vec<CapOperandV1>,
            absolute_tolerance: f64,
        },
    }

    /// Versioned service request envelope.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Typed service refusal payload.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Per-object outcome returned by the exact capping service.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum CapOutcomeV1 {
        AlreadyClosed {
            id: ObjectIdV1,
        },
        Capped {
            id: ObjectIdV1,
            result: ExactRefV1,
            airtight: bool,
        },
        Refused {
            id: ObjectIdV1,
            reason: String,
        },
    }

    /// Service reply result payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        CapOutcomes { items: Vec<CapOutcomeV1> },
        NamedRefusal(NamedRefusal),
    }

    /// Versioned service reply envelope fed back into `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    impl ServiceReplyV1 {
        /// Validates schema version, bounds, and nested error/result fields.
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
            if self.correlation.session_id == 0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::SessionId,
                    "service reply session_id must be nonzero",
                    true,
                ));
            }
            if self.correlation.document_id == [0; 16] {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::DocumentId,
                    "service reply document_id must be nonnil",
                    true,
                ));
            }
            if self.correlation.service_request_id == 0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::ServiceRequestId,
                    "service reply service_request_id must be nonzero",
                    true,
                ));
            }
            validate_service_result_pre(&self.result, None)
        }
    }

    /// Top-level event payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// Versioned event fed to `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Common and Cap-family error codes.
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
        // Cap family additions.
        MeshCapUnsupported,
        UnsupportedObjectKind,
        NonAirtightCap,
        ExactCapRefused,
    }

    /// Field tag pinpointing validation failures.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        Operation,
        Operands,
        OperandId,
        OperandRevision,
        Component,
        ComponentOwner,
        Frame,
        Point,
        Selection,
        Authority,
        AbsoluteTolerance,
        ServiceCorrelation,
        ServiceRequestId,
        ServiceRevision,
        ServiceKind,
        ServiceReply,
        Results,
        ResultToken,
        ResultGeometryKind,
        ResultAuthority,
        Airtight,
        Replacements,
        ClosedIds,
        Refusals,
        Text,
        Token,
        Payload,
        ConsumeIds,
        HistoryIntent,
    }

    /// Versioned diagnostic/rejection error.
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
        /// Validates error envelope version, text bounds, and optional correlation.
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

    /// Undo history ownership intent emitted with [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// One verified, airtight in-place replacement keeping the original object
    /// identity, revision, and component attributes.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct InPlaceExactReplacementV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
        pub result: ExactRefV1,
        pub airtight: bool,
    }

    /// Per-object named refusal recorded during classification or exact capping.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct CapRefusalV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub code: ErrorCodeV1,
        pub reason: String,
    }

    /// Cap-specific plan payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        Cap {
            replacements: Vec<InPlaceExactReplacementV1>,
            closed_ids: Vec<ObjectIdV1>,
            refusals: Vec<CapRefusalV1>,
        },
    }

    /// Immutable replacement plan emitted on [`StepOutcomeV1::Ready`].
    ///
    /// `consume_ids` is always empty for `Cap` because replacements retain
    /// their original object IDs and attributes in place.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectIdV1>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        /// Re-validates all version, identity, bounds, exact-authority,
        /// airtightness, and ID-partition invariants of this plan.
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
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "consume_ids must be empty: Cap replacements retain IDs in place",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "Cap replacement plan must use ExistingSingleRecordOnApply",
                    false,
                ));
            }
            let FamilyPlanV1::Cap {
                replacements,
                closed_ids,
                refusals,
            } = &self.family;

            if replacements.len() > MAX_OUTPUT_INSTANCES_V1 {
                return Err(limit_error(
                    corr,
                    FamilyFieldV1::Replacements,
                    "planned output instances exceed the bound",
                ));
            }
            counted_total(
                &[
                    self.expected_operands.len(),
                    self.expected_operands
                        .iter()
                        .filter(|o| o.component.is_some())
                        .count(),
                    self.consume_ids.len(),
                    replacements.len(),
                    replacements
                        .iter()
                        .filter(|r| r.component.is_some())
                        .count(),
                    closed_ids.len(),
                    refusals.len(),
                ],
                corr,
                FamilyFieldV1::Results,
            )?;

            let mut payload = 0usize;
            for r in replacements {
                payload = payload.checked_add(r.result.token.len()).ok_or_else(|| {
                    limit_error(corr, FamilyFieldV1::Payload, "payload size overflow")
                })?;
            }
            for ref_item in refusals {
                check_text(&ref_item.reason, corr)?;
                payload = payload.checked_add(ref_item.reason.len()).ok_or_else(|| {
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

            if replacements.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::ExactCapRefused,
                    corr,
                    FamilyFieldV1::Replacements,
                    "replacement plan requires at least one verified airtight replacement",
                    false,
                ));
            }

            let mut expected_by_id: BTreeMap<ObjectIdV1, &OperandRefV1> = BTreeMap::new();
            for op in &self.expected_operands {
                validate_operand(op, corr, FamilyFieldV1::OperandId)?;
                if expected_by_id.insert(op.object_id, op).is_some() {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "duplicate object_id in expected_operands",
                        false,
                    ));
                }
            }

            let mut seen_all: BTreeSet<ObjectIdV1> = BTreeSet::new();
            let mut replacement_ids: Vec<ObjectIdV1> = Vec::with_capacity(replacements.len());
            for rep in replacements {
                if rep.object_id == [0; 16] {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Replacements,
                        "replacement object_id must be nonnil",
                        false,
                    ));
                }
                validate_component_identity(rep.component, rep.object_id, corr)?;
                if !seen_all.insert(rep.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Replacements,
                        "duplicate or conflicting object_id across plan partitions",
                        false,
                    ));
                }
                if !rep.airtight {
                    return Err(make_error(
                        ErrorCodeV1::NonAirtightCap,
                        corr,
                        FamilyFieldV1::Airtight,
                        "Cap replacement requires airtight=true",
                        false,
                    ));
                }
                validate_exact_cap_result(&rep.result, corr, false)?;
                let Some(expected) = expected_by_id.get(&rep.object_id).copied() else {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Replacements,
                        "replacement object_id must appear in expected_operands",
                        false,
                    ));
                };
                if expected.revision != rep.revision || expected.component != rep.component {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::OperandRevision,
                        "replacement revision/component must match expected_operands",
                        false,
                    ));
                }
                replacement_ids.push(rep.object_id);
            }

            let expected_ids: Vec<ObjectIdV1> =
                self.expected_operands.iter().map(|o| o.object_id).collect();
            if expected_ids != replacement_ids {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands must match replacements in order",
                    false,
                ));
            }

            for id in closed_ids {
                if *id == [0; 16] {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ClosedIds,
                        "closed_ids must be nonnil",
                        false,
                    ));
                }
                if !seen_all.insert(*id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ClosedIds,
                        "object_id cannot appear in multiple Cap outcome lists",
                        false,
                    ));
                }
            }

            for ref_item in refusals {
                if ref_item.object_id == [0; 16] {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Refusals,
                        "refusal object_id must be nonnil",
                        false,
                    ));
                }
                if !seen_all.insert(ref_item.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Refusals,
                        "object_id cannot appear in multiple Cap outcome lists",
                        false,
                    ));
                }
                if ref_item.reason.trim().is_empty() {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Refusals,
                        "refusal reason must be nonempty",
                        false,
                    ));
                }
            }

            Ok(())
        }
    }

    /// Typed outcome emitted by [`Session::begin`] and [`Session::feed`].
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

    /// Versioned step envelope returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    impl StepV1 {
        /// Validates step envelope schema version, correlation, and nested outcome.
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
            if self.correlation.request_id == 0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::RequestId,
                    "step request_id must be nonzero",
                    false,
                ));
            }
            match &self.outcome {
                StepOutcomeV1::AwaitInput {
                    diagnostic,
                    actions,
                    ..
                } => {
                    if actions.len() > MAX_TOTAL_RECORDS_V1 {
                        return Err(limit_error(
                            corr,
                            FamilyFieldV1::Selection,
                            "actions exceed record bound",
                        ));
                    }
                    if let Some(err) = diagnostic {
                        err.validate()?;
                    }
                    Ok(())
                }
                StepOutcomeV1::AwaitService { request } => {
                    if request.schema_version != SCHEMA_VERSION_V1 {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedVersion,
                            corr,
                            FamilyFieldV1::SchemaVersion,
                            "unsupported service request schema version",
                            false,
                        ));
                    }
                    if request.correlation.session_id != self.correlation.session_id
                        || request.correlation.document_id != self.correlation.document_id
                        || request.correlation.base_revision != self.correlation.document_revision
                        || request.correlation.service_request_id == 0
                        || request.correlation.kind != FamilyServiceKindV1::CapExactOpenings
                    {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::ServiceCorrelation,
                            "service request correlation mismatch",
                            false,
                        ));
                    }
                    let FamilyServiceRequestV1::CapExactOpenings {
                        operands,
                        absolute_tolerance,
                    } = &request.request;
                    if operands.is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Operands,
                            "CapExactOpenings request must contain at least one operand",
                            false,
                        ));
                    }
                    if !absolute_tolerance.is_finite() {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::AbsoluteTolerance,
                            "absolute_tolerance must be finite",
                            false,
                        ));
                    }
                    if *absolute_tolerance <= 0.0 {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::AbsoluteTolerance,
                            "absolute_tolerance must be positive",
                            false,
                        ));
                    }
                    validate_operands_structural(operands, corr)?;
                    for op in operands {
                        if !op.kind.is_cappable_kind()
                            || op.already_closed
                            || op.authority.is_none()
                        {
                            return Err(make_error(
                                ErrorCodeV1::UnsupportedRoute,
                                corr,
                                FamilyFieldV1::Operands,
                                "CapExactOpenings operands must be open, cappable, and carry exact authority",
                                false,
                            ));
                        }
                        validate_cap_operand_exact_facts(op, corr)?;
                    }
                    Ok(())
                }
                StepOutcomeV1::Ready { plan } => {
                    if plan.correlation != self.correlation {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Correlation,
                            "plan correlation must match step correlation",
                            false,
                        ));
                    }
                    plan.validate()
                }
                StepOutcomeV1::NoChange { .. } | StepOutcomeV1::Cancelled => Ok(()),
                StepOutcomeV1::Refused { error, .. } => error.validate(),
            }
        }
    }

    // ---- Validation helpers ------------------------------------------------

    fn sanitize_correlation(correlation: Option<CorrelationV1>) -> Option<CorrelationV1> {
        correlation.filter(|c| c.session_id != 0 && c.document_id != [0; 16])
    }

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
            correlation: sanitize_correlation(correlation),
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

    fn checked_payload_sum<I>(
        lens: I,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1>
    where
        I: IntoIterator<Item = usize>,
    {
        let mut total = 0usize;
        for len in lens {
            total = total
                .checked_add(len)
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

    fn authority_supports_geometry(
        authority: ExactAuthorityV1,
        geometry_kind: GeometryKindV1,
    ) -> bool {
        match authority {
            ExactAuthorityV1::OcctMasterWithRecipe => true,
            ExactAuthorityV1::ExactNurbsWithRecipe => {
                !matches!(geometry_kind, GeometryKindV1::Solid)
            }
            ExactAuthorityV1::ExactPlanarWithRecipe => geometry_kind == GeometryKindV1::Surface,
        }
    }

    fn validate_cap_operand_exact_facts(
        op: &CapOperandV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let Some(auth) = &op.authority else {
            return Ok(());
        };
        if auth.token.is_empty() {
            return Err(make_error(
                ErrorCodeV1::UnsupportedRoute,
                correlation,
                FamilyFieldV1::Authority,
                "Cap operand authority token must be nonempty",
                true,
            ));
        }
        if !auth.recipe_valid {
            return Err(make_error(
                ErrorCodeV1::UnsupportedRoute,
                correlation,
                FamilyFieldV1::Authority,
                "Cap operand authority recipe_valid must be true",
                true,
            ));
        }
        if !authority_supports_geometry(auth.authority, auth.geometry_kind) {
            return Err(make_error(
                ErrorCodeV1::UnsupportedRoute,
                correlation,
                FamilyFieldV1::Authority,
                "Cap operand exact authority is incompatible with its geometry_kind",
                true,
            ));
        }
        match op.kind {
            CapObjectKindV1::Surface => {
                if !matches!(
                    auth.geometry_kind,
                    GeometryKindV1::Surface | GeometryKindV1::Polysurface
                ) {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        correlation,
                        FamilyFieldV1::Authority,
                        "surface Cap operand cannot carry non-surface geometry_kind",
                        true,
                    ));
                }
            }
            CapObjectKindV1::Polysurface | CapObjectKindV1::Extrusion => {
                if !matches!(
                    auth.geometry_kind,
                    GeometryKindV1::Surface | GeometryKindV1::Polysurface | GeometryKindV1::Solid
                ) {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        correlation,
                        FamilyFieldV1::Authority,
                        "polysurface/extrusion Cap operand cannot carry curve geometry_kind",
                        true,
                    ));
                }
            }
            CapObjectKindV1::Curve => {
                if auth.geometry_kind != GeometryKindV1::Curve {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        correlation,
                        FamilyFieldV1::Authority,
                        "curve Cap operand must carry curve geometry_kind when exact",
                        true,
                    ));
                }
            }
            CapObjectKindV1::Mesh | CapObjectKindV1::Other => {}
        }
        Ok(())
    }

    fn validate_operands_structural(
        ops: &[CapOperandV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        counted_total(
            &[
                ops.len(),
                ops.iter().filter(|o| o.operand.component.is_some()).count(),
            ],
            correlation,
            FamilyFieldV1::Operands,
        )?;
        checked_payload_sum(
            ops.iter()
                .map(|o| o.authority.as_ref().map_or(0, |a| a.token.len())),
            correlation,
            FamilyFieldV1::Token,
        )?;
        let mut seen: BTreeSet<ObjectIdV1> = BTreeSet::new();
        for op in ops {
            validate_operand(&op.operand, correlation, FamilyFieldV1::OperandId)?;
            if !seen.insert(op.operand.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operands,
                    "duplicate object_id in Cap operands",
                    true,
                ));
            }
        }
        Ok(())
    }

    fn validate_operands_semantic(
        ops: &[CapOperandV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for op in ops {
            validate_cap_operand_exact_facts(op, correlation)?;
        }
        Ok(())
    }

    fn validate_exact_cap_result(
        result: &ExactRefV1,
        correlation: Option<CorrelationV1>,
        retryable: bool,
    ) -> Result<(), ErrorV1> {
        if result.token.is_empty() {
            return Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::ResultToken,
                "exact cap result token must be nonempty",
                retryable,
            ));
        }
        if !result.recipe_valid {
            return Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::Results,
                "exact cap result recipe_valid must be true",
                retryable,
            ));
        }
        if !matches!(
            result.geometry_kind,
            GeometryKindV1::Solid | GeometryKindV1::Polysurface
        ) {
            return Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::ResultGeometryKind,
                "exact cap result must be a Solid or Polysurface",
                retryable,
            ));
        }
        if result.authority != ExactAuthorityV1::OcctMasterWithRecipe {
            return Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::ResultAuthority,
                "exact cap result requires OcctMasterWithRecipe authority",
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
            FamilyServiceResultV1::CapOutcomes { items } => {
                let capped_count = items
                    .iter()
                    .filter(|item| matches!(item, CapOutcomeV1::Capped { .. }))
                    .count();
                if capped_count > MAX_OUTPUT_INSTANCES_V1 {
                    return Err(limit_error(
                        correlation,
                        FamilyFieldV1::Results,
                        "capped output instances exceed the bound",
                    ));
                }
                counted_total(&[items.len()], correlation, FamilyFieldV1::Results)?;
                let mut payload = 0usize;
                for item in items {
                    match item {
                        CapOutcomeV1::AlreadyClosed { id } => {
                            if *id == [0; 16] {
                                return Err(make_error(
                                    ErrorCodeV1::InvalidIdentity,
                                    correlation,
                                    FamilyFieldV1::OperandId,
                                    "CapOutcomeV1::AlreadyClosed id must be nonnil",
                                    true,
                                ));
                            }
                        }
                        CapOutcomeV1::Capped {
                            id,
                            result,
                            airtight,
                        } => {
                            if *id == [0; 16] {
                                return Err(make_error(
                                    ErrorCodeV1::InvalidIdentity,
                                    correlation,
                                    FamilyFieldV1::OperandId,
                                    "CapOutcomeV1::Capped id must be nonnil",
                                    true,
                                ));
                            }
                            payload = payload.checked_add(result.token.len()).ok_or_else(|| {
                                limit_error(
                                    correlation,
                                    FamilyFieldV1::Payload,
                                    "payload size overflow",
                                )
                            })?;
                            if *airtight {
                                validate_exact_cap_result(result, correlation, true)?;
                            }
                        }
                        CapOutcomeV1::Refused { id, reason } => {
                            if *id == [0; 16] {
                                return Err(make_error(
                                    ErrorCodeV1::InvalidIdentity,
                                    correlation,
                                    FamilyFieldV1::OperandId,
                                    "CapOutcomeV1::Refused id must be nonnil",
                                    true,
                                ));
                            }
                            check_text(reason, correlation)?;
                            if reason.trim().is_empty() {
                                return Err(make_error(
                                    ErrorCodeV1::ReplyMismatch,
                                    correlation,
                                    FamilyFieldV1::Results,
                                    "service CapOutcomeV1::Refused requires a nonempty reason",
                                    true,
                                ));
                            }
                            payload = payload.checked_add(reason.len()).ok_or_else(|| {
                                limit_error(
                                    correlation,
                                    FamilyFieldV1::Payload,
                                    "payload size overflow",
                                )
                            })?;
                        }
                    }
                }
                if payload > MAX_PAYLOAD_BYTES_V1 {
                    return Err(limit_error(
                        correlation,
                        FamilyFieldV1::Payload,
                        "payload exceeds the bound",
                    ));
                }
                Ok(())
            }
            FamilyServiceResultV1::NamedRefusal(refusal) => {
                refusal.error.validate().map_err(|mut e| {
                    e.correlation = correlation;
                    e.retryable = true;
                    e
                })
            }
        }
    }

    fn is_verified_airtight_cap(airtight: bool) -> bool {
        airtight
    }

    fn await_input_step(
        correlation: CorrelationV1,
        operands: &[CapOperandV1],
        diagnostic: Option<ErrorV1>,
    ) -> StepV1 {
        let (prompt, actions) = if operands.is_empty() {
            (
                FamilyPromptV1::SelectObjectsToCap,
                vec![ActionV1::ObjectSelection, ActionV1::Cancel],
            )
        } else {
            (
                FamilyPromptV1::ConfirmObjectSelection,
                vec![
                    ActionV1::ConfirmSelection,
                    ActionV1::ObjectSelection,
                    ActionV1::Cancel,
                ],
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

    fn count_msg(n: usize, one: &str, many: &str) -> String {
        if n == 1 {
            one.to_owned()
        } else {
            many.replace("%d", &n.to_string())
        }
    }

    fn format_refusal_summary(refusals: &[CapRefusalV1], closed_count: usize) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !refusals.is_empty() {
            let head = count_msg(
                refusals.len(),
                "Unable to cap one object",
                "Unable to cap %d objects",
            );
            let reasons: Vec<&str> = refusals.iter().map(|r| r.reason.as_str()).collect();
            parts.push(format!("{head} ({})", reasons.join("; ")));
        }
        if closed_count > 0 {
            parts.push(count_msg(
                closed_count,
                "Unable to cap one object that was closed prior to starting.",
                "Unable to cap %d objects that were closed prior to starting.",
            ));
        }
        let joined = parts.join(" ");
        if joined.len() <= MAX_TEXT_BYTES_V1 {
            return joined;
        }
        let suffix = "...";
        let budget = MAX_TEXT_BYTES_V1.saturating_sub(suffix.len());
        let mut out = String::with_capacity(MAX_TEXT_BYTES_V1);
        for ch in joined.chars() {
            if out.len() + ch.len_utf8() > budget {
                break;
            }
            out.push(ch);
        }
        out.push_str(suffix);
        out
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct SnapshotEntry {
        revision: u64,
        component: Option<ComponentRefV1>,
    }

    #[derive(Clone, Debug)]
    enum StagedClassification {
        Closed(ObjectIdV1),
        Refused(CapRefusalV1),
        PendingOpen(CapOperandV1),
    }

    #[derive(Debug)]
    struct PendingService {
        correlation: ServiceCorrelationV1,
        ordered_classifications: Vec<StagedClassification>,
        sent_by_id: BTreeMap<ObjectIdV1, CapOperandV1>,
    }

    /// One `Cap` V1 session. Independent sessions share no mutable state:
    /// each owns its correlation watermark, operand snapshot, and pending
    /// service request.
    #[derive(Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        next_request_id: u64,
        next_service_id: u64,
        closed: bool,
        operands: Vec<CapOperandV1>,
        absolute_tolerance: f64,
        snapshot: BTreeMap<ObjectIdV1, SnapshotEntry>,
        pending: Option<PendingService>,
    }

    impl Session {
        /// Validates the complete initial snapshot before constructing a
        /// session. Any version, identity, bounds, non-finite, tolerance, or
        /// snapshot-revision mismatch returns `Err` and no session.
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
                    input.family.operands.len(),
                    input
                        .family
                        .operands
                        .iter()
                        .filter(|o| o.operand.component.is_some())
                        .count(),
                ],
                corr_opt,
                FamilyFieldV1::Operands,
            )?;
            let mut operands_by_id: BTreeMap<ObjectIdV1, &OperandRefV1> = BTreeMap::new();
            for op in &input.operands {
                validate_operand(op, corr_opt, FamilyFieldV1::Operands)?;
                if operands_by_id.insert(op.object_id, op).is_some() {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr_opt,
                        FamilyFieldV1::Operands,
                        "duplicate operand in resolved snapshot",
                        false,
                    ));
                }
            }
            validate_operands_structural(&input.family.operands, corr_opt)?;
            validate_operands_semantic(&input.family.operands, corr_opt)?;

            for cap_op in &input.family.operands {
                if let Some(op) = operands_by_id.get(&cap_op.operand.object_id).copied() {
                    if op.revision != cap_op.operand.revision
                        || op.component != cap_op.operand.component
                    {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr_opt,
                            FamilyFieldV1::OperandRevision,
                            "Cap operand revision/component does not match resolved snapshot",
                            false,
                        ));
                    }
                }
            }

            let mut snapshot: BTreeMap<ObjectIdV1, SnapshotEntry> = BTreeMap::new();
            for op in &input.operands {
                snapshot.insert(
                    op.object_id,
                    SnapshotEntry {
                        revision: op.revision,
                        component: op.component,
                    },
                );
            }
            for cap_op in &input.family.operands {
                snapshot
                    .entry(cap_op.operand.object_id)
                    .or_insert(SnapshotEntry {
                        revision: cap_op.operand.revision,
                        component: cap_op.operand.component,
                    });
            }

            let operands = input.family.operands;
            let step = await_input_step(corr, &operands, None);
            let session = Session {
                session_id: corr.session_id,
                document_id: corr.document_id,
                document_revision: corr.document_revision,
                next_request_id: 2,
                next_service_id: 1,
                closed: false,
                operands,
                absolute_tolerance: input.family.absolute_tolerance,
                snapshot,
                pending: None,
            };
            Ok((session, step))
        }

        /// True once the session reached `Ready`, `NoChange`, terminal `Refused`,
        /// or `Cancelled`.
        pub fn is_complete(&self) -> bool {
            self.closed
        }

        /// Current ordered Cap operand facts.
        pub fn operands(&self) -> &[CapOperandV1] {
            &self.operands
        }

        /// Absolute tolerance forwarded to the exact capping service.
        pub fn absolute_tolerance(&self) -> f64 {
            self.absolute_tolerance
        }

        /// Next consecutive `request_id` accepted by `feed`.
        pub fn next_request_id(&self) -> u64 {
            self.next_request_id
        }

        /// Correlation of the outstanding service request, if awaiting a reply.
        pub fn pending_service(&self) -> Option<&ServiceCorrelationV1> {
            self.pending.as_ref().map(|p| &p.correlation)
        }

        /// Performs one progression step.
        ///
        /// Checks closed state first (`AlreadyComplete`), then schema version,
        /// session/document identity, revision, consecutive `request_id`,
        /// payload bounds/finiteness, then pending-service correlation and
        /// family transition. Rejected events return `Err` without mutating
        /// state or advancing the request watermark.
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
            if corr.request_id == 0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr_opt,
                    FamilyFieldV1::RequestId,
                    "event request_id must be nonzero",
                    true,
                ));
            }
            if corr.request_id < self.next_request_id {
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
                        if matches!(parsed, ParsedInputV1::Cancel) {
                            self.pending = None;
                            self.closed = true;
                            StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation: corr,
                                outcome: StepOutcomeV1::Cancelled,
                            }
                        } else {
                            return Err(make_error(
                                ErrorCodeV1::OutOfOrderRequest,
                                corr_opt,
                                FamilyFieldV1::ServiceReply,
                                "session is awaiting a service reply, not parsed input",
                                true,
                            ));
                        }
                    } else {
                        self.feed_parsed(parsed, corr)?
                    }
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
                    ParsedInputV1::ObjectSelection(ops) => {
                        validate_operands_structural(ops, corr_opt)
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
                    validate_service_result_pre(&reply.result, corr_opt)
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
                    if self.operands.is_empty() {
                        // MEASURED (`CapCmd.cancel_on_empty_set = True`).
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
                ParsedInputV1::ObjectSelection(ops) => {
                    validate_operands_semantic(ops, corr_opt)?;
                    self.check_not_stale(ops, corr)?;
                    let new_ids = ops
                        .iter()
                        .filter(|op| !self.snapshot.contains_key(&op.operand.object_id))
                        .count();
                    if self.snapshot.len().saturating_add(new_ids) > MAX_TOTAL_RECORDS_V1 {
                        return Err(limit_error(
                            corr_opt,
                            FamilyFieldV1::Operands,
                            "session snapshot identity bound exceeded; start a new session",
                        ));
                    }
                    for op in ops {
                        self.snapshot
                            .entry(op.operand.object_id)
                            .or_insert(SnapshotEntry {
                                revision: op.operand.revision,
                                component: op.operand.component,
                            });
                    }
                    self.operands = ops.clone();
                    Ok(await_input_step(corr, &self.operands, None))
                }
                ParsedInputV1::Select(ops) => {
                    let current_by_id: BTreeMap<ObjectIdV1, &CapOperandV1> = self
                        .operands
                        .iter()
                        .map(|o| (o.operand.object_id, o))
                        .collect();
                    let mut seen: BTreeSet<ObjectIdV1> = BTreeSet::new();
                    let mut selected: Vec<CapOperandV1> = Vec::with_capacity(ops.len());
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
                        let Some(held) = current_by_id.get(&op.object_id).copied() else {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                corr_opt,
                                FamilyFieldV1::Selection,
                                "selected operand is not in the resolved Cap operand snapshot",
                                true,
                            ));
                        };
                        if held.operand.revision != op.revision
                            || held.operand.component != op.component
                        {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                corr_opt,
                                FamilyFieldV1::OperandRevision,
                                "selected operand revision/component is stale",
                                true,
                            ));
                        }
                        selected.push(held.clone());
                    }
                    self.operands = selected;
                    Ok(await_input_step(corr, &self.operands, None))
                }
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Text(_) => {
                    Ok(await_input_step(
                        corr,
                        &self.operands,
                        Some(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr_opt,
                            FamilyFieldV1::Selection,
                            "Cap takes an object selection or confirmation, not a point/scalar/text answer",
                            true,
                        )),
                    ))
                }
            }
        }

        fn check_not_stale(
            &self,
            ops: &[CapOperandV1],
            corr: CorrelationV1,
        ) -> Result<(), ErrorV1> {
            for op in ops {
                if let Some(entry) = self.snapshot.get(&op.operand.object_id) {
                    if entry.revision != op.operand.revision
                        || entry.component != op.operand.component
                    {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            Some(corr),
                            FamilyFieldV1::OperandRevision,
                            "operand revision/component is stale for this session",
                            true,
                        ));
                    }
                }
            }
            Ok(())
        }

        fn confirm(&mut self, corr: CorrelationV1) -> Result<StepV1, ErrorV1> {
            if self.operands.is_empty() {
                self.closed = true;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: corr,
                    outcome: StepOutcomeV1::NoChange {
                        reason: FamilyNoChangeV1::EmptySelectionConfirmed,
                    },
                });
            }

            let mut ordered_classifications = Vec::with_capacity(self.operands.len());
            let mut open_to_cap: Vec<CapOperandV1> = Vec::new();
            let mut sent_by_id: BTreeMap<ObjectIdV1, CapOperandV1> = BTreeMap::new();
            let mut closed_count = 0usize;
            let mut refusals: Vec<CapRefusalV1> = Vec::new();

            for op in &self.operands {
                if op.kind == CapObjectKindV1::Mesh {
                    let refusal = CapRefusalV1 {
                        object_id: op.operand.object_id,
                        revision: op.operand.revision,
                        code: ErrorCodeV1::MeshCapUnsupported,
                        reason: MSG_MESH_CAP_UNSUPPORTED.to_owned(),
                    };
                    refusals.push(refusal.clone());
                    ordered_classifications.push(StagedClassification::Refused(refusal));
                } else if !op.kind.is_cappable_kind() {
                    let refusal = CapRefusalV1 {
                        object_id: op.operand.object_id,
                        revision: op.operand.revision,
                        code: ErrorCodeV1::UnsupportedObjectKind,
                        reason: MSG_UNSUPPORTED_OBJECT_KIND.to_owned(),
                    };
                    refusals.push(refusal.clone());
                    ordered_classifications.push(StagedClassification::Refused(refusal));
                } else if op.already_closed {
                    closed_count += 1;
                    ordered_classifications
                        .push(StagedClassification::Closed(op.operand.object_id));
                } else if op.authority.is_none() {
                    let refusal = CapRefusalV1 {
                        object_id: op.operand.object_id,
                        revision: op.operand.revision,
                        code: ErrorCodeV1::ExactCapRefused,
                        reason: MSG_NO_EXACT_AUTHORITY.to_owned(),
                    };
                    refusals.push(refusal.clone());
                    ordered_classifications.push(StagedClassification::Refused(refusal));
                } else {
                    open_to_cap.push(op.clone());
                    sent_by_id.insert(op.operand.object_id, op.clone());
                    ordered_classifications.push(StagedClassification::PendingOpen(op.clone()));
                }
            }

            if open_to_cap.is_empty() {
                self.closed = true;
                if let Some(first_refusal) = refusals.first() {
                    let summary = format_refusal_summary(&refusals, closed_count);
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: corr,
                        outcome: StepOutcomeV1::Refused {
                            error: make_error(
                                first_refusal.code,
                                Some(corr),
                                FamilyFieldV1::Operands,
                                &summary,
                                false,
                            ),
                            terminal: true,
                        },
                    });
                }
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: corr,
                    outcome: StepOutcomeV1::NoChange {
                        reason: FamilyNoChangeV1::AllOperandsAlreadyClosed,
                    },
                });
            }

            let service_request_id = self.next_service_id;
            self.next_service_id = self.next_service_id.saturating_add(1).max(1);
            let service_corr = ServiceCorrelationV1 {
                session_id: self.session_id,
                service_request_id,
                document_id: self.document_id,
                base_revision: self.document_revision,
                kind: FamilyServiceKindV1::CapExactOpenings,
            };
            self.pending = Some(PendingService {
                correlation: service_corr,
                ordered_classifications,
                sent_by_id,
            });
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr,
                outcome: StepOutcomeV1::AwaitService {
                    request: ServiceRequestV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: service_corr,
                        request: FamilyServiceRequestV1::CapExactOpenings {
                            operands: open_to_cap,
                            absolute_tolerance: self.absolute_tolerance,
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
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    let diagnostic = if refusal.error.diagnostic.is_empty() {
                        "exact Cap service refused".to_owned()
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
                                ErrorCodeV1::ExactCapRefused,
                                corr_opt,
                                FamilyFieldV1::ServiceReply,
                                &diagnostic,
                                false,
                            ),
                            terminal: true,
                        },
                    })
                }
                FamilyServiceResultV1::CapOutcomes { items } => {
                    enum ResolvedOpen {
                        Closed,
                        Replaced(InPlaceExactReplacementV1),
                        Refused(CapRefusalV1),
                    }

                    let mut resolved_by_id: BTreeMap<ObjectIdV1, ResolvedOpen> = BTreeMap::new();
                    for item in items {
                        match item {
                            CapOutcomeV1::AlreadyClosed { id } => {
                                if !pending.sent_by_id.contains_key(id) {
                                    return Err(make_error(
                                        ErrorCodeV1::ReplyMismatch,
                                        corr_opt,
                                        FamilyFieldV1::Results,
                                        "service outcome id was not part of the Cap request",
                                        true,
                                    ));
                                }
                                if resolved_by_id.insert(*id, ResolvedOpen::Closed).is_some() {
                                    return Err(make_error(
                                        ErrorCodeV1::ReplyMismatch,
                                        corr_opt,
                                        FamilyFieldV1::Results,
                                        "duplicate object_id in Cap service outcomes",
                                        true,
                                    ));
                                }
                            }
                            CapOutcomeV1::Capped {
                                id,
                                result,
                                airtight,
                            } => {
                                let Some(sent_op) = pending.sent_by_id.get(id) else {
                                    return Err(make_error(
                                        ErrorCodeV1::ReplyMismatch,
                                        corr_opt,
                                        FamilyFieldV1::Results,
                                        "service outcome id was not part of the Cap request",
                                        true,
                                    ));
                                };
                                if resolved_by_id.contains_key(id) {
                                    return Err(make_error(
                                        ErrorCodeV1::ReplyMismatch,
                                        corr_opt,
                                        FamilyFieldV1::Results,
                                        "duplicate object_id in Cap service outcomes",
                                        true,
                                    ));
                                }
                                if !is_verified_airtight_cap(*airtight) {
                                    resolved_by_id.insert(
                                        *id,
                                        ResolvedOpen::Refused(CapRefusalV1 {
                                            object_id: *id,
                                            revision: sent_op.operand.revision,
                                            code: ErrorCodeV1::NonAirtightCap,
                                            reason: MSG_RESULT_NOT_CLOSED.to_owned(),
                                        }),
                                    );
                                } else {
                                    validate_exact_cap_result(result, corr_opt, true)?;
                                    resolved_by_id.insert(
                                        *id,
                                        ResolvedOpen::Replaced(InPlaceExactReplacementV1 {
                                            object_id: *id,
                                            revision: sent_op.operand.revision,
                                            component: sent_op.operand.component,
                                            result: result.clone(),
                                            airtight: *airtight,
                                        }),
                                    );
                                }
                            }
                            CapOutcomeV1::Refused { id, reason } => {
                                let Some(sent_op) = pending.sent_by_id.get(id) else {
                                    return Err(make_error(
                                        ErrorCodeV1::ReplyMismatch,
                                        corr_opt,
                                        FamilyFieldV1::Results,
                                        "service outcome id was not part of the Cap request",
                                        true,
                                    ));
                                };
                                if resolved_by_id.contains_key(id) {
                                    return Err(make_error(
                                        ErrorCodeV1::ReplyMismatch,
                                        corr_opt,
                                        FamilyFieldV1::Results,
                                        "duplicate object_id in Cap service outcomes",
                                        true,
                                    ));
                                }
                                if reason.trim().is_empty() {
                                    return Err(make_error(
                                        ErrorCodeV1::ReplyMismatch,
                                        corr_opt,
                                        FamilyFieldV1::Results,
                                        "service CapOutcomeV1::Refused requires a nonempty reason",
                                        true,
                                    ));
                                }
                                resolved_by_id.insert(
                                    *id,
                                    ResolvedOpen::Refused(CapRefusalV1 {
                                        object_id: *id,
                                        revision: sent_op.operand.revision,
                                        code: ErrorCodeV1::ExactCapRefused,
                                        reason: reason.clone(),
                                    }),
                                );
                            }
                        }
                    }

                    if resolved_by_id.len() != pending.sent_by_id.len() {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            corr_opt,
                            FamilyFieldV1::Results,
                            "Cap service reply omitted an operand from the request",
                            true,
                        ));
                    }

                    let mut expected_operands: Vec<OperandRefV1> = Vec::new();
                    let mut replacements: Vec<InPlaceExactReplacementV1> = Vec::new();
                    let mut closed_ids: Vec<ObjectIdV1> = Vec::new();
                    let mut refusals: Vec<CapRefusalV1> = Vec::new();

                    for staged in &pending.ordered_classifications {
                        match staged {
                            StagedClassification::Closed(id) => closed_ids.push(*id),
                            StagedClassification::Refused(r) => refusals.push(r.clone()),
                            StagedClassification::PendingOpen(op) => {
                                let Some(resolved) = resolved_by_id.remove(&op.operand.object_id)
                                else {
                                    return Err(make_error(
                                        ErrorCodeV1::ReplyMismatch,
                                        corr_opt,
                                        FamilyFieldV1::Results,
                                        "Cap service reply missing expected operand outcome",
                                        true,
                                    ));
                                };
                                match resolved {
                                    ResolvedOpen::Closed => closed_ids.push(op.operand.object_id),
                                    ResolvedOpen::Replaced(rep) => {
                                        expected_operands.push(op.operand);
                                        replacements.push(rep);
                                    }
                                    ResolvedOpen::Refused(r) => refusals.push(r),
                                }
                            }
                        }
                    }

                    if replacements.is_empty() {
                        self.pending = None;
                        self.closed = true;
                        if let Some(first_refusal) = refusals.first() {
                            let summary = format_refusal_summary(&refusals, closed_ids.len());
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation: corr,
                                outcome: StepOutcomeV1::Refused {
                                    error: make_error(
                                        first_refusal.code,
                                        corr_opt,
                                        FamilyFieldV1::Results,
                                        &summary,
                                        false,
                                    ),
                                    terminal: true,
                                },
                            });
                        }
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: corr,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::AllOperandsAlreadyClosed,
                            },
                        });
                    }

                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: corr,
                        expected_operands,
                        consume_ids: Vec::new(),
                        // OURS: one existing history record on (future) apply.
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::Cap {
                            replacements,
                            closed_ids,
                            refusals,
                        },
                    };
                    // Validate before committing state transition or emitting Ready.
                    // If the merged plan exceeds V1 record/payload bounds (e.g.
                    // > 32,768 replacements or local refusal text pushing payload
                    // over 33,554,432 bytes), clear pending and return to input
                    // with a retryable diagnostic so the caller can reduce the
                    // selection.
                    if let Err(err) = plan.validate() {
                        if err.code == ErrorCodeV1::LimitExceeded {
                            self.pending = None;
                            return Ok(await_input_step(corr, &self.operands, Some(err)));
                        }
                        return Err(err);
                    }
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
