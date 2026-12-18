//! `Explode` (surfaces/polysurfaces only) offline V1 session (#718): native
//! exact-face result planning.
//!
//! # Public source authority
//!
//! - `narwhal3d/commands.py` (`ExplodeCmd`)
//! - `narwhal3d/bridge.py` (`explode_brep`)
//! - `native/command_core/src/protocol.rs` (`Descriptor`, `Descriptor::validate`)
//! - Reference help queried (read-only): `commands/explode.htm`
//!
//! This module ports **only** the Python-owned command state, operand
//! classification, exact-face provenance gating, layer inheritance, and
//! input-consumption planning for surface/polysurface/solid operands.
//! Curve explosion, legacy Bezier segmentation, blocks, meshes, hatches,
//! groups, and curve-lane session ownership are explicitly excluded.
//!
//! Production activation is deferred: this module defines only the offline
//! Rust library contract under [`v1`] (`other_commands::explode_surfaces::v1`).
//! It does not allocate a production `CommandId`, set `Executor::Native`,
//! register a C ABI export, mutate a document, or retire Python code.
//!
//! # State trace (literal)
//!
//! ```text
//! begin(request 1, exact 3-face cylinder on layer A)
//!   -> AwaitInput { prompt: ConfirmSurfaceSelection, diagnostic: None }
//! feed(ConfirmSelection, request 2)
//!   -> AwaitService { ExplodeExactFaces { operands: [cylinder] },
//!        service_request_id: 1 }
//! feed(ServiceReply(FacesExploded {
//!        groups: [FaceGroupV1 { source_id: cylinder, source_layer: A,
//!          faces: [PLANE_1, PLANE_2, CYLINDER_WALL] }],
//!        already_single_ids: [] }), request 3)
//!   -> Ready { plan: PlanV1 { consume_ids: [cylinder],
//!        history_intent: ExistingSingleRecordOnApply,
//!        family: SurfaceExplode { face_groups: [...], already_single_ids: [] } } }
//! ```
//!
//! # MEASURED vs OURS
//!
//! - **MEASURED** (from `ExplodeCmd` and `bridge.explode_brep`):
//!   - Prompt `"Select objects to explode:"`, `OBJECTS_MULTI`, `preselect_names = 1`,
//!     `cancel_on_empty_set = true`.
//!   - Single-face surfaces (`face_count < 2`, `bridge.explode_brep` returning
//!     `None`) produce no destructive change and are reported as already a
//!     single surface.
//!   - Multi-face exact master/BRep objects explode into exact surface pieces
//!     inheriting the source object's layer; blocks, meshes, hatches, and
//!     groups are refused by name rather than silently dropped.
//!   - Display proxies are never duplicated as surface faces without exact
//!     face authority/provenance.
//! - **OURS** (compatibility choices not documented by the reference CAD
//!   application, labeled explicitly):
//!   - The V1 versioned envelope types, session-local correlation counters, and
//!     resource limits (`MAX_TOTAL_RECORDS_V1`, `MAX_OUTPUT_INSTANCES_V1`,
//!     `MAX_TEXT_BYTES_V1`, `MAX_PAYLOAD_BYTES_V1`).
//!   - Separating surface/polysurface explosion into this family-local
//!     session while excluding curves, blocks, and meshes with
//!     `UnsupportedObjectKind`.
//!   - Treating an explicit `ConfirmSelection` of an empty selection as
//!     `NoChange::EmptySelectionConfirmed`, while `Enter` on an empty
//!     selection cancels per `cancel_on_empty_set`.
//!   - Assigning `HistoryIntentV1::ExistingSingleRecordOnApply` to `Ready`
//!     plans and restricting `consume_ids` strictly to sources with admitted
//!     exact face groups (never `already_single_ids`).
//!   - Mixed selections containing excluded kinds (curves, blocks, meshes) are
//!     refused as `UnsupportedObjectKind` rather than partially applied (unlike
//!     Python `ExplodeCmd`, which owns both curves and polysurfaces), because
//!     curve/block/mesh explosion is owned outside this family and
//!     `FamilyPlanV1::SurfaceExplode` carries no unsupported-object list.
//!   - Sub-object component picks (`ComponentRefV1`) are refused rather than
//!     silently deleting the parent polysurface.

/// Version 1 offline Rust contract for `Explode` (surfaces/polysurfaces only).
pub mod v1 {
    use crate::protocol::{Descriptor, StepKind};
    use std::collections::{BTreeMap, BTreeSet};

