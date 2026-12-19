// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline V1 command-state and planning engine for `BlockEdit` (#985).
//!
//! This module is an offline pure-Rust library contract under
//! `other_commands::block_edit::v1` built directly on the shared block table
//! foundation in [`narwhal_document_core::blocks`]. It does not allocate a
//! production `CommandId`, set `Executor::Native` in `catalog.rs`, add C ABI
//! exports, or mutate any host document directly. Production catalog/Python
//! registration remains deferred to preserve catalog/menubar/toolbar parity.
//!
//! # State machine
//!
//! ```text
//! SelectInstance -> EditMode <-> (Add / Remove / BasePoint / EditMember sub-prompts)
//!                     |
//!                     +-> Save    -> Ready(PlanV1 with ExistingSingleRecordOnApply)
//!                     +-> Discard -> NoChange(Discarded)
//!                     +-> Cancel (at any prompt) -> Cancelled
//! ```
//!
//! # OURS choices
//!
//! - V1 correlation, revision, identity, and record/text bounds follow sibling
//!   `other_commands::*` contracts (`tube`, `object_names`, `document_usertext`).
//! - Non-instance selection at `SelectInstance` re-prompts cleanly with a
//!   retryable `NotBlockInstance` diagnostic.
//! - Linked block definitions (`BlockLinkMode::Linked`) are refused terminally
//!   with `LinkedDefinitionReadOnly`.
//! - Direct and transitive cycle detection on `Add` delegates to
//!   [`BlockTable::would_create_cycle`] and [`BlockTable::set_definition_members`]
//!   and returns a non-terminal `Refused` outcome (`CycleDetected`) so the active
//!   `BlockEdit` session stays open for further edits, `Save`, or `Discard`.

pub mod v1 {
    use crate::protocol::{Descriptor, OptionKind, OptionSpec, StepKind};
    pub use narwhal_document_core::blocks::{
        AffineTransform4x4, BlockDefinition, BlockDefinitionId, BlockError, BlockInstance,
        BlockLinkMode, BlockMember, BlockMemberKind, BlockTable, GroupId, LayerId,
        MemberGeometryKind, NonInstanceObject, ObjectId, ObjectState, NIL_ID,
    };
    use std::collections::{BTreeMap, BTreeSet};

    /// Required V1 schema version for all envelopes.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/fact/plan lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output entries.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in a single UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate payload bytes across one envelope.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    const NIL_DOCUMENT_ID: [u8; 16] = [0u8; 16];

    /// Prompt strings.
    pub const PROMPT_SELECT_INSTANCE: &str = "Select block instance to edit:";
    pub const PROMPT_EDIT_MODE: &str =
        "BlockEdit (Add / Remove / BasePoint / EditMember / Save / Discard):";
    pub const PROMPT_ADD_OBJECTS: &str = "Select objects to add to block:";
    pub const PROMPT_REMOVE_MEMBERS: &str = "Select block members to remove:";
    pub const PROMPT_BASE_POINT: &str = "Base point:";
    pub const PROMPT_PICK_MEMBER: &str = "Select block member to edit:";
    pub const PROMPT_EDIT_GEOMETRY: &str = "Edited member geometry:";

    pub type Point3 = [f64; 3];

    fn all_finite(vals: &[f64]) -> bool {
        vals.iter().all(|v| v.is_finite())
    }

