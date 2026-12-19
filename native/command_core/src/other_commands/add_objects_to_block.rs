// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline native V1 command-state and planning foundation for
//! `AddObjectsToBlock` (Issue `#984`).
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** under
//! `other_commands::add_objects_to_block::v1`. Because `AddObjectsToBlock` is
//! not yet registered in `catalog::BASE` / `narwhal3d/commands.py` / menubar /
//! toolbar parity tables, production `CommandId` and `catalog::NATIVE`
//! registration remain deferred (Option A offline pattern). This module does
//! not allocate a production `CommandId`, set `Executor::Native`, add C ABI
//! exports, or mutate any host document directly.
//!
//! # State Machine
//!
//! ```text
//! begin (no preselected instance) -> AwaitInput(PickBlockInstance)
//!   --PickInstance / Select(1)--> [validate embedded + invertible transform]
//!   -> AwaitInput(SelectObjects)
//!   --SelectObjects / Select(N)--> [validate model-space, not self, acyclic]
//!   -> AwaitInput(SelectObjects, staged)
//!   --ConfirmSelection / Enter(non-empty)--> Ready(PlanV1)
//!
//! Cancel at any live stage -> Cancelled (no PlanV1, no Undo record)
//! Enter at PickBlockInstance or empty SelectObjects -> Cancelled
//! ```
//!
//! # OURS Compatibility Choices
//!
//! - Prompt text strings (`PICK_INSTANCE_PROMPT`, `SELECT_OBJECTS_PROMPT`),
//!   V1 resource limits (`MAX_TOTAL_RECORDS`, `MAX_OUTPUT_INSTANCES`,
//!   `MAX_TEXT_FIELD_BYTES`, `MAX_AGGREGATE_PAYLOAD_BYTES`, `MAX_NESTING_DEPTH`),
//!   and `PlanV1` / `ErrorCodeV1` record shapes are OURS contracts.
//! - Picked instances referencing `BlockLinkKindV1::Linked` or
//!   `BlockLinkKindV1::LinkedAndEmbedded` are refused cleanly.
//! - Direct and transitive nesting cycles and singular/non-finite transforms
//!   are refused cleanly with zero state mutation.

/// Version 1 offline Rust contract for `AddObjectsToBlock`.
pub mod v1 {
    use crate::protocol::{Descriptor, StepKind};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt;

    /// Supported V1 schema version for all envelopes in this module.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit: maximum total records across nested lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;

    /// OURS V1 resource limit: maximum planned output additions in one [`PlanV1`].
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS V1 resource limit: maximum UTF-8 byte length for any text field.
    pub const MAX_TEXT_FIELD_BYTES: usize = 16_384;

    /// OURS V1 resource limit: maximum aggregate payload bytes across one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// OURS V1 limit: maximum block nesting depth traversed for cycle checks.
    pub const MAX_NESTING_DEPTH: usize = 256;

    /// Determinant magnitude threshold below which an affine 3x3 block is singular.
    pub const SINGULAR_DET_THRESHOLD: f64 = 1e-300;

    /// Relative Hadamard determinant ratio below which a matrix is numerically singular.
    const RELATIVE_SINGULAR_RATIO: f64 = 1e-14;

    /// OURS prompt for picking the target block instance.
    pub const PICK_INSTANCE_PROMPT: &str = "Select block instance to add objects to:";

    /// OURS prompt for selecting model objects to move into the block definition.
    pub const SELECT_OBJECTS_PROMPT: &str = "Select objects to add to block:";

    /// Three-dimensional coordinate or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Row-major 4x4 affine transformation matrix.
    pub type AffineMatrixV1 = [f64; 16];

    /// Identity 4x4 row-major affine matrix.
    pub const IDENTITY_MATRIX_V1: AffineMatrixV1 = [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];

    /// Non-nil 16-byte stable object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil 16-byte stable block definition identifier.
    pub type BlockDefinitionIdV1 = [u8; 16];

    /// Session-local correlation header carried by inputs, events, steps, and plans.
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