    /// Supported V1 schema version for all envelopes in this module.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum total
    /// records across nested operand/component/result/action lists.
    pub const MAX_TOTAL_RECORDS_V1: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum planned
    /// output face instances emitted by a single [`PlanV1`] or [`ServiceReplyV1`].
    pub const MAX_OUTPUT_INSTANCES_V1: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum UTF-8 byte
    /// length for any single text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum aggregate
    /// text/blob/token payload bytes across a single envelope.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// MEASURED prompt text from `ExplodeCmd.steps` in `narwhal3d/commands.py`.
    pub const PROMPT_SELECT_OBJECTS_V1: &str = "Select objects to explode:";

    /// Three-dimensional point or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Fixed 16-byte non-nil object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Fixed 16-byte non-nil group identifier (distinct typed domain).
    pub type GroupIdV1 = [u8; 16];

    /// Fixed 16-byte non-nil layer identifier (distinct typed domain).
    pub type LayerIdV1 = [u8; 16];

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

    /// Sub-object component reference preserving owner identity and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Immutable operand reference preserving stable object ID and revision.
    /// No object lookup by renamed display labels occurs anywhere in this module.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane frame facts validated by frame services.
    /// This module checks coordinate finiteness before admission.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        /// Validates that all frame coordinates are finite.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let finite = self
                .origin
                .iter()
                .chain(self.x_axis.iter())
                .chain(self.y_axis.iter())
                .chain(self.z_axis.iter())
                .all(|v| v.is_finite());
            if !finite {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::Frame,
                    "construction frame coordinates must be finite",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Already-resolved curve point and tangent facts. No curve solver is
    /// assigned to this family.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    impl CurveFrameFactsV1 {
        /// Validates operand identity and coordinate finiteness.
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
                    "curve frame point and tangent must be finite",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Geometry classification carried by [`ExactRefV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    /// Provenance authority carried by [`ExactRefV1`].
    ///
    /// `OcctMasterWithRecipe` covers OCCT master-backed solids/faces (`face`
    /// recipes), while `ExactNurbsWithRecipe` and `ExactPlanarWithRecipe` cover
    /// native exact BRep / planar face routes (`bridge.explode_brep` `"brep"`
    /// exact faces with provenance).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// Owned, bounded exact-service geometry reference plus typed provenance facts.
    ///
    /// A token is never assumed exact on its own: every face returned by
    /// `ExplodeExactFaces` must carry a non-empty token,
    /// `geometry_kind == GeometryKindV1::Surface`, and `recipe_valid == true`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    /// Family operation selector.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExplodeOperationV1 {
        ExplodeSurfaces,
    }

    impl ExplodeOperationV1 {
        /// Canonical command name, MEASURED from `ExplodeCmd.name`.
        pub const fn command_name(self) -> &'static str {
            "Explode"
        }

        /// Reuses the existing `protocol::Descriptor` contract for the
        /// selection-driven `Explode` prompt and `cancel_on_empty_set`.
        pub fn descriptor(self) -> Descriptor {
            Descriptor {
                name: self.command_name().to_owned(),
                steps: vec![(PROMPT_SELECT_OBJECTS_V1.to_owned(), StepKind::ObjectsMulti)],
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

    /// Classification of a selected document object.
    ///
    /// Only `Surface`, `Polysurface`, and `Solid` are admitted by this family.
    /// `Curve`, `Block`, `Mesh`, and `Other` are excluded and refused with
    /// [`ErrorCodeV1::UnsupportedObjectKind`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum OperandObjectKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
        Block,
        Mesh,
        Other,
    }

    impl OperandObjectKindV1 {
        const fn is_surface_family(self) -> bool {
            matches!(self, Self::Surface | Self::Polysurface | Self::Solid)
        }
    }

    /// Authority/provenance status of an input surface/polysurface operand.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SurfaceAuthorityV1 {
        /// Exact master/recipe-backed or native exact BRep surface/polysurface.
        Exact {
            authority: ExactAuthorityV1,
            recipe_valid: bool,
        },
        /// Display-proxy-only mesh without exact master/recipe provenance.
        DisplayProxyOnly,
    }

    impl SurfaceAuthorityV1 {
        const fn has_exact_authority(self) -> bool {
            matches!(
                self,
                Self::Exact {
                    recipe_valid: true,
                    ..
                }
            )
        }
    }

    /// Ordered surface/polysurface operand fact supplied by the host resolver.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct SurfaceOperandFactV1 {
        pub operand: OperandRefV1,
        pub layer_id: LayerIdV1,
        pub face_count: u32,
        pub kind: OperandObjectKindV1,
        pub authority: SurfaceAuthorityV1,
    }

    /// Family-specific initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: ExplodeOperationV1,
        pub operands: Vec<SurfaceOperandFactV1>,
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

    /// Prompt state while waiting for object selection confirmation or update.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        /// MEASURED prompt: `"Select objects to explode:"`.
        SelectObjectsToExplode,
        /// Selection has admissible surface/polysurface facts ready to confirm.
        ConfirmSurfaceSelection,
    }

    impl FamilyPromptV1 {
        /// Source prompt text.
        pub const fn text(self) -> &'static str {
            PROMPT_SELECT_OBJECTS_V1
        }
    }

    /// Explicit no-change completion reasons (never emits a [`PlanV1`]).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        /// Caller confirmed an empty operand list without cancelling.
        EmptySelectionConfirmed,
        /// Every selected surface operand already has a single face (`face_count == 1`).
        AlreadySingleSurface {
            already_single_ids: Vec<ObjectIdV1>,
            message: String,
        },
    }

    /// Declared source-compatible session actions offered at an input prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        SurfaceSelection,
        ConfirmSelection,
        Cancel,
    }

    /// Parsed user input variants accepted by [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        /// Family-typed: replace the ordered surface/polysurface operand facts.
        SurfaceSelection(Vec<SurfaceOperandFactV1>),
        /// Family-typed: confirm the current selection and dispatch exact explosion.
        ConfirmSelection,
    }

    /// Typed service kind discriminator for [`ServiceCorrelationV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ExplodeExactFaces,
        /// OURS: distinct service-kind discriminator for wrong-kind refusal control testing.
        UnexpectedKindControl,
    }

    /// Correlation envelope binding one outstanding service request and its reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Family-specific service request payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ExplodeExactFaces { operands: Vec<SurfaceOperandFactV1> },
    }