    /// Exact analytic surface classification (never tessellated).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    pub enum SurfaceKindV1 {
        Plane,
        Cylinder,
        Sphere,
        Cone,
        Torus,
        NurbsSurface,
    }

    /// Exact analytic geometry representation carried by V1 block members and edits.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ExactGeometryV1 {
        Box {
            origin: Point3,
            x_axis: Point3,
            y_axis: Point3,
            z_axis: Point3,
        },
        Cylinder {
            base_center: Point3,
            x_axis: Point3,
            y_axis: Point3,
            z_axis: Point3,
        },
        Curve {
            degree: u32,
            closed: bool,
            control_points: Vec<Point3>,
        },
        Point(Point3),
        Brep {
            faces: Vec<SurfaceKindV1>,
            vertices: Vec<Point3>,
        },
    }

    impl ExactGeometryV1 {
        pub fn is_finite(&self) -> bool {
            match self {
                Self::Box {
                    origin,
                    x_axis,
                    y_axis,
                    z_axis,
                }
                | Self::Cylinder {
                    base_center: origin,
                    x_axis,
                    y_axis,
                    z_axis,
                } => {
                    all_finite(origin)
                        && all_finite(x_axis)
                        && all_finite(y_axis)
                        && all_finite(z_axis)
                }
                Self::Curve { control_points, .. } => {
                    !control_points.is_empty() && control_points.iter().all(|p| all_finite(p))
                }
                Self::Point(p) => all_finite(p),
                Self::Brep { vertices, .. } => vertices.iter().all(|p| all_finite(p)),
            }
        }

        pub fn member_geometry_kind(&self) -> MemberGeometryKind {
            match self {
                Self::Box { .. } | Self::Cylinder { .. } => MemberGeometryKind::Solid,
                Self::Curve { .. } => MemberGeometryKind::Curve,
                Self::Point(_) => MemberGeometryKind::Point,
                Self::Brep { faces, .. } => {
                    if faces.len() <= 1 {
                        MemberGeometryKind::Surface
                    } else {
                        MemberGeometryKind::Polysurface
                    }
                }
            }
        }

        pub fn transformed(&self, m: &AffineTransform4x4) -> Result<Self, BlockError> {
            m.validate()?;
            if !self.is_finite() {
                return Err(BlockError::InvalidTransform);
            }
            match self {
                Self::Box {
                    origin,
                    x_axis,
                    y_axis,
                    z_axis,
                } => Ok(Self::Box {
                    origin: m.transform_point(*origin)?,
                    x_axis: m.transform_vector(*x_axis)?,
                    y_axis: m.transform_vector(*y_axis)?,
                    z_axis: m.transform_vector(*z_axis)?,
                }),
                Self::Cylinder {
                    base_center,
                    x_axis,
                    y_axis,
                    z_axis,
                } => Ok(Self::Cylinder {
                    base_center: m.transform_point(*base_center)?,
                    x_axis: m.transform_vector(*x_axis)?,
                    y_axis: m.transform_vector(*y_axis)?,
                    z_axis: m.transform_vector(*z_axis)?,
                }),
                Self::Curve {
                    degree,
                    closed,
                    control_points,
                } => {
                    let mut pts = Vec::with_capacity(control_points.len());
                    for pt in control_points {
                        pts.push(m.transform_point(*pt)?);
                    }
                    Ok(Self::Curve {
                        degree: *degree,
                        closed: *closed,
                        control_points: pts,
                    })
                }
                Self::Point(pt) => Ok(Self::Point(m.transform_point(*pt)?)),
                Self::Brep { faces, vertices } => {
                    let mut verts = Vec::with_capacity(vertices.len());
                    for pt in vertices {
                        verts.push(m.transform_point(*pt)?);
                    }
                    Ok(Self::Brep {
                        faces: faces.clone(),
                        vertices: verts,
                    })
                }
            }
        }

        pub fn surface_counts(&self) -> BTreeMap<SurfaceKindV1, usize> {
            let mut counts = BTreeMap::new();
            match self {
                Self::Box { .. } => {
                    counts.insert(SurfaceKindV1::Plane, 6);
                }
                Self::Cylinder { .. } => {
                    counts.insert(SurfaceKindV1::Plane, 2);
                    counts.insert(SurfaceKindV1::Cylinder, 1);
                }
                Self::Curve { .. } | Self::Point(_) => {}
                Self::Brep { faces, .. } => {
                    for &kind in faces {
                        *counts.entry(kind).or_insert(0) += 1;
                    }
                }
            }
            counts
        }

        pub fn is_tessellated(&self) -> bool {
            false
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectId,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectId,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        pub fn is_finite(&self) -> bool {
            all_finite(&self.origin)
                && all_finite(&self.x_axis)
                && all_finite(&self.y_axis)
                && all_finite(&self.z_axis)
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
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
        MissingObject,
        NotBlockInstance,
        LinkedDefinitionReadOnly,
        CycleDetected,
        SingularTransform,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        ObjectFacts,
        DefinitionFacts,
        Selection,
        MemberId,
        Geometry,
        BasePoint,
        Option,
        Text,
        ServiceReply,
        Plan,
        HistoryIntent,
        Session,
    }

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
            diagnostic: impl Into<String>,
            retryable: bool,
        ) -> Self {
            Self {
                schema_version: SCHEMA_VERSION,
                code,
                correlation,
                field,
                diagnostic: diagnostic.into(),
                retryable,
            }
        }
    }

    /// Descriptor aligned with `protocol::Descriptor`.
    pub fn block_edit_descriptor() -> Descriptor {
        let mode = |name: &str| OptionSpec {
            name: name.to_owned(),
            kind: OptionKind::Mode,
            default: None,
        };
        Descriptor {
            name: "BlockEdit".to_owned(),
            steps: vec![
                (PROMPT_SELECT_INSTANCE.to_owned(), StepKind::Objects),
                (PROMPT_EDIT_MODE.to_owned(), StepKind::Text),
            ],
            variable_points: false,
            options: vec![
                mode("Add"),
                mode("Remove"),
                mode("BasePoint"),
                mode("EditMember"),
                mode("Save"),
                mode("Discard"),
            ],
            preselect_names: 1,
            cancel_on_empty_set: true,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: vec![vec![], vec![0, 1, 2, 3, 4, 5]],
        }
    }

    /// Per-object runtime metadata and optional exact geometry supplementing [`BlockTable`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ObjectFactExtraV1 {
        pub operand: OperandRefV1,
        pub name: String,
        pub dimmed: bool,
        pub geometry: Option<ExactGeometryV1>,
    }

    /// Per-member runtime metadata and optional exact geometry supplementing [`BlockMember`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct MemberFactExtraV1 {
        pub definition_id: BlockDefinitionId,
        pub member_id: ObjectId,
        pub name: String,
        pub geometry: Option<ExactGeometryV1>,
    }

    /// Family-specific initial snapshot for `Session::begin`, backed by [`BlockTable`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub block_table: BlockTable,
        pub object_extras: Vec<ObjectFactExtraV1>,
        pub member_extras: Vec<MemberFactExtraV1>,
    }

    /// Complete versioned initial snapshot for `Session::begin`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum BlockEditOptionV1 {
        Add,
        Remove,
        BasePoint,
        EditMember,
        Save,
        Discard,
    }

    impl BlockEditOptionV1 {
        pub fn name(self) -> &'static str {
            match self {
                Self::Add => "Add",
                Self::Remove => "Remove",
                Self::BasePoint => "BasePoint",
                Self::EditMember => "EditMember",
                Self::Save => "Save",
                Self::Discard => "Discard",
            }
        }

        fn parse(text: &str) -> Option<Self> {
            let trimmed = text.trim();
            if trimmed.eq_ignore_ascii_case("Add") {
                Some(Self::Add)
            } else if trimmed.eq_ignore_ascii_case("Remove") {
                Some(Self::Remove)
            } else if trimmed.eq_ignore_ascii_case("BasePoint") {
                Some(Self::BasePoint)
            } else if trimmed.eq_ignore_ascii_case("EditMember") {
                Some(Self::EditMember)
            } else if trimmed.eq_ignore_ascii_case("Save") {
                Some(Self::Save)
            } else if trimmed.eq_ignore_ascii_case("Discard") {
                Some(Self::Discard)
            } else {
                None
            }
        }
    }

    /// Parsed interactive input variants accepted by `EventV1`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        Option(BlockEditOptionV1),
        PickInstance(ObjectId),
        AddObjects(Vec<ObjectId>),
        RemoveMembers(Vec<ObjectId>),
        SetBasePoint(Point3),
        PickMember(ObjectId),
        EditMember {
            member_id: ObjectId,
            edited_world_geometry: ExactGeometryV1,
        },
        EditedGeometry(ExactGeometryV1),
        Save,
        Discard,
    }

    /// Placeholder service types for V1 envelope parity; `BlockEdit` executes locally.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        Reserved,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {}

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {}

    #[derive(Clone, Debug, PartialEq, Eq)]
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
    pub enum FamilyPromptV1 {
        SelectInstance,
        EditMode,
        SelectObjectsToAdd,
        SelectMembersToRemove,
        PickBasePoint,
        PickMemberToEdit,
        SupplyEditedMemberGeometry,
    }

    impl FamilyPromptV1 {
        pub fn text(self) -> &'static str {
            match self {
                Self::SelectInstance => PROMPT_SELECT_INSTANCE,
                Self::EditMode => PROMPT_EDIT_MODE,
                Self::SelectObjectsToAdd => PROMPT_ADD_OBJECTS,
                Self::SelectMembersToRemove => PROMPT_REMOVE_MEMBERS,
                Self::PickBasePoint => PROMPT_BASE_POINT,
                Self::PickMemberToEdit => PROMPT_PICK_MEMBER,
                Self::SupplyEditedMemberGeometry => PROMPT_EDIT_GEOMETRY,
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        Add,
        Remove,
        BasePoint,
        EditMember,
        Save,
        Discard,
        Cancel,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        Discarded,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// World-space preview of one working [`BlockMember`] during `EditMode`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EditWorldMemberViewV1 {
        pub member: BlockMember,
        pub name: String,
        pub world_geometry: Option<ExactGeometryV1>,
    }

    /// Live edit-mode snapshot exposed in `StepOutcomeV1::AwaitInput`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EditViewV1 {
        pub edited_instance_id: ObjectId,
        pub edited_definition_id: BlockDefinitionId,
        pub current_instance_transform: AffineTransform4x4,
        pub world_members: Vec<EditWorldMemberViewV1>,
        pub locked_dimmed_object_ids: Vec<ObjectId>,
    }

    /// One stored [`BlockMember`] update inside `FamilyPlanV1::BlockEdit` (in definition space).
    #[derive(Clone, Debug, PartialEq)]
    pub struct StoredMemberV1 {
        pub member: BlockMember,
        pub name: String,
        pub geometry: Option<ExactGeometryV1>,
    }

    /// World-space object emitted when a block member is moved to model space on `Remove`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum RemovedWorldObjectV1 {
        NonInstance {
            object: NonInstanceObject,
            geometry: Option<ExactGeometryV1>,
        },
        Instance(BlockInstance),
    }

    /// One member moved out of the definition into model space on `Remove`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct RemovedMemberOutputV1 {
        pub source_member_id: ObjectId,
        pub name: String,
        pub world_object: RemovedWorldObjectV1,
    }

    /// Per-instance transform compensation computed for `BasePoint` shifts.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InstanceTransformUpdateV1 {
        pub instance_id: ObjectId,
        pub new_transform: AffineTransform4x4,
    }

    /// Per-nested-member transform compensation computed for `BasePoint` shifts.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NestedInstanceTransformUpdateV1 {
        pub parent_definition_id: BlockDefinitionId,
        pub member_id: ObjectId,
        pub new_transform: AffineTransform4x4,
    }

    /// Family-specific immutable commit plan emitted on `Save`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        BlockEdit {
            edited_instance_id: ObjectId,
            edited_definition_id: BlockDefinitionId,
            final_members: Vec<StoredMemberV1>,
            removed_to_model: Vec<RemovedMemberOutputV1>,
            net_base_shift_compensation: AffineTransform4x4,
            updated_instances: Vec<InstanceTransformUpdateV1>,
            updated_nested_instances: Vec<NestedInstanceTransformUpdateV1>,
            unlock_undim_object_ids: Vec<ObjectId>,
        },
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectId>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    "BlockEdit: unsupported plan schema version",
                    false,
                ));
            }
            validate_identity(&self.correlation)?;
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "BlockEdit: Save plan requires ExistingSingleRecordOnApply",
                    false,
                ));
            }
            for op in &self.expected_operands {
                validate_operand(op, corr)?;
            }
            for id in &self.consume_ids {
                if *id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Plan,
                        "BlockEdit: consume_ids cannot contain nil id",
                        false,
                    ));
                }
            }
            let FamilyPlanV1::BlockEdit {
                edited_instance_id,
                edited_definition_id,
                final_members,
                removed_to_model,
                net_base_shift_compensation,
                updated_instances,
                updated_nested_instances,
                unlock_undim_object_ids,
            } = &self.family;

            if *edited_instance_id == NIL_ID || *edited_definition_id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Plan,
                    "BlockEdit: edited instance and definition IDs must be non-nil",
                    false,
                ));
            }
            net_base_shift_compensation.validate().map_err(|err| {
                ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::Plan,
                    format!("BlockEdit: invalid base shift transform: {err}"),
                    false,
                )
            })?;
            let total_records = self
                .expected_operands
                .len()
                .checked_add(self.consume_ids.len())
                .and_then(|n| n.checked_add(final_members.len()))
                .and_then(|n| n.checked_add(removed_to_model.len()))
                .and_then(|n| n.checked_add(updated_instances.len()))
                .and_then(|n| n.checked_add(updated_nested_instances.len()))
                .and_then(|n| n.checked_add(unlock_undim_object_ids.len()))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Plan,
                        "BlockEdit: plan record count overflows",
                        false,
                    )
                })?;
            if total_records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "BlockEdit: plan exceeds record limit",
                    false,
                ));
            }
            let mut payload_bytes = 0usize;
            for stored in final_members {
                if stored.member.id == NIL_ID || stored.member.layer_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Plan,
                        "BlockEdit: member id and layer_id must not be nil",
                        false,
                    ));
                }
                payload_bytes = payload_bytes.saturating_add(stored.name.len());
                if let Some(g) = &stored.geometry {
                    validate_geometry_bounds(g, corr, FamilyFieldV1::Geometry, &mut payload_bytes)?;
                }
                match stored.member.kind {
                    BlockMemberKind::Geometry { object_id, .. } => {
                        if object_id == NIL_ID {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "BlockEdit: geometry member object_id must not be nil",
                                false,
                            ));
                        }
                    }
                    BlockMemberKind::NestedInstance {
                        instance_id,
                        definition_id,
                        transform,
                    } => {
                        if instance_id == NIL_ID {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "BlockEdit: nested member instance_id must not be nil",
                                false,
                            ));
                        }
                        if definition_id == NIL_ID || definition_id == *edited_definition_id {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::CycleDetected,
                                corr,
                                FamilyFieldV1::Plan,
                                "BlockEdit: direct cycle or nil definition in final members",
                                false,
                            ));
                        }
                        transform.validate().map_err(|_| {
                            ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                corr,
                                FamilyFieldV1::Plan,
                                "BlockEdit: non-finite member instance transform",
                                false,
                            )
                        })?;
                    }
                }
            }
            for removed in removed_to_model {
                if removed.source_member_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Plan,
                        "BlockEdit: removed member id must not be nil",
                        false,
                    ));
                }
                payload_bytes = payload_bytes.saturating_add(removed.name.len());
                match &removed.world_object {
                    RemovedWorldObjectV1::NonInstance { object, geometry } => {
                        if object.id == NIL_ID || object.layer_id == NIL_ID {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "BlockEdit: removed non-instance object id/layer must not be nil",
                                false,
                            ));
                        }
                        if let Some(g) = geometry {
                            validate_geometry_bounds(
                                g,
                                corr,
                                FamilyFieldV1::Geometry,
                                &mut payload_bytes,
                            )?;
                        }
                    }
                    RemovedWorldObjectV1::Instance(inst) => {
                        if inst.id == NIL_ID
                            || inst.definition_id == NIL_ID
                            || inst.layer_id == NIL_ID
                        {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "BlockEdit: removed instance IDs must not be nil",
                                false,
                            ));
                        }
                        inst.transform.validate().map_err(|_| {
                            ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                corr,
                                FamilyFieldV1::Plan,
                                "BlockEdit: non-finite removed instance transform",
                                false,
                            )
                        })?;
                    }
                }
            }
            for upd in updated_instances {
                if upd.instance_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Plan,
                        "BlockEdit: updated instance id is nil",
                        false,
                    ));
                }
                upd.new_transform.validate().map_err(|_| {
                    ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Plan,
                        "BlockEdit: non-finite updated instance transform",
                        false,
                    )
                })?;
            }
            for nested in updated_nested_instances {
                if nested.parent_definition_id == NIL_ID || nested.member_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Plan,
                        "BlockEdit: nested update IDs must not be nil",
                        false,
                    ));
                }
                nested.new_transform.validate().map_err(|_| {
                    ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Plan,
                        "BlockEdit: non-finite nested updated instance transform",
                        false,
                    )
                })?;
            }
            if payload_bytes > MAX_PAYLOAD_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "BlockEdit: plan payload exceeds byte limit",
                    false,
                ));
            }
            Ok(())
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
            actions: Vec<ActionV1>,
            edit_view: Option<EditViewV1>,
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

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        SelectInstance,
        EditMode,
        SelectObjectsToAdd,
        SelectMembersToRemove,
        PickBasePoint,
        PickMemberToEdit,
        SupplyEditedMemberGeometry { member_id: ObjectId },
        Closed,
    }

    #[derive(Clone, Debug)]
    struct ObjectMetadata {
        operand: OperandRefV1,
        name: String,
        dimmed: bool,
        geometry: Option<ExactGeometryV1>,
    }

    #[derive(Clone, Debug)]
    struct MemberMetadata {
        name: String,
        geometry: Option<ExactGeometryV1>,
    }

    #[derive(Clone, Debug)]
    struct EditState {
        edited_instance_id: ObjectId,
        edited_definition_id: BlockDefinitionId,
        current_instance_transform: AffineTransform4x4,
        net_base_shift_compensation: AffineTransform4x4,
        working_table: BlockTable,
        working_member_meta: BTreeMap<ObjectId, MemberMetadata>,
        used_member_ids: BTreeSet<ObjectId>,
        used_model_object_ids: BTreeSet<ObjectId>,
        added_object_ids: BTreeSet<ObjectId>,
        removed_to_model: Vec<RemovedMemberOutputV1>,
        locked_dimmed_object_ids: Vec<ObjectId>,
        next_member_seq: u64,
        next_model_seq: u64,
    }

    /// Independent offline `BlockEdit` command session backed by [`BlockTable`].
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        block_table: BlockTable,
        object_meta: BTreeMap<ObjectId, ObjectMetadata>,
        member_meta: BTreeMap<(BlockDefinitionId, ObjectId), MemberMetadata>,
        stage: StageV1,
        edit_state: Option<EditState>,
    }

    impl Session {
        /// Validates the complete initial snapshot and starts at `SelectInstance`
        /// (or immediately enters `EditMode` / refuses if an operand was preselected).
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let corr = input.correlation;
            let block_table = input.family.block_table;

            let mut object_meta = BTreeMap::new();
            for inst in block_table.instances() {
                object_meta.insert(
                    inst.id,
                    ObjectMetadata {
                        operand: OperandRefV1 {
                            object_id: inst.id,
                            revision: 1,
                            component: None,
                        },
                        name: String::new(),
                        dimmed: false,
                        geometry: None,
                    },
                );
            }
            for extra in input.family.object_extras {
                object_meta.insert(
                    extra.operand.object_id,
                    ObjectMetadata {
                        operand: extra.operand,
                        name: extra.name,
                        dimmed: extra.dimmed,
                        geometry: extra.geometry,
                    },
                );
            }

            let mut member_meta = BTreeMap::new();
            for extra in input.family.member_extras {
                member_meta.insert(
                    (extra.definition_id, extra.member_id),
                    MemberMetadata {
                        name: extra.name,
                        geometry: extra.geometry,
                    },
                );
            }

            let mut session = Self {
                session_id: corr.session_id,
                document_id: corr.document_id,
                correlation: corr,
                revision: corr.document_revision,
                block_table,
                object_meta,
                member_meta,
                stage: StageV1::SelectInstance,
                edit_state: None,
            };

            let outcome = if let Some(first) = input.operands.first() {
                if input.operands.len() > 1 {
                    session.await_step(Some(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(corr),
                        FamilyFieldV1::Selection,
                        "BlockEdit: select a single block instance",
                        true,
                    )))
                } else {
                    session.try_pick_operand(first)?
                }
            } else {
                session.await_step(None)
            };

            if matches!(
                outcome,
                StepOutcomeV1::Refused { terminal: true, .. }
                    | StepOutcomeV1::Cancelled
                    | StepOutcomeV1::Ready { .. }
                    | StepOutcomeV1::NoChange { .. }
            ) {
                session.stage = StageV1::Closed;
                session.edit_state = None;
            }

            Ok((
                session,
                StepV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: corr,
                    outcome,
                },
            ))
        }

        /// Returns the authoritative committed [`BlockTable`].
        pub fn block_table(&self) -> &BlockTable {
            &self.block_table
        }

        /// Returns the uncommitted working [`BlockTable`] while in `EditMode`.
        pub fn working_block_table(&self) -> Option<&BlockTable> {
            self.edit_state.as_ref().map(|s| &s.working_table)
        }

        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectInstance => Some(FamilyPromptV1::SelectInstance),
                StageV1::EditMode => Some(FamilyPromptV1::EditMode),
                StageV1::SelectObjectsToAdd => Some(FamilyPromptV1::SelectObjectsToAdd),
                StageV1::SelectMembersToRemove => Some(FamilyPromptV1::SelectMembersToRemove),
                StageV1::PickBasePoint => Some(FamilyPromptV1::PickBasePoint),
                StageV1::PickMemberToEdit => Some(FamilyPromptV1::PickMemberToEdit),
                StageV1::SupplyEditedMemberGeometry { .. } => {
                    Some(FamilyPromptV1::SupplyEditedMemberGeometry)
                }
                StageV1::Closed => None,
            }
        }

        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        pub fn edit_view(&self) -> Option<EditViewV1> {
            let state = self.edit_state.as_ref()?;
            let def = state.working_table.definition(state.edited_definition_id)?;
            let mut world_members = Vec::with_capacity(def.members.len());
            for member in &def.members {
                let meta = state.working_member_meta.get(&member.id);
                let name = meta.map(|m| m.name.clone()).unwrap_or_default();
                let (world_member, world_geometry) = match member.kind {
                    BlockMemberKind::Geometry { .. } => {
                        let world_geom = match meta.and_then(|m| m.geometry.as_ref()) {
                            Some(g) => match g.transformed(&state.current_instance_transform) {
                                Ok(transformed) => Some(transformed),
                                Err(_) => return None,
                            },
                            None => None,
                        };
                        (*member, world_geom)
                    }
                    BlockMemberKind::NestedInstance {
                        instance_id,
                        definition_id,
                        transform,
                    } => match state.current_instance_transform.compose(&transform) {
                        Ok(combined) => (
                            BlockMember {
                                id: member.id,
                                layer_id: member.layer_id,
                                kind: BlockMemberKind::NestedInstance {
                                    instance_id,
                                    definition_id,
                                    transform: combined,
                                },
                            },
                            None,
                        ),
                        Err(_) => return None,
                    },
                };
                world_members.push(EditWorldMemberViewV1 {
                    member: world_member,
                    name,
                    world_geometry,
                });
            }
            Some(EditViewV1 {
                edited_instance_id: state.edited_instance_id,
                edited_definition_id: state.edited_definition_id,
                current_instance_transform: state.current_instance_transform,
                world_members,
                locked_dimmed_object_ids: state.locked_dimmed_object_ids.clone(),
            })
        }

        /// Progresses the session by one event. On `Err`, session state and watermark are unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Session,
                    "BlockEdit: the session is already complete",
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "BlockEdit: unsupported event schema version",
                    false,
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;

            let correlation = event.correlation;
            let mut next = self.clone();
            next.correlation = correlation;
            next.revision = correlation.document_revision;

            let outcome = match event.value {
                EventValueV1::Parsed(parsed) => next.feed_parsed(parsed)?,
                EventValueV1::ServiceReply(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        Some(correlation),
                        FamilyFieldV1::ServiceReply,
                        "BlockEdit: no service request is pending",
                        false,
                    ));
                }
            };

            match &outcome {
                StepOutcomeV1::Ready { .. }
                | StepOutcomeV1::NoChange { .. }
                | StepOutcomeV1::Cancelled
                | StepOutcomeV1::Refused { terminal: true, .. } => {
                    next.stage = StageV1::Closed;
                    next.edit_state = None;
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

        fn admit(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "BlockEdit: the event belongs to another session or document",
                    false,
                ));
            }
            if correlation.document_revision != self.revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "BlockEdit: the document revision is stale",
                    false,
                ));
            }
            if correlation.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "BlockEdit: request_id must be nonzero",
                    false,
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "BlockEdit: duplicate request_id",
                    false,
                ));
            }
            if self
                .correlation
                .request_id
                .checked_add(1)
                .is_none_or(|expected| expected != correlation.request_id)
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "BlockEdit: requests must be consecutive",
                    false,
                ));
            }
            Ok(())
        }

        fn actions(&self) -> Vec<ActionV1> {
            match self.stage {
                StageV1::SelectInstance => vec![ActionV1::Cancel],
                StageV1::EditMode => vec![
                    ActionV1::Add,
                    ActionV1::Remove,
                    ActionV1::BasePoint,
                    ActionV1::EditMember,
                    ActionV1::Save,
                    ActionV1::Discard,
                    ActionV1::Cancel,
                ],
                StageV1::SelectObjectsToAdd
                | StageV1::SelectMembersToRemove
                | StageV1::PickBasePoint
                | StageV1::PickMemberToEdit
                | StageV1::SupplyEditedMemberGeometry { .. } => vec![ActionV1::Cancel],
                StageV1::Closed => Vec::new(),
            }
        }

        fn await_step(&self, diagnostic: Option<ErrorV1>) -> StepOutcomeV1 {
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::EditMode);
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic,
                actions: self.actions(),
                edit_view: self.edit_view(),
            }
        }

        fn retry(&self, code: ErrorCodeV1, field: FamilyFieldV1, msg: &str) -> StepOutcomeV1 {
            self.await_step(Some(ErrorV1::new(
                code,
                Some(self.correlation),
                field,
                msg,
                true,
            )))
        }

        fn feed_parsed(&mut self, parsed: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if matches!(parsed, ParsedInputV1::Cancel) {
                self.edit_state = None;
                return Ok(StepOutcomeV1::Cancelled);
            }
            match self.stage {
                StageV1::SelectInstance => self.handle_select_instance(parsed),
                StageV1::EditMode => self.handle_edit_mode(parsed),
                StageV1::SelectObjectsToAdd => self.handle_add_prompt(parsed),
                StageV1::SelectMembersToRemove => self.handle_remove_prompt(parsed),
                StageV1::PickBasePoint => self.handle_base_point_prompt(parsed),
                StageV1::PickMemberToEdit => self.handle_pick_member_prompt(parsed),
                StageV1::SupplyEditedMemberGeometry { member_id } => {
                    self.handle_edit_geometry_prompt(member_id, parsed)
                }
                StageV1::Closed => Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.correlation),
                    FamilyFieldV1::Session,
                    "BlockEdit: session is closed",
                    false,
                )),
            }
        }

        fn handle_select_instance(
            &mut self,
            parsed: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match parsed {
                ParsedInputV1::Enter => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::PickInstance(id) => self.try_pick_instance(id),
                ParsedInputV1::Select(operands) => {
                    if operands.is_empty() {
                        return Ok(StepOutcomeV1::Cancelled);
                    }
                    if operands.len() > 1 {
                        return Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Selection,
                            "BlockEdit: select a single block instance",
                        ));
                    }
                    match operands.first() {
                        Some(op) => self.try_pick_operand(op),
                        None => Ok(StepOutcomeV1::Cancelled),
                    }
                }
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "BlockEdit: select a block instance",
                )),
            }
        }

        fn try_pick_operand(&mut self, operand: &OperandRefV1) -> Result<StepOutcomeV1, ErrorV1> {
            if operand.component.is_some() {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "BlockEdit: sub-object component selection is not supported",
                ));
            }
            if let Some(meta) = self.object_meta.get(&operand.object_id) {
                if operand.revision != meta.operand.revision {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::StaleRevision,
                        Some(self.correlation),
                        FamilyFieldV1::Selection,
                        "BlockEdit: selected operand revision does not match snapshot",
                        false,
                    ));
                }
            }
            self.try_pick_instance(operand.object_id)
        }

        fn try_pick_instance(&mut self, object_id: ObjectId) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(inst) = self.block_table.instance(object_id).cloned() else {
                if self.block_table.is_non_instance(object_id) {
                    return Ok(self.retry(
                        ErrorCodeV1::NotBlockInstance,
                        FamilyFieldV1::Selection,
                        "BlockEdit: selected object is not a block instance; select a block instance",
                    ));
                }
                return Ok(self.retry(
                    ErrorCodeV1::MissingObject,
                    FamilyFieldV1::Selection,
                    "BlockEdit: selected object does not exist",
                ));
            };

            if let Err(err) = inst.transform.inverse() {
                return Ok(StepOutcomeV1::Refused {
                    error: map_block_error(
                        err,
                        Some(self.correlation),
                        FamilyFieldV1::Selection,
                        "BlockEdit: block instance transform is singular",
                    ),
                    terminal: true,
                });
            }

            let Some(def) = self.block_table.definition(inst.definition_id).cloned() else {
                return Ok(StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::MissingObject,
                        Some(self.correlation),
                        FamilyFieldV1::DefinitionFacts,
                        "BlockEdit: referenced block definition is missing",
                        false,
                    ),
                    terminal: true,
                });
            };
            if def.link_mode == BlockLinkMode::Linked {
                return Ok(StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::LinkedDefinitionReadOnly,
                        Some(self.correlation),
                        FamilyFieldV1::DefinitionFacts,
                        "BlockEdit: linked block definition is read-only and cannot be edited",
                        false,
                    ),
                    terminal: true,
                });
            }

            let mut working_table = self.block_table.clone();
            let mut working_member_meta = BTreeMap::new();
            let mut used_member_ids = BTreeSet::new();
            let mut max_member_id: u64 = 0;
            for m in &def.members {
                used_member_ids.insert(m.id);
                if m.id > max_member_id {
                    max_member_id = m.id;
                }
                if let Some(meta) = self.member_meta.get(&(def.id, m.id)) {
                    working_member_meta.insert(m.id, meta.clone());
                }
            }

            let mut used_model_object_ids = BTreeSet::new();
            let mut max_model_id: u64 = 0;
            for other_inst in self.block_table.instances() {
                used_model_object_ids.insert(other_inst.id);
                if other_inst.id > max_model_id {
                    max_model_id = other_inst.id;
                }
            }
            for &id in self.object_meta.keys() {
                used_model_object_ids.insert(id);
                if id > max_model_id {
                    max_model_id = id;
                }
            }

            let mut locked_dimmed_set = BTreeSet::new();
            for other_inst in self.block_table.instances() {
                if other_inst.id == object_id {
                    continue;
                }
                let already_locked = other_inst.state == ObjectState::Locked;
                let already_dimmed = self
                    .object_meta
                    .get(&other_inst.id)
                    .is_some_and(|m| m.dimmed);
                if !already_locked || !already_dimmed {
                    locked_dimmed_set.insert(other_inst.id);
                }
                if !already_locked {
                    let _ = working_table.set_instance_state(other_inst.id, ObjectState::Locked);
                }
            }
            for (&id, meta) in &self.object_meta {
                if id == object_id {
                    continue;
                }
                if let Some(non_inst) = self.block_table.non_instance(id) {
                    let already_locked = non_inst.state == ObjectState::Locked;
                    if !already_locked || !meta.dimmed {
                        locked_dimmed_set.insert(id);
                    }
                }
            }
            let locked_dimmed_object_ids: Vec<ObjectId> = locked_dimmed_set.into_iter().collect();

            self.edit_state = Some(EditState {
                edited_instance_id: object_id,
                edited_definition_id: inst.definition_id,
                current_instance_transform: inst.transform,
                net_base_shift_compensation: AffineTransform4x4::IDENTITY,
                working_table,
                working_member_meta,
                used_member_ids,
                used_model_object_ids,
                added_object_ids: BTreeSet::new(),
                removed_to_model: Vec::new(),
                locked_dimmed_object_ids,
                next_member_seq: max_member_id.saturating_add(1).max(1),
                next_model_seq: max_model_id.saturating_add(1).max(1),
            });
            self.stage = StageV1::EditMode;
            Ok(self.await_step(None))
        }

        fn handle_edit_mode(&mut self, parsed: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            match parsed {
                ParsedInputV1::Option(opt) => self.handle_option(opt),
                ParsedInputV1::Text(text) => match BlockEditOptionV1::parse(&text) {
                    Some(opt) => self.handle_option(opt),
                    None => Ok(self.retry(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Text,
                        "BlockEdit: unknown option; choose Add, Remove, BasePoint, EditMember, Save, or Discard",
                    )),
                },
                ParsedInputV1::AddObjects(ids) => self.apply_add_objects(&ids),
                ParsedInputV1::RemoveMembers(ids) => self.apply_remove_members(&ids),
                ParsedInputV1::SetBasePoint(pt) => self.apply_base_point(pt),
                ParsedInputV1::EditMember {
                    member_id,
                    edited_world_geometry,
                } => self.apply_edit_member(member_id, edited_world_geometry),
                ParsedInputV1::Save | ParsedInputV1::Enter => self.commit_save(),
                ParsedInputV1::Discard => self.discard_edits(),
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Option,
                    "BlockEdit: choose Add, Remove, BasePoint, EditMember, Save, or Discard",
                )),
            }
        }

        fn handle_option(&mut self, opt: BlockEditOptionV1) -> Result<StepOutcomeV1, ErrorV1> {
            match opt {
                BlockEditOptionV1::Add => {
                    self.stage = StageV1::SelectObjectsToAdd;
                    Ok(self.await_step(None))
                }
                BlockEditOptionV1::Remove => {
                    self.stage = StageV1::SelectMembersToRemove;
                    Ok(self.await_step(None))
                }
                BlockEditOptionV1::BasePoint => {
                    self.stage = StageV1::PickBasePoint;
                    Ok(self.await_step(None))
                }
                BlockEditOptionV1::EditMember => {
                    self.stage = StageV1::PickMemberToEdit;
                    Ok(self.await_step(None))
                }
                BlockEditOptionV1::Save => self.commit_save(),
                BlockEditOptionV1::Discard => self.discard_edits(),
            }
        }

        fn discard_edits(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            self.edit_state = None;
            self.stage = StageV1::Closed;
            Ok(StepOutcomeV1::NoChange {
                reason: FamilyNoChangeV1::Discarded,
            })
        }

        fn handle_add_prompt(&mut self, parsed: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            match parsed {
                ParsedInputV1::Enter => {
                    self.stage = StageV1::EditMode;
                    Ok(self.await_step(None))
                }
                ParsedInputV1::Select(ops) => {
                    let mut ids = Vec::with_capacity(ops.len());
                    for op in ops {
                        if op.component.is_some() {
                            return Ok(self.retry(
                                ErrorCodeV1::UnsupportedRoute,
                                FamilyFieldV1::Selection,
                                "BlockEdit: sub-object component selection is not supported",
                            ));
                        }
                        if let Some(meta) = self.object_meta.get(&op.object_id) {
                            if op.revision != meta.operand.revision {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::StaleRevision,
                                    Some(self.correlation),
                                    FamilyFieldV1::Selection,
                                    "BlockEdit: selected operand revision does not match snapshot",
                                    false,
                                ));
                            }
                        }
                        ids.push(op.object_id);
                    }
                    self.apply_add_objects(&ids)
                }
                ParsedInputV1::AddObjects(ids) => self.apply_add_objects(&ids),
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "BlockEdit: select model objects to add to the block",
                )),
            }
        }

        fn handle_remove_prompt(
            &mut self,
            parsed: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match parsed {
                ParsedInputV1::Enter => {
                    self.stage = StageV1::EditMode;
                    Ok(self.await_step(None))
                }
                ParsedInputV1::RemoveMembers(ids) => self.apply_remove_members(&ids),
                ParsedInputV1::Select(ops) => {
                    let mut ids = Vec::with_capacity(ops.len());
                    for op in ops {
                        if op.component.is_some() {
                            return Ok(self.retry(
                                ErrorCodeV1::UnsupportedRoute,
                                FamilyFieldV1::Selection,
                                "BlockEdit: sub-object component selection is not supported",
                            ));
                        }
                        ids.push(op.object_id);
                    }
                    self.apply_remove_members(&ids)
                }
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "BlockEdit: select block members to remove",
                )),
            }
        }

        fn handle_base_point_prompt(
            &mut self,
            parsed: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match parsed {
                ParsedInputV1::Enter => {
                    self.stage = StageV1::EditMode;
                    Ok(self.await_step(None))
                }
                ParsedInputV1::Point(pt) | ParsedInputV1::SetBasePoint(pt) => {
                    self.apply_base_point(pt)
                }
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::BasePoint,
                    "BlockEdit: pick a new base point in world space",
                )),
            }
        }

        fn handle_pick_member_prompt(
            &mut self,
            parsed: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match parsed {
                ParsedInputV1::Enter => {
                    self.stage = StageV1::EditMode;
                    Ok(self.await_step(None))
                }
                ParsedInputV1::PickMember(member_id) => {
                    let exists = self.edit_state.as_ref().is_some_and(|s| {
                        s.working_table
                            .definition(s.edited_definition_id)
                            .is_some_and(|d| d.members.iter().any(|m| m.id == member_id))
                    });
                    if !exists {
                        return Ok(self.retry(
                            ErrorCodeV1::MissingObject,
                            FamilyFieldV1::MemberId,
                            "BlockEdit: member not found in edited block",
                        ));
                    }
                    self.stage = StageV1::SupplyEditedMemberGeometry { member_id };
                    Ok(self.await_step(None))
                }
                ParsedInputV1::EditMember {
                    member_id,
                    edited_world_geometry,
                } => self.apply_edit_member(member_id, edited_world_geometry),
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::MemberId,
                    "BlockEdit: select a block member to edit",
                )),
            }
        }

        fn handle_edit_geometry_prompt(
            &mut self,
            member_id: ObjectId,
            parsed: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match parsed {
                ParsedInputV1::Enter => {
                    self.stage = StageV1::EditMode;
                    Ok(self.await_step(None))
                }
                ParsedInputV1::EditedGeometry(geom) => self.apply_edit_member(member_id, geom),
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Geometry,
                    "BlockEdit: supply edited world-space geometry",
                )),
            }
        }

        fn apply_add_objects(&mut self, ids: &[ObjectId]) -> Result<StepOutcomeV1, ErrorV1> {
            if ids.is_empty() {
                self.stage = StageV1::EditMode;
                return Ok(self.await_step(None));
            }
            let (edited_instance_id, edited_def_id, cur_xform) = {
                let Some(state) = self.edit_state.as_ref() else {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::OutOfOrderRequest,
                        Some(self.correlation),
                        FamilyFieldV1::Session,
                        "BlockEdit: not in edit mode",
                        false,
                    ));
                };
                (
                    state.edited_instance_id,
                    state.edited_definition_id,
                    state.current_instance_transform,
                )
            };
            let inv = cur_xform.inverse().map_err(|err| {
                map_block_error(
                    err,
                    Some(self.correlation),
                    FamilyFieldV1::Session,
                    "BlockEdit: active instance transform is singular",
                )
            })?;

            struct StagedAdd {
                obj_id: ObjectId,
                is_instance: bool,
                layer_id: LayerId,
                kind: BlockMemberKind,
                name: String,
                geometry: Option<ExactGeometryV1>,
            }

            let mut batch_ids = BTreeSet::new();
            let mut staged_adds = Vec::with_capacity(ids.len());
            for &obj_id in ids {
                if obj_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        Some(self.correlation),
                        FamilyFieldV1::Selection,
                        "BlockEdit: object_id must not be nil",
                        false,
                    ));
                }
                if !batch_ids.insert(obj_id) {
                    return Ok(self.retry(
                        ErrorCodeV1::DuplicateRequest,
                        FamilyFieldV1::Selection,
                        "BlockEdit: object appears more than once in Add selection",
                    ));
                }
                if obj_id == edited_instance_id {
                    return Ok(StepOutcomeV1::Refused {
                        error: ErrorV1::new(
                            ErrorCodeV1::CycleDetected,
                            Some(self.correlation),
                            FamilyFieldV1::Selection,
                            "BlockEdit: cannot add the edited instance into its own definition (cycle)",
                            false,
                        ),
                        terminal: false,
                    });
                }
                if self
                    .edit_state
                    .as_ref()
                    .is_some_and(|s| s.added_object_ids.contains(&obj_id))
                {
                    return Ok(self.retry(
                        ErrorCodeV1::DuplicateRequest,
                        FamilyFieldV1::Selection,
                        "BlockEdit: object was already added in this session",
                    ));
                }

                let name = self
                    .object_meta
                    .get(&obj_id)
                    .map(|m| m.name.clone())
                    .unwrap_or_default();

                if let Some(inst) = self.block_table.instance(obj_id) {
                    let Some(state) = self.edit_state.as_ref() else {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(self.correlation),
                            FamilyFieldV1::Session,
                            "BlockEdit: not in edit mode",
                            false,
                        ));
                    };
                    match state
                        .working_table
                        .would_create_cycle(edited_def_id, inst.definition_id)
                    {
                        Ok(true)
                        | Err(BlockError::CycleDetected | BlockError::NestingDepthExceeded) => {
                            return Ok(StepOutcomeV1::Refused {
                                error: ErrorV1::new(
                                    ErrorCodeV1::CycleDetected,
                                    Some(self.correlation),
                                    FamilyFieldV1::Selection,
                                    "BlockEdit: adding this block instance would create a definition cycle",
                                    false,
                                ),
                                terminal: false,
                            });
                        }
                        Err(err) => {
                            return Err(map_block_error(
                                err,
                                Some(self.correlation),
                                FamilyFieldV1::Selection,
                                "BlockEdit: cycle validation failed during Add",
                            ));
                        }
                        Ok(false) => {}
                    }
                    let def_xform = inv.compose(&inst.transform).map_err(|err| {
                        map_block_error(
                            err,
                            Some(self.correlation),
                            FamilyFieldV1::Session,
                            "BlockEdit: transform overflowed during Add",
                        )
                    })?;
                    staged_adds.push(StagedAdd {
                        obj_id,
                        is_instance: true,
                        layer_id: inst.layer_id,
                        kind: BlockMemberKind::NestedInstance {
                            instance_id: obj_id,
                            definition_id: inst.definition_id,
                            transform: def_xform,
                        },
                        name,
                        geometry: None,
                    });
                } else if let Some(non_inst) = self.block_table.non_instance(obj_id) {
                    let def_geom = match self
                        .object_meta
                        .get(&obj_id)
                        .and_then(|m| m.geometry.as_ref())
                    {
                        Some(g) => Some(g.transformed(&inv).map_err(|err| {
                            map_block_error(
                                err,
                                Some(self.correlation),
                                FamilyFieldV1::Geometry,
                                "BlockEdit: geometry overflowed when mapping into definition space",
                            )
                        })?),
                        None => None,
                    };
                    staged_adds.push(StagedAdd {
                        obj_id,
                        is_instance: false,
                        layer_id: non_inst.layer_id,
                        kind: BlockMemberKind::Geometry {
                            object_id: obj_id,
                            kind: non_inst.kind,
                        },
                        name,
                        geometry: def_geom,
                    });
                } else {
                    return Ok(self.retry(
                        ErrorCodeV1::MissingObject,
                        FamilyFieldV1::Selection,
                        "BlockEdit: selected object does not exist",
                    ));
                }
            }

            let corr = self.correlation;
            let Some(state) = self.edit_state.as_mut() else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(corr),
                    FamilyFieldV1::Session,
                    "BlockEdit: not in edit mode",
                    false,
                ));
            };
            let current_members = state
                .working_table
                .definition(edited_def_id)
                .map(|d| d.members.clone())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::MissingObject,
                        Some(corr),
                        FamilyFieldV1::DefinitionFacts,
                        "BlockEdit: edited definition missing from working block table",
                        false,
                    )
                })?;

            if current_members
                .len()
                .checked_add(staged_adds.len())
                .is_none_or(|n| n > MAX_RECORDS)
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(corr),
                    FamilyFieldV1::Plan,
                    "BlockEdit: final member count exceeds limit",
                    false,
                ));
            }

            let mut next_members = current_members;
            let mut next_used_ids = state.used_member_ids.clone();
            let mut next_seq = state.next_member_seq;
            let mut new_meta_entries = Vec::with_capacity(staged_adds.len());
            let mut consumed_objects = Vec::with_capacity(staged_adds.len());

            for add in staged_adds {
                let member_id = allocate_unused_id(&next_used_ids, &mut next_seq, corr)?;
                next_used_ids.insert(member_id);
                next_members.push(BlockMember {
                    id: member_id,
                    layer_id: add.layer_id,
                    kind: add.kind,
                });
                new_meta_entries.push((
                    member_id,
                    MemberMetadata {
                        name: add.name,
                        geometry: add.geometry,
                    },
                ));
                consumed_objects.push((add.obj_id, add.is_instance));
            }

            match state
                .working_table
                .set_definition_members(edited_def_id, next_members)
            {
                Ok(()) => {}
                Err(BlockError::CycleDetected | BlockError::NestingDepthExceeded) => {
                    return Ok(StepOutcomeV1::Refused {
                        error: ErrorV1::new(
                            ErrorCodeV1::CycleDetected,
                            Some(corr),
                            FamilyFieldV1::Selection,
                            "BlockEdit: adding this block instance would create a definition cycle",
                            false,
                        ),
                        terminal: false,
                    });
                }
                Err(err) => {
                    return Err(map_block_error(
                        err,
                        Some(corr),
                        FamilyFieldV1::Selection,
                        "BlockEdit: failed to update working definition members on Add",
                    ));
                }
            }

            state.used_member_ids = next_used_ids;
            state.next_member_seq = next_seq;
            for (member_id, meta) in new_meta_entries {
                state.working_member_meta.insert(member_id, meta);
            }
            for (obj_id, is_instance) in consumed_objects {
                state.added_object_ids.insert(obj_id);
                if is_instance {
                    let _ = state.working_table.remove_instance(obj_id);
                } else {
                    let _ = state.working_table.remove_non_instance(obj_id);
                }
            }

            self.stage = StageV1::EditMode;
            Ok(self.await_step(None))
        }

        fn apply_remove_members(&mut self, ids: &[ObjectId]) -> Result<StepOutcomeV1, ErrorV1> {
            if ids.is_empty() {
                self.stage = StageV1::EditMode;
                return Ok(self.await_step(None));
            }
            let corr = self.correlation;
            let Some(state) = self.edit_state.as_mut() else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(corr),
                    FamilyFieldV1::Session,
                    "BlockEdit: not in edit mode",
                    false,
                ));
            };
            let current_members = state
                .working_table
                .definition(state.edited_definition_id)
                .map(|d| d.members.clone())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::MissingObject,
                        Some(corr),
                        FamilyFieldV1::DefinitionFacts,
                        "BlockEdit: edited definition missing from working block table",
                        false,
                    )
                })?;

            let mut batch_remove = BTreeSet::new();
            for &id in ids {
                if !current_members.iter().any(|m| m.id == id) {
                    return Ok(self.retry(
                        ErrorCodeV1::MissingObject,
                        FamilyFieldV1::MemberId,
                        "BlockEdit: member not found in edited block",
                    ));
                }
                if !batch_remove.insert(id) {
                    return Ok(self.retry(
                        ErrorCodeV1::DuplicateRequest,
                        FamilyFieldV1::MemberId,
                        "BlockEdit: member appears more than once in Remove selection",
                    ));
                }
            }

            let mut staged_removed = Vec::with_capacity(ids.len());
            let mut next_used_model_ids = state.used_model_object_ids.clone();
            let mut next_model_seq = state.next_model_seq;
            for &id in ids {
                let Some(member) = current_members.iter().find(|m| m.id == id) else {
                    continue;
                };
                let meta = state.working_member_meta.get(&id);
                let name = meta.map(|m| m.name.clone()).unwrap_or_default();
                let world_object = match member.kind {
                    BlockMemberKind::Geometry { object_id, kind } => {
                        let world_geom = match meta.and_then(|m| m.geometry.as_ref()) {
                            Some(g) => {
                                Some(g.transformed(&state.current_instance_transform).map_err(
                                    |err| {
                                        map_block_error(
                                            err,
                                            Some(corr),
                                            FamilyFieldV1::Geometry,
                                            "BlockEdit: geometry overflowed during Remove",
                                        )
                                    },
                                )?)
                            }
                            None => None,
                        };
                        let model_id = pick_or_allocate_model_id(
                            object_id,
                            &state.working_table,
                            &mut next_used_model_ids,
                            &mut next_model_seq,
                            corr,
                        )?;
                        RemovedWorldObjectV1::NonInstance {
                            object: NonInstanceObject {
                                id: model_id,
                                layer_id: member.layer_id,
                                state: ObjectState::Normal,
                                kind,
                            },
                            geometry: world_geom,
                        }
                    }
                    BlockMemberKind::NestedInstance {
                        instance_id,
                        definition_id,
                        transform,
                    } => {
                        let world_xform = state
                            .current_instance_transform
                            .compose(&transform)
                            .map_err(|err| {
                                map_block_error(
                                    err,
                                    Some(corr),
                                    FamilyFieldV1::Session,
                                    "BlockEdit: transform overflowed during Remove",
                                )
                            })?;
                        let model_id = pick_or_allocate_model_id(
                            instance_id,
                            &state.working_table,
                            &mut next_used_model_ids,
                            &mut next_model_seq,
                            corr,
                        )?;
                        RemovedWorldObjectV1::Instance(BlockInstance {
                            id: model_id,
                            definition_id,
                            transform: world_xform,
                            layer_id: member.layer_id,
                            state: ObjectState::Normal,
                            group_ids: Vec::new(),
                        })
                    }
                };
                staged_removed.push(RemovedMemberOutputV1 {
                    source_member_id: id,
                    name,
                    world_object,
                });
            }

            let remaining: Vec<BlockMember> = current_members
                .into_iter()
                .filter(|m| !batch_remove.contains(&m.id))
                .collect();

            state
                .working_table
                .set_definition_members(state.edited_definition_id, remaining)
                .map_err(|err| {
                    map_block_error(
                        err,
                        Some(corr),
                        FamilyFieldV1::MemberId,
                        "BlockEdit: failed to update working definition members on Remove",
                    )
                })?;

            state.used_model_object_ids = next_used_model_ids;
            state.next_model_seq = next_model_seq;
            for &id in ids {
                state.working_member_meta.remove(&id);
            }
            for item in staged_removed {
                match &item.world_object {
                    RemovedWorldObjectV1::NonInstance { object, .. } => {
                        let _ = state.working_table.add_non_instance(*object);
                    }
                    RemovedWorldObjectV1::Instance(inst) => {
                        let _ = state.working_table.add_instance(inst.clone());
                    }
                }
                state.removed_to_model.push(item);
            }

            self.stage = StageV1::EditMode;
            Ok(self.await_step(None))
        }

        fn apply_base_point(&mut self, new_base_world: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            let corr = self.correlation;
            if !all_finite(&new_base_world) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(corr),
                    FamilyFieldV1::BasePoint,
                    "BlockEdit: base point contains non-finite values",
                    false,
                ));
            }
            let Some(state) = self.edit_state.as_mut() else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(corr),
                    FamilyFieldV1::Session,
                    "BlockEdit: not in edit mode",
                    false,
                ));
            };
            let inv = state.current_instance_transform.inverse().map_err(|err| {
                map_block_error(
                    err,
                    Some(corr),
                    FamilyFieldV1::Session,
                    "BlockEdit: active instance transform is singular",
                )
            })?;
            let delta_def = inv.transform_point(new_base_world).map_err(|err| {
                map_block_error(
                    err,
                    Some(corr),
                    FamilyFieldV1::BasePoint,
                    "BlockEdit: base point mapping overflowed",
                )
            })?;
            let t_neg =
                AffineTransform4x4::translation(-delta_def[0], -delta_def[1], -delta_def[2])
                    .map_err(|err| {
                        map_block_error(
                            err,
                            Some(corr),
                            FamilyFieldV1::BasePoint,
                            "BlockEdit: base point translation is non-finite",
                        )
                    })?;
            let t_pos = AffineTransform4x4::translation(delta_def[0], delta_def[1], delta_def[2])
                .map_err(|err| {
                map_block_error(
                    err,
                    Some(corr),
                    FamilyFieldV1::BasePoint,
                    "BlockEdit: base point compensation is non-finite",
                )
            })?;

            let current_members = state
                .working_table
                .definition(state.edited_definition_id)
                .map(|d| d.members.clone())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::MissingObject,
                        Some(corr),
                        FamilyFieldV1::DefinitionFacts,
                        "BlockEdit: edited definition missing from working block table",
                        false,
                    )
                })?;

            let mut shifted_members = Vec::with_capacity(current_members.len());
            let mut shifted_meta = BTreeMap::new();
            for member in &current_members {
                let existing_meta = state.working_member_meta.get(&member.id);
                let name = existing_meta.map(|m| m.name.clone()).unwrap_or_default();
                let (next_kind, next_geom) = match member.kind {
                    BlockMemberKind::Geometry { object_id, kind } => {
                        let shifted_geom = match existing_meta.and_then(|m| m.geometry.as_ref()) {
                            Some(g) => Some(g.transformed(&t_neg).map_err(|err| {
                                map_block_error(
                                    err,
                                    Some(corr),
                                    FamilyFieldV1::Geometry,
                                    "BlockEdit: member shift overflowed",
                                )
                            })?),
                            None => None,
                        };
                        (BlockMemberKind::Geometry { object_id, kind }, shifted_geom)
                    }
                    BlockMemberKind::NestedInstance {
                        instance_id,
                        definition_id,
                        transform,
                    } => {
                        let shifted_xform = t_neg.compose(&transform).map_err(|err| {
                            map_block_error(
                                err,
                                Some(corr),
                                FamilyFieldV1::BasePoint,
                                "BlockEdit: nested member shift overflowed",
                            )
                        })?;
                        (
                            BlockMemberKind::NestedInstance {
                                instance_id,
                                definition_id,
                                transform: shifted_xform,
                            },
                            None,
                        )
                    }
                };
                shifted_members.push(BlockMember {
                    id: member.id,
                    layer_id: member.layer_id,
                    kind: next_kind,
                });
                if existing_meta.is_some() || next_geom.is_some() {
                    shifted_meta.insert(
                        member.id,
                        MemberMetadata {
                            name,
                            geometry: next_geom,
                        },
                    );
                }
            }

            let next_inst_xform =
                state
                    .current_instance_transform
                    .compose(&t_pos)
                    .map_err(|err| {
                        map_block_error(
                            err,
                            Some(corr),
                            FamilyFieldV1::BasePoint,
                            "BlockEdit: instance transform compensation overflowed",
                        )
                    })?;
            let next_base_shift =
                state
                    .net_base_shift_compensation
                    .compose(&t_pos)
                    .map_err(|err| {
                        map_block_error(
                            err,
                            Some(corr),
                            FamilyFieldV1::BasePoint,
                            "BlockEdit: base shift compensation overflowed",
                        )
                    })?;

            // Ensure BasePoint compensation will not push Save over MAX_RECORDS.
            if !next_base_shift.bit_eq(&AffineTransform4x4::IDENTITY) {
                let top_count = self
                    .block_table
                    .instances()
                    .filter(|inst| {
                        !state.added_object_ids.contains(&inst.id)
                            && inst.definition_id == state.edited_definition_id
                    })
                    .count();
                let nested_count: usize = self
                    .block_table
                    .definitions()
                    .filter(|def| def.id != state.edited_definition_id)
                    .map(|def| {
                        def.members
                            .iter()
                            .filter(|m| {
                                matches!(
                                    m.kind,
                                    BlockMemberKind::NestedInstance { definition_id, .. }
                                        if definition_id == state.edited_definition_id
                                )
                            })
                            .count()
                    })
                    .sum();
                let other_expected = top_count.saturating_sub(1);
                let projected = 1usize
                    .checked_add(other_expected)
                    .and_then(|n| n.checked_add(state.added_object_ids.len() * 2))
                    .and_then(|n| n.checked_add(shifted_members.len()))
                    .and_then(|n| n.checked_add(state.removed_to_model.len()))
                    .and_then(|n| n.checked_add(top_count))
                    .and_then(|n| n.checked_add(nested_count))
                    .and_then(|n| n.checked_add(state.locked_dimmed_object_ids.len()));
                if projected.is_none_or(|n| n > MAX_RECORDS) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(corr),
                        FamilyFieldV1::Plan,
                        "BlockEdit: BasePoint compensation would exceed plan record limit",
                        false,
                    ));
                }
            }

            state
                .working_table
                .set_definition_members(state.edited_definition_id, shifted_members)
                .map_err(|err| {
                    map_block_error(
                        err,
                        Some(corr),
                        FamilyFieldV1::BasePoint,
                        "BlockEdit: failed to update working definition members on BasePoint",
                    )
                })?;
            let _ = state
                .working_table
                .set_instance_transform(state.edited_instance_id, next_inst_xform);

            state.working_member_meta = shifted_meta;
            state.current_instance_transform = next_inst_xform;
            state.net_base_shift_compensation = next_base_shift;

            self.stage = StageV1::EditMode;
            Ok(self.await_step(None))
        }

        fn apply_edit_member(
            &mut self,
            member_id: ObjectId,
            edited_world_geometry: ExactGeometryV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let corr = self.correlation;
            if !edited_world_geometry.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(corr),
                    FamilyFieldV1::Geometry,
                    "BlockEdit: edited geometry contains non-finite values",
                    false,
                ));
            }
            let Some(state) = self.edit_state.as_mut() else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(corr),
                    FamilyFieldV1::Session,
                    "BlockEdit: not in edit mode",
                    false,
                ));
            };
            let inv = state.current_instance_transform.inverse().map_err(|err| {
                map_block_error(
                    err,
                    Some(corr),
                    FamilyFieldV1::Session,
                    "BlockEdit: active instance transform is singular",
                )
            })?;
            let mut members = state
                .working_table
                .definition(state.edited_definition_id)
                .map(|d| d.members.clone())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::MissingObject,
                        Some(corr),
                        FamilyFieldV1::DefinitionFacts,
                        "BlockEdit: edited definition missing from working block table",
                        false,
                    )
                })?;
            let Some(member) = members.iter_mut().find(|m| m.id == member_id) else {
                return Ok(self.retry(
                    ErrorCodeV1::MissingObject,
                    FamilyFieldV1::MemberId,
                    "BlockEdit: member not found in edited block",
                ));
            };
            let BlockMemberKind::Geometry { object_id, .. } = member.kind else {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::MemberId,
                    "BlockEdit: EditMember requires a geometry member",
                ));
            };
            let def_geom = edited_world_geometry.transformed(&inv).map_err(|err| {
                map_block_error(
                    err,
                    Some(corr),
                    FamilyFieldV1::Geometry,
                    "BlockEdit: geometry overflowed when mapping into definition space",
                )
            })?;
            member.kind = BlockMemberKind::Geometry {
                object_id,
                kind: def_geom.member_geometry_kind(),
            };
            state
                .working_table
                .set_definition_members(state.edited_definition_id, members)
                .map_err(|err| {
                    map_block_error(
                        err,
                        Some(corr),
                        FamilyFieldV1::Geometry,
                        "BlockEdit: failed to update working definition on EditMember",
                    )
                })?;

            let entry = state
                .working_member_meta
                .entry(member_id)
                .or_insert_with(|| MemberMetadata {
                    name: String::new(),
                    geometry: None,
                });
            entry.geometry = Some(def_geom);

            self.stage = StageV1::EditMode;
            Ok(self.await_step(None))
        }

        fn commit_save(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            let corr = self.correlation;
            let Some(state) = self.edit_state.as_ref() else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(corr),
                    FamilyFieldV1::Session,
                    "BlockEdit: not in edit mode",
                    false,
                ));
            };

            let edited_def = state
                .working_table
                .definition(state.edited_definition_id)
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::MissingObject,
                        Some(corr),
                        FamilyFieldV1::DefinitionFacts,
                        "BlockEdit: edited definition missing from working block table",
                        false,
                    )
                })?;

            let base_shifted = !state
                .net_base_shift_compensation
                .bit_eq(&AffineTransform4x4::IDENTITY);
            let mut updated_instances = Vec::new();
            let mut updated_nested_instances = Vec::new();
            let mut expected_operands = Vec::new();

            if let Some(meta) = self.object_meta.get(&state.edited_instance_id) {
                expected_operands.push(meta.operand);
            }

            if base_shifted {
                for inst in self.block_table.instances() {
                    if state.added_object_ids.contains(&inst.id) {
                        continue;
                    }
                    if inst.definition_id == state.edited_definition_id {
                        let new_transform = inst
                            .transform
                            .compose(&state.net_base_shift_compensation)
                            .map_err(|err| {
                                map_block_error(
                                    err,
                                    Some(corr),
                                    FamilyFieldV1::Plan,
                                    "BlockEdit: instance transform compensation overflowed",
                                )
                            })?;
                        updated_instances.push(InstanceTransformUpdateV1 {
                            instance_id: inst.id,
                            new_transform,
                        });
                        if inst.id != state.edited_instance_id {
                            if let Some(meta) = self.object_meta.get(&inst.id) {
                                expected_operands.push(meta.operand);
                            }
                        }
                    }
                }
                for def in self.block_table.definitions() {
                    if def.id == state.edited_definition_id {
                        continue;
                    }
                    for member in &def.members {
                        let BlockMemberKind::NestedInstance {
                            definition_id,
                            transform,
                            ..
                        } = member.kind
                        else {
                            continue;
                        };
                        if definition_id != state.edited_definition_id {
                            continue;
                        }
                        let new_transform = transform
                            .compose(&state.net_base_shift_compensation)
                            .map_err(|err| {
                            map_block_error(
                                err,
                                Some(corr),
                                FamilyFieldV1::Plan,
                                "BlockEdit: nested transform compensation overflowed",
                            )
                        })?;
                        updated_nested_instances.push(NestedInstanceTransformUpdateV1 {
                            parent_definition_id: def.id,
                            member_id: member.id,
                            new_transform,
                        });
                    }
                }
            }
            for added_id in &state.added_object_ids {
                if let Some(meta) = self.object_meta.get(added_id) {
                    expected_operands.push(meta.operand);
                }
            }

            let final_members: Vec<StoredMemberV1> = edited_def
                .members
                .iter()
                .map(|m| {
                    let meta = state.working_member_meta.get(&m.id);
                    StoredMemberV1 {
                        member: *m,
                        name: meta.map(|x| x.name.clone()).unwrap_or_default(),
                        geometry: meta.and_then(|x| x.geometry.clone()),
                    }
                })
                .collect();

            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: corr,
                expected_operands,
                consume_ids: state.added_object_ids.iter().copied().collect(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::BlockEdit {
                    edited_instance_id: state.edited_instance_id,
                    edited_definition_id: state.edited_definition_id,
                    final_members,
                    removed_to_model: state.removed_to_model.clone(),
                    net_base_shift_compensation: state.net_base_shift_compensation,
                    updated_instances,
                    updated_nested_instances,
                    unlock_undim_object_ids: state.locked_dimmed_object_ids.clone(),
                },
            };
            plan.validate()?;

            // Atomic commit onto a cloned BlockTable; self.block_table is only replaced on full success.
            let mut committed_table = self.block_table.clone();
            apply_plan_to_block_table(&mut committed_table, &plan, corr)?;

            // Commit succeeded; now swap state atomically.
            let taken = self.edit_state.take().ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(corr),
                    FamilyFieldV1::Session,
                    "BlockEdit: edit state missing during Save commit",
                    false,
                )
            })?;

            self.block_table = committed_table;

            // Synchronize side metadata with committed BlockTable.
            for added_id in &taken.added_object_ids {
                self.object_meta.remove(added_id);
            }
            for removed in &taken.removed_to_model {
                match &removed.world_object {
                    RemovedWorldObjectV1::NonInstance { object, geometry } => {
                        self.object_meta.insert(
                            object.id,
                            ObjectMetadata {
                                operand: OperandRefV1 {
                                    object_id: object.id,
                                    revision: 1,
                                    component: None,
                                },
                                name: removed.name.clone(),
                                dimmed: false,
                                geometry: geometry.clone(),
                            },
                        );
                    }
                    RemovedWorldObjectV1::Instance(inst) => {
                        self.object_meta.insert(
                            inst.id,
                            ObjectMetadata {
                                operand: OperandRefV1 {
                                    object_id: inst.id,
                                    revision: 1,
                                    component: None,
                                },
                                name: removed.name.clone(),
                                dimmed: false,
                                geometry: None,
                            },
                        );
                    }
                }
            }
            let prefix_keys: Vec<(BlockDefinitionId, ObjectId)> = self
                .member_meta
                .keys()
                .filter(|(def_id, _)| *def_id == taken.edited_definition_id)
                .copied()
                .collect();
            for key in prefix_keys {
                self.member_meta.remove(&key);
            }
            for (member_id, meta) in taken.working_member_meta {
                self.member_meta
                    .insert((taken.edited_definition_id, member_id), meta);
            }

            Ok(StepOutcomeV1::Ready { plan })
        }
    }

    /// Atomically applies a validated [`PlanV1`] to a [`BlockTable`].
    pub fn apply_plan_to_block_table(
        table: &mut BlockTable,
        plan: &PlanV1,
        corr: CorrelationV1,
    ) -> Result<(), ErrorV1> {
        plan.validate()?;
        let FamilyPlanV1::BlockEdit {
            edited_definition_id,
            final_members,
            removed_to_model,
            updated_instances,
            updated_nested_instances,
            ..
        } = &plan.family;

        let mut staged = table.clone();

        for &consumed_id in &plan.consume_ids {
            if staged.instance(consumed_id).is_some() {
                staged.remove_instance(consumed_id).map_err(|err| {
                    map_block_error(
                        err,
                        Some(corr),
                        FamilyFieldV1::Plan,
                        "BlockEdit: failed to consume added block instance",
                    )
                })?;
            } else if staged.is_non_instance(consumed_id) {
                staged.remove_non_instance(consumed_id).map_err(|err| {
                    map_block_error(
                        err,
                        Some(corr),
                        FamilyFieldV1::Plan,
                        "BlockEdit: failed to consume added non-instance object",
                    )
                })?;
            } else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::MissingObject,
                    Some(corr),
                    FamilyFieldV1::Plan,
                    "BlockEdit: consumed object missing from block table",
                    false,
                ));
            }
        }

        let new_members: Vec<BlockMember> = final_members.iter().map(|s| s.member).collect();
        staged
            .set_definition_members(*edited_definition_id, new_members)
            .map_err(|err| {
                map_block_error(
                    err,
                    Some(corr),
                    FamilyFieldV1::Plan,
                    "BlockEdit: failed to commit definition members",
                )
            })?;

        for upd in updated_instances {
            staged
                .set_instance_transform(upd.instance_id, upd.new_transform)
                .map_err(|err| {
                    map_block_error(
                        err,
                        Some(corr),
                        FamilyFieldV1::Plan,
                        "BlockEdit: failed to update instance transform",
                    )
                })?;
        }

        if !updated_nested_instances.is_empty() {
            let mut by_parent: BTreeMap<BlockDefinitionId, BTreeMap<ObjectId, AffineTransform4x4>> =
                BTreeMap::new();
            for nested in updated_nested_instances {
                by_parent
                    .entry(nested.parent_definition_id)
                    .or_default()
                    .insert(nested.member_id, nested.new_transform);
            }
            for (parent_def_id, updates) in by_parent {
                let Some(parent_def) = staged.definition(parent_def_id).cloned() else {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::MissingObject,
                        Some(corr),
                        FamilyFieldV1::Plan,
                        "BlockEdit: parent definition missing during nested BasePoint commit",
                        false,
                    ));
                };
                let mut updated_members = Vec::with_capacity(parent_def.members.len());
                for mut m in parent_def.members {
                    if let Some(&new_xform) = updates.get(&m.id) {
                        if let BlockMemberKind::NestedInstance {
                            instance_id,
                            definition_id,
                            ..
                        } = m.kind
                        {
                            m.kind = BlockMemberKind::NestedInstance {
                                instance_id,
                                definition_id,
                                transform: new_xform,
                            };
                        }
                    }
                    updated_members.push(m);
                }
                staged
                    .set_definition_members(parent_def_id, updated_members)
                    .map_err(|err| {
                        map_block_error(
                            err,
                            Some(corr),
                            FamilyFieldV1::Plan,
                            "BlockEdit: failed to update nested instance transform",
                        )
                    })?;
            }
        }

        for removed in removed_to_model {
            match &removed.world_object {
                RemovedWorldObjectV1::NonInstance { object, .. } => {
                    staged.add_non_instance(*object).map_err(|err| {
                        map_block_error(
                            err,
                            Some(corr),
                            FamilyFieldV1::Plan,
                            "BlockEdit: failed to add removed non-instance to model",
                        )
                    })?;
                }
                RemovedWorldObjectV1::Instance(inst) => {
                    staged.add_instance(inst.clone()).map_err(|err| {
                        map_block_error(
                            err,
                            Some(corr),
                            FamilyFieldV1::Plan,
                            "BlockEdit: failed to add removed instance to model",
                        )
                    })?;
                }
            }
        }

        *table = staged;
        Ok(())
    }

    fn allocate_unused_id(
        used: &BTreeSet<ObjectId>,
        seq: &mut u64,
        corr: CorrelationV1,
    ) -> Result<ObjectId, ErrorV1> {
        loop {
            let candidate = *seq;
            *seq = candidate.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(corr),
                    FamilyFieldV1::MemberId,
                    "BlockEdit: identifier counter exhausted",
                    false,
                )
            })?;
            if candidate != NIL_ID && !used.contains(&candidate) {
                return Ok(candidate);
            }
        }
    }

    fn pick_or_allocate_model_id(
        preferred: ObjectId,
        table: &BlockTable,
        used: &mut BTreeSet<ObjectId>,
        seq: &mut u64,
        corr: CorrelationV1,
    ) -> Result<ObjectId, ErrorV1> {
        let chosen = if preferred != NIL_ID
            && table.instance(preferred).is_none()
            && !table.is_non_instance(preferred)
            && !used.contains(&preferred)
        {
            preferred
        } else {
            loop {
                let cand = allocate_unused_id(used, seq, corr)?;
                if table.instance(cand).is_none() && !table.is_non_instance(cand) {
                    break cand;
                }
            }
        };
        used.insert(chosen);
        Ok(chosen)
    }

    fn map_block_error(
        err: BlockError,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
        context: &str,
    ) -> ErrorV1 {
        let code = match err {
            BlockError::NilId | BlockError::InvalidName | BlockError::DuplicateId => {
                ErrorCodeV1::InvalidIdentity
            }
            BlockError::DuplicateName => ErrorCodeV1::DuplicateRequest,
            BlockError::DefinitionNotFound | BlockError::InstanceNotFound => {
                ErrorCodeV1::MissingObject
            }
            BlockError::DefinitionInUse => ErrorCodeV1::UnsupportedRoute,
            BlockError::CycleDetected | BlockError::NestingDepthExceeded => {
                ErrorCodeV1::CycleDetected
            }
            BlockError::CapacityExceeded => ErrorCodeV1::LimitExceeded,
            BlockError::InvalidTransform | BlockError::InvalidMirrorNormal => {
                ErrorCodeV1::NonFinite
            }
            BlockError::SingularTransform | BlockError::NonOrthogonalTransform => {
                ErrorCodeV1::SingularTransform
            }
        };
        ErrorV1::new(code, corr, field, format!("{context}: {err}"), false)
    }

    fn validate_identity(corr: &CorrelationV1) -> Result<(), ErrorV1> {
        if corr.session_id == 0 || corr.request_id == 0 || corr.document_id == NIL_DOCUMENT_ID {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(*corr),
                FamilyFieldV1::Correlation,
                "BlockEdit: correlation identity must be non-nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(op: &OperandRefV1, corr: Option<CorrelationV1>) -> Result<(), ErrorV1> {
        if op.object_id == NIL_ID {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                corr,
                FamilyFieldV1::Operands,
                "BlockEdit: operand object_id must not be nil",
                false,
            ));
        }
        if let Some(comp) = op.component {
            if comp.owner_id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "BlockEdit: component owner_id must not be nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn geometry_payload_bytes(g: &ExactGeometryV1) -> usize {
        match g {
            ExactGeometryV1::Box { .. } | ExactGeometryV1::Cylinder { .. } => 96,
            ExactGeometryV1::Point(_) => 24,
            ExactGeometryV1::Curve { control_points, .. } => {
                control_points.len().saturating_mul(24)
            }
            ExactGeometryV1::Brep { faces, vertices } => faces
                .len()
                .saturating_add(vertices.len().saturating_mul(24)),
        }
    }

    fn validate_geometry_bounds(
        g: &ExactGeometryV1,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
        payload_bytes: &mut usize,
    ) -> Result<(), ErrorV1> {
        match g {
            ExactGeometryV1::Curve { control_points, .. } => {
                if control_points.len() > MAX_RECORDS {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        field,
                        "BlockEdit: curve control point count exceeds limit",
                        false,
                    ));
                }
            }
            ExactGeometryV1::Brep { faces, vertices } => {
                if faces.len() > MAX_RECORDS || vertices.len() > MAX_RECORDS {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        field,
                        "BlockEdit: brep face or vertex count exceeds limit",
                        false,
                    ));
                }
            }
            ExactGeometryV1::Box { .. }
            | ExactGeometryV1::Cylinder { .. }
            | ExactGeometryV1::Point(_) => {}
        }
        *payload_bytes = payload_bytes.saturating_add(geometry_payload_bytes(g));
        if *payload_bytes > MAX_PAYLOAD_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                "BlockEdit: geometry payload exceeds byte limit",
                false,
            ));
        }
        if !g.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "BlockEdit: geometry is non-finite or empty",
                false,
            ));
        }
        Ok(())
    }

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        let corr = Some(input.correlation);
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                corr,
                FamilyFieldV1::SchemaVersion,
                "BlockEdit: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                corr,
                FamilyFieldV1::Correlation,
                "BlockEdit: begin uses request_id 1",
                false,
            ));
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::Frame,
                    "BlockEdit: input frame is non-finite",
                    false,
                ));
            }
        }

        let table = &input.family.block_table;
        let mut total_records = input
            .operands
            .len()
            .checked_add(table.definition_count())
            .and_then(|n| n.checked_add(table.object_count()))
            .and_then(|n| n.checked_add(input.family.object_extras.len()))
            .and_then(|n| n.checked_add(input.family.member_extras.len()))
            .ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Session,
                    "BlockEdit: input record count overflows",
                    false,
                )
            })?;
        for def in table.definitions() {
            total_records = total_records
                .checked_add(def.members.len())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::DefinitionFacts,
                        "BlockEdit: definition member count overflows",
                        false,
                    )
                })?;
        }
        if total_records > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::Session,
                "BlockEdit: input exceeds record limit",
                false,
            ));
        }

        for op in &input.operands {
            validate_operand(op, corr)?;
        }

        let mut payload_bytes = 0usize;
        for def in table.definitions() {
            if def.name.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::DefinitionFacts,
                    "BlockEdit: definition name exceeds text limit",
                    false,
                ));
            }
            payload_bytes = payload_bytes.saturating_add(def.name.len());
        }

        let mut seen_member_extras = BTreeSet::new();
        for extra in &input.family.member_extras {
            if extra.definition_id == NIL_ID || extra.member_id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::DefinitionFacts,
                    "BlockEdit: member_extra IDs must not be nil",
                    false,
                ));
            }
            if !seen_member_extras.insert((extra.definition_id, extra.member_id)) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::DefinitionFacts,
                    "BlockEdit: duplicate member_extra entry",
                    false,
                ));
            }
            let Some(def) = table.definition(extra.definition_id) else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::MissingObject,
                    corr,
                    FamilyFieldV1::DefinitionFacts,
                    "BlockEdit: member_extra references unknown definition",
                    false,
                ));
            };
            let Some(member) = def.members.iter().find(|m| m.id == extra.member_id) else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::MissingObject,
                    corr,
                    FamilyFieldV1::DefinitionFacts,
                    "BlockEdit: member_extra references unknown member",
                    false,
                ));
            };
            if extra.name.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::DefinitionFacts,
                    "BlockEdit: member name exceeds text limit",
                    false,
                ));
            }
            payload_bytes = payload_bytes.saturating_add(extra.name.len());
            if let Some(g) = &extra.geometry {
                if !matches!(member.kind, BlockMemberKind::Geometry { .. }) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::DefinitionFacts,
                        "BlockEdit: nested instance member cannot carry geometry",
                        false,
                    ));
                }
                validate_geometry_bounds(g, corr, FamilyFieldV1::Geometry, &mut payload_bytes)?;
            }
        }

        let mut seen_object_extras = BTreeSet::new();
        for extra in &input.family.object_extras {
            validate_operand(&extra.operand, corr)?;
            let id = extra.operand.object_id;
            if !seen_object_extras.insert(id) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::ObjectFacts,
                    "BlockEdit: duplicate object_id in object_extras",
                    false,
                ));
            }
            let is_inst = table.instance(id).is_some();
            let is_non_inst = table.is_non_instance(id);
            if !is_inst && !is_non_inst {
                return Err(ErrorV1::new(
                    ErrorCodeV1::MissingObject,
                    corr,
                    FamilyFieldV1::ObjectFacts,
                    "BlockEdit: object_extra references object not in BlockTable",
                    false,
                ));
            }
            if extra.name.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::ObjectFacts,
                    "BlockEdit: object name exceeds text limit",
                    false,
                ));
            }
            payload_bytes = payload_bytes.saturating_add(extra.name.len());
            if let Some(g) = &extra.geometry {
                if is_inst {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::ObjectFacts,
                        "BlockEdit: block instance cannot carry non-instance geometry",
                        false,
                    ));
                }
                validate_geometry_bounds(g, corr, FamilyFieldV1::Geometry, &mut payload_bytes)?;
            }
        }

        if payload_bytes > MAX_PAYLOAD_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::Session,
                "BlockEdit: input text payload exceeds limit",
                false,
            ));
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let corr = Some(event.correlation);
        match &event.value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Text(text) => {
                    if text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Text,
                            "BlockEdit: text exceeds limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(ops) => {
                    if ops.len() > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Selection,
                            "BlockEdit: selection exceeds limit",
                            false,
                        ));
                    }
                    for op in ops {
                        validate_operand(op, corr)?;
                    }
                }
                ParsedInputV1::AddObjects(ids) => {
                    if ids.len() > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Selection,
                            "BlockEdit: add list exceeds limit",
                            false,
                        ));
                    }
                    for id in ids {
                        if *id == NIL_ID {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Selection,
                                "BlockEdit: object_id must not be nil",
                                false,
                            ));
                        }
                    }
                }
                ParsedInputV1::RemoveMembers(ids) => {
                    if ids.len() > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::MemberId,
                            "BlockEdit: remove list exceeds limit",
                            false,
                        ));
                    }
                    for id in ids {
                        if *id == NIL_ID {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::MemberId,
                                "BlockEdit: member_id must not be nil",
                                false,
                            ));
                        }
                    }
                }
                ParsedInputV1::Point(pt) | ParsedInputV1::SetBasePoint(pt) => {
                    if !all_finite(pt) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::BasePoint,
                            "BlockEdit: point contains non-finite values",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Scalar(val) => {
                    if !val.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::Session,
                            "BlockEdit: scalar is non-finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::PickInstance(id) | ParsedInputV1::PickMember(id) => {
                    if *id == NIL_ID {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Selection,
                            "BlockEdit: picked id must not be nil",
                            false,
                        ));
                    }
                }
                ParsedInputV1::EditMember {
                    member_id,
                    edited_world_geometry,
                } => {
                    if *member_id == NIL_ID {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::MemberId,
                            "BlockEdit: member_id must not be nil",
                            false,
                        ));
                    }
                    let mut payload = 0usize;
                    validate_geometry_bounds(
                        edited_world_geometry,
                        corr,
                        FamilyFieldV1::Geometry,
                        &mut payload,
                    )?;
                }
                ParsedInputV1::EditedGeometry(geom) => {
                    let mut payload = 0usize;
                    validate_geometry_bounds(geom, corr, FamilyFieldV1::Geometry, &mut payload)?;
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Option(_)
                | ParsedInputV1::Save
                | ParsedInputV1::Discard => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        corr,
                        FamilyFieldV1::SchemaVersion,
                        "BlockEdit: unsupported service reply schema version",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }
}