    /// Stable component reference preserving owner identity and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable operand reference preserving object ID and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane frame facts.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        /// True when all coordinates in the frame are finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }
    }

    /// Link kind of a block definition.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    pub enum BlockLinkKindV1 {
        Embedded,
        Linked,
        LinkedAndEmbedded,
    }

    impl BlockLinkKindV1 {
        /// True only for purely embedded block definitions.
        pub const fn is_embedded_only(self) -> bool {
            matches!(self, Self::Embedded)
        }
    }

    /// Exact analytic master kind preserved when moving objects into a block definition.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    pub enum AnalyticKindV1 {
        Line,
        Circle,
        Arc,
        Sphere,
        Cylinder,
        Cone,
        Torus,
        Plane,
    }

    /// Exact analytic master metadata and local transform.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct AnalyticMasterFactV1 {
        pub kind: AnalyticKindV1,
        pub recipe_id: u64,
        pub recipe_valid: bool,
        pub parameters: [f64; 4],
        pub transform: AffineMatrixV1,
    }

    /// Immutable object geometry fact in the document snapshot or emitted plan.
    #[derive(Clone, Debug, PartialEq)]
    pub enum BlockObjectGeometryFactV1 {
        Point(Point3),
        Polyline(Vec<Point3>),
        BlockInstance {
            definition_id: BlockDefinitionIdV1,
            transform: AffineMatrixV1,
        },
        Analytic(AnalyticMasterFactV1),
    }

    /// Placement of an object in the document snapshot.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ObjectPlacementV1 {
        ModelSpace,
        DefinitionMember(BlockDefinitionIdV1),
    }

    /// Immutable block definition snapshot fact.
    #[derive(Clone, Debug, PartialEq)]
    pub struct BlockDefinitionFactV1 {
        pub id: BlockDefinitionIdV1,
        pub name: String,
        pub link_kind: BlockLinkKindV1,
        pub base_point: Point3,
        pub member_ids: Vec<ObjectIdV1>,
    }

    /// Immutable document object snapshot fact.
    #[derive(Clone, Debug, PartialEq)]
    pub struct BlockObjectFactV1 {
        pub operand: OperandRefV1,
        pub placement: ObjectPlacementV1,
        pub geometry: BlockObjectGeometryFactV1,
    }

    /// Operation admitted by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum AddObjectsToBlockOperationV1 {
        AddObjectsToBlock,
    }

    impl AddObjectsToBlockOperationV1 {
        /// Canonical command name.
        pub const fn command_name(self) -> &'static str {
            "AddObjectsToBlock"
        }

        /// Builds the matching `protocol::Descriptor`.
        pub fn descriptor(self) -> Descriptor {
            Descriptor {
                name: self.command_name().to_owned(),
                steps: vec![
                    (PICK_INSTANCE_PROMPT.to_owned(), StepKind::Objects),
                    (SELECT_OBJECTS_PROMPT.to_owned(), StepKind::ObjectsMulti),
                ],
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

    /// Family-specific initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: AddObjectsToBlockOperationV1,
        pub definitions: Vec<BlockDefinitionFactV1>,
        pub objects: Vec<BlockObjectFactV1>,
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

    /// Parsed interactive input variants accepted by [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        PickInstance(ObjectIdV1),
        SelectObjects(Vec<ObjectIdV1>),
        ConfirmSelection,
    }

    /// Placeholder service kind discriminator (AddObjectsToBlock resolves locally).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        UnexpectedKindControl,
    }

    /// Correlation header for service messages.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Empty family service request placeholder.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {}

    /// Versioned service request record.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Placeholder service result.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        NamedRefusal { error: ErrorV1 },
    }

    /// Versioned service reply record.
    #[derive(Clone, Debug, PartialEq, Eq)]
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

    /// Interactive prompt stage for `AddObjectsToBlock`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PromptStageV1 {
        PickBlockInstance,
        SelectObjects,
    }

    /// Family prompt snapshot returned while awaiting interactive input.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyPromptV1 {
        pub stage: PromptStageV1,
        pub prompt: String,
        pub picked_instance_id: Option<ObjectIdV1>,
        pub target_definition_id: Option<BlockDefinitionIdV1>,
        pub staged_object_ids: Vec<ObjectIdV1>,
    }

    /// Declared source-compatible session actions offered at a prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        PickInstance,
        SelectObjects,
        ConfirmSelection,
        Cancel,
    }

    /// Explicit no-change reason (never produced by `AddObjectsToBlock`; Cancel uses `Cancelled`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Document history-record intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// One object planned for inclusion into the target block definition,
    /// already transformed into definition space by `inverse(picked_transform)`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct AddedObjectPlanV1 {
        pub object_id: ObjectIdV1,
        pub expected_revision: u64,
        pub definition_space_geometry: BlockObjectGeometryFactV1,
    }

    /// Family-specific immutable execution plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        AddObjectsToBlock {
            target_definition_id: BlockDefinitionIdV1,
            picked_instance_id: ObjectIdV1,
            picked_transform: AffineMatrixV1,
            inverse_transform: AffineMatrixV1,
            additions: Vec<AddedObjectPlanV1>,
        },
    }

    /// Immutable versioned execution intent. Never claims host application.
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
        /// Validates schema version, identity, bounds, single-Undo intent,
        /// empty `consume_ids`, invertible transform, and addition invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "AddObjectsToBlock: unsupported PlanV1 schema_version {}; expected {}",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_correlation_identity(&self.correlation)?;
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "AddObjectsToBlock moves objects into definition space and must have empty consume_ids",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "AddObjectsToBlock plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }

            let operand_records = count_operand_records(&self.expected_operands, corr)?;
            let FamilyPlanV1::AddObjectsToBlock {
                target_definition_id,
                picked_instance_id,
                picked_transform,
                inverse_transform,
                additions,
            } = &self.family;

            if is_nil_id(target_definition_id) || is_nil_id(picked_instance_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Plan,
                    "AddObjectsToBlock plan requires non-nil definition and instance IDs",
                    false,
                ));
            }
            if additions.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::EmptySelection,
                    corr,
                    FamilyFieldV1::Additions,
                    "AddObjectsToBlock plan must contain at least one added object",
                    false,
                ));
            }
            if additions.len() > MAX_OUTPUT_INSTANCES {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Additions,
                    "AddObjectsToBlock plan exceeds output instance limit",
                    false,
                ));
            }

            let addition_records = count_addition_records(additions, corr)?;
            let total_records = checked_sum(
                &[operand_records, self.consume_ids.len(), addition_records],
                corr,
                FamilyFieldV1::Plan,
            )?;
            if total_records > MAX_TOTAL_RECORDS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "AddObjectsToBlock plan exceeds total record limit",
                    false,
                ));
            }

            validate_operands(&self.expected_operands, corr)?;
            validate_affine_with_inverse(picked_transform, corr, FamilyFieldV1::Transform)?;
            validate_affine_with_inverse(inverse_transform, corr, FamilyFieldV1::Transform)?;

            let mut seen_ids = BTreeSet::new();
            for addition in additions {
                if is_nil_id(&addition.object_id) || !seen_ids.insert(addition.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Additions,
                        "AddObjectsToBlock addition object IDs must be non-nil and unique",
                        false,
                    ));
                }
                if addition.object_id == *picked_instance_id {
                    return Err(make_error(
                        ErrorCodeV1::CannotAddPickedInstance,
                        corr,
                        FamilyFieldV1::Additions,
                        "cannot add the picked block instance to its own block definition",
                        false,
                    ));
                }
                validate_geometry_fact(&addition.definition_space_geometry, corr)?;
                if let BlockObjectGeometryFactV1::BlockInstance { definition_id, .. } =
                    &addition.definition_space_geometry
                {
                    if *definition_id == *target_definition_id {
                        return Err(make_error(
                            ErrorCodeV1::CyclicBlockNesting,
                            corr,
                            FamilyFieldV1::Additions,
                            "direct cyclic block nesting in plan additions",
                            false,
                        ));
                    }
                }
            }

            // expected_operands must start with picked_instance_id followed by the ordered addition IDs.
            let Some(first_op) = self.expected_operands.first() else {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands must include the picked instance and all additions",
                    false,
                ));
            };
            if first_op.object_id != *picked_instance_id {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands[0] must be the picked block instance",
                    false,
                ));
            }
            let rest_ops = self.expected_operands.get(1..).unwrap_or(&[]);
            if rest_ops.len() != additions.len()
                || rest_ops.iter().zip(additions.iter()).any(|(op, add)| {
                    op.object_id != add.object_id || op.revision != add.expected_revision
                })
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands tail must match additions in order and revision",
                    false,
                ));
            }

            Ok(())
        }

        /// Verifies optimistic preconditions against a live snapshot before host commit:
        /// document ID/revision, operand revisions, embedded link kind, invertible transform,
        /// and absence of direct/transitive nesting cycles.
        pub fn verify_preconditions(
            &self,
            live_document_id: [u8; 16],
            live_revision: u64,
            live_definitions: &[BlockDefinitionFactV1],
            live_objects: &[BlockObjectFactV1],
        ) -> Result<(), ErrorV1> {
            self.validate()?;
            let corr = Some(self.correlation);
            if is_nil_id(&live_document_id) || live_document_id != self.correlation.document_id {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "live document_id at acknowledgement does not match plan document_id",
                    false,
                ));
            }
            if live_revision != self.correlation.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "stale document revision {} at acknowledgement; plan requires {}",
                        live_revision, self.correlation.document_revision
                    ),
                    false,
                ));
            }

            let def_map = index_definitions(live_definitions, corr)?;
            let obj_map = index_objects(live_objects, corr)?;

            let FamilyPlanV1::AddObjectsToBlock {
                target_definition_id,
                picked_instance_id,
                additions,
                ..
            } = &self.family;

            let Some(picked_obj) = obj_map.get(picked_instance_id) else {
                return Err(make_error(
                    ErrorCodeV1::MissingObject,
                    corr,
                    FamilyFieldV1::PickedInstance,
                    "picked block instance is missing from live document",
                    false,
                ));
            };
            let Some(expected_picked_op) = self.expected_operands.first() else {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands is missing picked instance",
                    false,
                ));
            };
            if picked_obj.operand.revision != expected_picked_op.revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::PickedInstance,
                    "picked block instance revision changed before acknowledgement",
                    false,
                ));
            }
            let BlockObjectGeometryFactV1::BlockInstance {
                definition_id: live_def_id,
                transform: live_transform,
            } = &picked_obj.geometry
            else {
                return Err(make_error(
                    ErrorCodeV1::NotBlockInstance,
                    corr,
                    FamilyFieldV1::PickedInstance,
                    "picked object is no longer a block instance",
                    false,
                ));
            };
            if live_def_id != target_definition_id {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::PickedInstance,
                    "picked instance definition changed before acknowledgement",
                    false,
                ));
            }
            let Some(def) = def_map.get(target_definition_id) else {
                return Err(make_error(
                    ErrorCodeV1::MissingDefinition,
                    corr,
                    FamilyFieldV1::Definition,
                    "target block definition is missing from live document",
                    false,
                ));
            };
            if !def.link_kind.is_embedded_only() {
                return Err(make_error(
                    ErrorCodeV1::LinkedDefinitionRefused,
                    corr,
                    FamilyFieldV1::Definition,
                    "cannot add objects to a linked block definition",
                    false,
                ));
            }
            validate_affine_with_inverse(live_transform, corr, FamilyFieldV1::Transform)?;

            for addition in additions {
                let Some(live_obj) = obj_map.get(&addition.object_id) else {
                    return Err(make_error(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::Additions,
                        "selected object is missing from live document",
                        false,
                    ));
                };
                if live_obj.operand.revision != addition.expected_revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Additions,
                        "selected object revision changed before acknowledgement",
                        false,
                    ));
                }
                if live_obj.placement != ObjectPlacementV1::ModelSpace {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::Additions,
                        "selected object is no longer in model space",
                        false,
                    ));
                }
                if let BlockObjectGeometryFactV1::BlockInstance { definition_id, .. } =
                    &live_obj.geometry
                {
                    if definition_contains_transitive(
                        &def_map,
                        &obj_map,
                        *definition_id,
                        *target_definition_id,
                        corr,
                    )? {
                        return Err(make_error(
                            ErrorCodeV1::CyclicBlockNesting,
                            corr,
                            FamilyFieldV1::Additions,
                            "adding selected block instance would create a cyclic block nesting",
                            false,
                        ));
                    }
                }
            }

            Ok(())
        }
    }

    /// Typed error codes for structural, correlation, and block-command rejections.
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
        MissingObject,
        NotBlockInstance,
        MissingDefinition,
        LinkedDefinitionRefused,
        CannotAddPickedInstance,
        CyclicBlockNesting,
        SingularTransform,
        NonAffineTransform,
        InvalidAnalyticMaster,
        EmptySelection,
    }

    /// Field locator identifying which part of an envelope or state caused an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        Definitions,
        Definition,
        Objects,
        PickedInstance,
        Selection,
        Transform,
        Geometry,
        ServiceReply,
        Plan,
        Additions,
        ConsumeIds,
        HistoryIntent,
        Actions,
        Session,
    }

    /// Structured, versioned refusal or diagnostic error.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ErrorV1 {
        pub schema_version: u32,
        pub code: ErrorCodeV1,
        pub correlation: Option<CorrelationV1>,
        pub field: FamilyFieldV1,
        pub diagnostic: String,
        pub retryable: bool,
    }

    impl fmt::Display for ErrorV1 {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}", self.diagnostic)
        }
    }

    impl std::error::Error for ErrorV1 {}

    /// Typed transition outcome returned inside [`StepV1`].
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)] // V1 contract returns owned PlanV1 by value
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

    /// Versioned step returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    impl StepV1 {
        /// Validates the step envelope and any nested plan or error.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    "AddObjectsToBlock: unsupported step schema version",
                    false,
                ));
            }
            validate_correlation_identity(&self.correlation)?;
            match &self.outcome {
                StepOutcomeV1::Ready { plan } => {
                    if plan.correlation != self.correlation {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Correlation,
                            "plan correlation does not match step correlation",
                            false,
                        ));
                    }
                    plan.validate()
                }
                StepOutcomeV1::AwaitInput {
                    diagnostic,
                    actions,
                    ..
                } => {
                    if actions.len() > MAX_TOTAL_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Actions,
                            "actions exceed record limit",
                            false,
                        ));
                    }
                    if let Some(err) = diagnostic {
                        validate_error_envelope(err)?;
                    }
                    Ok(())
                }
                StepOutcomeV1::Refused { error, .. } => validate_error_envelope(error),
                StepOutcomeV1::AwaitService { .. } => Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    "AddObjectsToBlock never emits AwaitService",
                    false,
                )),
                StepOutcomeV1::NoChange { .. } | StepOutcomeV1::Cancelled => Ok(()),
            }
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    struct PickedSelection {
        picked_instance_id: ObjectIdV1,
        picked_revision: u64,
        target_definition_id: BlockDefinitionIdV1,
        picked_transform: AffineMatrixV1,
        inverse_transform: AffineMatrixV1,
        staged_object_ids: Vec<ObjectIdV1>,
    }

    #[derive(Clone, Debug, PartialEq)]
    enum StageV1 {
        PickBlockInstance,
        SelectObjects(Box<PickedSelection>),
        Closed,
    }

    /// Offline V1 state machine for `AddObjectsToBlock`.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        definitions: BTreeMap<BlockDefinitionIdV1, BlockDefinitionFactV1>,
        objects: BTreeMap<ObjectIdV1, BlockObjectFactV1>,
        stage: StageV1,
    }

    impl Session {
        /// Validates the complete initial snapshot and begins an `AddObjectsToBlock` session.
        ///
        /// When `input.operands` is empty, begins at [`PromptStageV1::PickBlockInstance`].
        /// When `input.operands` carries one preselected object, validates it as the target
        /// block instance and either advances to [`PromptStageV1::SelectObjects`] or refuses
        /// cleanly without emitting a plan or Undo intent.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "AddObjectsToBlock: unsupported input schema_version {} (expected {})",
                        input.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if let Some(frame) = &input.frame {
                if !frame.is_finite() {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Frame,
                        "AddObjectsToBlock: input frame contains non-finite values",
                        false,
                    ));
                }
            }
            validate_operands(&input.operands, corr)?;
            let def_map = index_definitions(&input.family.definitions, corr)?;
            let obj_map = index_objects(&input.family.objects, corr)?;

            let mut total_records = count_operand_records(&input.operands, corr)?;
            for def in &input.family.definitions {
                total_records = checked_sum(
                    &[total_records, 1, def.member_ids.len()],
                    corr,
                    FamilyFieldV1::Definitions,
                )?;
            }
            for obj in &input.family.objects {
                let geom_records = geometry_record_count(&obj.geometry, corr)?;
                total_records = checked_sum(
                    &[total_records, 1, geom_records],
                    corr,
                    FamilyFieldV1::Objects,
                )?;
            }
            if total_records > MAX_TOTAL_RECORDS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "AddObjectsToBlock: initial snapshot exceeds record limit",
                    false,
                ));
            }

            validate_correlation_identity(&input.correlation)?;
            if input.correlation.request_id != 1 {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "AddObjectsToBlock: begin requires request_id 1 (got {})",
                        input.correlation.request_id
                    ),
                    false,
                ));
            }

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                definitions: def_map,
                objects: obj_map,
                stage: StageV1::PickBlockInstance,
            };

            if input.operands.is_empty() {
                let step = StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt: session.current_prompt(),
                        diagnostic: None,
                        actions: vec![ActionV1::PickInstance, ActionV1::Cancel],
                    },
                };
                return Ok((session, step));
            }

            if input.operands.len() > 1 {
                let error = make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Operands,
                    "AddObjectsToBlock: preselect at most one block instance",
                    false,
                );
                session.stage = StageV1::Closed;
                let step = StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome: StepOutcomeV1::Refused {
                        error,
                        terminal: true,
                    },
                };
                return Ok((session, step));
            }

            let Some(preselected) = input.operands.first() else {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "AddObjectsToBlock: missing preselected operand",
                    false,
                ));
            };
            match session.resolve_picked_instance(preselected.object_id, input.correlation) {
                Ok((
                    picked_instance_id,
                    picked_revision,
                    target_definition_id,
                    picked_transform,
                    inverse_transform,
                )) => {
                    session.stage = StageV1::SelectObjects(Box::new(PickedSelection {
                        picked_instance_id,
                        picked_revision,
                        target_definition_id,
                        picked_transform,
                        inverse_transform,
                        staged_object_ids: Vec::new(),
                    }));
                    let step = StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: input.correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: session.current_prompt(),
                            diagnostic: None,
                            actions: vec![
                                ActionV1::SelectObjects,
                                ActionV1::ConfirmSelection,
                                ActionV1::Cancel,
                            ],
                        },
                    };
                    Ok((session, step))
                }
                Err(error) => {
                    session.stage = StageV1::Closed;
                    let step = StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: input.correlation,
                        outcome: StepOutcomeV1::Refused {
                            error,
                            terminal: true,
                        },
                    };
                    Ok((session, step))
                }
            }
        }

        /// True once the session has finished (`Ready`, `Cancelled`, or terminal `Refused`).
        pub fn is_closed(&self) -> bool {
            matches!(self.stage, StageV1::Closed)
        }

        /// Last accepted event correlation `request_id`.
        pub fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Current prompt stage, or `None` when closed.
        pub fn prompt_stage(&self) -> Option<PromptStageV1> {
            match &self.stage {
                StageV1::PickBlockInstance => Some(PromptStageV1::PickBlockInstance),
                StageV1::SelectObjects { .. } => Some(PromptStageV1::SelectObjects),
                StageV1::Closed => None,
            }
        }

        /// Advances the session by one versioned event.
        ///
        /// On `Err`, neither session state nor the request watermark changes.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            if matches!(self.stage, StageV1::Closed) {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    corr,
                    FamilyFieldV1::Session,
                    "AddObjectsToBlock: session is already complete",
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    "AddObjectsToBlock: unsupported event schema_version",
                    false,
                ));
            }
            validate_event_bounds(&event)?;
            self.admit_correlation(&event.correlation)?;

            let mut next = self.clone();
            next.last_request_id = event.correlation.request_id;
            let outcome = match event.value {
                EventValueV1::Parsed(parsed) => next.feed_parsed(parsed, event.correlation)?,
                EventValueV1::ServiceReply(_) => {
                    return Err(make_error(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "AddObjectsToBlock: no service request is pending",
                        false,
                    ));
                }
            };

            if matches!(
                outcome,
                StepOutcomeV1::Ready { .. }
                    | StepOutcomeV1::NoChange { .. }
                    | StepOutcomeV1::Cancelled
                    | StepOutcomeV1::Refused { terminal: true, .. }
            ) {
                next.stage = StageV1::Closed;
            }

            *self = next;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: event.correlation,
                outcome,
            })
        }

        fn current_prompt(&self) -> FamilyPromptV1 {
            match &self.stage {
                StageV1::PickBlockInstance | StageV1::Closed => FamilyPromptV1 {
                    stage: PromptStageV1::PickBlockInstance,
                    prompt: PICK_INSTANCE_PROMPT.to_owned(),
                    picked_instance_id: None,
                    target_definition_id: None,
                    staged_object_ids: Vec::new(),
                },
                StageV1::SelectObjects(sel) => FamilyPromptV1 {
                    stage: PromptStageV1::SelectObjects,
                    prompt: SELECT_OBJECTS_PROMPT.to_owned(),
                    picked_instance_id: Some(sel.picked_instance_id),
                    target_definition_id: Some(sel.target_definition_id),
                    staged_object_ids: sel.staged_object_ids.clone(),
                },
            }
        }

        fn current_actions(&self) -> Vec<ActionV1> {
            match &self.stage {
                StageV1::PickBlockInstance => vec![ActionV1::PickInstance, ActionV1::Cancel],
                StageV1::SelectObjects { .. } => vec![
                    ActionV1::SelectObjects,
                    ActionV1::ConfirmSelection,
                    ActionV1::Cancel,
                ],
                StageV1::Closed => Vec::new(),
            }
        }

        fn admit_correlation(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            validate_correlation_identity(correlation)?;
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "AddObjectsToBlock: event session_id or document_id does not match session",
                    false,
                ));
            }
            if correlation.document_revision != self.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "AddObjectsToBlock: document revision is stale",
                    false,
                ));
            }
            if correlation.request_id == self.last_request_id {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "AddObjectsToBlock: duplicate request_id",
                    false,
                ));
            }
            if self
                .last_request_id
                .checked_add(1)
                .is_none_or(|expected| expected != correlation.request_id)
            {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "AddObjectsToBlock: request_id must be consecutive",
                    false,
                ));
            }
            Ok(())
        }

        fn resolve_picked_instance(
            &self,
            instance_id: ObjectIdV1,
            correlation: CorrelationV1,
        ) -> Result<
            (
                ObjectIdV1,
                u64,
                BlockDefinitionIdV1,
                AffineMatrixV1,
                AffineMatrixV1,
            ),
            ErrorV1,
        > {
            let corr = Some(correlation);
            if is_nil_id(&instance_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::PickedInstance,
                    "AddObjectsToBlock: picked instance ID must not be nil",
                    false,
                ));
            }
            let Some(obj) = self.objects.get(&instance_id) else {
                return Err(make_error(
                    ErrorCodeV1::MissingObject,
                    corr,
                    FamilyFieldV1::PickedInstance,
                    "AddObjectsToBlock: picked block instance does not exist",
                    false,
                ));
            };
            if obj.placement != ObjectPlacementV1::ModelSpace {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::PickedInstance,
                    "AddObjectsToBlock: picked instance must be in model space",
                    false,
                ));
            }
            let BlockObjectGeometryFactV1::BlockInstance {
                definition_id,
                transform,
            } = &obj.geometry
            else {
                return Err(make_error(
                    ErrorCodeV1::NotBlockInstance,
                    corr,
                    FamilyFieldV1::PickedInstance,
                    "AddObjectsToBlock: picked object is not a block instance",
                    false,
                ));
            };
            let Some(def) = self.definitions.get(definition_id) else {
                return Err(make_error(
                    ErrorCodeV1::MissingDefinition,
                    corr,
                    FamilyFieldV1::Definition,
                    "AddObjectsToBlock: target block definition does not exist",
                    false,
                ));
            };
            if !def.link_kind.is_embedded_only() {
                return Err(make_error(
                    ErrorCodeV1::LinkedDefinitionRefused,
                    corr,
                    FamilyFieldV1::Definition,
                    format!(
                        "AddObjectsToBlock: cannot add objects to linked block definition {:?}",
                        def.name
                    ),
                    false,
                ));
            }
            let inv = validate_affine_with_inverse(transform, corr, FamilyFieldV1::Transform)?;
            Ok((
                instance_id,
                obj.operand.revision,
                *definition_id,
                *transform,
                inv,
            ))
        }

        fn retry_diagnostic(
            &self,
            code: ErrorCodeV1,
            correlation: CorrelationV1,
            field: FamilyFieldV1,
            diagnostic: impl Into<String>,
        ) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: self.current_prompt(),
                diagnostic: Some(make_error(code, Some(correlation), field, diagnostic, true)),
                actions: self.current_actions(),
            }
        }

        fn feed_parsed(
            &mut self,
            input: ParsedInputV1,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match &self.stage {
                StageV1::PickBlockInstance => match input {
                    ParsedInputV1::Cancel | ParsedInputV1::Enter => Ok(StepOutcomeV1::Cancelled),
                    ParsedInputV1::PickInstance(id) => self.handle_pick_instance(id, correlation),
                    ParsedInputV1::Select(operands) => {
                        if operands.is_empty() {
                            return Ok(StepOutcomeV1::Cancelled);
                        }
                        if operands.len() > 1 {
                            return Ok(self.retry_diagnostic(
                                ErrorCodeV1::UnsupportedRoute,
                                correlation,
                                FamilyFieldV1::Selection,
                                "AddObjectsToBlock: pick exactly one block instance",
                            ));
                        }
                        let Some(first) = operands.first() else {
                            return Ok(StepOutcomeV1::Cancelled);
                        };
                        self.handle_pick_instance(first.object_id, correlation)
                    }
                    ParsedInputV1::SelectObjects(_) | ParsedInputV1::ConfirmSelection => Ok(self
                        .retry_diagnostic(
                            ErrorCodeV1::UnsupportedRoute,
                            correlation,
                            FamilyFieldV1::Selection,
                            "AddObjectsToBlock: pick a block instance first",
                        )),
                    ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Text(_) => {
                        Ok(self.retry_diagnostic(
                            ErrorCodeV1::UnsupportedRoute,
                            correlation,
                            FamilyFieldV1::Selection,
                            "AddObjectsToBlock: pick a block instance",
                        ))
                    }
                },
                StageV1::SelectObjects { .. } => match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    ParsedInputV1::Enter => self.handle_enter_at_select(correlation),
                    ParsedInputV1::ConfirmSelection => self.handle_confirm_select(correlation),
                    ParsedInputV1::SelectObjects(ids) => {
                        self.handle_stage_objects(&ids, correlation)
                    }
                    ParsedInputV1::Select(operands) => {
                        let ids: Vec<ObjectIdV1> = operands.iter().map(|op| op.object_id).collect();
                        self.handle_stage_objects(&ids, correlation)
                    }
                    ParsedInputV1::PickInstance(_) => Ok(self.retry_diagnostic(
                        ErrorCodeV1::UnsupportedRoute,
                        correlation,
                        FamilyFieldV1::Selection,
                        "AddObjectsToBlock: target block instance is already picked",
                    )),
                    ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Text(_) => {
                        Ok(self.retry_diagnostic(
                            ErrorCodeV1::UnsupportedRoute,
                            correlation,
                            FamilyFieldV1::Selection,
                            "AddObjectsToBlock: select model objects to add",
                        ))
                    }
                },
                StageV1::Closed => Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "AddObjectsToBlock: session is already complete",
                    false,
                )),
            }
        }

        fn handle_pick_instance(
            &mut self,
            instance_id: ObjectIdV1,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match self.resolve_picked_instance(instance_id, correlation) {
                Ok((
                    picked_instance_id,
                    picked_revision,
                    target_definition_id,
                    picked_transform,
                    inverse_transform,
                )) => {
                    self.stage = StageV1::SelectObjects(Box::new(PickedSelection {
                        picked_instance_id,
                        picked_revision,
                        target_definition_id,
                        picked_transform,
                        inverse_transform,
                        staged_object_ids: Vec::new(),
                    }));
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: self.current_prompt(),
                        diagnostic: None,
                        actions: self.current_actions(),
                    })
                }
                Err(error) => Ok(StepOutcomeV1::Refused {
                    error,
                    terminal: true,
                }),
            }
        }

        fn handle_stage_objects(
            &mut self,
            ids: &[ObjectIdV1],
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if ids.is_empty() {
                return Ok(self.retry_diagnostic(
                    ErrorCodeV1::EmptySelection,
                    correlation,
                    FamilyFieldV1::Selection,
                    "AddObjectsToBlock: select at least one model object",
                ));
            }
            let StageV1::SelectObjects(sel) = &self.stage else {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "AddObjectsToBlock: session is not selecting objects",
                    false,
                ));
            };

            let picked_id = sel.picked_instance_id;
            let target_def = sel.target_definition_id;
            let mut next_staged = sel.staged_object_ids.clone();
            let mut seen: BTreeSet<ObjectIdV1> = next_staged.iter().copied().collect();

            for &id in ids {
                if is_nil_id(&id) {
                    return Ok(StepOutcomeV1::Refused {
                        error: make_error(
                            ErrorCodeV1::InvalidIdentity,
                            Some(correlation),
                            FamilyFieldV1::Selection,
                            "AddObjectsToBlock: selected object ID must not be nil",
                            false,
                        ),
                        terminal: true,
                    });
                }
                if !seen.insert(id) {
                    continue;
                }
                if let Err(error) =
                    self.validate_candidate_object(id, picked_id, target_def, correlation)
                {
                    return Ok(StepOutcomeV1::Refused {
                        error,
                        terminal: true,
                    });
                }
                if next_staged.len() >= MAX_OUTPUT_INSTANCES {
                    return Err(make_error(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Selection,
                        "AddObjectsToBlock: staged selection exceeds output limit",
                        false,
                    ));
                }
                next_staged.push(id);
            }

            if let StageV1::SelectObjects(sel) = &mut self.stage {
                sel.staged_object_ids = next_staged;
            }
            Ok(StepOutcomeV1::AwaitInput {
                prompt: self.current_prompt(),
                diagnostic: None,
                actions: self.current_actions(),
            })
        }

        fn validate_candidate_object(
            &self,
            object_id: ObjectIdV1,
            picked_instance_id: ObjectIdV1,
            target_definition_id: BlockDefinitionIdV1,
            correlation: CorrelationV1,
        ) -> Result<(), ErrorV1> {
            let corr = Some(correlation);
            if object_id == picked_instance_id {
                return Err(make_error(
                    ErrorCodeV1::CannotAddPickedInstance,
                    corr,
                    FamilyFieldV1::Selection,
                    "AddObjectsToBlock: cannot add the picked block instance to its own block",
                    false,
                ));
            }
            let Some(obj) = self.objects.get(&object_id) else {
                return Err(make_error(
                    ErrorCodeV1::MissingObject,
                    corr,
                    FamilyFieldV1::Selection,
                    "AddObjectsToBlock: selected object does not exist",
                    false,
                ));
            };
            if obj.placement != ObjectPlacementV1::ModelSpace {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Selection,
                    "AddObjectsToBlock: selected object must be in model space",
                    false,
                ));
            }
            validate_geometry_fact(&obj.geometry, corr)?;
            if let BlockObjectGeometryFactV1::BlockInstance { definition_id, .. } = &obj.geometry {
                if definition_contains_transitive(
                    &self.definitions,
                    &self.objects,
                    *definition_id,
                    target_definition_id,
                    corr,
                )? {
                    return Err(make_error(
                        ErrorCodeV1::CyclicBlockNesting,
                        corr,
                        FamilyFieldV1::Selection,
                        "AddObjectsToBlock: adding this block instance would create a cyclic block nesting",
                        false,
                    ));
                }
            }
            Ok(())
        }

        fn handle_enter_at_select(
            &mut self,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let is_empty = match &self.stage {
                StageV1::SelectObjects(sel) => sel.staged_object_ids.is_empty(),
                _ => true,
            };
            if is_empty {
                return Ok(StepOutcomeV1::Cancelled);
            }
            self.handle_confirm_select(correlation)
        }

        fn handle_confirm_select(
            &mut self,
            correlation: CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let StageV1::SelectObjects(sel) = &self.stage else {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "AddObjectsToBlock: session is not selecting objects",
                    false,
                ));
            };
            let picked_instance_id = &sel.picked_instance_id;
            let picked_revision = &sel.picked_revision;
            let target_definition_id = &sel.target_definition_id;
            let picked_transform = &sel.picked_transform;
            let inverse_transform = &sel.inverse_transform;
            let staged_object_ids = &sel.staged_object_ids;

            if staged_object_ids.is_empty() {
                return Ok(self.retry_diagnostic(
                    ErrorCodeV1::EmptySelection,
                    correlation,
                    FamilyFieldV1::Selection,
                    "AddObjectsToBlock: select at least one model object before confirming",
                ));
            }

            let corr = Some(correlation);
            let mut expected_operands = Vec::with_capacity(1 + staged_object_ids.len());
            expected_operands.push(OperandRefV1 {
                object_id: *picked_instance_id,
                revision: *picked_revision,
                component: None,
            });
            let mut additions = Vec::with_capacity(staged_object_ids.len());

            for &obj_id in staged_object_ids {
                let Some(obj) = self.objects.get(&obj_id) else {
                    return Err(make_error(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::Selection,
                        "AddObjectsToBlock: staged object vanished",
                        false,
                    ));
                };
                let transformed = transform_geometry_fact(&obj.geometry, inverse_transform, corr)?;
                expected_operands.push(OperandRefV1 {
                    object_id: obj_id,
                    revision: obj.operand.revision,
                    component: None,
                });
                additions.push(AddedObjectPlanV1 {
                    object_id: obj_id,
                    expected_revision: obj.operand.revision,
                    definition_space_geometry: transformed,
                });
            }

            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                expected_operands,
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::AddObjectsToBlock {
                    target_definition_id: *target_definition_id,
                    picked_instance_id: *picked_instance_id,
                    picked_transform: *picked_transform,
                    inverse_transform: *inverse_transform,
                    additions,
                },
            };
            plan.validate()?;
            Ok(StepOutcomeV1::Ready { plan })
        }
    }

    // -- Pure math & validation helpers (zero panics / zero indexing) --------

    const fn is_nil_id(id: &[u8; 16]) -> bool {
        let [b0, b1, b2, b3, b4, b5, b6, b7, b8, b9, b10, b11, b12, b13, b14, b15] = *id;
        (b0 | b1 | b2 | b3 | b4 | b5 | b6 | b7 | b8 | b9 | b10 | b11 | b12 | b13 | b14 | b15) == 0
    }

    fn is_finite_point(p: Point3) -> bool {
        let [x, y, z] = p;
        x.is_finite() && y.is_finite() && z.is_finite()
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

    /// Validates that a 4x4 row-major affine matrix is finite, affine, and invertible,
    /// returning its exact inverse matrix.
    pub fn validate_affine_with_inverse(
        m: &AffineMatrixV1,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<AffineMatrixV1, ErrorV1> {
        if !m.iter().all(|v| v.is_finite()) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "AddObjectsToBlock: transform contains non-finite values",
                false,
            ));
        }
        let [a00, a01, a02, tx, a10, a11, a12, ty, a20, a21, a22, tz, b0, b1, b2, b3] = *m;
        if b0 != 0.0 || b1 != 0.0 || b2 != 0.0 || b3 != 1.0 {
            return Err(make_error(
                ErrorCodeV1::NonAffineTransform,
                corr,
                field,
                "AddObjectsToBlock: transform bottom row must be [0, 0, 0, 1]",
                false,
            ));
        }

        let c00 = a11 * a22 - a12 * a21;
        let c01 = a21 * a02 - a22 * a01;
        let c02 = a01 * a12 - a02 * a11;
        let det = a00 * c00 + a01 * (a12 * a20 - a10 * a22) + a02 * (a10 * a21 - a11 * a20);
        if !det.is_finite() {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "AddObjectsToBlock: transform determinant overflowed",
                false,
            ));
        }
        if det.abs() < SINGULAR_DET_THRESHOLD {
            return Err(make_error(
                ErrorCodeV1::SingularTransform,
                corr,
                field,
                "AddObjectsToBlock: instance transform is singular",
                false,
            ));
        }

        let r0 = (a00 * a00 + a01 * a01 + a02 * a02).sqrt();
        let r1 = (a10 * a10 + a11 * a11 + a12 * a12).sqrt();
        let r2 = (a20 * a20 + a21 * a21 + a22 * a22).sqrt();
        let scale = r0 * r1 * r2;
        if scale.is_finite() && scale > 0.0 && det.abs() <= RELATIVE_SINGULAR_RATIO * scale {
            return Err(make_error(
                ErrorCodeV1::SingularTransform,
                corr,
                field,
                "AddObjectsToBlock: instance transform is numerically singular",
                false,
            ));
        }

        let i00 = c00 / det;
        let i01 = c01 / det;
        let i02 = c02 / det;
        let i10 = (a12 * a20 - a10 * a22) / det;
        let i11 = (a22 * a00 - a20 * a02) / det;
        let i12 = (a02 * a10 - a00 * a12) / det;
        let i20 = (a10 * a21 - a11 * a20) / det;
        let i21 = (a20 * a01 - a21 * a00) / det;
        let i22 = (a00 * a11 - a01 * a10) / det;

        let itx = -(i00 * tx + i01 * ty + i02 * tz);
        let ity = -(i10 * tx + i11 * ty + i12 * tz);
        let itz = -(i20 * tx + i21 * ty + i22 * tz);

        let inv = [
            i00, i01, i02, itx, //
            i10, i11, i12, ity, //
            i20, i21, i22, itz, //
            0.0, 0.0, 0.0, 1.0,
        ];
        if !inv.iter().all(|v| v.is_finite()) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "AddObjectsToBlock: inverse transform overflowed to non-finite",
                false,
            ));
        }
        Ok(inv)
    }

    /// Composes two row-major 4x4 affine matrices (`lhs * rhs`).
    pub fn compose_affine_v1(
        lhs: &AffineMatrixV1,
        rhs: &AffineMatrixV1,
        corr: Option<CorrelationV1>,
    ) -> Result<AffineMatrixV1, ErrorV1> {
        validate_affine_finite(lhs, corr, FamilyFieldV1::Transform)?;
        validate_affine_finite(rhs, corr, FamilyFieldV1::Transform)?;
        let [l00, l01, l02, ltx, l10, l11, l12, lty, l20, l21, l22, ltz, _, _, _, _] = *lhs;
        let [r00, r01, r02, rtx, r10, r11, r12, rty, r20, r21, r22, rtz, _, _, _, _] = *rhs;

        let out = [
            l00 * r00 + l01 * r10 + l02 * r20,
            l00 * r01 + l01 * r11 + l02 * r21,
            l00 * r02 + l01 * r12 + l02 * r22,
            l00 * rtx + l01 * rty + l02 * rtz + ltx,
            l10 * r00 + l11 * r10 + l12 * r20,
            l10 * r01 + l11 * r11 + l12 * r21,
            l10 * r02 + l11 * r12 + l12 * r22,
            l10 * rtx + l11 * rty + l12 * rtz + lty,
            l20 * r00 + l21 * r10 + l22 * r20,
            l20 * r01 + l21 * r11 + l22 * r21,
            l20 * r02 + l21 * r12 + l22 * r22,
            l20 * rtx + l21 * rty + l22 * rtz + ltz,
            0.0,
            0.0,
            0.0,
            1.0,
        ];
        if !out.iter().all(|v| v.is_finite()) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                FamilyFieldV1::Transform,
                "AddObjectsToBlock: composed transform overflowed",
                false,
            ));
        }
        Ok(out)
    }

    /// Applies a row-major 4x4 affine matrix to a 3D point.
    pub fn transform_point_v1(
        m: &AffineMatrixV1,
        p: Point3,
        corr: Option<CorrelationV1>,
    ) -> Result<Point3, ErrorV1> {
        validate_affine_finite(m, corr, FamilyFieldV1::Transform)?;
        if !is_finite_point(p) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                FamilyFieldV1::Geometry,
                "AddObjectsToBlock: point contains non-finite coordinates",
                false,
            ));
        }
        let [a00, a01, a02, tx, a10, a11, a12, ty, a20, a21, a22, tz, _, _, _, _] = *m;
        let [x, y, z] = p;
        let out = [
            a00 * x + a01 * y + a02 * z + tx,
            a10 * x + a11 * y + a12 * z + ty,
            a20 * x + a21 * y + a22 * z + tz,
        ];
        if !is_finite_point(out) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                FamilyFieldV1::Geometry,
                "AddObjectsToBlock: transformed point overflowed",
                false,
            ));
        }
        Ok(out)
    }

    fn validate_affine_finite(
        m: &AffineMatrixV1,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if !m.iter().all(|v| v.is_finite()) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "AddObjectsToBlock: transform contains non-finite values",
                false,
            ));
        }
        let [_, _, _, _, _, _, _, _, _, _, _, _, b0, b1, b2, b3] = *m;
        if b0 != 0.0 || b1 != 0.0 || b2 != 0.0 || b3 != 1.0 {
            return Err(make_error(
                ErrorCodeV1::NonAffineTransform,
                corr,
                field,
                "AddObjectsToBlock: transform bottom row must be [0, 0, 0, 1]",
                false,
            ));
        }
        Ok(())
    }

    fn validate_geometry_fact(
        geom: &BlockObjectGeometryFactV1,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match geom {
            BlockObjectGeometryFactV1::Point(p) => {
                if !is_finite_point(*p) {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Geometry,
                        "AddObjectsToBlock: point is non-finite",
                        false,
                    ));
                }
            }
            BlockObjectGeometryFactV1::Polyline(pts) => {
                if pts.is_empty() || pts.iter().any(|p| !is_finite_point(*p)) {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Geometry,
                        "AddObjectsToBlock: polyline must be non-empty and finite",
                        false,
                    ));
                }
            }
            BlockObjectGeometryFactV1::BlockInstance {
                definition_id,
                transform,
            } => {
                if is_nil_id(definition_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Definition,
                        "AddObjectsToBlock: nested instance definition_id must not be nil",
                        false,
                    ));
                }
                validate_affine_finite(transform, corr, FamilyFieldV1::Transform)?;
            }
            BlockObjectGeometryFactV1::Analytic(master) => {
                if !master.recipe_valid || !master.parameters.iter().all(|v| v.is_finite()) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidAnalyticMaster,
                        corr,
                        FamilyFieldV1::Geometry,
                        "AddObjectsToBlock: analytic master requires valid recipe and finite parameters",
                        false,
                    ));
                }
                validate_affine_finite(&master.transform, corr, FamilyFieldV1::Transform)?;
            }
        }
        Ok(())
    }

    fn transform_geometry_fact(
        geom: &BlockObjectGeometryFactV1,
        xform: &AffineMatrixV1,
        corr: Option<CorrelationV1>,
    ) -> Result<BlockObjectGeometryFactV1, ErrorV1> {
        match geom {
            BlockObjectGeometryFactV1::Point(p) => Ok(BlockObjectGeometryFactV1::Point(
                transform_point_v1(xform, *p, corr)?,
            )),
            BlockObjectGeometryFactV1::Polyline(pts) => {
                let mut out = Vec::with_capacity(pts.len());
                for &p in pts {
                    out.push(transform_point_v1(xform, p, corr)?);
                }
                Ok(BlockObjectGeometryFactV1::Polyline(out))
            }
            BlockObjectGeometryFactV1::BlockInstance {
                definition_id,
                transform,
            } => Ok(BlockObjectGeometryFactV1::BlockInstance {
                definition_id: *definition_id,
                transform: compose_affine_v1(xform, transform, corr)?,
            }),
            BlockObjectGeometryFactV1::Analytic(master) => {
                if !master.recipe_valid || !master.parameters.iter().all(|v| v.is_finite()) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidAnalyticMaster,
                        corr,
                        FamilyFieldV1::Geometry,
                        "AddObjectsToBlock: analytic master requires valid recipe and finite parameters",
                        false,
                    ));
                }
                Ok(BlockObjectGeometryFactV1::Analytic(AnalyticMasterFactV1 {
                    kind: master.kind,
                    recipe_id: master.recipe_id,
                    recipe_valid: master.recipe_valid,
                    parameters: master.parameters,
                    transform: compose_affine_v1(xform, &master.transform, corr)?,
                }))
            }
        }
    }

    fn index_definitions(
        defs: &[BlockDefinitionFactV1],
        corr: Option<CorrelationV1>,
    ) -> Result<BTreeMap<BlockDefinitionIdV1, BlockDefinitionFactV1>, ErrorV1> {
        let mut map = BTreeMap::new();
        let mut payload_bytes = 0usize;
        for def in defs {
            if is_nil_id(&def.id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Definitions,
                    "AddObjectsToBlock: definition ID must not be nil",
                    false,
                ));
            }
            if def.name.len() > MAX_TEXT_FIELD_BYTES {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Definitions,
                    "AddObjectsToBlock: definition name exceeds text limit",
                    false,
                ));
            }
            payload_bytes = payload_bytes
                .checked_add(def.name.len())
                .filter(|n| *n <= MAX_AGGREGATE_PAYLOAD_BYTES)
                .ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Definitions,
                        "AddObjectsToBlock: aggregate text exceeds payload limit",
                        false,
                    )
                })?;
            if !is_finite_point(def.base_point) {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::Definitions,
                    "AddObjectsToBlock: definition base_point is non-finite",
                    false,
                ));
            }
            for member_id in &def.member_ids {
                if is_nil_id(member_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Definitions,
                        "AddObjectsToBlock: definition member ID must not be nil",
                        false,
                    ));
                }
            }
            if map.insert(def.id, def.clone()).is_some() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Definitions,
                    "AddObjectsToBlock: duplicate definition ID in snapshot",
                    false,
                ));
            }
        }
        Ok(map)
    }

    fn index_objects(
        objs: &[BlockObjectFactV1],
        corr: Option<CorrelationV1>,
    ) -> Result<BTreeMap<ObjectIdV1, BlockObjectFactV1>, ErrorV1> {
        let mut map = BTreeMap::new();
        for obj in objs {
            validate_operand(&obj.operand, corr)?;
            if let ObjectPlacementV1::DefinitionMember(def_id) = obj.placement {
                if is_nil_id(&def_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Objects,
                        "AddObjectsToBlock: definition member parent ID must not be nil",
                        false,
                    ));
                }
            }
            validate_geometry_fact(&obj.geometry, corr)?;
            if map.insert(obj.operand.object_id, obj.clone()).is_some() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Objects,
                    "AddObjectsToBlock: duplicate object ID in snapshot",
                    false,
                ));
            }
        }
        Ok(map)
    }

    fn definition_contains_transitive(
        definitions: &BTreeMap<BlockDefinitionIdV1, BlockDefinitionFactV1>,
        objects: &BTreeMap<ObjectIdV1, BlockObjectFactV1>,
        root_def: BlockDefinitionIdV1,
        target_def: BlockDefinitionIdV1,
        corr: Option<CorrelationV1>,
    ) -> Result<bool, ErrorV1> {
        if root_def == target_def {
            return Ok(true);
        }
        let mut visited = BTreeSet::new();
        let mut stack = vec![(root_def, 0usize)];
        while let Some((current_def, depth)) = stack.pop() {
            if depth > MAX_NESTING_DEPTH {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Definition,
                    "AddObjectsToBlock: block nesting depth exceeds limit",
                    false,
                ));
            }
            if !visited.insert(current_def) {
                continue;
            }
            let Some(def) = definitions.get(&current_def) else {
                continue;
            };
            for member_id in &def.member_ids {
                if let Some(member) = objects.get(member_id) {
                    if let BlockObjectGeometryFactV1::BlockInstance { definition_id, .. } =
                        &member.geometry
                    {
                        if *definition_id == target_def {
                            return Ok(true);
                        }
                        if !visited.contains(definition_id) {
                            stack.push((*definition_id, depth + 1));
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    fn validate_correlation_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || is_nil_id(&correlation.document_id)
        {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::Correlation,
                "AddObjectsToBlock: correlation requires nonzero session_id, nonzero request_id, and non-nil document_id",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(
        operand: &OperandRefV1,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if is_nil_id(&operand.object_id) {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                corr,
                FamilyFieldV1::Operands,
                "AddObjectsToBlock: operand object_id must not be nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if is_nil_id(&component.owner_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "AddObjectsToBlock: component owner_id must not be nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let _ = count_operand_records(operands, corr)?;
        for op in operands {
            validate_operand(op, corr)?;
        }
        Ok(())
    }

    fn count_operand_records(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut records = 0usize;
        for op in operands {
            records = checked_sum(&[records, 1], corr, FamilyFieldV1::Operands)?;
            if op.component.is_some() {
                records = checked_sum(&[records, 1], corr, FamilyFieldV1::Operands)?;
            }
        }
        if records > MAX_TOTAL_RECORDS {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::Operands,
                "AddObjectsToBlock: operand records exceed limit",
                false,
            ));
        }
        Ok(records)
    }

    fn geometry_record_count(
        geom: &BlockObjectGeometryFactV1,
        corr: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        match geom {
            BlockObjectGeometryFactV1::Point(_)
            | BlockObjectGeometryFactV1::BlockInstance { .. }
            | BlockObjectGeometryFactV1::Analytic(_) => Ok(1),
            BlockObjectGeometryFactV1::Polyline(pts) => {
                if pts.len() > MAX_TOTAL_RECORDS {
                    return Err(make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Geometry,
                        "AddObjectsToBlock: polyline exceeds record limit",
                        false,
                    ));
                }
                Ok(pts.len())
            }
        }
    }

    fn count_addition_records(
        additions: &[AddedObjectPlanV1],
        corr: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut total = 0usize;
        for addition in additions {
            let geom = geometry_record_count(&addition.definition_space_geometry, corr)?;
            total = checked_sum(&[total, 1, geom], corr, FamilyFieldV1::Additions)?;
        }
        Ok(total)
    }

    fn checked_sum(
        terms: &[usize],
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<usize, ErrorV1> {
        let mut acc = 0usize;
        for &term in terms {
            acc = acc.checked_add(term).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    field,
                    "AddObjectsToBlock: record count overflow",
                    false,
                )
            })?;
        }
        Ok(acc)
    }

    fn validate_error_envelope(error: &ErrorV1) -> Result<(), ErrorV1> {
        if error.schema_version != SCHEMA_VERSION_V1 {
            return Err(make_error(
                ErrorCodeV1::UnsupportedVersion,
                error.correlation,
                FamilyFieldV1::SchemaVersion,
                "AddObjectsToBlock: unsupported error schema version",
                false,
            ));
        }
        if error.diagnostic.len() > MAX_TEXT_FIELD_BYTES {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                error.correlation,
                FamilyFieldV1::Session,
                "AddObjectsToBlock: error diagnostic exceeds text limit",
                false,
            ));
        }
        if let Some(corr) = &error.correlation {
            validate_correlation_identity(corr)?;
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let corr = Some(event.correlation);
        match &event.value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Text(text) => {
                    if text.len() > MAX_TEXT_FIELD_BYTES {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Selection,
                            "AddObjectsToBlock: text exceeds limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Point(p) => {
                    if !is_finite_point(*p) {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::Geometry,
                            "AddObjectsToBlock: point is non-finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Scalar(v) => {
                    if !v.is_finite() {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::Geometry,
                            "AddObjectsToBlock: scalar is non-finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operands(operands, corr)?;
                }
                ParsedInputV1::SelectObjects(ids) => {
                    if ids.len() > MAX_TOTAL_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Selection,
                            "AddObjectsToBlock: selection exceeds record limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::PickInstance(_)
                | ParsedInputV1::ConfirmSelection => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION_V1 {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedVersion,
                        corr,
                        FamilyFieldV1::SchemaVersion,
                        "AddObjectsToBlock: unsupported service reply schema version",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }
}
