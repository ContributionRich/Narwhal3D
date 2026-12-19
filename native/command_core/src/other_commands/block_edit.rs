// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline V1 command-state and planning engine for `BlockEdit` (#985).
//!
//! This module is an offline pure-Rust library contract under
//! `other_commands::block_edit::v1`. It does not allocate a production
//! `CommandId`, set `Executor::Native` in `catalog.rs`, add C ABI exports, or
//! mutate any host document directly. Production catalog/Python registration
//! remains deferred to preserve catalog/menubar/toolbar parity.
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
//! - Linked block definitions are refused terminally with `LinkedDefinitionReadOnly`.
//! - Direct and transitive cycle detection on `Add` returns a non-terminal
//!   `Refused` outcome (`CycleDetected`) so the active `BlockEdit` session
//!   stays open for further edits, `Save`, or `Discard`.

pub mod v1 {
    use crate::protocol::{Descriptor, OptionKind, OptionSpec, StepKind};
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

    const DETERMINANT_EPS: f64 = 1e-15;
    const AFFINE_ROW_TOL: f64 = 1e-12;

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
    pub type ObjectIdV1 = [u8; 16];
    pub type DefinitionIdV1 = [u8; 16];
    pub type MemberIdV1 = [u8; 16];
    pub type Transform4x4V1 = [[f64; 4]; 4];

    const NIL_ID: [u8; 16] = [0u8; 16];