    /// Versioned service request emitted when awaiting exact face explosion.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Exploded exact face group for one source polysurface/solid, retaining
    /// its source layer attribute.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FaceGroupV1 {
        pub source_id: ObjectIdV1,
        pub faces: Vec<ExactRefV1>,
        pub source_layer: LayerIdV1,
    }

    /// Typed service refusal wrapper.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Family-specific service reply payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        FacesExploded {
            groups: Vec<FaceGroupV1>,
            already_single_ids: Vec<ObjectIdV1>,
        },
        NamedRefusal(NamedRefusal),
    }

    /// Versioned service reply fed into [`Session::feed`].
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

    /// Typed error codes, including the three family-specific additions.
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
        // Family additions.
        ProxyOnlyFaceResult,
        UnsupportedObjectKind,
        ExactExplodeRefused,
    }

    /// Typed error field discriminator.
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
        LayerId,
        FaceCount,
        ObjectKind,
        Authority,
        Frame,
        Point,
        Selection,
        ServiceCorrelation,
        ServiceRequestId,
        ServiceRevision,
        ServiceKind,
        ServiceReply,
        FaceGroups,
        FaceResult,
        AlreadySingleIds,
        Text,
        Token,
        Payload,
        ConsumeIds,
        HistoryIntent,
    }

    /// Bounded, versioned error record.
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
        /// Validates schema version, diagnostic text byte bound, and optional correlation identity.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation.and_then(sanitized_corr),
                    FamilyFieldV1::SchemaVersion,
                    "unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation.and_then(sanitized_corr),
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

    /// Document history intent for an emitted [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        SurfaceExplode {
            face_groups: Vec<FaceGroupV1>,
            already_single_ids: Vec<ObjectIdV1>,
        },
    }

    /// Immutable execution intent emitted by [`StepOutcomeV1::Ready`].
    ///
    /// `consume_ids` strictly contains only source IDs with admitted exact face
    /// groups (deletion intent for the exploded source objects; single-face
    /// objects in `already_single_ids` are never included).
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
        /// Validates schema version, correlation, resource bounds, face
        /// provenance, nonnil layer IDs, and consumption invariants.
        ///
        /// Note: `PlanV1::validate` verifies that every `source_layer` is
        /// nonnil; exact layer inheritance against the input operand's
        /// `layer_id` is enforced by `Session::feed_reply` against the
        /// dispatched operand snapshot.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            let safe_corr = sanitized_corr(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    safe_corr,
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
                    "surface explode plan must use ExistingSingleRecordOnApply",
                    false,
                ));
            }
            let FamilyPlanV1::SurfaceExplode {
                face_groups,
                already_single_ids,
            } = &self.family;
            if face_groups.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::FaceGroups,
                    "surface explode plan must contain at least one admitted face group",
                    false,
                ));
            }
            let output_instances = count_group_faces(face_groups, corr)?;
            counted_total(
                &[
                    self.expected_operands.len(),
                    self.expected_operands
                        .iter()
                        .filter(|o| o.component.is_some())
                        .count(),
                    self.consume_ids.len(),
                    face_groups.len(),
                    output_instances,
                    already_single_ids.len(),
                ],
                corr,
                FamilyFieldV1::FaceGroups,
            )?;
            validate_groups_payload_bytes(face_groups, corr)?;
            validate_distinct_operands(&self.expected_operands, corr, FamilyFieldV1::Operands)?;
            validate_id_list(&self.consume_ids, corr, FamilyFieldV1::ConsumeIds)?;
            validate_id_list(already_single_ids, corr, FamilyFieldV1::AlreadySingleIds)?;

            let mut seen_group_ids = BTreeSet::new();
            let mut group_source_ids = Vec::with_capacity(face_groups.len());
            for group in face_groups {
                if group.source_id == [0; 16] || !seen_group_ids.insert(group.source_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::FaceGroups,
                        "face group source_id must be nonnil and distinct",
                        false,
                    ));
                }
                if group.source_layer == [0; 16] {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::LayerId,
                        "face group source_layer must be nonnil",
                        false,
                    ));
                }
                if group.faces.len() < 2 {
                    return Err(make_error(
                        ErrorCodeV1::ReplyMismatch,
                        corr,
                        FamilyFieldV1::FaceResult,
                        "exploded face group must contain at least two exact faces",
                        false,
                    ));
                }
                for face in &group.faces {
                    validate_exact_face(face, corr)?;
                }
                group_source_ids.push(group.source_id);
            }
            if already_single_ids
                .iter()
                .any(|id| seen_group_ids.contains(id))
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::AlreadySingleIds,
                    "a source object cannot appear in both face_groups and already_single_ids",
                    false,
                ));
            }
            if self.consume_ids != group_source_ids {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "consume_ids must contain only sources with admitted exact face groups",
                    false,
                ));
            }
            let expected_ids: BTreeSet<ObjectIdV1> =
                self.expected_operands.iter().map(|o| o.object_id).collect();
            let accounted_ids: BTreeSet<ObjectIdV1> = group_source_ids
                .iter()
                .chain(already_single_ids.iter())
                .copied()
                .collect();
            if expected_ids != accounted_ids {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands must match face_groups plus already_single_ids",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Typed outcome of an accepted transition.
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

    /// Versioned transition result returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    // ---- helpers -----------------------------------------------------------

    fn sanitized_corr(c: CorrelationV1) -> Option<CorrelationV1> {
        (c.session_id != 0 && c.document_id != [0; 16]).then_some(c)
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
                None,
                FamilyFieldV1::SessionId,
                "session_id must be nonzero",
                false,
            ));
        }
        if c.document_id == [0; 16] {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                None,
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
        owner_object: ObjectIdV1,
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

    fn validate_distinct_operands(
        ops: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let mut seen = BTreeSet::new();
        for op in ops {
            validate_operand(op, correlation, field)?;
            if !seen.insert(op.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    field,
                    "operand object_ids must be distinct",
                    false,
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

    fn count_group_faces(
        groups: &[FaceGroupV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut total = 0usize;
        for group in groups {
            total = total.checked_add(group.faces.len()).ok_or_else(|| {
                limit_error(
                    correlation,
                    FamilyFieldV1::FaceResult,
                    "face count overflow",
                )
            })?;
        }
        if total > MAX_OUTPUT_INSTANCES_V1 {
            return Err(limit_error(
                correlation,
                FamilyFieldV1::FaceResult,
                "planned output face instances exceed the bound",
            ));
        }
        Ok(total)
    }

    fn validate_groups_payload_bytes(
        groups: &[FaceGroupV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let mut total = 0usize;
        for group in groups {
            for face in &group.faces {
                total = total.checked_add(face.token.len()).ok_or_else(|| {
                    limit_error(correlation, FamilyFieldV1::Payload, "payload size overflow")
                })?;
            }
        }
        if total > MAX_PAYLOAD_BYTES_V1 {
            return Err(limit_error(
                correlation,
                FamilyFieldV1::Payload,
                "aggregate token payload exceeds the bound",
            ));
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
        let mut seen = BTreeSet::new();
        for id in ids {
            if *id == [0; 16] || !seen.insert(*id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    field,
                    "ids must be nonnil and distinct",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_facts_structural(
        facts: &[SurfaceOperandFactV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        counted_total(
            &[
                facts.len(),
                facts
                    .iter()
                    .filter(|f| f.operand.component.is_some())
                    .count(),
            ],
            correlation,
            FamilyFieldV1::Operands,
        )?;
        let mut seen = BTreeSet::new();
        for fact in facts {
            validate_operand(&fact.operand, correlation, FamilyFieldV1::OperandId)?;
            if fact.layer_id == [0; 16] {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::LayerId,
                    "operand layer_id must be nonnil",
                    true,
                ));
            }
            if !seen.insert(fact.operand.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operands,
                    "duplicate operand object_id in selection",
                    true,
                ));
            }
        }
        Ok(())
    }

    fn validate_exact_face(
        face: &ExactRefV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if face.token.is_empty() {
            return Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::Token,
                "exploded face token must be nonempty",
                true,
            ));
        }
        if !face.recipe_valid {
            return Err(make_error(
                ErrorCodeV1::ProxyOnlyFaceResult,
                correlation,
                FamilyFieldV1::Authority,
                "display-proxy face result without exact-face provenance is refused",
                true,
            ));
        }
        if face.geometry_kind != GeometryKindV1::Surface {
            return Err(make_error(
                ErrorCodeV1::ReplyMismatch,
                correlation,
                FamilyFieldV1::FaceResult,
                "exploded face result must carry Surface geometry kind",
                true,
            ));
        }
        Ok(())
    }

    fn selection_diagnostic(
        operands: &[SurfaceOperandFactV1],
        correlation: CorrelationV1,
    ) -> Option<ErrorV1> {
        if operands.is_empty() {
            return Some(make_error(
                ErrorCodeV1::UnsupportedRoute,
                Some(correlation),
                FamilyFieldV1::Operands,
                "Explode: select objects to explode",
                true,
            ));
        }
        if operands.iter().any(|f| !f.kind.is_surface_family()) {
            return Some(make_error(
                ErrorCodeV1::UnsupportedObjectKind,
                Some(correlation),
                FamilyFieldV1::ObjectKind,
                "ExplodeSurfaces: curves, blocks, and meshes are excluded from surface explosion",
                true,
            ));
        }
        if operands.iter().any(|f| !f.authority.has_exact_authority()) {
            return Some(make_error(
                ErrorCodeV1::ProxyOnlyFaceResult,
                Some(correlation),
                FamilyFieldV1::Authority,
                "ExplodeSurfaces: display-proxy operand without exact authority cannot be exploded",
                true,
            ));
        }
        if operands.iter().any(|f| f.operand.component.is_some()) {
            return Some(make_error(
                ErrorCodeV1::UnsupportedRoute,
                Some(correlation),
                FamilyFieldV1::Component,
                "ExplodeSurfaces: sub-object component picks cannot be exploded; select whole objects",
                true,
            ));
        }
        if operands.iter().any(|f| f.face_count == 0) {
            return Some(make_error(
                ErrorCodeV1::UnsupportedRoute,
                Some(correlation),
                FamilyFieldV1::FaceCount,
                "ExplodeSurfaces: operand has zero faces",
                true,
            ));
        }
        None
    }

    fn await_input_step(correlation: CorrelationV1, operands: &[SurfaceOperandFactV1]) -> StepV1 {
        let diagnostic = selection_diagnostic(operands, correlation);
        let (prompt, actions) = if diagnostic.is_none() {
            (
                FamilyPromptV1::ConfirmSurfaceSelection,
                vec![
                    ActionV1::ConfirmSelection,
                    ActionV1::SurfaceSelection,
                    ActionV1::Cancel,
                ],
            )
        } else {
            (
                FamilyPromptV1::SelectObjectsToExplode,
                vec![ActionV1::SurfaceSelection, ActionV1::Cancel],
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

    fn already_single_message(count: usize) -> String {
        format!(
            "Explode: nothing to explode -- {count} selected object(s) are already a single segment or surface"
        )
    }

    #[derive(Debug)]
    struct PendingService {
        correlation: ServiceCorrelationV1,
        sent_operands: Vec<SurfaceOperandFactV1>,
        planner_already_single_ids: Vec<ObjectIdV1>,
    }

    #[derive(Debug, Clone, Copy)]
    struct SnapshotEntry {
        revision: u64,
        component: Option<ComponentRefV1>,
    }

    /// One `Explode` (surfaces/polysurfaces only) V1 session.
    ///
    /// Independent sessions own separate counters, selections, pinned snapshots,
    /// and pending service requests with zero shared mutable state.
    #[derive(Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        next_request_id: u64,
        next_service_id: u64,
        closed: bool,
        operands: Vec<SurfaceOperandFactV1>,
        snapshot: BTreeMap<ObjectIdV1, SnapshotEntry>,
        pending: Option<PendingService>,
    }

    impl Session {
        /// Validates the complete initial snapshot before constructing a session.
        ///
        /// Structural, version, identity, finiteness, bounds, and cross-field
        /// revision checks run before session creation and return `Err` with no
        /// session on failure.
        pub fn begin(input: InputV1) -> Result<(Session, StepV1), ErrorV1> {
            let corr = input.correlation;
            let corr_opt = sanitized_corr(corr);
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
                frame.validate()?;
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
                        .filter(|f| f.operand.component.is_some())
                        .count(),
                ],
                corr_opt,
                FamilyFieldV1::Operands,
            )?;
            validate_distinct_operands(&input.operands, corr_opt, FamilyFieldV1::Operands)?;
            validate_facts_structural(&input.family.operands, corr_opt)?;

            let operands_by_id: BTreeMap<ObjectIdV1, &OperandRefV1> =
                input.operands.iter().map(|o| (o.object_id, o)).collect();
            for fact in &input.family.operands {
                if let Some(op) = operands_by_id.get(&fact.operand.object_id).copied() {
                    if op.revision != fact.operand.revision
                        || op.component != fact.operand.component
                    {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr_opt,
                            FamilyFieldV1::OperandRevision,
                            "surface operand fact revision does not match resolved operand snapshot",
                            false,
                        ));
                    }
                }
            }

            let mut snapshot = BTreeMap::new();
            for op in &input.operands {
                snapshot.insert(
                    op.object_id,
                    SnapshotEntry {
                        revision: op.revision,
                        component: op.component,
                    },
                );
            }
            for fact in &input.family.operands {
                snapshot
                    .entry(fact.operand.object_id)
                    .or_insert(SnapshotEntry {
                        revision: fact.operand.revision,
                        component: fact.operand.component,
                    });
            }

            let operands = input.family.operands;
            let step = await_input_step(corr, &operands);
            let session = Session {
                session_id: corr.session_id,
                document_id: corr.document_id,
                document_revision: corr.document_revision,
                next_request_id: 2,
                next_service_id: 1,
                closed: false,
                operands,
                snapshot,
                pending: None,
            };
            Ok((session, step))
        }

        /// True after the session reaches `Ready`, `NoChange`, terminal `Refused`, or `Cancelled`.
        pub fn is_complete(&self) -> bool {
            self.closed
        }

        /// Session-local identifier.
        pub fn session_id(&self) -> u64 {
            self.session_id
        }

        /// Bound document identity.
        pub fn document_id(&self) -> [u8; 16] {
            self.document_id
        }

        /// Bound document revision.
        pub fn document_revision(&self) -> u64 {
            self.document_revision
        }

        /// Current ordered surface/polysurface operand facts.
        pub fn operands(&self) -> &[SurfaceOperandFactV1] {
            &self.operands
        }

        /// Next consecutive `request_id` accepted by [`Session::feed`].
        pub fn next_request_id(&self) -> u64 {
            self.next_request_id
        }

        /// Correlation of the outstanding service request, if any.
        pub fn pending_service(&self) -> Option<&ServiceCorrelationV1> {
            self.pending.as_ref().map(|p| &p.correlation)
        }

        /// Advances the session by one event.
        ///
        /// A closed session returns [`ErrorCodeV1::AlreadyComplete`]. On a live
        /// session, schema version, correlation identity, document revision,
        /// request sequence, and payload bounds/finiteness are checked before
        /// pending-service matching or state transitions; any rejected `Err`
        /// leaves state and the request watermark unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = event.correlation;
            let corr_opt = sanitized_corr(corr);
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
                        validate_distinct_operands(ops, corr_opt, FamilyFieldV1::Operands)
                    }
                    ParsedInputV1::SurfaceSelection(facts) => {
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
                        FamilyServiceResultV1::FacesExploded {
                            groups,
                            already_single_ids,
                        } => {
                            let face_count = count_group_faces(groups, corr_opt)?;
                            counted_total(
                                &[groups.len(), face_count, already_single_ids.len()],
                                corr_opt,
                                FamilyFieldV1::FaceGroups,
                            )?;
                            validate_groups_payload_bytes(groups, corr_opt)?;
                            for group in groups {
                                if group.source_id == [0; 16] {
                                    return Err(make_error(
                                        ErrorCodeV1::InvalidIdentity,
                                        corr_opt,
                                        FamilyFieldV1::FaceGroups,
                                        "face group source_id must be nonnil",
                                        true,
                                    ));
                                }
                                if group.source_layer == [0; 16] {
                                    return Err(make_error(
                                        ErrorCodeV1::InvalidIdentity,
                                        corr_opt,
                                        FamilyFieldV1::LayerId,
                                        "face group source_layer must be nonnil",
                                        true,
                                    ));
                                }
                            }
                            validate_id_list(
                                already_single_ids,
                                corr_opt,
                                FamilyFieldV1::AlreadySingleIds,
                            )?;
                            Ok(())
                        }
                        FamilyServiceResultV1::NamedRefusal(refusal) => {
                            refusal.error.validate().map_err(|mut e| {
                                e.correlation = corr_opt;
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
                    if self.operands.is_empty() {
                        // MEASURED: `ExplodeCmd.cancel_on_empty_set` (`narwhal3d/commands.py`).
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
                ParsedInputV1::SurfaceSelection(facts) => {
                    self.check_not_stale(facts, corr)?;
                    for fact in facts {
                        self.snapshot
                            .entry(fact.operand.object_id)
                            .or_insert(SnapshotEntry {
                                revision: fact.operand.revision,
                                component: fact.operand.component,
                            });
                    }
                    self.operands = facts.clone();
                    Ok(await_input_step(corr, &self.operands))
                }
                ParsedInputV1::Select(ops) => {
                    let operands_by_id: BTreeMap<ObjectIdV1, &SurfaceOperandFactV1> = self
                        .operands
                        .iter()
                        .map(|f| (f.operand.object_id, f))
                        .collect();
                    let mut selected = Vec::with_capacity(ops.len());
                    for op in ops {
                        let Some(fact) = operands_by_id.get(&op.object_id).copied() else {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                corr_opt,
                                FamilyFieldV1::Selection,
                                "selected operand is not in the resolved surface operands",
                                true,
                            ));
                        };
                        if fact.operand.revision != op.revision
                            || fact.operand.component != op.component
                        {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                corr_opt,
                                FamilyFieldV1::OperandRevision,
                                "selected operand revision or component is stale",
                                true,
                            ));
                        }
                        selected.push(fact.clone());
                    }
                    self.operands = selected;
                    Ok(await_input_step(corr, &self.operands))
                }
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Text(_) => {
                    let mut step = await_input_step(corr, &self.operands);
                    if let StepOutcomeV1::AwaitInput { diagnostic, .. } = &mut step.outcome {
                        *diagnostic = Some(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr_opt,
                            FamilyFieldV1::Selection,
                            "ExplodeSurfaces accepts object selection or confirmation, not point/scalar/text input",
                            true,
                        ));
                    }
                    Ok(step)
                }
            }
        }

        fn check_not_stale(
            &self,
            facts: &[SurfaceOperandFactV1],
            corr: CorrelationV1,
        ) -> Result<(), ErrorV1> {
            for fact in facts {
                if let Some(entry) = self.snapshot.get(&fact.operand.object_id) {
                    if entry.revision != fact.operand.revision
                        || entry.component != fact.operand.component
                    {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            Some(corr),
                            FamilyFieldV1::OperandRevision,
                            "surface operand revision or component is stale for this session",
                            true,
                        ));
                    }
                }
            }
            Ok(())
        }

        fn confirm(&mut self, corr: CorrelationV1) -> Result<StepV1, ErrorV1> {
            let corr_opt = Some(corr);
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
            if let Some(unsupported) = self.operands.iter().find(|f| !f.kind.is_surface_family()) {
                let kind_label = match unsupported.kind {
                    OperandObjectKindV1::Curve => "curves",
                    OperandObjectKindV1::Block => "blocks",
                    OperandObjectKindV1::Mesh => "meshes",
                    _ => "non-surface objects",
                };
                self.closed = true;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: corr,
                    outcome: StepOutcomeV1::Refused {
                        error: make_error(
                            ErrorCodeV1::UnsupportedObjectKind,
                            corr_opt,
                            FamilyFieldV1::ObjectKind,
                            &format!(
                                "ExplodeSurfaces: {kind_label} are not owned by surface explosion"
                            ),
                            false,
                        ),
                        terminal: true,
                    },
                });
            }
            if self
                .operands
                .iter()
                .any(|f| !f.authority.has_exact_authority())
            {
                self.closed = true;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: corr,
                    outcome: StepOutcomeV1::Refused {
                        error: make_error(
                            ErrorCodeV1::ProxyOnlyFaceResult,
                            corr_opt,
                            FamilyFieldV1::Authority,
                            "ExplodeSurfaces: display-proxy operand without exact authority is refused",
                            false,
                        ),
                        terminal: true,
                    },
                });
            }
            if self.operands.iter().any(|f| f.operand.component.is_some()) {
                self.closed = true;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: corr,
                    outcome: StepOutcomeV1::Refused {
                        error: make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr_opt,
                            FamilyFieldV1::Component,
                            "ExplodeSurfaces: sub-object component picks cannot be exploded; select whole objects",
                            false,
                        ),
                        terminal: true,
                    },
                });
            }
            if self.operands.iter().any(|f| f.face_count == 0) {
                self.closed = true;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: corr,
                    outcome: StepOutcomeV1::Refused {
                        error: make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr_opt,
                            FamilyFieldV1::FaceCount,
                            "ExplodeSurfaces: zero-face operand cannot be exploded",
                            false,
                        ),
                        terminal: true,
                    },
                });
            }

            let mut multi_face = Vec::new();
            let mut single_ids = Vec::new();
            let mut projected_faces = 0usize;
            for fact in &self.operands {
                if fact.face_count < 2 {
                    single_ids.push(fact.operand.object_id);
                } else {
                    projected_faces = projected_faces
                        .checked_add(fact.face_count as usize)
                        .ok_or_else(|| {
                            limit_error(
                                corr_opt,
                                FamilyFieldV1::FaceCount,
                                "projected face count overflow",
                            )
                        })?;
                    multi_face.push(fact.clone());
                }
            }
            if projected_faces > MAX_OUTPUT_INSTANCES_V1 {
                return Err(limit_error(
                    corr_opt,
                    FamilyFieldV1::FaceCount,
                    "projected output face instances exceed the bound",
                ));
            }
            if !multi_face.is_empty() {
                counted_total(
                    &[
                        self.operands.len(),
                        multi_face.len(),
                        multi_face.len(),
                        projected_faces,
                        single_ids.len(),
                    ],
                    corr_opt,
                    FamilyFieldV1::FaceGroups,
                )?;
            }
            if multi_face.is_empty() {
                let count = single_ids.len();
                self.closed = true;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: corr,
                    outcome: StepOutcomeV1::NoChange {
                        reason: FamilyNoChangeV1::AlreadySingleSurface {
                            already_single_ids: single_ids,
                            message: already_single_message(count),
                        },
                    },
                });
            }

            let service_request_id = self.next_service_id;
            self.next_service_id = self.next_service_id.saturating_add(1).max(1);
            let correlation = ServiceCorrelationV1 {
                session_id: self.session_id,
                service_request_id,
                document_id: self.document_id,
                base_revision: self.document_revision,
                kind: FamilyServiceKindV1::ExplodeExactFaces,
            };
            self.pending = Some(PendingService {
                correlation,
                sent_operands: multi_face.clone(),
                planner_already_single_ids: single_ids,
            });
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr,
                outcome: StepOutcomeV1::AwaitService {
                    request: ServiceRequestV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        request: FamilyServiceRequestV1::ExplodeExactFaces {
                            operands: multi_face,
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
                        "exact surface explosion refused".to_owned()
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
                                ErrorCodeV1::ExactExplodeRefused,
                                corr_opt,
                                FamilyFieldV1::ServiceReply,
                                &diagnostic,
                                false,
                            ),
                            terminal: true,
                        },
                    })
                }
                FamilyServiceResultV1::FacesExploded {
                    groups,
                    already_single_ids,
                } => {
                    let mut sent_by_id: BTreeMap<ObjectIdV1, &SurfaceOperandFactV1> =
                        BTreeMap::new();
                    for fact in &pending.sent_operands {
                        sent_by_id.insert(fact.operand.object_id, fact);
                    }
                    let mut accounted = BTreeSet::new();
                    for group in groups {
                        let Some(sent) = sent_by_id.get(&group.source_id).copied() else {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                corr_opt,
                                FamilyFieldV1::FaceGroups,
                                "face group source_id does not match a sent operand",
                                true,
                            ));
                        };
                        if !accounted.insert(group.source_id) {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                corr_opt,
                                FamilyFieldV1::FaceGroups,
                                "duplicate face group for the same source operand",
                                true,
                            ));
                        }
                        if group.source_layer != sent.layer_id {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                corr_opt,
                                FamilyFieldV1::LayerId,
                                "face group source_layer does not preserve the operand layer_id",
                                true,
                            ));
                        }
                        if group.faces.len() < 2 || group.faces.len() != sent.face_count as usize {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                corr_opt,
                                FamilyFieldV1::FaceResult,
                                "exploded face group length must match operand face_count and be at least two",
                                true,
                            ));
                        }
                        for face in &group.faces {
                            validate_exact_face(face, corr_opt)?;
                        }
                    }
                    for id in already_single_ids {
                        if !sent_by_id.contains_key(id) {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                corr_opt,
                                FamilyFieldV1::AlreadySingleIds,
                                "already_single_id is not a sent operand",
                                true,
                            ));
                        }
                        if !accounted.insert(*id) {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                corr_opt,
                                FamilyFieldV1::AlreadySingleIds,
                                "operand cannot be duplicated or appear in both groups and already_single_ids",
                                true,
                            ));
                        }
                    }
                    if accounted.len() != sent_by_id.len() {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            corr_opt,
                            FamilyFieldV1::FaceGroups,
                            "service reply did not account for every sent operand",
                            true,
                        ));
                    }

                    let mut all_already_single = pending.planner_already_single_ids.clone();
                    all_already_single.extend_from_slice(already_single_ids);
                    if groups.is_empty() {
                        let count = all_already_single.len();
                        self.pending = None;
                        self.closed = true;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: corr,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::AlreadySingleSurface {
                                    already_single_ids: all_already_single,
                                    message: already_single_message(count),
                                },
                            },
                        });
                    }

                    let consume_ids: Vec<ObjectIdV1> = groups.iter().map(|g| g.source_id).collect();
                    let expected_operands: Vec<OperandRefV1> =
                        self.operands.iter().map(|f| f.operand).collect();
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: corr,
                        expected_operands,
                        consume_ids,
                        // OURS: one existing history record on (future) apply.
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::SurfaceExplode {
                            face_groups: groups.clone(),
                            already_single_ids: all_already_single,
                        },
                    };
                    // Validate structural/version/bounds invariants before mutating
                    // session state or publishing Ready.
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