    pub const IDENTITY_TRANSFORM: Transform4x4V1 = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];

    fn all_finite(vals: &[f64]) -> bool {
        vals.iter().all(|v| v.is_finite())
    }

    pub fn validate_affine_transform(m: &Transform4x4V1) -> Result<Transform4x4V1, &'static str> {
        let [r0, r1, r2, r3] = *m;
        if !all_finite(&r0) || !all_finite(&r1) || !all_finite(&r2) || !all_finite(&r3) {
            return Err("transform contains non-finite values");
        }
        let [b0, b1, b2, b3] = r3;
        if b0.abs() > AFFINE_ROW_TOL
            || b1.abs() > AFFINE_ROW_TOL
            || b2.abs() > AFFINE_ROW_TOL
            || (b3 - 1.0).abs() > AFFINE_ROW_TOL
        {
            return Err("transform bottom row must be [0, 0, 0, 1]");
        }
        Ok([r0, r1, r2, [0.0, 0.0, 0.0, 1.0]])
    }

    pub fn mul_4x4(a: &Transform4x4V1, b: &Transform4x4V1) -> Result<Transform4x4V1, &'static str> {
        let a_norm = validate_affine_transform(a)?;
        let b_norm = validate_affine_transform(b)?;
        let [a0, a1, a2, _] = a_norm;
        let [b0, b1, b2, b3] = b_norm;
        let dot_row = |r: [f64; 4], col_idx: usize| -> Result<f64, &'static str> {
            let [x0, x1, x2, x3] = r;
            let c0 = *b0.get(col_idx).ok_or("column index out of range")?;
            let c1 = *b1.get(col_idx).ok_or("column index out of range")?;
            let c2 = *b2.get(col_idx).ok_or("column index out of range")?;
            let c3 = *b3.get(col_idx).ok_or("column index out of range")?;
            let val = x0 * c0 + x1 * c1 + x2 * c2 + x3 * c3;
            if !val.is_finite() {
                return Err("matrix multiplication overflowed to non-finite");
            }
            Ok(val)
        };
        let row = |r: [f64; 4]| -> Result<[f64; 4], &'static str> {
            Ok([
                dot_row(r, 0)?,
                dot_row(r, 1)?,
                dot_row(r, 2)?,
                dot_row(r, 3)?,
            ])
        };
        Ok([row(a0)?, row(a1)?, row(a2)?, [0.0, 0.0, 0.0, 1.0]])
    }

    pub fn invert_affine_4x4(m: &Transform4x4V1) -> Result<Transform4x4V1, &'static str> {
        let norm = validate_affine_transform(m)?;
        let [r0, r1, r2, _] = norm;
        let [a00, a01, a02, tx] = r0;
        let [a10, a11, a12, ty] = r1;
        let [a20, a21, a22, tz] = r2;

        let c00 = a11 * a22 - a12 * a21;
        let c01 = -(a10 * a22 - a12 * a20);
        let c02 = a10 * a21 - a11 * a20;

        let c10 = -(a01 * a22 - a02 * a21);
        let c11 = a00 * a22 - a02 * a20;
        let c12 = -(a00 * a21 - a01 * a20);

        let c20 = a01 * a12 - a02 * a11;
        let c21 = -(a00 * a12 - a02 * a10);
        let c22 = a00 * a11 - a01 * a10;

        let det = a00 * c00 + a01 * c01 + a02 * c02;
        if !det.is_finite() || det.abs() <= DETERMINANT_EPS {
            return Err("transform is singular");
        }
        let inv_det = 1.0 / det;

        let i00 = c00 * inv_det;
        let i01 = c10 * inv_det;
        let i02 = c20 * inv_det;
        let i10 = c01 * inv_det;
        let i11 = c11 * inv_det;
        let i12 = c21 * inv_det;
        let i20 = c02 * inv_det;
        let i21 = c12 * inv_det;
        let i22 = c22 * inv_det;

        let itx = -(i00 * tx + i01 * ty + i02 * tz);
        let ity = -(i10 * tx + i11 * ty + i12 * tz);
        let itz = -(i20 * tx + i21 * ty + i22 * tz);

        let out = [
            [i00, i01, i02, itx],
            [i10, i11, i12, ity],
            [i20, i21, i22, itz],
            [0.0, 0.0, 0.0, 1.0],
        ];
        validate_affine_transform(&out)?;
        Ok(out)
    }

    pub fn translation_4x4(delta: Point3) -> Result<Transform4x4V1, &'static str> {
        if !all_finite(&delta) {
            return Err("translation delta is non-finite");
        }
        let [dx, dy, dz] = delta;
        Ok([
            [1.0, 0.0, 0.0, dx],
            [0.0, 1.0, 0.0, dy],
            [0.0, 0.0, 1.0, dz],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    pub fn transform_point_4x4(m: &Transform4x4V1, p: Point3) -> Result<Point3, &'static str> {
        if !all_finite(&p) {
            return Err("point contains non-finite coordinates");
        }
        let [px, py, pz] = p;
        let [r0, r1, r2, _] = *m;
        let out = [
            r0[0] * px + r0[1] * py + r0[2] * pz + r0[3],
            r1[0] * px + r1[1] * py + r1[2] * pz + r1[3],
            r2[0] * px + r2[1] * py + r2[2] * pz + r2[3],
        ];
        if !all_finite(&out) {
            return Err("transformed point is non-finite");
        }
        Ok(out)
    }

    pub fn transform_vector_4x4(m: &Transform4x4V1, v: Point3) -> Result<Point3, &'static str> {
        if !all_finite(&v) {
            return Err("vector contains non-finite coordinates");
        }
        let [vx, vy, vz] = v;
        let [r0, r1, r2, _] = *m;
        let out = [
            r0[0] * vx + r0[1] * vy + r0[2] * vz,
            r1[0] * vx + r1[1] * vy + r1[2] * vz,
            r2[0] * vx + r2[1] * vy + r2[2] * vz,
        ];
        if !all_finite(&out) {
            return Err("transformed vector is non-finite");
        }
        Ok(out)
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

        pub fn transformed(&self, m: &Transform4x4V1) -> Result<Self, &'static str> {
            validate_affine_transform(m)?;
            if !self.is_finite() {
                return Err("geometry is non-finite or empty");
            }
            match self {
                Self::Box {
                    origin,
                    x_axis,
                    y_axis,
                    z_axis,
                } => Ok(Self::Box {
                    origin: transform_point_4x4(m, *origin)?,
                    x_axis: transform_vector_4x4(m, *x_axis)?,
                    y_axis: transform_vector_4x4(m, *y_axis)?,
                    z_axis: transform_vector_4x4(m, *z_axis)?,
                }),
                Self::Cylinder {
                    base_center,
                    x_axis,
                    y_axis,
                    z_axis,
                } => Ok(Self::Cylinder {
                    base_center: transform_point_4x4(m, *base_center)?,
                    x_axis: transform_vector_4x4(m, *x_axis)?,
                    y_axis: transform_vector_4x4(m, *y_axis)?,
                    z_axis: transform_vector_4x4(m, *z_axis)?,
                }),
                Self::Curve {
                    degree,
                    closed,
                    control_points,
                } => {
                    let mut pts = Vec::with_capacity(control_points.len());
                    for pt in control_points {
                        pts.push(transform_point_4x4(m, *pt)?);
                    }
                    Ok(Self::Curve {
                        degree: *degree,
                        closed: *closed,
                        control_points: pts,
                    })
                }
                Self::Point(pt) => Ok(Self::Point(transform_point_4x4(m, *pt)?)),
                Self::Brep { faces, vertices } => {
                    let mut verts = Vec::with_capacity(vertices.len());
                    for pt in vertices {
                        verts.push(transform_point_4x4(m, *pt)?);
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
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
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

    /// Content of a member inside a block definition (in definition space).
    #[derive(Clone, Debug, PartialEq)]
    pub enum BlockMemberContentV1 {
        Geometry(ExactGeometryV1),
        Instance {
            definition_id: DefinitionIdV1,
            transform: Transform4x4V1,
        },
    }

    /// One member snapshot of a block definition.
    #[derive(Clone, Debug, PartialEq)]
    pub struct BlockMemberFactV1 {
        pub member_id: MemberIdV1,
        pub name: String,
        pub content: BlockMemberContentV1,
    }

    /// Authoritative snapshot of one block definition.
    #[derive(Clone, Debug, PartialEq)]
    pub struct BlockDefinitionFactV1 {
        pub definition_id: DefinitionIdV1,
        pub name: String,
        pub linked: bool,
        pub members: Vec<BlockMemberFactV1>,
    }

    /// Kind of a top-level model object.
    #[derive(Clone, Debug, PartialEq)]
    pub enum BlockObjectKindV1 {
        Geometry(ExactGeometryV1),
        Instance {
            definition_id: DefinitionIdV1,
            transform: Transform4x4V1,
        },
    }

    /// Authoritative snapshot of one top-level model object.
    #[derive(Clone, Debug, PartialEq)]
    pub struct BlockObjectFactV1 {
        pub operand: OperandRefV1,
        pub name: String,
        pub locked: bool,
        pub dimmed: bool,
        pub kind: BlockObjectKindV1,
    }

    /// Family-specific initial snapshot for `Session::begin`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub definitions: Vec<BlockDefinitionFactV1>,
        pub object_facts: Vec<BlockObjectFactV1>,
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
        PickInstance(ObjectIdV1),
        AddObjects(Vec<ObjectIdV1>),
        RemoveMembers(Vec<MemberIdV1>),
        SetBasePoint(Point3),
        PickMember(MemberIdV1),
        EditMember {
            member_id: MemberIdV1,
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

    /// World-space preview of one working member during `EditMode`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EditWorldMemberViewV1 {
        pub member_id: MemberIdV1,
        pub name: String,
        pub world_content: BlockMemberContentV1,
    }

    /// Live edit-mode snapshot exposed in `StepOutcomeV1::AwaitInput`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EditViewV1 {
        pub edited_instance_id: ObjectIdV1,
        pub edited_definition_id: DefinitionIdV1,
        pub current_instance_transform: Transform4x4V1,
        pub world_members: Vec<EditWorldMemberViewV1>,
        pub locked_dimmed_object_ids: Vec<ObjectIdV1>,
    }

    /// One stored member update inside `FamilyPlanV1::BlockEdit` (in definition space).
    #[derive(Clone, Debug, PartialEq)]
    pub struct StoredMemberV1 {
        pub member_id: MemberIdV1,
        pub name: String,
        pub content: BlockMemberContentV1,
    }

    /// One member moved out of the definition into model space on `Remove`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct RemovedMemberOutputV1 {
        pub source_member_id: MemberIdV1,
        pub name: String,
        pub world_kind: BlockObjectKindV1,
    }

    /// Per-instance transform compensation computed for `BasePoint` shifts.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InstanceTransformUpdateV1 {
        pub instance_id: ObjectIdV1,
        pub new_transform: Transform4x4V1,
    }

    /// Per-nested-member transform compensation computed for `BasePoint` shifts.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NestedInstanceTransformUpdateV1 {
        pub parent_definition_id: DefinitionIdV1,
        pub member_id: MemberIdV1,
        pub new_transform: Transform4x4V1,
    }

    /// Family-specific immutable commit plan emitted on `Save`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        BlockEdit {
            edited_instance_id: ObjectIdV1,
            edited_definition_id: DefinitionIdV1,
            final_members: Vec<StoredMemberV1>,
            removed_to_model: Vec<RemovedMemberOutputV1>,
            net_base_shift_compensation: Transform4x4V1,
            updated_instances: Vec<InstanceTransformUpdateV1>,
            updated_nested_instances: Vec<NestedInstanceTransformUpdateV1>,
            unlock_undim_object_ids: Vec<ObjectIdV1>,
        },
    }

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
            validate_affine_transform(net_base_shift_compensation).map_err(|msg| {
                ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::Plan,
                    format!("BlockEdit: invalid base shift transform: {msg}"),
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
            for member in final_members {
                if member.member_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Plan,
                        "BlockEdit: member id must not be nil",
                        false,
                    ));
                }
                payload_bytes = payload_bytes.saturating_add(member.name.len());
                match &member.content {
                    BlockMemberContentV1::Geometry(g) => {
                        validate_geometry_bounds(
                            g,
                            corr,
                            FamilyFieldV1::Geometry,
                            &mut payload_bytes,
                        )?;
                    }
                    BlockMemberContentV1::Instance {
                        definition_id,
                        transform,
                    } => {
                        if *definition_id == NIL_ID || *definition_id == *edited_definition_id {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::CycleDetected,
                                corr,
                                FamilyFieldV1::Plan,
                                "BlockEdit: direct cycle or nil definition in final members",
                                false,
                            ));
                        }
                        validate_affine_transform(transform).map_err(|_| {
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
                match &removed.world_kind {
                    BlockObjectKindV1::Geometry(g) => {
                        validate_geometry_bounds(
                            g,
                            corr,
                            FamilyFieldV1::Geometry,
                            &mut payload_bytes,
                        )?;
                    }
                    BlockObjectKindV1::Instance {
                        definition_id,
                        transform,
                    } => {
                        if *definition_id == NIL_ID {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "BlockEdit: removed instance definition id is nil",
                                false,
                            ));
                        }
                        validate_affine_transform(transform).map_err(|_| {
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
                validate_affine_transform(&upd.new_transform).map_err(|_| {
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
                validate_affine_transform(&nested.new_transform).map_err(|_| {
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
        SupplyEditedMemberGeometry { member_id: MemberIdV1 },
        Closed,
    }

    #[derive(Clone, Debug)]
    struct EditState {
        edited_instance_id: ObjectIdV1,
        edited_definition_id: DefinitionIdV1,
        current_instance_transform: Transform4x4V1,
        net_base_shift_compensation: Transform4x4V1,
        working_members: BTreeMap<MemberIdV1, BlockMemberFactV1>,
        used_member_ids: BTreeSet<MemberIdV1>,
        added_object_ids: BTreeSet<ObjectIdV1>,
        removed_to_model: Vec<RemovedMemberOutputV1>,
        locked_dimmed_object_ids: Vec<ObjectIdV1>,
        next_member_seq: u64,
    }

    /// Independent offline `BlockEdit` command session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        definitions: BTreeMap<DefinitionIdV1, BlockDefinitionFactV1>,
        objects: BTreeMap<ObjectIdV1, BlockObjectFactV1>,
        stage: StageV1,
        edit_state: Option<EditState>,
    }

    impl Session {
        /// Validates the complete initial snapshot and starts at `SelectInstance`
        /// (or immediately enters `EditMode` / refuses if an operand was preselected).
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let corr = input.correlation;
            let mut definitions = BTreeMap::new();
            for mut def in input.family.definitions {
                for member in &mut def.members {
                    if let BlockMemberContentV1::Instance { transform, .. } = &mut member.content {
                        *transform = validate_affine_transform(transform).map_err(|_| {
                            ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(corr),
                                FamilyFieldV1::DefinitionFacts,
                                "BlockEdit: nested member transform is invalid",
                                false,
                            )
                        })?;
                    }
                }
                definitions.insert(def.definition_id, def);
            }
            let mut objects = BTreeMap::new();
            for mut obj in input.family.object_facts {
                if let BlockObjectKindV1::Instance { transform, .. } = &mut obj.kind {
                    *transform = validate_affine_transform(transform).map_err(|_| {
                        ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(corr),
                            FamilyFieldV1::ObjectFacts,
                            "BlockEdit: instance transform is invalid",
                            false,
                        )
                    })?;
                }
                objects.insert(obj.operand.object_id, obj);
            }

            let mut session = Self {
                session_id: corr.session_id,
                document_id: corr.document_id,
                correlation: corr,
                revision: corr.document_revision,
                definitions,
                objects,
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
            let mut world_members = Vec::with_capacity(state.working_members.len());
            for member in state.working_members.values() {
                let world_content = match &member.content {
                    BlockMemberContentV1::Geometry(g) => {
                        match g.transformed(&state.current_instance_transform) {
                            Ok(transformed) => BlockMemberContentV1::Geometry(transformed),
                            Err(_) => return None,
                        }
                    }
                    BlockMemberContentV1::Instance {
                        definition_id,
                        transform,
                    } => match mul_4x4(&state.current_instance_transform, transform) {
                        Ok(combined) => BlockMemberContentV1::Instance {
                            definition_id: *definition_id,
                            transform: combined,
                        },
                        Err(_) => return None,
                    },
                };
                world_members.push(EditWorldMemberViewV1 {
                    member_id: member.member_id,
                    name: member.name.clone(),
                    world_content,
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
            if let Some(obj) = self.objects.get(&operand.object_id) {
                if operand.revision != obj.operand.revision {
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

        fn try_pick_instance(&mut self, object_id: ObjectIdV1) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(obj) = self.objects.get(&object_id).cloned() else {
                return Ok(self.retry(
                    ErrorCodeV1::MissingObject,
                    FamilyFieldV1::Selection,
                    "BlockEdit: selected object does not exist",
                ));
            };
            let (def_id, xform) = match obj.kind {
                BlockObjectKindV1::Instance {
                    definition_id,
                    transform,
                } => (definition_id, transform),
                BlockObjectKindV1::Geometry(_) => {
                    return Ok(self.retry(
                        ErrorCodeV1::NotBlockInstance,
                        FamilyFieldV1::Selection,
                        "BlockEdit: selected object is not a block instance; select a block instance",
                    ));
                }
            };
            if invert_affine_4x4(&xform).is_err() {
                return Ok(StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::SingularTransform,
                        Some(self.correlation),
                        FamilyFieldV1::Selection,
                        "BlockEdit: block instance transform is singular",
                        false,
                    ),
                    terminal: true,
                });
            }
            let Some(def) = self.definitions.get(&def_id).cloned() else {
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
            if def.linked {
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

            let mut working_members = BTreeMap::new();
            let mut used_member_ids = BTreeSet::new();
            for m in def.members {
                used_member_ids.insert(m.member_id);
                working_members.insert(m.member_id, m);
            }
            let locked_dimmed_object_ids: Vec<ObjectIdV1> = self
                .objects
                .iter()
                .filter_map(|(id, o)| {
                    if *id != object_id && (!o.locked || !o.dimmed) {
                        Some(*id)
                    } else {
                        None
                    }
                })
                .collect();

            self.edit_state = Some(EditState {
                edited_instance_id: object_id,
                edited_definition_id: def_id,
                current_instance_transform: xform,
                net_base_shift_compensation: IDENTITY_TRANSFORM,
                working_members,
                used_member_ids,
                added_object_ids: BTreeSet::new(),
                removed_to_model: Vec::new(),
                locked_dimmed_object_ids,
                next_member_seq: 1,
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
                ParsedInputV1::Discard => Ok(StepOutcomeV1::NoChange {
                    reason: FamilyNoChangeV1::Discarded,
                }),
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
                BlockEditOptionV1::Discard => Ok(StepOutcomeV1::NoChange {
                    reason: FamilyNoChangeV1::Discarded,
                }),
            }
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
                        if let Some(obj) = self.objects.get(&op.object_id) {
                            if op.revision != obj.operand.revision {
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
                    let exists = self
                        .edit_state
                        .as_ref()
                        .is_some_and(|s| s.working_members.contains_key(&member_id));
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
            member_id: MemberIdV1,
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

        fn definition_reaches(
            &self,
            start_def: DefinitionIdV1,
            target_def: DefinitionIdV1,
            working: Option<(DefinitionIdV1, &BTreeMap<MemberIdV1, BlockMemberFactV1>)>,
        ) -> bool {
            if start_def == target_def {
                return true;
            }
            let mut stack = vec![start_def];
            let mut visited = BTreeSet::new();
            while let Some(cur) = stack.pop() {
                if !visited.insert(cur) {
                    continue;
                }
                let members: Vec<BlockMemberContentV1> = match working {
                    Some((ov_id, ov_map)) if cur == ov_id => {
                        ov_map.values().map(|m| m.content.clone()).collect()
                    }
                    _ => match self.definitions.get(&cur) {
                        Some(d) => d.members.iter().map(|m| m.content.clone()).collect(),
                        None => continue,
                    },
                };
                for content in members {
                    if let BlockMemberContentV1::Instance { definition_id, .. } = content {
                        if definition_id == target_def {
                            return true;
                        }
                        if !visited.contains(&definition_id) {
                            stack.push(definition_id);
                        }
                    }
                }
            }
            false
        }

        fn apply_add_objects(&mut self, ids: &[ObjectIdV1]) -> Result<StepOutcomeV1, ErrorV1> {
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
            let inv = invert_affine_4x4(&cur_xform).map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::SingularTransform,
                    Some(self.correlation),
                    FamilyFieldV1::Session,
                    "BlockEdit: active instance transform is singular",
                    false,
                )
            })?;

            let mut batch_ids = BTreeSet::new();
            let mut staged_adds = Vec::with_capacity(ids.len());
            for &obj_id in ids {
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
                let Some(obj) = self.objects.get(&obj_id) else {
                    return Ok(self.retry(
                        ErrorCodeV1::MissingObject,
                        FamilyFieldV1::Selection,
                        "BlockEdit: selected object does not exist",
                    ));
                };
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
                let content = match &obj.kind {
                    BlockObjectKindV1::Geometry(g) => {
                        let def_g = g.transformed(&inv).map_err(|_| {
                            ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(self.correlation),
                                FamilyFieldV1::Geometry,
                                "BlockEdit: geometry overflowed when mapping into definition space",
                                false,
                            )
                        })?;
                        BlockMemberContentV1::Geometry(def_g)
                    }
                    BlockObjectKindV1::Instance {
                        definition_id,
                        transform,
                    } => {
                        let working_ref = self.edit_state.as_ref().map(|s| &s.working_members);
                        let reaches = match working_ref {
                            Some(map) => self.definition_reaches(
                                *definition_id,
                                edited_def_id,
                                Some((edited_def_id, map)),
                            ),
                            None => self.definition_reaches(*definition_id, edited_def_id, None),
                        };
                        if *definition_id == edited_def_id || reaches {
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
                        let def_xform = mul_4x4(&inv, transform).map_err(|_| {
                            ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(self.correlation),
                                FamilyFieldV1::Session,
                                "BlockEdit: transform overflowed during Add",
                                false,
                            )
                        })?;
                        BlockMemberContentV1::Instance {
                            definition_id: *definition_id,
                            transform: def_xform,
                        }
                    }
                };
                staged_adds.push((obj_id, obj.name.clone(), content));
            }

            let Some(state) = self.edit_state.as_mut() else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Session,
                    "BlockEdit: not in edit mode",
                    false,
                ));
            };
            if state
                .working_members
                .len()
                .checked_add(staged_adds.len())
                .is_none_or(|n| n > MAX_RECORDS)
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "BlockEdit: final member count exceeds limit",
                    false,
                ));
            }
            for (obj_id, name, content) in staged_adds {
                let member_id = loop {
                    let seq = state.next_member_seq;
                    state.next_member_seq = seq.checked_add(1).ok_or_else(|| {
                        ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(self.correlation),
                            FamilyFieldV1::MemberId,
                            "BlockEdit: member id counter exhausted",
                            false,
                        )
                    })?;
                    let mut cand = [0u8; 16];
                    cand[0] = b'B';
                    cand[1] = b'M';
                    cand[8..16].copy_from_slice(&seq.to_le_bytes());
                    if !state.working_members.contains_key(&cand)
                        && state.used_member_ids.insert(cand)
                    {
                        break cand;
                    }
                };
                state.working_members.insert(
                    member_id,
                    BlockMemberFactV1 {
                        member_id,
                        name,
                        content,
                    },
                );
                state.added_object_ids.insert(obj_id);
            }
            self.stage = StageV1::EditMode;
            Ok(self.await_step(None))
        }

        fn apply_remove_members(&mut self, ids: &[MemberIdV1]) -> Result<StepOutcomeV1, ErrorV1> {
            if ids.is_empty() {
                self.stage = StageV1::EditMode;
                return Ok(self.await_step(None));
            }
            let Some(state) = self.edit_state.as_mut() else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Session,
                    "BlockEdit: not in edit mode",
                    false,
                ));
            };
            for &id in ids {
                if !state.working_members.contains_key(&id) {
                    return Ok(self.retry(
                        ErrorCodeV1::MissingObject,
                        FamilyFieldV1::MemberId,
                        "BlockEdit: member not found in edited block",
                    ));
                }
            }
            for &id in ids {
                if let Some(member) = state.working_members.remove(&id) {
                    let world_kind = match &member.content {
                        BlockMemberContentV1::Geometry(g) => BlockObjectKindV1::Geometry(
                            g.transformed(&state.current_instance_transform)
                                .map_err(|_| {
                                    ErrorV1::new(
                                        ErrorCodeV1::NonFinite,
                                        Some(self.correlation),
                                        FamilyFieldV1::Geometry,
                                        "BlockEdit: geometry overflowed during Remove",
                                        false,
                                    )
                                })?,
                        ),
                        BlockMemberContentV1::Instance {
                            definition_id,
                            transform,
                        } => BlockObjectKindV1::Instance {
                            definition_id: *definition_id,
                            transform: mul_4x4(&state.current_instance_transform, transform)
                                .map_err(|_| {
                                    ErrorV1::new(
                                        ErrorCodeV1::NonFinite,
                                        Some(self.correlation),
                                        FamilyFieldV1::Session,
                                        "BlockEdit: transform overflowed during Remove",
                                        false,
                                    )
                                })?,
                        },
                    };
                    state.removed_to_model.push(RemovedMemberOutputV1 {
                        source_member_id: id,
                        name: member.name,
                        world_kind,
                    });
                }
            }
            self.stage = StageV1::EditMode;
            Ok(self.await_step(None))
        }

        fn apply_base_point(&mut self, new_base_world: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            if !all_finite(&new_base_world) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::BasePoint,
                    "BlockEdit: base point contains non-finite values",
                    false,
                ));
            }
            let objects = &self.objects;
            let definitions = &self.definitions;
            let Some(state) = self.edit_state.as_mut() else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Session,
                    "BlockEdit: not in edit mode",
                    false,
                ));
            };
            let inv = invert_affine_4x4(&state.current_instance_transform).map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::SingularTransform,
                    Some(self.correlation),
                    FamilyFieldV1::Session,
                    "BlockEdit: active instance transform is singular",
                    false,
                )
            })?;
            let delta_def = transform_point_4x4(&inv, new_base_world).map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::BasePoint,
                    "BlockEdit: base point mapping overflowed",
                    false,
                )
            })?;
            let t_neg =
                translation_4x4([-delta_def[0], -delta_def[1], -delta_def[2]]).map_err(|_| {
                    ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        Some(self.correlation),
                        FamilyFieldV1::BasePoint,
                        "BlockEdit: base point translation is non-finite",
                        false,
                    )
                })?;
            let t_pos = translation_4x4(delta_def).map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::BasePoint,
                    "BlockEdit: base point compensation is non-finite",
                    false,
                )
            })?;

            let mut shifted = BTreeMap::new();
            for (id, member) in &state.working_members {
                let shifted_content = match &member.content {
                    BlockMemberContentV1::Geometry(g) => {
                        BlockMemberContentV1::Geometry(g.transformed(&t_neg).map_err(|_| {
                            ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(self.correlation),
                                FamilyFieldV1::Geometry,
                                "BlockEdit: member shift overflowed",
                                false,
                            )
                        })?)
                    }
                    BlockMemberContentV1::Instance {
                        definition_id,
                        transform,
                    } => BlockMemberContentV1::Instance {
                        definition_id: *definition_id,
                        transform: mul_4x4(&t_neg, transform).map_err(|_| {
                            ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                Some(self.correlation),
                                FamilyFieldV1::BasePoint,
                                "BlockEdit: nested member shift overflowed",
                                false,
                            )
                        })?,
                    },
                };
                shifted.insert(
                    *id,
                    BlockMemberFactV1 {
                        member_id: member.member_id,
                        name: member.name.clone(),
                        content: shifted_content,
                    },
                );
            }

            let next_inst_xform =
                mul_4x4(&state.current_instance_transform, &t_pos).map_err(|_| {
                    ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        Some(self.correlation),
                        FamilyFieldV1::BasePoint,
                        "BlockEdit: instance transform compensation overflowed",
                        false,
                    )
                })?;
            let next_base_shift =
                mul_4x4(&state.net_base_shift_compensation, &t_pos).map_err(|_| {
                    ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        Some(self.correlation),
                        FamilyFieldV1::BasePoint,
                        "BlockEdit: base shift compensation overflowed",
                        false,
                    )
                })?;

            // Ensure BasePoint compensation will not push Save over MAX_RECORDS.
            if next_base_shift != IDENTITY_TRANSFORM {
                let top_count = objects
                    .values()
                    .filter(|obj| {
                        !state.added_object_ids.contains(&obj.operand.object_id)
                            && matches!(
                                obj.kind,
                                BlockObjectKindV1::Instance { definition_id, .. }
                                    if definition_id == state.edited_definition_id
                            )
                    })
                    .count();
                let nested_count: usize = definitions
                    .iter()
                    .filter(|(def_id, _)| **def_id != state.edited_definition_id)
                    .map(|(_, def)| {
                        def.members
                            .iter()
                            .filter(|m| {
                                matches!(
                                    m.content,
                                    BlockMemberContentV1::Instance { definition_id, .. }
                                        if definition_id == state.edited_definition_id
                                )
                            })
                            .count()
                    })
                    .sum();
                let other_expected = top_count.saturating_sub(1); // edited instance counted once
                let projected = 1usize
                    .checked_add(other_expected)
                    .and_then(|n| n.checked_add(state.added_object_ids.len() * 2))
                    .and_then(|n| n.checked_add(shifted.len()))
                    .and_then(|n| n.checked_add(state.removed_to_model.len()))
                    .and_then(|n| n.checked_add(top_count))
                    .and_then(|n| n.checked_add(nested_count))
                    .and_then(|n| n.checked_add(state.locked_dimmed_object_ids.len()));
                if projected.is_none_or(|n| n > MAX_RECORDS) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(self.correlation),
                        FamilyFieldV1::Plan,
                        "BlockEdit: BasePoint compensation would exceed plan record limit",
                        false,
                    ));
                }
            }

            state.working_members = shifted;
            state.current_instance_transform = next_inst_xform;
            state.net_base_shift_compensation = next_base_shift;

            self.stage = StageV1::EditMode;
            Ok(self.await_step(None))
        }

        fn apply_edit_member(
            &mut self,
            member_id: MemberIdV1,
            edited_world_geometry: ExactGeometryV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if !edited_world_geometry.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Geometry,
                    "BlockEdit: edited geometry contains non-finite values",
                    false,
                ));
            }
            let Some(state) = self.edit_state.as_mut() else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Session,
                    "BlockEdit: not in edit mode",
                    false,
                ));
            };
            let inv = invert_affine_4x4(&state.current_instance_transform).map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::SingularTransform,
                    Some(self.correlation),
                    FamilyFieldV1::Session,
                    "BlockEdit: active instance transform is singular",
                    false,
                )
            })?;
            let Some(member) = state.working_members.get_mut(&member_id) else {
                return Ok(self.retry(
                    ErrorCodeV1::MissingObject,
                    FamilyFieldV1::MemberId,
                    "BlockEdit: member not found in edited block",
                ));
            };
            if !matches!(member.content, BlockMemberContentV1::Geometry(_)) {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::MemberId,
                    "BlockEdit: EditMember requires a geometry member",
                ));
            }
            let def_geom = edited_world_geometry.transformed(&inv).map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Geometry,
                    "BlockEdit: geometry overflowed when mapping into definition space",
                    false,
                )
            })?;
            member.content = BlockMemberContentV1::Geometry(def_geom);
            self.stage = StageV1::EditMode;
            Ok(self.await_step(None))
        }

        fn commit_save(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(state) = self.edit_state.take() else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::Session,
                    "BlockEdit: not in edit mode",
                    false,
                ));
            };

            let base_shifted = state.net_base_shift_compensation != IDENTITY_TRANSFORM;
            let mut updated_instances = Vec::new();
            let mut updated_nested_instances = Vec::new();
            let mut expected_operands = Vec::new();

            if let Some(edited_obj) = self.objects.get(&state.edited_instance_id) {
                expected_operands.push(edited_obj.operand);
            }

            if base_shifted {
                for obj in self.objects.values() {
                    if state.added_object_ids.contains(&obj.operand.object_id) {
                        continue;
                    }
                    if let BlockObjectKindV1::Instance {
                        definition_id,
                        transform,
                    } = obj.kind
                    {
                        if definition_id == state.edited_definition_id {
                            let new_transform =
                                mul_4x4(&transform, &state.net_base_shift_compensation).map_err(
                                    |_| {
                                        ErrorV1::new(
                                            ErrorCodeV1::NonFinite,
                                            Some(self.correlation),
                                            FamilyFieldV1::Plan,
                                            "BlockEdit: instance transform compensation overflowed",
                                            false,
                                        )
                                    },
                                )?;
                            updated_instances.push(InstanceTransformUpdateV1 {
                                instance_id: obj.operand.object_id,
                                new_transform,
                            });
                            if obj.operand.object_id != state.edited_instance_id {
                                expected_operands.push(obj.operand);
                            }
                        }
                    }
                }
                for (parent_def_id, def) in &self.definitions {
                    if *parent_def_id == state.edited_definition_id {
                        continue;
                    }
                    for member in &def.members {
                        let BlockMemberContentV1::Instance {
                            definition_id,
                            transform,
                        } = member.content
                        else {
                            continue;
                        };
                        if definition_id != state.edited_definition_id {
                            continue;
                        }
                        let new_transform = mul_4x4(&transform, &state.net_base_shift_compensation)
                            .map_err(|_| {
                                ErrorV1::new(
                                    ErrorCodeV1::NonFinite,
                                    Some(self.correlation),
                                    FamilyFieldV1::Plan,
                                    "BlockEdit: nested transform compensation overflowed",
                                    false,
                                )
                            })?;
                        updated_nested_instances.push(NestedInstanceTransformUpdateV1 {
                            parent_definition_id: *parent_def_id,
                            member_id: member.member_id,
                            new_transform,
                        });
                    }
                }
            }
            for added_id in &state.added_object_ids {
                if let Some(obj) = self.objects.get(added_id) {
                    expected_operands.push(obj.operand);
                }
            }

            let final_members: Vec<StoredMemberV1> = state
                .working_members
                .into_values()
                .map(|m| StoredMemberV1 {
                    member_id: m.member_id,
                    name: m.name,
                    content: m.content,
                })
                .collect();

            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands,
                consume_ids: state.added_object_ids.into_iter().collect(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::BlockEdit {
                    edited_instance_id: state.edited_instance_id,
                    edited_definition_id: state.edited_definition_id,
                    final_members,
                    removed_to_model: state.removed_to_model,
                    net_base_shift_compensation: state.net_base_shift_compensation,
                    updated_instances,
                    updated_nested_instances,
                    unlock_undim_object_ids: state.locked_dimmed_object_ids,
                },
            };
            plan.validate()?;
            Ok(StepOutcomeV1::Ready { plan })
        }
    }

    fn validate_identity(corr: &CorrelationV1) -> Result<(), ErrorV1> {
        if corr.session_id == 0 || corr.request_id == 0 || corr.document_id == NIL_ID {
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
        let mut total_records = input.operands.len();
        total_records = total_records
            .checked_add(input.family.definitions.len())
            .and_then(|n| n.checked_add(input.family.object_facts.len()))
            .ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Session,
                    "BlockEdit: input record count overflows",
                    false,
                )
            })?;
        for def in &input.family.definitions {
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
        let mut def_ids = BTreeSet::new();
        for def in &input.family.definitions {
            if def.definition_id == NIL_ID || !def_ids.insert(def.definition_id) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::DefinitionFacts,
                    "BlockEdit: definition_id must be non-nil and unique",
                    false,
                ));
            }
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
            let mut member_ids = BTreeSet::new();
            for member in &def.members {
                if member.member_id == NIL_ID || !member_ids.insert(member.member_id) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::DefinitionFacts,
                        "BlockEdit: member_id must be non-nil and unique",
                        false,
                    ));
                }
                if member.name.len() > MAX_TEXT_BYTES {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::DefinitionFacts,
                        "BlockEdit: member name exceeds text limit",
                        false,
                    ));
                }
                payload_bytes = payload_bytes.saturating_add(member.name.len());
                match &member.content {
                    BlockMemberContentV1::Geometry(g) => {
                        validate_geometry_bounds(
                            g,
                            corr,
                            FamilyFieldV1::Geometry,
                            &mut payload_bytes,
                        )?;
                    }
                    BlockMemberContentV1::Instance {
                        definition_id,
                        transform,
                    } => {
                        if *definition_id == NIL_ID {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::DefinitionFacts,
                                "BlockEdit: nested definition_id is nil",
                                false,
                            ));
                        }
                        if validate_affine_transform(transform).is_err() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                corr,
                                FamilyFieldV1::DefinitionFacts,
                                "BlockEdit: nested member transform is invalid",
                                false,
                            ));
                        }
                    }
                }
            }
        }
        for def in &input.family.definitions {
            for member in &def.members {
                if let BlockMemberContentV1::Instance { definition_id, .. } = member.content {
                    if !def_ids.contains(&definition_id) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::MissingObject,
                            corr,
                            FamilyFieldV1::DefinitionFacts,
                            "BlockEdit: nested member references unknown definition_id",
                            false,
                        ));
                    }
                }
            }
        }

        let mut obj_ids = BTreeSet::new();
        for obj in &input.family.object_facts {
            validate_operand(&obj.operand, corr)?;
            if !obj_ids.insert(obj.operand.object_id) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::ObjectFacts,
                    "BlockEdit: duplicate object_id in object_facts",
                    false,
                ));
            }
            if obj.name.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::ObjectFacts,
                    "BlockEdit: object name exceeds text limit",
                    false,
                ));
            }
            payload_bytes = payload_bytes.saturating_add(obj.name.len());
            match &obj.kind {
                BlockObjectKindV1::Geometry(g) => {
                    validate_geometry_bounds(g, corr, FamilyFieldV1::Geometry, &mut payload_bytes)?;
                }
                BlockObjectKindV1::Instance {
                    definition_id,
                    transform,
                } => {
                    if *definition_id == NIL_ID {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::ObjectFacts,
                            "BlockEdit: instance definition_id is nil",
                            false,
                        ));
                    }
                    if !def_ids.contains(definition_id) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::MissingObject,
                            corr,
                            FamilyFieldV1::DefinitionFacts,
                            "BlockEdit: instance references unknown definition_id",
                            false,
                        ));
                    }
                    if validate_affine_transform(transform).is_err() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::ObjectFacts,
                            "BlockEdit: instance transform is invalid",
                            false,
                        ));
                    }
                }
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
