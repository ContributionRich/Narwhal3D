// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline native V1 command-state, exact-geometry explosion engine, and
//! planning foundation for `ExplodeBlock` (Issue `#993`), built directly on
//! the shared [`narwhal_document_core::blocks`] block table and
//! [`AffineTransform4x4`].
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** under
//! `other_commands::explode_block::v1`. `ExplodeBlock` is not yet registered in
//! `narwhal3d/commands.py` (`BASE` / `LATE` / `command_registry_*.tsv`), so this
//! module does **not** allocate a production `CommandId`, set `Executor::Native`,
//! add C ABI exports, modify `catalog.rs` or `engine.rs`, or touch any Python
//! files.
//!
//! # OURS Compatibility Choices
//!
//! - `AllBlocks=No` (default): explodes each selected block instance one level,
//!   emitting nested sub-instances with composed `outer * inner` transforms via
//!   [`AffineTransform4x4::compose`].
//! - `AllBlocks=Yes`: explodes each selected block instance and all nested
//!   sub-blocks recursively down to plain geometry objects.
//! - `GroupOutput=No` (default): exploded outputs are ungrouped.
//! - `GroupOutput=Yes`: each selected block instance's exploded outputs are
//!   placed in a distinct new group (one group per selected instance).
//! - Non-block-instance objects in the selection are ignored with an explicit
//!   count message; selecting zero block instances exits with `NoChange` and
//!   creates no Undo record.
//! - Cancelling at any live prompt (`AwaitInput` or `AwaitService`) leaves the
//!   document unchanged and creates no Undo record.
//! - Committing a `Ready` plan carries `HistoryIntentV1::ExistingSingleRecordOnApply`
//!   for a single Undo step.

/// Version 1 offline Rust contract for `ExplodeBlock`.
pub mod v1 {
    use crate::protocol::{strip, Descriptor, OptionKind, OptionSpec, StepKind, Value};
    pub use narwhal_document_core::blocks::{
        AffineTransform4x4, BlockDefinition, BlockDefinitionId, BlockError, BlockInstance,
        BlockLinkMode, BlockMember, BlockMemberKind, BlockTable, GroupId, LayerId,
        MemberGeometryKind, NonInstanceObject, ObjectId, ObjectState, TrsDecomposition,
        MAX_NESTING_DEPTH, NIL_ID, SCALE_MATCH_TOLERANCE, SINGULAR_TOLERANCE,
    };
    use narwhal_pure_core::detmath::DetMath;
    use std::collections::{BTreeMap, BTreeSet};
    use std::f64::consts::{FRAC_PI_2, PI, SQRT_2, TAU};

    /// Required V1 schema version for all inputs, events, service messages,
    /// steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit: maximum total records across nested lists.
    pub const MAX_RECORDS_V1: usize = 65_536;

    /// OURS V1 resource limit: maximum planned output items across one `PlanV1`.
    pub const MAX_OUTPUT_INSTANCES_V1: usize = 65_536;

    /// OURS V1 resource limit: maximum total recursive traversal visits across one explode batch.
    pub const MAX_TRAVERSAL_VISITS_V1: usize = 262_144;

    /// OURS V1 resource limit: maximum UTF-8 byte length for any text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;

    /// OURS V1 resource limit: maximum aggregate UTF-8/token payload bytes.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// Default maximum nesting depth for recursive block explosion, matching
    /// [`narwhal_document_core::blocks::MAX_NESTING_DEPTH`].
    pub const DEFAULT_MAX_DEPTH_V1: usize = MAX_NESTING_DEPTH;

    /// Upper ceiling for configurable maximum nesting depth.
    pub const MAX_DEPTH_CEILING_V1: usize = 256;

    /// Relative tolerance for similarity / circular-preserving frame classification.
    const SIMILARITY_REL_TOL: f64 = 1e-12;

    /// Minimum norm for valid frame axis vectors.
    const AXIS_NORM_EPS: f64 = 1e-12;

    /// Tolerance for unit-length / orthogonality validation of geometry frames.
    const FRAME_ORTHO_TOL: f64 = 1e-9;

    /// Prompt displayed while selecting block instances.
    pub const EXPLODE_BLOCK_SELECT_PROMPT: &str = "Select block instances to explode:";

    /// Three-dimensional point or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    fn is_nil_id(id: u64) -> bool {
        id == NIL_ID
    }

    fn all_finite_3(p: Point3) -> bool {
        let [x, y, z] = p;
        x.is_finite() && y.is_finite() && z.is_finite()
    }

    fn vec_dot(a: Point3, b: Point3) -> f64 {
        let [ax, ay, az] = a;
        let [bx, by, bz] = b;
        ax * bx + ay * by + az * bz
    }

    fn vec_cross(a: Point3, b: Point3) -> Point3 {
        let [ax, ay, az] = a;
        let [bx, by, bz] = b;
        [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx]
    }

    fn vec_norm(v: Point3) -> f64 {
        vec_dot(v, v).sqrt()
    }

    fn vec_normalize(v: Point3) -> Result<Point3, ErrorV1> {
        let len = vec_norm(v);
        if !len.is_finite() || len <= AXIS_NORM_EPS {
            return Err(make_error(
                ErrorCodeV1::InvalidTransform,
                None,
                FamilyFieldV1::Transform,
                "axis vector is degenerate or non-finite",
                false,
            ));
        }
        let inv = len.recip();
        let [vx, vy, vz] = v;
        Ok([vx * inv, vy * inv, vz * inv])
    }

    fn validate_orthonormal_frame(x: Point3, y: Point3, z: Point3) -> Result<(), ErrorV1> {
        if !all_finite_3(x) || !all_finite_3(y) || !all_finite_3(z) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                None,
                FamilyFieldV1::Input,
                "geometry frame contains non-finite coordinates",
                false,
            ));
        }
        let nx = vec_norm(x);
        let ny = vec_norm(y);
        let nz = vec_norm(z);
        if (nx - 1.0).abs() > FRAME_ORTHO_TOL
            || (ny - 1.0).abs() > FRAME_ORTHO_TOL
            || (nz - 1.0).abs() > FRAME_ORTHO_TOL
            || vec_dot(x, y).abs() > FRAME_ORTHO_TOL
            || vec_dot(x, z).abs() > FRAME_ORTHO_TOL
            || vec_dot(y, z).abs() > FRAME_ORTHO_TOL
        {
            return Err(make_error(
                ErrorCodeV1::InvalidTransform,
                None,
                FamilyFieldV1::Transform,
                "geometry frame is not orthonormal",
                false,
            ));
        }
        Ok(())
    }

    /// Maps a shared [`BlockError`] from `narwhal_document_core::blocks` to a
    /// structured [`ErrorV1`].
    pub fn map_block_error(
        err: BlockError,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> ErrorV1 {
        let code = match err {
            BlockError::NilId
            | BlockError::InvalidName
            | BlockError::DuplicateName
            | BlockError::DuplicateId => ErrorCodeV1::InvalidIdentity,
            BlockError::DefinitionNotFound | BlockError::InstanceNotFound => {
                ErrorCodeV1::MissingObject
            }
            BlockError::DefinitionInUse => ErrorCodeV1::UnsupportedRoute,
            BlockError::CycleDetected => ErrorCodeV1::CycleDetected,
            BlockError::NestingDepthExceeded => ErrorCodeV1::MaxDepthExceeded,
            BlockError::CapacityExceeded => ErrorCodeV1::LimitExceeded,
            BlockError::InvalidTransform
            | BlockError::SingularTransform
            | BlockError::NonOrthogonalTransform
            | BlockError::InvalidMirrorNormal => ErrorCodeV1::InvalidTransform,
        };
        make_error(code, corr, field, err.to_string(), false)
    }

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
        pub owner_id: ObjectId,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable operand reference preserving object ID and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectId,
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

    /// Operation admitted by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExplodeBlockOperationV1 {
        ExplodeBlock,
    }

    impl ExplodeBlockOperationV1 {
        /// Canonical command name.
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::ExplodeBlock => "ExplodeBlock",
            }
        }

        /// Builds the matching `protocol::Descriptor` for `ExplodeBlock`.
        pub fn descriptor(self) -> Descriptor {
            Descriptor {
                name: self.command_name().to_string(),
                steps: vec![(
                    EXPLODE_BLOCK_SELECT_PROMPT.to_string(),
                    StepKind::ObjectsMulti,
                )],
                variable_points: false,
                options: vec![
                    OptionSpec {
                        name: "AllBlocks".to_string(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(false)),
                    },
                    OptionSpec {
                        name: "GroupOutput".to_string(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(false)),
                    },
                ],
                preselect_names: 1,
                cancel_on_empty_set: true,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Command options for `ExplodeBlock`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub struct ExplodeBlockOptionsV1 {
        /// When `true` (`AllBlocks=Yes`), explode all nested block instances recursively.
        /// When `false` (`AllBlocks=No`, default), explode selected instances one level.
        pub all_blocks: bool,
        /// When `true` (`GroupOutput=Yes`), assign one distinct new group per selected instance.
        pub group_output: bool,
    }

    /// Traversal mode for block explosion over a [`BlockTable`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub enum ExplodeModeV1 {
        /// Explode nested block instances recursively down to plain geometry objects.
        Recursive,
        /// Explode only one level, leaving nested sub-instances as transformed instances.
        #[default]
        OneLevel,
    }

    /// Options controlling table-level block explosion.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ExplodeOptionsV1 {
        pub mode: ExplodeModeV1,
        pub group_output: bool,
        pub max_depth: usize,
    }

    impl Default for ExplodeOptionsV1 {
        fn default() -> Self {
            Self {
                mode: ExplodeModeV1::OneLevel,
                group_output: false,
                max_depth: DEFAULT_MAX_DEPTH_V1,
            }
        }
    }

    impl ExplodeOptionsV1 {
        /// Constructs table explosion options from `AllBlocks` and `GroupOutput` flags.
        pub fn from_all_blocks(all_blocks: bool, group_output: bool) -> Self {
            Self {
                mode: if all_blocks {
                    ExplodeModeV1::Recursive
                } else {
                    ExplodeModeV1::OneLevel
                },
                group_output,
                max_depth: DEFAULT_MAX_DEPTH_V1,
            }
        }
    }

    /// Surface face topology discriminator carried by exact exploded solid summaries.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    pub enum SurfaceKindV1 {
        Plane,
        Cylinder,
        Cone,
        Sphere,
        Torus,
        BSpline,
    }

    /// Exact analytic circle curve geometry.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CircleGeometry {
        pub center: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
        pub radius: f64,
    }

    impl CircleGeometry {
        /// World XY circle centered at `center` with positive `radius`.
        pub fn world_xy(center: Point3, radius: f64) -> Result<Self, ErrorV1> {
            let c = Self {
                center,
                x_axis: [1.0, 0.0, 0.0],
                y_axis: [0.0, 1.0, 0.0],
                z_axis: [0.0, 0.0, 1.0],
                radius,
            };
            c.validate()?;
            Ok(c)
        }

        /// Validates finiteness, positive radius, and orthonormal frame.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if !all_finite_3(self.center) || !self.radius.is_finite() {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::Input,
                    "circle center or radius is non-finite",
                    false,
                ));
            }
            if self.radius <= 0.0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidTransform,
                    None,
                    FamilyFieldV1::Input,
                    "circle radius must be positive",
                    false,
                ));
            }
            validate_orthonormal_frame(self.x_axis, self.y_axis, self.z_axis)
        }

        /// Evaluates the circle at angle `theta` in radians.
        pub fn evaluate(&self, theta: f64) -> Result<Point3, ErrorV1> {
            if !theta.is_finite() {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::Input,
                    "circle parameter is non-finite",
                    false,
                ));
            }
            let (s, c) = theta.dsin_cos();
            let [cx, cy, cz] = self.center;
            let [xx, xy, xz] = self.x_axis;
            let [yx, yy, yz] = self.y_axis;
            let out = [
                cx + self.radius * (c * xx + s * yx),
                cy + self.radius * (c * xy + s * yy),
                cz + self.radius * (c * xz + s * yz),
            ];
            if !all_finite_3(out) {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::Input,
                    "evaluated circle point is non-finite",
                    false,
                ));
            }
            Ok(out)
        }

        /// Converts this circle to its exact 9-pole degree-2 rational NURBS form.
        pub fn to_nurbs(&self) -> Result<NurbsCurveGeometry, ErrorV1> {
            self.validate()?;
            let r = self.radius;
            let [xx, xy, xz] = self.x_axis;
            let [yx, yy, yz] = self.y_axis;
            let u = [r * xx, r * xy, r * xz];
            let v = [r * yx, r * yy, r * yz];
            let [cx, cy, cz] = self.center;
            let [ux, uy, uz] = u;
            let [vx, vy, vz] = v;
            let add = |du: f64, dv: f64| -> Point3 {
                [
                    cx + du * ux + dv * vx,
                    cy + du * uy + dv * vy,
                    cz + du * uz + dv * vz,
                ]
            };
            let w = SQRT_2 * 0.5;
            let poles = vec![
                add(1.0, 0.0),
                add(1.0, 1.0),
                add(0.0, 1.0),
                add(-1.0, 1.0),
                add(-1.0, 0.0),
                add(-1.0, -1.0),
                add(0.0, -1.0),
                add(1.0, -1.0),
                add(1.0, 0.0),
            ];
            let weights = vec![1.0, w, 1.0, w, 1.0, w, 1.0, w, 1.0];
            let knots = vec![
                0.0,
                0.0,
                0.0,
                FRAC_PI_2,
                FRAC_PI_2,
                PI,
                PI,
                3.0 * FRAC_PI_2,
                3.0 * FRAC_PI_2,
                TAU,
                TAU,
                TAU,
            ];
            let nurbs = NurbsCurveGeometry {
                degree: 2,
                rational: true,
                poles,
                weights,
                knots,
                kind: NurbsCurveKind::ExactEllipse,
            };
            nurbs.validate()?;
            Ok(nurbs)
        }
    }

    /// Semantic tag for an exact NURBS curve.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum NurbsCurveKind {
        General,
        ExactEllipse,
    }

    /// Exact rational or non-rational B-spline curve using clamped standard knots.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NurbsCurveGeometry {
        pub degree: usize,
        pub rational: bool,
        pub poles: Vec<Point3>,
        pub weights: Vec<f64>,
        pub knots: Vec<f64>,
        pub kind: NurbsCurveKind,
    }

    impl NurbsCurveGeometry {
        /// Validates degree, pole/weight/knot counts, positivity of weights, and
        /// monotonicity of knots.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.degree == 0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidTransform,
                    None,
                    FamilyFieldV1::Input,
                    "NURBS degree must be >= 1",
                    false,
                ));
            }
            if self.poles.len() <= self.degree {
                return Err(make_error(
                    ErrorCodeV1::InvalidTransform,
                    None,
                    FamilyFieldV1::Input,
                    "NURBS must have more poles than degree",
                    false,
                ));
            }
            for &p in &self.poles {
                if !all_finite_3(p) {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        None,
                        FamilyFieldV1::Input,
                        "NURBS pole contains non-finite coordinates",
                        false,
                    ));
                }
            }
            if self.rational {
                if self.weights.len() != self.poles.len() {
                    return Err(make_error(
                        ErrorCodeV1::InvalidTransform,
                        None,
                        FamilyFieldV1::Input,
                        "rational NURBS weights count must match poles",
                        false,
                    ));
                }
                for &w in &self.weights {
                    if !w.is_finite() || w <= 0.0 {
                        return Err(make_error(
                            ErrorCodeV1::InvalidTransform,
                            None,
                            FamilyFieldV1::Input,
                            "rational NURBS weights must be finite and positive",
                            false,
                        ));
                    }
                }
            }
            let expected_knots = self.poles.len() + self.degree + 1;
            if self.knots.len() != expected_knots {
                return Err(make_error(
                    ErrorCodeV1::InvalidTransform,
                    None,
                    FamilyFieldV1::Input,
                    "NURBS knot vector length mismatch",
                    false,
                ));
            }
            for pair in self.knots.windows(2) {
                let Some(&k0) = pair.first() else {
                    continue;
                };
                let Some(&k1) = pair.get(1) else {
                    continue;
                };
                if !k0.is_finite() || !k1.is_finite() || k0 > k1 {
                    return Err(make_error(
                        ErrorCodeV1::InvalidTransform,
                        None,
                        FamilyFieldV1::Input,
                        "NURBS knots must be finite and non-decreasing",
                        false,
                    ));
                }
            }
            let first = self.knots.first().copied().ok_or_else(|| {
                make_error(
                    ErrorCodeV1::InvalidTransform,
                    None,
                    FamilyFieldV1::Input,
                    "NURBS knot vector is empty",
                    false,
                )
            })?;
            let last = self.knots.last().copied().ok_or_else(|| {
                make_error(
                    ErrorCodeV1::InvalidTransform,
                    None,
                    FamilyFieldV1::Input,
                    "NURBS knot vector is empty",
                    false,
                )
            })?;
            if last <= first {
                return Err(make_error(
                    ErrorCodeV1::InvalidTransform,
                    None,
                    FamilyFieldV1::Input,
                    "NURBS parameter domain must be non-degenerate",
                    false,
                ));
            }
            Ok(())
        }

        /// Evaluates the NURBS curve at parameter `u` using Cox-de Boor.
        pub fn evaluate(&self, u: f64) -> Result<Point3, ErrorV1> {
            self.validate()?;
            if !u.is_finite() {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::Input,
                    "NURBS parameter is non-finite",
                    false,
                ));
            }
            let p = self.degree;
            let n = self.poles.len() - 1;
            let u_min = self.knots.get(p).copied().ok_or_else(|| {
                make_error(
                    ErrorCodeV1::InvalidTransform,
                    None,
                    FamilyFieldV1::Input,
                    "NURBS domain start missing",
                    false,
                )
            })?;
            let u_max = self.knots.get(n + 1).copied().ok_or_else(|| {
                make_error(
                    ErrorCodeV1::InvalidTransform,
                    None,
                    FamilyFieldV1::Input,
                    "NURBS domain end missing",
                    false,
                )
            })?;
            let t = u.clamp(u_min, u_max);
            let span = if (t - u_max).abs() == 0.0 {
                n
            } else {
                let mut s = p;
                while s < n {
                    let next_knot = self.knots.get(s + 1).copied().ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::InvalidTransform,
                            None,
                            FamilyFieldV1::Input,
                            "NURBS knot index out of bounds",
                            false,
                        )
                    })?;
                    if t < next_knot {
                        break;
                    }
                    s += 1;
                }
                s
            };

            let mut d: Vec<[f64; 4]> = Vec::with_capacity(p + 1);
            for j in 0..=p {
                let idx = span + j - p;
                let [px, py, pz] = self.poles.get(idx).copied().ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::InvalidTransform,
                        None,
                        FamilyFieldV1::Input,
                        "NURBS pole index out of bounds",
                        false,
                    )
                })?;
                let w = if self.rational {
                    self.weights.get(idx).copied().ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::InvalidTransform,
                            None,
                            FamilyFieldV1::Input,
                            "NURBS weight index out of bounds",
                            false,
                        )
                    })?
                } else {
                    1.0
                };
                d.push([px * w, py * w, pz * w, w]);
            }

            for r in 1..=p {
                for j in (r..=p).rev() {
                    let lo = self.knots.get(j + span - p).copied().ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::InvalidTransform,
                            None,
                            FamilyFieldV1::Input,
                            "NURBS knot index out of bounds",
                            false,
                        )
                    })?;
                    let hi = self.knots.get(j + 1 + span - r).copied().ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::InvalidTransform,
                            None,
                            FamilyFieldV1::Input,
                            "NURBS knot index out of bounds",
                            false,
                        )
                    })?;
                    let denom = hi - lo;
                    let alpha = if denom.abs() == 0.0 {
                        0.0
                    } else {
                        (t - lo) / denom
                    };
                    let [lx, ly, lz, lw] = d.get(j - 1).copied().ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::InvalidTransform,
                            None,
                            FamilyFieldV1::Input,
                            "de Boor index out of bounds",
                            false,
                        )
                    })?;
                    let [rx, ry, rz, rw] = d.get(j).copied().ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::InvalidTransform,
                            None,
                            FamilyFieldV1::Input,
                            "de Boor index out of bounds",
                            false,
                        )
                    })?;
                    let blended = [
                        (1.0 - alpha) * lx + alpha * rx,
                        (1.0 - alpha) * ly + alpha * ry,
                        (1.0 - alpha) * lz + alpha * rz,
                        (1.0 - alpha) * lw + alpha * rw,
                    ];
                    if let Some(slot) = d.get_mut(j) {
                        *slot = blended;
                    }
                }
            }

            let [hx, hy, hz, hw] = d.get(p).copied().ok_or_else(|| {
                make_error(
                    ErrorCodeV1::InvalidTransform,
                    None,
                    FamilyFieldV1::Input,
                    "de Boor result missing",
                    false,
                )
            })?;
            if !hw.is_finite() || hw <= 0.0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidTransform,
                    None,
                    FamilyFieldV1::Input,
                    "homogeneous denominator must be positive",
                    false,
                ));
            }
            let out = [hx / hw, hy / hw, hz / hw];
            if !all_finite_3(out) {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::Input,
                    "evaluated NURBS point is non-finite",
                    false,
                ));
            }
            Ok(out)
        }

        /// Affine-transforms all control points via [`AffineTransform4x4`] while
        /// keeping weights and knots exact.
        pub fn transform(&self, m: &AffineTransform4x4) -> Result<Self, ErrorV1> {
            self.validate()?;
            validate_affine_transform(m, None, FamilyFieldV1::Transform)?;
            let mut poles = Vec::with_capacity(self.poles.len());
            for &p in &self.poles {
                poles.push(
                    m.transform_point(p)
                        .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?,
                );
            }
            let out = Self {
                degree: self.degree,
                rational: self.rational,
                poles,
                weights: self.weights.clone(),
                knots: self.knots.clone(),
                kind: self.kind,
            };
            out.validate()?;
            Ok(out)
        }
    }

    /// Exact right circular cylinder solid (`{Plane: 2, Cylinder: 1}`, airtight).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CylinderGeometry {
        pub base_center: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
        pub radius: f64,
        pub height: f64,
    }

    impl CylinderGeometry {
        /// World Z-aligned cylinder with base at `base_center`.
        pub fn world_z(base_center: Point3, radius: f64, height: f64) -> Result<Self, ErrorV1> {
            let c = Self {
                base_center,
                x_axis: [1.0, 0.0, 0.0],
                y_axis: [0.0, 1.0, 0.0],
                z_axis: [0.0, 0.0, 1.0],
                radius,
                height,
            };
            c.validate()?;
            Ok(c)
        }

        /// Validates finiteness, positive radius/height, and orthonormal frame.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if !all_finite_3(self.base_center)
                || !self.radius.is_finite()
                || !self.height.is_finite()
            {
                return Err(make_error(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::Input,
                    "cylinder dimensions contain non-finite coordinates",
                    false,
                ));
            }
            if self.radius <= 0.0 || self.height <= 0.0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidTransform,
                    None,
                    FamilyFieldV1::Input,
                    "cylinder radius and height must be positive",
                    false,
                ));
            }
            validate_orthonormal_frame(self.x_axis, self.y_axis, self.z_axis)
        }

        /// Exact solid volume `pi * r^2 * h`.
        pub fn volume(&self) -> f64 {
            let rh = self.radius * self.height;
            if rh.is_finite() && (self.radius > 1e150 || self.radius < 1e-150) {
                (PI * rh) * self.radius
            } else {
                PI * self.radius * self.radius * self.height
            }
        }

        /// Exact BRep face topology counts `{Plane: 2, Cylinder: 1}`.
        pub fn face_counts(&self) -> BTreeMap<SurfaceKindV1, usize> {
            let mut counts = BTreeMap::new();
            counts.insert(SurfaceKindV1::Plane, 2);
            counts.insert(SurfaceKindV1::Cylinder, 1);
            counts
        }
    }

    /// Exact BRep topology and mass record for general or non-similarity-transformed solids.
    #[derive(Clone, Debug, PartialEq)]
    pub struct BrepGeometry {
        pub face_counts: BTreeMap<SurfaceKindV1, usize>,
        pub airtight: bool,
        pub volume: Option<f64>,
        pub origin_transform: AffineTransform4x4,
    }

    impl BrepGeometry {
        /// Validates face counts, volume finiteness, and stored [`AffineTransform4x4`].
        pub fn validate(&self) -> Result<(), ErrorV1> {
            validate_affine_transform(&self.origin_transform, None, FamilyFieldV1::Transform)?;
            if self.face_counts.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::InvalidTransform,
                    None,
                    FamilyFieldV1::Input,
                    "BRep must have at least one face",
                    false,
                ));
            }
            if let Some(v) = self.volume {
                if !v.is_finite() || v <= 0.0 {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        None,
                        FamilyFieldV1::Input,
                        "BRep volume must be finite and positive",
                        false,
                    ));
                }
            }
            Ok(())
        }
    }

    /// Exact geometric member representation inside a block or exploded document.
    #[derive(Clone, Debug, PartialEq)]
    pub enum BlockGeometry {
        Point(Point3),
        Line { start: Point3, end: Point3 },
        Polyline { points: Vec<Point3>, closed: bool },
        Circle(CircleGeometry),
        NurbsCurve(NurbsCurveGeometry),
        Cylinder(CylinderGeometry),
        Brep(BrepGeometry),
    }

    impl BlockGeometry {
        /// Validates internal invariants of this geometry.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            match self {
                Self::Point(p) => {
                    if !all_finite_3(*p) {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::Input,
                            "point contains non-finite coordinates",
                            false,
                        ));
                    }
                }
                Self::Line { start, end } => {
                    if !all_finite_3(*start) || !all_finite_3(*end) {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            None,
                            FamilyFieldV1::Input,
                            "line endpoint contains non-finite coordinates",
                            false,
                        ));
                    }
                }
                Self::Polyline { points, .. } => {
                    if points.len() < 2 {
                        return Err(make_error(
                            ErrorCodeV1::InvalidTransform,
                            None,
                            FamilyFieldV1::Input,
                            "polyline requires at least 2 points",
                            false,
                        ));
                    }
                    for &p in points {
                        if !all_finite_3(p) {
                            return Err(make_error(
                                ErrorCodeV1::NonFinite,
                                None,
                                FamilyFieldV1::Input,
                                "polyline point contains non-finite coordinates",
                                false,
                            ));
                        }
                    }
                }
                Self::Circle(c) => c.validate()?,
                Self::NurbsCurve(n) => n.validate()?,
                Self::Cylinder(c) => c.validate()?,
                Self::Brep(b) => b.validate()?,
            }
            Ok(())
        }

        /// Always `false`: block explosion never converts analytic or NURBS geometry into a mesh.
        pub fn is_mesh(&self) -> bool {
            false
        }

        /// True when this geometry is a rational NURBS exact ellipse.
        pub fn is_rational_nurbs_ellipse(&self) -> bool {
            matches!(
                self,
                Self::NurbsCurve(n) if n.rational && n.kind == NurbsCurveKind::ExactEllipse
            )
        }

        /// Returns exact face topology counts when this geometry is a BRep or analytic solid.
        pub fn face_counts(&self) -> Option<BTreeMap<SurfaceKindV1, usize>> {
            match self {
                Self::Cylinder(c) => Some(c.face_counts()),
                Self::Brep(b) => Some(b.face_counts.clone()),
                _ => None,
            }
        }

        /// Returns exact solid volume when this geometry is an airtight solid.
        pub fn volume(&self) -> Option<f64> {
            match self {
                Self::Cylinder(c) => Some(c.volume()),
                Self::Brep(b) => b.volume,
                _ => None,
            }
        }

        /// True when this geometry is a closed airtight solid.
        pub fn is_airtight(&self) -> bool {
            match self {
                Self::Cylinder(_) => true,
                Self::Brep(b) => b.airtight,
                _ => false,
            }
        }

        /// Summarizes exactness facts for command planning and reply validation.
        pub fn to_facts(&self) -> ExplodedGeometryFactsV1 {
            ExplodedGeometryFactsV1 {
                is_mesh: self.is_mesh(),
                is_rational_nurbs_ellipse: self.is_rational_nurbs_ellipse(),
                airtight: self.is_airtight(),
                volume: self.volume(),
                face_counts: self.face_counts().unwrap_or_default(),
            }
        }

        /// Applies an exact [`AffineTransform4x4`], preserving analytic types
        /// when compatible and converting non-similarity circles to exact
        /// rational NURBS ellipses.
        pub fn transform(&self, m: &AffineTransform4x4) -> Result<Self, ErrorV1> {
            self.validate()?;
            validate_affine_transform(m, None, FamilyFieldV1::Transform)?;
            match self {
                Self::Point(p) => {
                    Ok(Self::Point(m.transform_point(*p).map_err(|e| {
                        map_block_error(e, None, FamilyFieldV1::Transform)
                    })?))
                }
                Self::Line { start, end } => Ok(Self::Line {
                    start: m
                        .transform_point(*start)
                        .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?,
                    end: m
                        .transform_point(*end)
                        .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?,
                }),
                Self::Polyline { points, closed } => {
                    let mut out = Vec::with_capacity(points.len());
                    for &p in points {
                        out.push(
                            m.transform_point(p)
                                .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?,
                        );
                    }
                    Ok(Self::Polyline {
                        points: out,
                        closed: *closed,
                    })
                }
                Self::Circle(c) => {
                    let tx = m
                        .transform_vector(c.x_axis)
                        .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?;
                    let ty = m
                        .transform_vector(c.y_axis)
                        .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?;
                    let rx = vec_norm(tx);
                    let ry = vec_norm(ty);
                    if rx > AXIS_NORM_EPS
                        && ry > AXIS_NORM_EPS
                        && (rx - ry).abs() <= SIMILARITY_REL_TOL * rx.max(ry)
                        && vec_dot(tx, ty).abs() <= SIMILARITY_REL_TOL * rx * ry
                    {
                        let center = m
                            .transform_point(c.center)
                            .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?;
                        let x_axis = vec_normalize(tx)?;
                        let y_axis = vec_normalize(ty)?;
                        let z_axis = vec_normalize(vec_cross(x_axis, y_axis))?;
                        let radius = c.radius * ((rx + ry) * 0.5);
                        let circle = CircleGeometry {
                            center,
                            x_axis,
                            y_axis,
                            z_axis,
                            radius,
                        };
                        circle.validate()?;
                        Ok(Self::Circle(circle))
                    } else {
                        let nurbs = c.to_nurbs()?.transform(m)?;
                        Ok(Self::NurbsCurve(nurbs))
                    }
                }
                Self::NurbsCurve(n) => Ok(Self::NurbsCurve(n.transform(m)?)),
                Self::Cylinder(cyl) => {
                    let tx = m
                        .transform_vector(cyl.x_axis)
                        .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?;
                    let ty = m
                        .transform_vector(cyl.y_axis)
                        .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?;
                    let tz = m
                        .transform_vector(cyl.z_axis)
                        .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?;
                    let rx = vec_norm(tx);
                    let ry = vec_norm(ty);
                    let rz = vec_norm(tz);
                    if rx > AXIS_NORM_EPS
                        && ry > AXIS_NORM_EPS
                        && rz > AXIS_NORM_EPS
                        && (rx - ry).abs() <= SIMILARITY_REL_TOL * rx.max(ry)
                        && vec_dot(tx, ty).abs() <= SIMILARITY_REL_TOL * rx * ry
                        && vec_dot(tx, tz).abs() <= SIMILARITY_REL_TOL * rx * rz
                        && vec_dot(ty, tz).abs() <= SIMILARITY_REL_TOL * ry * rz
                    {
                        let base_center = m
                            .transform_point(cyl.base_center)
                            .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?;
                        let x_axis = vec_normalize(tx)?;
                        let mut y_axis = vec_normalize(ty)?;
                        let z_axis = vec_normalize(tz)?;
                        if vec_dot(vec_cross(x_axis, y_axis), z_axis) < 0.0 {
                            let [yx, yy, yz] = y_axis;
                            y_axis = [-yx, -yy, -yz];
                        }
                        let radius = cyl.radius * ((rx + ry) * 0.5);
                        let height = cyl.height * rz;
                        let out = CylinderGeometry {
                            base_center,
                            x_axis,
                            y_axis,
                            z_axis,
                            radius,
                            height,
                        };
                        out.validate()?;
                        Ok(Self::Cylinder(out))
                    } else {
                        let det = m.det3x3().abs();
                        let new_vol = cyl.volume() * det;
                        let mut face_counts = BTreeMap::new();
                        face_counts.insert(SurfaceKindV1::Plane, 2);
                        face_counts.insert(SurfaceKindV1::BSpline, 1);
                        let [xx, xy, xz] = cyl.x_axis;
                        let [yx, yy, yz] = cyl.y_axis;
                        let [zx, zy, zz] = cyl.z_axis;
                        let [bx, by, bz] = cyl.base_center;
                        let local_to_world = AffineTransform4x4::from_rows([
                            [xx * cyl.radius, yx * cyl.radius, zx * cyl.height, bx],
                            [xy * cyl.radius, yy * cyl.radius, zy * cyl.height, by],
                            [xz * cyl.radius, yz * cyl.radius, zz * cyl.height, bz],
                            [0.0, 0.0, 0.0, 1.0],
                        ])
                        .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?;
                        let brep = BrepGeometry {
                            face_counts,
                            airtight: true,
                            volume: Some(new_vol),
                            origin_transform: m
                                .compose(&local_to_world)
                                .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?,
                        };
                        brep.validate()?;
                        Ok(Self::Brep(brep))
                    }
                }
                Self::Brep(b) => {
                    let det = m.det3x3().abs();
                    let composed = m
                        .compose(&b.origin_transform)
                        .map_err(|e| map_block_error(e, None, FamilyFieldV1::Transform))?;
                    let new_vol = b.volume.map(|v| v * det);
                    let is_similarity = m
                        .decompose_trs()
                        .ok()
                        .is_some_and(|trs| trs.is_uniform_scale(SCALE_MATCH_TOLERANCE));
                    let face_counts = if is_similarity {
                        b.face_counts.clone()
                    } else {
                        let mut mapped = BTreeMap::new();
                        for (&kind, &count) in &b.face_counts {
                            let out_kind = match kind {
                                SurfaceKindV1::Plane => SurfaceKindV1::Plane,
                                _ => SurfaceKindV1::BSpline,
                            };
                            let entry = mapped.entry(out_kind).or_insert(0usize);
                            *entry = entry.checked_add(count).ok_or_else(|| {
                                make_error(
                                    ErrorCodeV1::LimitExceeded,
                                    None,
                                    FamilyFieldV1::Plan,
                                    "BRep face count overflow",
                                    false,
                                )
                            })?;
                        }
                        mapped
                    };
                    let brep = BrepGeometry {
                        face_counts,
                        airtight: b.airtight,
                        volume: new_vol,
                        origin_transform: composed,
                    };
                    brep.validate()?;
                    Ok(Self::Brep(brep))
                }
            }
        }
    }

    /// Transformed plain-geometry output produced by exploding a [`BlockTable`] instance.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ExplodedTableGeometry {
        pub source_member_id: ObjectId,
        pub geometry: BlockGeometry,
        pub geometry_kind: MemberGeometryKind,
        pub applied_transform: AffineTransform4x4,
        pub layer_id: LayerId,
    }

    /// Transformed nested-instance output produced by one-level explosion.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct ExplodedTableInstance {
        pub source_member_id: ObjectId,
        pub definition_id: BlockDefinitionId,
        pub transform: AffineTransform4x4,
        pub layer_id: LayerId,
    }

    /// One exploded output item produced from a [`BlockTable`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ExplodedTableItem {
        Geometry(ExplodedTableGeometry),
        Instance(ExplodedTableInstance),
    }

    /// Applied explosion receipt against a mutable [`BlockTable`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct AppliedExplodeV1 {
        pub consumed_instance_ids: Vec<ObjectId>,
        pub created_object_ids: Vec<ObjectId>,
        pub created_groups: BTreeMap<GroupId, Vec<ObjectId>>,
        pub ignored_non_instance_count: usize,
        pub exploded_groups: Vec<ExplodedGroupOutputV1>,
    }

    /// Builds [`DocumentObjectFactV1`] snapshots directly from a shared [`BlockTable`].
    pub fn document_facts_from_table(
        table: &BlockTable,
        non_instance_ids: &[ObjectId],
        revision: u64,
    ) -> Vec<DocumentObjectFactV1> {
        let mut facts = Vec::new();
        for inst in table.instances() {
            facts.push(DocumentObjectFactV1 {
                operand: OperandRefV1 {
                    object_id: inst.id,
                    revision,
                    component: None,
                },
                kind: DocumentObjectKindV1::BlockInstance {
                    block_def_id: inst.definition_id,
                    transform: inst.transform,
                },
            });
        }
        for &id in non_instance_ids {
            if table.is_non_instance(id) {
                facts.push(DocumentObjectFactV1 {
                    operand: OperandRefV1 {
                        object_id: id,
                        revision,
                        component: None,
                    },
                    kind: DocumentObjectKindV1::PlainGeometry,
                });
            }
        }
        facts
    }

    /// Purely computes exploded outputs for one [`BlockInstance`] in `table`
    /// without mutating `table`.
    pub fn explode_table_instance(
        table: &BlockTable,
        member_geometries: &BTreeMap<ObjectId, BlockGeometry>,
        instance_id: ObjectId,
        options: ExplodeOptionsV1,
    ) -> Result<Vec<ExplodedTableItem>, ErrorV1> {
        let mut visit_budget = MAX_TRAVERSAL_VISITS_V1;
        explode_table_instance_with_budget(
            table,
            member_geometries,
            instance_id,
            options,
            &mut visit_budget,
            None,
        )
    }

    fn explode_table_instance_with_budget(
        table: &BlockTable,
        member_geometries: &BTreeMap<ObjectId, BlockGeometry>,
        instance_id: ObjectId,
        options: ExplodeOptionsV1,
        visit_budget: &mut usize,
        corr: Option<CorrelationV1>,
    ) -> Result<Vec<ExplodedTableItem>, ErrorV1> {
        if is_nil_id(instance_id) {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                corr,
                FamilyFieldV1::DocumentObjects,
                "instance_id must be non-nil",
                false,
            ));
        }
        if options.max_depth == 0 || options.max_depth > MAX_DEPTH_CEILING_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::MaxDepth,
                format!(
                    "max_depth {} must be within 1..={MAX_DEPTH_CEILING_V1}",
                    options.max_depth
                ),
                false,
            ));
        }
        let Some(inst) = table.instance(instance_id) else {
            if table.is_non_instance(instance_id) {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::DocumentObjects,
                    "object is not a block instance",
                    false,
                ));
            }
            return Err(make_error(
                ErrorCodeV1::MissingObject,
                corr,
                FamilyFieldV1::DocumentObjects,
                "block instance was not found",
                false,
            ));
        };
        validate_affine_transform(&inst.transform, corr, FamilyFieldV1::Transform)?;

        let mut active_stack = BTreeSet::new();
        let mut out = Vec::new();
        expand_table_instance(
            table,
            member_geometries,
            inst.definition_id,
            inst.transform,
            0,
            options,
            &mut active_stack,
            visit_budget,
            &mut out,
            corr,
        )?;
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn expand_table_instance(
        table: &BlockTable,
        member_geometries: &BTreeMap<ObjectId, BlockGeometry>,
        def_id: BlockDefinitionId,
        outer_xform: AffineTransform4x4,
        depth: usize,
        options: ExplodeOptionsV1,
        active_stack: &mut BTreeSet<BlockDefinitionId>,
        visit_budget: &mut usize,
        out: &mut Vec<ExplodedTableItem>,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        *visit_budget = visit_budget.checked_sub(1).ok_or_else(|| {
            make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::Plan,
                "block traversal visit budget exceeded",
                false,
            )
        })?;
        if depth > options.max_depth {
            return Err(make_error(
                ErrorCodeV1::MaxDepthExceeded,
                corr,
                FamilyFieldV1::MaxDepth,
                format!("depth {depth} exceeds max_depth {}", options.max_depth),
                false,
            ));
        }
        if !active_stack.insert(def_id) {
            return Err(make_error(
                ErrorCodeV1::CycleDetected,
                corr,
                FamilyFieldV1::DocumentObjects,
                "nested block definition cycle detected",
                false,
            ));
        }
        let result = expand_table_definition_members(
            table,
            member_geometries,
            def_id,
            outer_xform,
            depth,
            options,
            active_stack,
            visit_budget,
            out,
            corr,
        );
        active_stack.remove(&def_id);
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn expand_table_definition_members(
        table: &BlockTable,
        member_geometries: &BTreeMap<ObjectId, BlockGeometry>,
        def_id: BlockDefinitionId,
        outer_xform: AffineTransform4x4,
        depth: usize,
        options: ExplodeOptionsV1,
        active_stack: &mut BTreeSet<BlockDefinitionId>,
        visit_budget: &mut usize,
        out: &mut Vec<ExplodedTableItem>,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let Some(def) = table.definition(def_id) else {
            return Err(make_error(
                ErrorCodeV1::MissingObject,
                corr,
                FamilyFieldV1::DocumentObjects,
                "block definition was not found",
                false,
            ));
        };

        let [bx, by, bz] = def.base_point;
        let effective_outer = if bx == 0.0 && by == 0.0 && bz == 0.0 {
            outer_xform
        } else {
            let shift = AffineTransform4x4::translation(-bx, -by, -bz)
                .map_err(|e| map_block_error(e, corr, FamilyFieldV1::Transform))?;
            outer_xform
                .compose(&shift)
                .map_err(|e| map_block_error(e, corr, FamilyFieldV1::Transform))?
        };

        for member in &def.members {
            *visit_budget = visit_budget.checked_sub(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "block traversal visit budget exceeded",
                    false,
                )
            })?;
            match member.kind {
                BlockMemberKind::Geometry { object_id, kind } => {
                    if kind == MemberGeometryKind::Mesh {
                        return Err(make_error(
                            ErrorCodeV1::MeshFallbackForbidden,
                            corr,
                            FamilyFieldV1::DocumentObjects,
                            "ExplodeBlock refuses mesh fallback for analytic or NURBS geometry",
                            false,
                        ));
                    }
                    if out.len() >= MAX_OUTPUT_INSTANCES_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            "exploded output object count exceeds limit",
                            false,
                        ));
                    }
                    let geom = member_geometries.get(&object_id).ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::MissingObject,
                            corr,
                            FamilyFieldV1::DocumentObjects,
                            "exact geometry record missing for block member",
                            false,
                        )
                    })?;
                    let transformed = geom.transform(&effective_outer)?;
                    let geometry_kind = match transformed {
                        BlockGeometry::Point(_) => MemberGeometryKind::Point,
                        BlockGeometry::Line { .. }
                        | BlockGeometry::Polyline { .. }
                        | BlockGeometry::Circle(_)
                        | BlockGeometry::NurbsCurve(_) => MemberGeometryKind::Curve,
                        BlockGeometry::Cylinder(_) => MemberGeometryKind::Solid,
                        BlockGeometry::Brep(ref b) => {
                            if b.airtight {
                                MemberGeometryKind::Solid
                            } else {
                                MemberGeometryKind::Polysurface
                            }
                        }
                    };
                    out.push(ExplodedTableItem::Geometry(ExplodedTableGeometry {
                        source_member_id: member.id,
                        geometry: transformed,
                        geometry_kind,
                        applied_transform: effective_outer,
                        layer_id: member.layer_id,
                    }));
                }
                BlockMemberKind::NestedInstance {
                    instance_id: _,
                    definition_id: child_def_id,
                    transform: inner_xform,
                } => {
                    validate_affine_transform(&inner_xform, corr, FamilyFieldV1::Transform)?;
                    let creates_cycle = table
                        .would_create_cycle(def_id, child_def_id)
                        .map_err(|e| map_block_error(e, corr, FamilyFieldV1::DocumentObjects))?;
                    if creates_cycle {
                        return Err(make_error(
                            ErrorCodeV1::CycleDetected,
                            corr,
                            FamilyFieldV1::DocumentObjects,
                            "nested block definition cycle detected",
                            false,
                        ));
                    }
                    let composed = effective_outer
                        .compose(&inner_xform)
                        .map_err(|e| map_block_error(e, corr, FamilyFieldV1::Transform))?;
                    match options.mode {
                        ExplodeModeV1::OneLevel => {
                            if table.definition(child_def_id).is_none() {
                                return Err(make_error(
                                    ErrorCodeV1::MissingObject,
                                    corr,
                                    FamilyFieldV1::DocumentObjects,
                                    "nested block definition was not found",
                                    false,
                                ));
                            }
                            if out.len() >= MAX_OUTPUT_INSTANCES_V1 {
                                return Err(make_error(
                                    ErrorCodeV1::LimitExceeded,
                                    corr,
                                    FamilyFieldV1::Plan,
                                    "exploded output object count exceeds limit",
                                    false,
                                ));
                            }
                            out.push(ExplodedTableItem::Instance(ExplodedTableInstance {
                                source_member_id: member.id,
                                definition_id: child_def_id,
                                transform: composed,
                                layer_id: member.layer_id,
                            }));
                        }
                        ExplodeModeV1::Recursive => {
                            expand_table_instance(
                                table,
                                member_geometries,
                                child_def_id,
                                composed,
                                depth + 1,
                                options,
                                active_stack,
                                visit_budget,
                                out,
                                corr,
                            )?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Resolves a [`ResolveExplodeBlockRequestV1`] directly against a shared
    /// [`BlockTable`] and exact-geometry store, producing a [`FamilyServiceResultV1`].
    pub fn resolve_explode_from_table<F>(
        table: &BlockTable,
        member_geometries: &BTreeMap<ObjectId, BlockGeometry>,
        req: &ResolveExplodeBlockRequestV1,
        corr: Option<CorrelationV1>,
        mut next_group_id: F,
    ) -> FamilyServiceResultV1
    where
        F: FnMut() -> GroupId,
    {
        if req.max_depth == 0 || req.max_depth > MAX_DEPTH_CEILING_V1 {
            return FamilyServiceResultV1::NamedRefusal {
                error: make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::MaxDepth,
                    format!(
                        "max_depth {} must be within 1..={MAX_DEPTH_CEILING_V1}",
                        req.max_depth
                    ),
                    false,
                ),
            };
        }
        let options = ExplodeOptionsV1 {
            mode: if req.all_blocks {
                ExplodeModeV1::Recursive
            } else {
                ExplodeModeV1::OneLevel
            },
            group_output: req.group_output,
            max_depth: req.max_depth,
        };
        let mut visit_budget = MAX_TRAVERSAL_VISITS_V1;
        let mut total_items = 0usize;
        let mut exploded_groups = Vec::with_capacity(req.instance_ids.len());
        let mut seen_groups = BTreeSet::new();

        for &inst_id in &req.instance_ids {
            let raw_items = match explode_table_instance_with_budget(
                table,
                member_geometries,
                inst_id,
                options,
                &mut visit_budget,
                corr,
            ) {
                Ok(items) => items,
                Err(error) => return FamilyServiceResultV1::NamedRefusal { error },
            };
            let Some(next_total) = total_items.checked_add(raw_items.len()) else {
                return FamilyServiceResultV1::NamedRefusal {
                    error: make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Plan,
                        "exploded output item count overflows",
                        false,
                    ),
                };
            };
            total_items = next_total;
            if total_items > MAX_OUTPUT_INSTANCES_V1 {
                return FamilyServiceResultV1::NamedRefusal {
                    error: make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Plan,
                        format!(
                            "exploded output item count {total_items} exceeds V1 limit {MAX_OUTPUT_INSTANCES_V1}"
                        ),
                        false,
                    ),
                };
            }
            let group_id = if req.group_output {
                let gid = next_group_id();
                if is_nil_id(gid) || !seen_groups.insert(gid) {
                    return FamilyServiceResultV1::NamedRefusal {
                        error: make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::GroupOutput,
                            "GroupOutput=Yes requires distinct non-nil group_id per instance",
                            false,
                        ),
                    };
                }
                Some(gid)
            } else {
                None
            };
            let items = raw_items
                .into_iter()
                .map(|item| match item {
                    ExplodedTableItem::Geometry(g) => ExplodedOutputItemV1 {
                        source_member_id: g.source_member_id,
                        kind: ExplodedItemKindV1::PlainGeometry,
                        composed_transform: g.applied_transform,
                        geometry_facts: Some(g.geometry.to_facts()),
                    },
                    ExplodedTableItem::Instance(inst) => ExplodedOutputItemV1 {
                        source_member_id: inst.source_member_id,
                        kind: ExplodedItemKindV1::NestedBlockInstance {
                            block_def_id: inst.definition_id,
                        },
                        composed_transform: inst.transform,
                        geometry_facts: None,
                    },
                })
                .collect();
            exploded_groups.push(ExplodedGroupOutputV1 {
                source_instance_id: inst_id,
                group_id,
                items,
            });
        }

        FamilyServiceResultV1::ExplodeBlockResolved { exploded_groups }
    }

    /// Atomically explodes all block instances in `selected_ids` on `table`,
    /// replacing consumed [`BlockInstance`] records with transformed
    /// [`NonInstanceObject`] / nested [`BlockInstance`] records.
    pub fn apply_explode_to_table<F>(
        table: &mut BlockTable,
        member_geometries: &mut BTreeMap<ObjectId, BlockGeometry>,
        selected_ids: &[ObjectId],
        options: ExplodeOptionsV1,
        mut next_id: F,
    ) -> Result<AppliedExplodeV1, ErrorV1>
    where
        F: FnMut() -> ObjectId,
    {
        if options.max_depth == 0 || options.max_depth > MAX_DEPTH_CEILING_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                None,
                FamilyFieldV1::MaxDepth,
                format!(
                    "max_depth {} must be within 1..={MAX_DEPTH_CEILING_V1}",
                    options.max_depth
                ),
                false,
            ));
        }
        let mut instance_ids = Vec::new();
        let mut seen_selected = BTreeSet::new();
        let mut ignored_non_instance_count = 0usize;

        for &id in selected_ids {
            if is_nil_id(id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::DocumentObjects,
                    "selected object ID must be non-nil",
                    false,
                ));
            }
            if !seen_selected.insert(id) {
                continue;
            }
            if table.instance(id).is_some() {
                instance_ids.push(id);
            } else if table.is_non_instance(id) {
                ignored_non_instance_count = ignored_non_instance_count.saturating_add(1);
            } else {
                return Err(make_error(
                    ErrorCodeV1::MissingObject,
                    None,
                    FamilyFieldV1::DocumentObjects,
                    "selected object was not found in BlockTable",
                    false,
                ));
            }
        }

        if instance_ids.is_empty() {
            return Ok(AppliedExplodeV1 {
                consumed_instance_ids: Vec::new(),
                created_object_ids: Vec::new(),
                created_groups: BTreeMap::new(),
                ignored_non_instance_count,
                exploded_groups: Vec::new(),
            });
        }

        let mut visit_budget = MAX_TRAVERSAL_VISITS_V1;
        let mut total_items = 0usize;
        let mut per_instance: Vec<(ObjectId, Vec<ExplodedTableItem>)> =
            Vec::with_capacity(instance_ids.len());
        for &inst_id in &instance_ids {
            let items = explode_table_instance_with_budget(
                table,
                member_geometries,
                inst_id,
                options,
                &mut visit_budget,
                None,
            )?;
            total_items = total_items.checked_add(items.len()).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    None,
                    FamilyFieldV1::Plan,
                    "exploded output count overflow",
                    false,
                )
            })?;
            if total_items > MAX_OUTPUT_INSTANCES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    None,
                    FamilyFieldV1::Plan,
                    "exploded output count exceeds limit",
                    false,
                ));
            }
            per_instance.push((inst_id, items));
        }

        let mut allocated_ids = BTreeSet::new();
        let existing_group_ids: BTreeSet<GroupId> = table
            .instances()
            .flat_map(|inst| inst.group_ids.iter().copied())
            .collect();
        let mut alloc_unique = || -> Result<ObjectId, ErrorV1> {
            for _ in 0..16 {
                let candidate = next_id();
                if is_nil_id(candidate) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        None,
                        FamilyFieldV1::Session,
                        "allocated identifier must be non-nil",
                        false,
                    ));
                }
                if table.instance(candidate).is_none()
                    && !table.is_non_instance(candidate)
                    && !member_geometries.contains_key(&candidate)
                    && !existing_group_ids.contains(&candidate)
                    && allocated_ids.insert(candidate)
                {
                    return Ok(candidate);
                }
            }
            Err(make_error(
                ErrorCodeV1::LimitExceeded,
                None,
                FamilyFieldV1::Session,
                "unable to allocate unique object or group identifier",
                false,
            ))
        };

        enum PendingCreated {
            NonInstance(NonInstanceObject, BlockGeometry),
            Instance(BlockInstance),
        }

        let mut pending_objects: Vec<PendingCreated> = Vec::with_capacity(total_items);
        let mut created_groups: BTreeMap<GroupId, Vec<ObjectId>> = BTreeMap::new();
        let mut exploded_groups: Vec<ExplodedGroupOutputV1> =
            Vec::with_capacity(per_instance.len());
        let mut created_object_ids = Vec::with_capacity(total_items);

        for (inst_id, items) in &per_instance {
            let group_id = if options.group_output {
                Some(alloc_unique()?)
            } else {
                None
            };
            let mut group_members = Vec::with_capacity(items.len());
            let mut output_items = Vec::with_capacity(items.len());
            for item in items {
                let new_obj_id = alloc_unique()?;
                created_object_ids.push(new_obj_id);
                group_members.push(new_obj_id);
                match item {
                    ExplodedTableItem::Geometry(g) => {
                        output_items.push(ExplodedOutputItemV1 {
                            source_member_id: g.source_member_id,
                            kind: ExplodedItemKindV1::PlainGeometry,
                            composed_transform: g.applied_transform,
                            geometry_facts: Some(g.geometry.to_facts()),
                        });
                        pending_objects.push(PendingCreated::NonInstance(
                            NonInstanceObject {
                                id: new_obj_id,
                                layer_id: g.layer_id,
                                state: ObjectState::Normal,
                                kind: g.geometry_kind,
                            },
                            g.geometry.clone(),
                        ));
                    }
                    ExplodedTableItem::Instance(inst) => {
                        output_items.push(ExplodedOutputItemV1 {
                            source_member_id: inst.source_member_id,
                            kind: ExplodedItemKindV1::NestedBlockInstance {
                                block_def_id: inst.definition_id,
                            },
                            composed_transform: inst.transform,
                            geometry_facts: None,
                        });
                        pending_objects.push(PendingCreated::Instance(BlockInstance {
                            id: new_obj_id,
                            definition_id: inst.definition_id,
                            transform: inst.transform,
                            layer_id: inst.layer_id,
                            state: ObjectState::Normal,
                            group_ids: group_id.into_iter().collect(),
                        }));
                    }
                }
            }
            if let Some(gid) = group_id {
                created_groups.insert(gid, group_members);
            }
            exploded_groups.push(ExplodedGroupOutputV1 {
                source_instance_id: *inst_id,
                group_id,
                items: output_items,
            });
        }

        // All allocations and validations succeeded; commit to BlockTable.
        for &inst_id in &instance_ids {
            table
                .remove_instance(inst_id)
                .map_err(|e| map_block_error(e, None, FamilyFieldV1::DocumentObjects))?;
        }
        for pending in pending_objects {
            match pending {
                PendingCreated::NonInstance(obj, geom) => {
                    let obj_id = obj.id;
                    table
                        .add_non_instance(obj)
                        .map_err(|e| map_block_error(e, None, FamilyFieldV1::DocumentObjects))?;
                    member_geometries.insert(obj_id, geom);
                }
                PendingCreated::Instance(inst) => {
                    table
                        .add_instance(inst)
                        .map_err(|e| map_block_error(e, None, FamilyFieldV1::DocumentObjects))?;
                }
            }
        }

        Ok(AppliedExplodeV1 {
            consumed_instance_ids: instance_ids,
            created_object_ids,
            created_groups,
            ignored_non_instance_count,
            exploded_groups,
        })
    }

    /// Whether a document object is a block instance or a plain non-instance object.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum DocumentObjectKindV1 {
        PlainGeometry,
        BlockInstance {
            block_def_id: BlockDefinitionId,
            transform: AffineTransform4x4,
        },
    }

    /// Authoritative immutable document object fact supplied at `Session::begin`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct DocumentObjectFactV1 {
        pub operand: OperandRefV1,
        pub kind: DocumentObjectKindV1,
    }

    /// Family-specific initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: ExplodeBlockOperationV1,
        pub document_objects: Vec<DocumentObjectFactV1>,
        pub preselected_ids: Vec<ObjectId>,
        pub options: ExplodeBlockOptionsV1,
        pub max_depth: usize,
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

    /// Family-specific option and selection actions.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyOptionActionV1 {
        SelectIds(Vec<ObjectId>),
        SetAllBlocks(bool),
        SetGroupOutput(bool),
        ConfirmSelection,
        Cancel,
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
        Family(FamilyOptionActionV1),
    }

    /// Service kind discriminator for [`ServiceCorrelationV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveExplodeBlock,
        /// OURS: distinct kind discriminator for wrong-kind refusal testing.
        UnexpectedKindControl,
    }

    /// Correlation header binding one outstanding service request to its exact reply.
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
    pub struct ResolveExplodeBlockRequestV1 {
        pub instance_ids: Vec<ObjectId>,
        pub all_blocks: bool,
        pub group_output: bool,
        pub max_depth: usize,
        pub ignored_non_instance_count: usize,
    }

    /// Service request wrapper emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ResolveExplodeBlock(ResolveExplodeBlockRequestV1),
    }

    /// Versioned service request emitted by a session.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Exactness facts for a transformed plain geometry output.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ExplodedGeometryFactsV1 {
        pub is_mesh: bool,
        pub is_rational_nurbs_ellipse: bool,
        pub airtight: bool,
        pub volume: Option<f64>,
        pub face_counts: BTreeMap<SurfaceKindV1, usize>,
    }

    /// Whether an exploded output item is plain geometry or a nested instance (`AllBlocks=No`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExplodedItemKindV1 {
        PlainGeometry,
        NestedBlockInstance { block_def_id: BlockDefinitionId },
    }

    /// One transformed output item produced by exploding a block instance.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ExplodedOutputItemV1 {
        pub source_member_id: ObjectId,
        pub kind: ExplodedItemKindV1,
        pub composed_transform: AffineTransform4x4,
        pub geometry_facts: Option<ExplodedGeometryFactsV1>,
    }

    /// All exploded items produced for one selected source instance, with optional group ID.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ExplodedGroupOutputV1 {
        pub source_instance_id: ObjectId,
        pub group_id: Option<GroupId>,
        pub items: Vec<ExplodedOutputItemV1>,
    }

    /// Family-specific service reply payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        ExplodeBlockResolved {
            exploded_groups: Vec<ExplodedGroupOutputV1>,
        },
        NamedRefusal {
            error: ErrorV1,
        },
    }

    /// Versioned service reply fed back into [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Event payload distinguishing parsed user input from a correlated service reply.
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

    /// Prompt snapshot returned while awaiting selection or option input.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyPromptV1 {
        pub prompt: String,
        pub all_blocks: bool,
        pub group_output: bool,
        pub staged_instance_ids: Vec<ObjectId>,
        pub ignored_non_instance_count: usize,
        pub status_message: Option<String>,
    }

    /// Declared session actions offered at an interactive prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        SetAllBlocks,
        SetGroupOutput,
        ConfirmSelection,
        Cancel,
    }

    /// Explicit no-change completion reasons (no plan emitted, no Undo record).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoInstancesSelected {
            ignored_non_instance_count: usize,
            message: String,
        },
    }

    /// Document history-record intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        ExplodeBlock {
            all_blocks: bool,
            group_output: bool,
            ignored_non_instance_count: usize,
            status_message: Option<String>,
            exploded_groups: Vec<ExplodedGroupOutputV1>,
        },
    }

    /// Immutable versioned execution intent. Never claims host application.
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
        /// Validates schema version, identity, single Undo intent, resource bounds,
        /// group-output invariants, exactness invariants, and affine transforms.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported PlanV1 schema_version {}; expected {}",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_correlation(&self.correlation, corr)?;
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "ExplodeBlock plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }
            validate_operands(&self.expected_operands, corr)?;
            if self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::NoInstancesSelected,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "ExplodeBlock plan requires at least one consumed instance ID",
                    false,
                ));
            }

            let mut seen_consume = BTreeSet::new();
            for &id in &self.consume_ids {
                if is_nil_id(id) || !seen_consume.insert(id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ConsumeIds,
                        "consume_ids must be non-nil and unique",
                        false,
                    ));
                }
            }
            let operand_ids: Vec<ObjectId> =
                self.expected_operands.iter().map(|o| o.object_id).collect();
            if operand_ids != self.consume_ids {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands must match consume_ids in exact order",
                    false,
                ));
            }

            let FamilyPlanV1::ExplodeBlock {
                all_blocks,
                group_output,
                ignored_non_instance_count: _,
                status_message,
                exploded_groups,
            } = &self.family;

            if let Some(msg) = status_message {
                let mut payload_bytes = 0usize;
                validate_text_field(msg, &mut payload_bytes, corr, FamilyFieldV1::Plan)?;
            }

            if exploded_groups.len() != self.consume_ids.len() {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    corr,
                    FamilyFieldV1::Plan,
                    "exploded_groups count must match consumed instance count",
                    false,
                ));
            }

            let mut total_items: usize = 0;
            let mut seen_group_ids = BTreeSet::new();
            for (group, &expected_source_id) in exploded_groups.iter().zip(self.consume_ids.iter())
            {
                if group.source_instance_id != expected_source_id {
                    return Err(make_error(
                        ErrorCodeV1::ReplyMismatch,
                        corr,
                        FamilyFieldV1::Plan,
                        "exploded group source_instance_id does not match consume_ids",
                        false,
                    ));
                }
                if *group_output {
                    let Some(gid) = group.group_id else {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::GroupOutput,
                            "GroupOutput=Yes requires a non-nil group_id for each instance",
                            false,
                        ));
                    };
                    if is_nil_id(gid) || !seen_group_ids.insert(gid) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::GroupOutput,
                            "GroupOutput=Yes requires distinct non-nil group_id per instance",
                            false,
                        ));
                    }
                } else if group.group_id.is_some() {
                    return Err(make_error(
                        ErrorCodeV1::ReplyMismatch,
                        corr,
                        FamilyFieldV1::GroupOutput,
                        "GroupOutput=No must not emit group IDs",
                        false,
                    ));
                }

                total_items = total_items.checked_add(group.items.len()).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Plan,
                        "exploded output item count overflows",
                        false,
                    )
                })?;
                if total_items > MAX_OUTPUT_INSTANCES_V1 {
                    return Err(make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Plan,
                        format!(
                            "exploded output item count {total_items} exceeds V1 limit {MAX_OUTPUT_INSTANCES_V1}"
                        ),
                        false,
                    ));
                }

                for item in &group.items {
                    validate_exploded_item(item, *all_blocks, corr, FamilyFieldV1::Plan)?;
                }
            }

            let operand_records = count_operand_records(&self.expected_operands, corr)?;
            let total_records = checked_sum(
                &[
                    operand_records,
                    self.consume_ids.len(),
                    exploded_groups.len(),
                    total_items,
                ],
                corr,
                FamilyFieldV1::Plan,
            )?;
            if total_records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!("plan record count {total_records} exceeds V1 limit {MAX_RECORDS_V1}"),
                    false,
                ));
            }

            Ok(())
        }
    }

    /// Typed error codes for structural, correlation, service, and `ExplodeBlock` rejections.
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
        InvalidTransform,
        LimitExceeded,
        UnsupportedRoute,
        AlreadyComplete,
        MissingObject,
        NoInstancesSelected,
        CycleDetected,
        MaxDepthExceeded,
        MeshFallbackForbidden,
    }

    /// Field locator identifying which part of an envelope or state caused an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        DocumentObjects,
        PreselectedIds,
        Options,
        GroupOutput,
        MaxDepth,
        Transform,
        Input,
        ServiceReply,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Session,
    }

    /// Versioned structured error returned on rejection or refusal.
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
        /// Structural validation of an error record.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "ExplodeBlock: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Session,
                    "ExplodeBlock: error diagnostic exceeds text limit",
                    false,
                ));
            }
            if let Some(c) = self.correlation {
                validate_correlation(&c, self.correlation)?;
            }
            Ok(())
        }
    }

    /// Typed transition outcome returned inside [`StepV1`].
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)] // V1 contract returns typed steps by value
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

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct PendingService {
        correlation: ServiceCorrelationV1,
        instance_ids: Vec<ObjectId>,
        all_blocks: bool,
        group_output: bool,
        ignored_non_instance_count: usize,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitSelection {
            staged_instance_ids: Vec<ObjectId>,
            ignored_non_instance_ids: BTreeSet<ObjectId>,
        },
        AwaitService(PendingService),
        Closed,
    }

    /// Independent offline state machine for `ExplodeBlock`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        options: ExplodeBlockOptionsV1,
        max_depth: usize,
        document_objects: BTreeMap<ObjectId, DocumentObjectFactV1>,
        phase: Phase,
    }

    impl Session {
        /// Validates the initial snapshot and constructs an independent `Session`
        /// together with its first [`StepV1`].
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported InputV1 schema_version {}; expected {}",
                        input.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_correlation(&input.correlation, corr)?;
            if input.correlation.request_id != 1 {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "begin requires request_id 1, got {}",
                        input.correlation.request_id
                    ),
                    false,
                ));
            }
            if let Some(frame) = &input.frame {
                validate_frame(frame, corr)?;
            }
            if input.family.max_depth == 0 || input.family.max_depth > MAX_DEPTH_CEILING_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::MaxDepth,
                    format!(
                        "max_depth {} must be within 1..={MAX_DEPTH_CEILING_V1}",
                        input.family.max_depth
                    ),
                    false,
                ));
            }

            let operand_records = count_operand_records(&input.operands, corr)?;
            let fact_components = input
                .family
                .document_objects
                .iter()
                .filter(|f| f.operand.component.is_some())
                .count();
            let fact_records = checked_sum(
                &[input.family.document_objects.len(), fact_components],
                corr,
                FamilyFieldV1::DocumentObjects,
            )?;
            let total_records = checked_sum(
                &[
                    operand_records,
                    fact_records,
                    input.family.preselected_ids.len(),
                ],
                corr,
                FamilyFieldV1::Input,
            )?;
            if total_records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Input,
                    format!("input record count {total_records} exceeds V1 limit {MAX_RECORDS_V1}"),
                    false,
                ));
            }

            validate_operands(&input.operands, corr)?;
            let mut document_objects = BTreeMap::new();
            for fact in &input.family.document_objects {
                if is_nil_id(fact.operand.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::DocumentObjects,
                        "document object_id must be non-nil",
                        false,
                    ));
                }
                if fact.operand.component.is_some() {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::DocumentObjects,
                        "ExplodeBlock operates on top-level objects, not sub-object components",
                        false,
                    ));
                }
                if let DocumentObjectKindV1::BlockInstance {
                    block_def_id,
                    transform,
                } = fact.kind
                {
                    if is_nil_id(block_def_id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::DocumentObjects,
                            "block_def_id must be non-nil",
                            false,
                        ));
                    }
                    validate_affine_transform(&transform, corr, FamilyFieldV1::Transform)?;
                }
                if document_objects
                    .insert(fact.operand.object_id, *fact)
                    .is_some()
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::DocumentObjects,
                        "duplicate object_id in document_objects",
                        false,
                    ));
                }
            }

            // Cross-check input.operands revisions against document_objects.
            for op in &input.operands {
                if let Some(fact) = document_objects.get(&op.object_id) {
                    if fact.operand.revision != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Operands,
                            "preselected operand revision disagrees with document_objects",
                            false,
                        ));
                    }
                } else {
                    return Err(make_error(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::Operands,
                        "preselected operand is missing from document_objects",
                        false,
                    ));
                }
            }

            for &id in &input.family.preselected_ids {
                if is_nil_id(id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::PreselectedIds,
                        "preselected_ids must be non-nil",
                        false,
                    ));
                }
                if !document_objects.contains_key(&id) {
                    return Err(make_error(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::PreselectedIds,
                        "preselected object ID is missing from document_objects",
                        false,
                    ));
                }
            }

            let descriptor = input.family.operation.descriptor();
            if descriptor.validate().is_err() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "internal descriptor validation failed",
                    false,
                ));
            }

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                options: input.family.options,
                max_depth: input.family.max_depth,
                document_objects,
                phase: Phase::AwaitSelection {
                    staged_instance_ids: Vec::new(),
                    ignored_non_instance_ids: BTreeSet::new(),
                },
            };

            let initial_ids: Vec<ObjectId> = if !input.family.preselected_ids.is_empty() {
                input.family.preselected_ids
            } else {
                input.operands.iter().map(|o| o.object_id).collect()
            };

            if !initial_ids.is_empty() {
                let mut staged = Vec::new();
                let mut ignored = 0usize;
                let mut seen = BTreeSet::new();
                for id in initial_ids {
                    if !seen.insert(id) {
                        continue;
                    }
                    if let Some(fact) = session.document_objects.get(&id) {
                        match fact.kind {
                            DocumentObjectKindV1::BlockInstance { .. } => staged.push(id),
                            DocumentObjectKindV1::PlainGeometry => {
                                ignored = ignored.saturating_add(1);
                            }
                        }
                    }
                }
                if staged.is_empty() {
                    session.phase = Phase::Closed;
                    let step = StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: input.correlation,
                        outcome: StepOutcomeV1::NoChange {
                            reason: FamilyNoChangeV1::NoInstancesSelected {
                                ignored_non_instance_count: ignored,
                                message: no_instances_message(ignored),
                            },
                        },
                    };
                    return Ok((session, step));
                }
                let request = session.issue_service_request(staged, ignored)?;
                let step = StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome: StepOutcomeV1::AwaitService { request },
                };
                return Ok((session, step));
            }

            let step = StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: input.correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: session.prompt_snapshot(&[], 0),
                    diagnostic: None,
                    actions: default_actions(),
                },
            };
            Ok((session, step))
        }

        /// Advances the session by one event. Rejected events (`Err`) leave the
        /// session and its request watermark completely unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::Closed) {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "ExplodeBlock: session is already complete",
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported EventV1 schema_version {}; expected {}",
                        event.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_event_value(&event.value, Some(event.correlation))?;
            validate_correlation(&event.correlation, Some(event.correlation))?;

            if event.correlation.session_id != self.session_id
                || event.correlation.document_id != self.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "event session_id or document_id does not match this session",
                    false,
                ));
            }
            if event.correlation.document_revision != self.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "event document_revision {} does not match session revision {}",
                        event.correlation.document_revision, self.document_revision
                    ),
                    false,
                ));
            }

            let expected_request_id = self.last_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "request_id counter overflow",
                    false,
                )
            })?;
            if event.correlation.request_id <= self.last_request_id {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "duplicate or already-accepted request_id {} (watermark {})",
                        event.correlation.request_id, self.last_request_id
                    ),
                    false,
                ));
            }
            if event.correlation.request_id != expected_request_id {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "expected next request_id {}, got {}",
                        expected_request_id, event.correlation.request_id
                    ),
                    false,
                ));
            }

            let mut next = self.clone();
            next.last_request_id = event.correlation.request_id;
            let step = match event.value {
                EventValueV1::Parsed(parsed) => next.handle_parsed(event.correlation, parsed)?,
                EventValueV1::ServiceReply(reply) => {
                    next.handle_service_reply(event.correlation, reply)?
                }
            };
            *self = next;
            Ok(step)
        }

        /// True once the session is closed and cannot advance further.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Last accepted request ID watermark.
        pub const fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        fn last_correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: self.last_request_id,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        fn prompt_snapshot(
            &self,
            staged_instance_ids: &[ObjectId],
            ignored_non_instance_count: usize,
        ) -> FamilyPromptV1 {
            FamilyPromptV1 {
                prompt: EXPLODE_BLOCK_SELECT_PROMPT.to_string(),
                all_blocks: self.options.all_blocks,
                group_output: self.options.group_output,
                staged_instance_ids: staged_instance_ids.to_vec(),
                ignored_non_instance_count,
                status_message: ignored_message(ignored_non_instance_count),
            }
        }

        fn issue_service_request(
            &mut self,
            instance_ids: Vec<ObjectId>,
            ignored_non_instance_count: usize,
        ) -> Result<ServiceRequestV1, ErrorV1> {
            let min_plan_records = instance_ids.len().checked_mul(3);
            if min_plan_records.is_none_or(|n| n > MAX_RECORDS_V1) {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Plan,
                    format!(
                        "selected instance count {} exceeds minimum plan record limit {MAX_RECORDS_V1}",
                        instance_ids.len()
                    ),
                    false,
                ));
            }
            let service_request_id = self.next_service_request_id;
            let next_id = service_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "service_request_id counter overflow",
                    false,
                )
            })?;
            let correlation = ServiceCorrelationV1 {
                session_id: self.session_id,
                service_request_id,
                document_id: self.document_id,
                base_revision: self.document_revision,
                kind: FamilyServiceKindV1::ResolveExplodeBlock,
            };
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                request: FamilyServiceRequestV1::ResolveExplodeBlock(
                    ResolveExplodeBlockRequestV1 {
                        instance_ids: instance_ids.clone(),
                        all_blocks: self.options.all_blocks,
                        group_output: self.options.group_output,
                        max_depth: self.max_depth,
                        ignored_non_instance_count,
                    },
                ),
            };
            self.next_service_request_id = next_id;
            self.phase = Phase::AwaitService(PendingService {
                correlation,
                instance_ids,
                all_blocks: self.options.all_blocks,
                group_output: self.options.group_output,
                ignored_non_instance_count,
            });
            Ok(request)
        }

        fn handle_parsed(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::AwaitService(_)) {
                return match parsed {
                    ParsedInputV1::Cancel
                    | ParsedInputV1::Family(FamilyOptionActionV1::Cancel) => {
                        self.phase = Phase::Closed;
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Cancelled,
                        })
                    }
                    _ => Err(make_error(
                        ErrorCodeV1::OutOfOrderRequest,
                        Some(correlation),
                        FamilyFieldV1::Input,
                        "session is awaiting a service reply; only the pending reply or Cancel is accepted",
                        false,
                    )),
                };
            }

            let Phase::AwaitSelection {
                mut staged_instance_ids,
                mut ignored_non_instance_ids,
            } = self.phase.clone()
            else {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "session is not awaiting input",
                    false,
                ));
            };
            let ignored_non_instance_count = ignored_non_instance_ids.len();

            match parsed {
                ParsedInputV1::Cancel | ParsedInputV1::Family(FamilyOptionActionV1::Cancel) => {
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection) => {
                    if staged_instance_ids.is_empty() {
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::NoInstancesSelected {
                                    ignored_non_instance_count,
                                    message: no_instances_message(ignored_non_instance_count),
                                },
                            },
                        });
                    }
                    if staged_instance_ids
                        .len()
                        .checked_mul(3)
                        .is_none_or(|n| n > MAX_RECORDS_V1)
                    {
                        let diagnostic = make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Plan,
                            format!(
                                "selected instance count {} exceeds minimum plan record limit {MAX_RECORDS_V1}",
                                staged_instance_ids.len()
                            ),
                            true,
                        );
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(
                                    &staged_instance_ids,
                                    ignored_non_instance_count,
                                ),
                                diagnostic: Some(diagnostic),
                                actions: default_actions(),
                            },
                        });
                    }
                    let request = self
                        .issue_service_request(staged_instance_ids, ignored_non_instance_count)?;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitService { request },
                    })
                }
                ParsedInputV1::Family(FamilyOptionActionV1::SetAllBlocks(val)) => {
                    self.options.all_blocks = val;
                    self.phase = Phase::AwaitSelection {
                        staged_instance_ids: staged_instance_ids.clone(),
                        ignored_non_instance_ids,
                    };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self
                                .prompt_snapshot(&staged_instance_ids, ignored_non_instance_count),
                            diagnostic: None,
                            actions: default_actions(),
                        },
                    })
                }
                ParsedInputV1::Family(FamilyOptionActionV1::SetGroupOutput(val)) => {
                    self.options.group_output = val;
                    self.phase = Phase::AwaitSelection {
                        staged_instance_ids: staged_instance_ids.clone(),
                        ignored_non_instance_ids,
                    };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self
                                .prompt_snapshot(&staged_instance_ids, ignored_non_instance_count),
                            diagnostic: None,
                            actions: default_actions(),
                        },
                    })
                }
                ParsedInputV1::Text(raw) => {
                    let word = strip(&raw);
                    if let Some(val) =
                        parse_toggle_option(word, "AllBlocks", self.options.all_blocks)
                    {
                        self.options.all_blocks = val;
                        self.phase = Phase::AwaitSelection {
                            staged_instance_ids: staged_instance_ids.clone(),
                            ignored_non_instance_ids,
                        };
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(
                                    &staged_instance_ids,
                                    ignored_non_instance_count,
                                ),
                                diagnostic: None,
                                actions: default_actions(),
                            },
                        });
                    }
                    if let Some(val) =
                        parse_toggle_option(word, "GroupOutput", self.options.group_output)
                    {
                        self.options.group_output = val;
                        self.phase = Phase::AwaitSelection {
                            staged_instance_ids: staged_instance_ids.clone(),
                            ignored_non_instance_ids,
                        };
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(
                                    &staged_instance_ids,
                                    ignored_non_instance_count,
                                ),
                                diagnostic: None,
                                actions: default_actions(),
                            },
                        });
                    }
                    let diagnostic = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Options,
                        "ExplodeBlock: select block instances or set AllBlocks / GroupOutput",
                        true,
                    );
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self
                                .prompt_snapshot(&staged_instance_ids, ignored_non_instance_count),
                            diagnostic: Some(diagnostic),
                            actions: default_actions(),
                        },
                    })
                }
                ParsedInputV1::Family(FamilyOptionActionV1::SelectIds(ids)) => self
                    .stage_selection(
                        correlation,
                        &mut staged_instance_ids,
                        &mut ignored_non_instance_ids,
                        &ids,
                        None,
                    ),
                ParsedInputV1::Select(operands) => {
                    let ids: Vec<ObjectId> = operands.iter().map(|o| o.object_id).collect();
                    self.stage_selection(
                        correlation,
                        &mut staged_instance_ids,
                        &mut ignored_non_instance_ids,
                        &ids,
                        Some(&operands),
                    )
                }
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) => {
                    let diagnostic = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Input,
                        "ExplodeBlock: select block instances, toggle options, Enter/ConfirmSelection, or Cancel",
                        true,
                    );
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self
                                .prompt_snapshot(&staged_instance_ids, ignored_non_instance_count),
                            diagnostic: Some(diagnostic),
                            actions: default_actions(),
                        },
                    })
                }
            }
        }

        fn stage_selection(
            &mut self,
            correlation: CorrelationV1,
            staged_instance_ids: &mut Vec<ObjectId>,
            ignored_non_instance_ids: &mut BTreeSet<ObjectId>,
            candidate_ids: &[ObjectId],
            operands: Option<&[OperandRefV1]>,
        ) -> Result<StepV1, ErrorV1> {
            if let Some(ops) = operands {
                for op in ops {
                    let Some(fact) = self.document_objects.get(&op.object_id) else {
                        return Err(make_error(
                            ErrorCodeV1::MissingObject,
                            Some(correlation),
                            FamilyFieldV1::Operands,
                            "selected operand is not present in document_objects",
                            false,
                        ));
                    };
                    if fact.operand.revision != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            Some(correlation),
                            FamilyFieldV1::Operands,
                            "selected operand revision disagrees with document_objects",
                            false,
                        ));
                    }
                }
            } else {
                for &id in candidate_ids {
                    if !self.document_objects.contains_key(&id) {
                        return Err(make_error(
                            ErrorCodeV1::MissingObject,
                            Some(correlation),
                            FamilyFieldV1::Input,
                            "selected object ID is not present in document_objects",
                            false,
                        ));
                    }
                }
            }

            let mut existing: BTreeSet<ObjectId> = staged_instance_ids.iter().copied().collect();
            let mut batch_ignored = 0usize;
            for &id in candidate_ids {
                if let Some(fact) = self.document_objects.get(&id) {
                    match fact.kind {
                        DocumentObjectKindV1::BlockInstance { .. } => {
                            if existing.insert(id) {
                                staged_instance_ids.push(id);
                            }
                        }
                        DocumentObjectKindV1::PlainGeometry => {
                            if ignored_non_instance_ids.insert(id) {
                                batch_ignored = batch_ignored.saturating_add(1);
                            }
                        }
                    }
                }
            }

            let ignored_non_instance_count = ignored_non_instance_ids.len();
            self.phase = Phase::AwaitSelection {
                staged_instance_ids: staged_instance_ids.clone(),
                ignored_non_instance_ids: ignored_non_instance_ids.clone(),
            };

            let diagnostic = if staged_instance_ids.is_empty() && batch_ignored > 0 {
                Some(make_error(
                    ErrorCodeV1::NoInstancesSelected,
                    Some(correlation),
                    FamilyFieldV1::Input,
                    no_instances_message(ignored_non_instance_count),
                    true,
                ))
            } else {
                None
            };

            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.prompt_snapshot(staged_instance_ids, ignored_non_instance_count),
                    diagnostic,
                    actions: default_actions(),
                },
            })
        }

        fn handle_service_reply(
            &mut self,
            correlation: CorrelationV1,
            reply: ServiceReplyV1,
        ) -> Result<StepV1, ErrorV1> {
            let pending = match &self.phase {
                Phase::AwaitService(pending) => pending.clone(),
                Phase::AwaitSelection { .. } => {
                    return Err(make_error(
                        ErrorCodeV1::UnexpectedService,
                        Some(correlation),
                        FamilyFieldV1::ServiceReply,
                        "received unsolicited service reply while no service request is pending",
                        false,
                    ));
                }
                Phase::Closed => {
                    return Err(make_error(
                        ErrorCodeV1::AlreadyComplete,
                        Some(correlation),
                        FamilyFieldV1::Session,
                        "session is already complete",
                        false,
                    ));
                }
            };

            if reply.correlation.base_revision != pending.correlation.base_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    format!(
                        "service reply base_revision {} does not match pending revision {}",
                        reply.correlation.base_revision, pending.correlation.base_revision
                    ),
                    false,
                ));
            }
            if reply.correlation != pending.correlation {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "service reply correlation does not match pending service request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { error } => {
                    error.validate()?;
                    if let Some(err_corr) = error.correlation {
                        if err_corr.session_id != self.session_id
                            || err_corr.document_id != self.document_id
                        {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "service refusal correlation belongs to another session or document",
                                false,
                            ));
                        }
                        if err_corr.document_revision != self.document_revision {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "service refusal correlation revision is stale",
                                false,
                            ));
                        }
                    }
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Refused {
                            error,
                            terminal: true,
                        },
                    })
                }
                FamilyServiceResultV1::ExplodeBlockResolved { exploded_groups } => {
                    let mut expected_operands = Vec::with_capacity(pending.instance_ids.len());
                    for &id in &pending.instance_ids {
                        let Some(fact) = self.document_objects.get(&id) else {
                            return Err(make_error(
                                ErrorCodeV1::MissingObject,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "pending instance missing from document_objects",
                                false,
                            ));
                        };
                        expected_operands.push(fact.operand);
                    }
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands,
                        consume_ids: pending.instance_ids,
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::ExplodeBlock {
                            all_blocks: pending.all_blocks,
                            group_output: pending.group_output,
                            ignored_non_instance_count: pending.ignored_non_instance_count,
                            status_message: ignored_message(pending.ignored_non_instance_count),
                            exploded_groups,
                        },
                    };
                    plan.validate()?;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Ready { plan },
                    })
                }
            }
        }
    }

    fn default_actions() -> Vec<ActionV1> {
        vec![
            ActionV1::SetAllBlocks,
            ActionV1::SetGroupOutput,
            ActionV1::ConfirmSelection,
            ActionV1::Cancel,
        ]
    }

    fn ignored_message(ignored: usize) -> Option<String> {
        if ignored == 0 {
            None
        } else if ignored == 1 {
            Some("Ignored 1 non-block-instance object.".to_string())
        } else {
            Some(format!("Ignored {ignored} non-block-instance objects."))
        }
    }

    fn no_instances_message(ignored: usize) -> String {
        if ignored == 0 {
            "ExplodeBlock: no block instances selected.".to_string()
        } else if ignored == 1 {
            "ExplodeBlock: no block instances selected (ignored 1 non-instance object).".to_string()
        } else {
            format!(
                "ExplodeBlock: no block instances selected (ignored {ignored} non-instance objects)."
            )
        }
    }

    fn parse_toggle_option(word: &str, name: &str, current: bool) -> Option<bool> {
        if word.eq_ignore_ascii_case(name) {
            return Some(!current);
        }
        let (lhs, rhs) = word.split_once('=')?;
        if !lhs.trim().eq_ignore_ascii_case(name) {
            return None;
        }
        let val = rhs.trim();
        if val.eq_ignore_ascii_case("Yes") || val.eq_ignore_ascii_case("True") {
            Some(true)
        } else if val.eq_ignore_ascii_case("No") || val.eq_ignore_ascii_case("False") {
            Some(false)
        } else {
            None
        }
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

    fn validate_correlation(
        c: &CorrelationV1,
        err_corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if c.session_id == 0 || c.request_id == 0 || c.document_id == [0u8; 16] {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                err_corr,
                FamilyFieldV1::Correlation,
                "correlation requires nonzero session_id, nonzero request_id, and non-nil document_id",
                false,
            ));
        }
        Ok(())
    }

    fn validate_point(
        p: Point3,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if all_finite_3(p) {
            Ok(())
        } else {
            Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "point coordinates must be finite",
                false,
            ))
        }
    }

    fn validate_frame(frame: &CPlaneFrameV1, corr: Option<CorrelationV1>) -> Result<(), ErrorV1> {
        validate_point(frame.origin, corr, FamilyFieldV1::Frame)?;
        validate_point(frame.x_axis, corr, FamilyFieldV1::Frame)?;
        validate_point(frame.y_axis, corr, FamilyFieldV1::Frame)?;
        validate_point(frame.z_axis, corr, FamilyFieldV1::Frame)?;
        Ok(())
    }

    fn validate_affine_transform(
        m: &AffineTransform4x4,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if m.to_row_major().iter().any(|v| !v.is_finite()) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "transform matrix contains non-finite values",
                false,
            ));
        }
        m.validate().map_err(|e| map_block_error(e, corr, field))?;
        if m.is_singular(SINGULAR_TOLERANCE) {
            return Err(make_error(
                ErrorCodeV1::InvalidTransform,
                corr,
                field,
                "transform linear part is singular",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            if is_nil_id(op.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "operand object_id must be non-nil",
                    false,
                ));
            }
            if op.component.is_some() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Operands,
                    "ExplodeBlock operates on top-level objects, not sub-object components",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn count_operand_records(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let components = operands.iter().filter(|op| op.component.is_some()).count();
        checked_sum(&[operands.len(), components], corr, FamilyFieldV1::Operands)
    }

    fn checked_sum(
        parts: &[usize],
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<usize, ErrorV1> {
        let mut total = 0usize;
        for &p in parts {
            total = total.checked_add(p).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    field,
                    "record count arithmetic overflow",
                    false,
                )
            })?;
        }
        Ok(total)
    }

    fn validate_text_field(
        text: &str,
        payload_bytes: &mut usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let len = text.len();
        if len > MAX_TEXT_BYTES_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!("text field length {len} exceeds V1 limit {MAX_TEXT_BYTES_V1}"),
                false,
            ));
        }
        *payload_bytes = payload_bytes.checked_add(len).ok_or_else(|| {
            make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                "payload byte counter overflow",
                false,
            )
        })?;
        if *payload_bytes > MAX_PAYLOAD_BYTES_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!("aggregate payload exceeds V1 limit {MAX_PAYLOAD_BYTES_V1}"),
                false,
            ));
        }
        Ok(())
    }

    fn validate_exploded_item(
        item: &ExplodedOutputItemV1,
        all_blocks: bool,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if is_nil_id(item.source_member_id) {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                corr,
                field,
                "exploded output item source_member_id must be non-nil",
                false,
            ));
        }
        validate_affine_transform(&item.composed_transform, corr, FamilyFieldV1::Transform)?;
        match item.kind {
            ExplodedItemKindV1::PlainGeometry => {}
            ExplodedItemKindV1::NestedBlockInstance { block_def_id } => {
                if is_nil_id(block_def_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        field,
                        "nested block_def_id must be non-nil",
                        false,
                    ));
                }
                if all_blocks {
                    return Err(make_error(
                        ErrorCodeV1::ReplyMismatch,
                        corr,
                        field,
                        "AllBlocks=Yes must explode all nested block instances down to plain objects",
                        false,
                    ));
                }
            }
        }
        if let Some(facts) = &item.geometry_facts {
            if facts.is_mesh {
                return Err(make_error(
                    ErrorCodeV1::MeshFallbackForbidden,
                    corr,
                    field,
                    "ExplodeBlock refuses mesh fallback for analytic or NURBS geometry",
                    false,
                ));
            }
            if let Some(vol) = facts.volume {
                if !vol.is_finite() || vol <= 0.0 {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        corr,
                        field,
                        "exploded solid volume must be finite and positive",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_event_value(
        value: &EventValueV1,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Family(FamilyOptionActionV1::SetAllBlocks(_))
                | ParsedInputV1::Family(FamilyOptionActionV1::SetGroupOutput(_))
                | ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection)
                | ParsedInputV1::Family(FamilyOptionActionV1::Cancel) => Ok(()),
                ParsedInputV1::Point(p) => validate_point(*p, corr, FamilyFieldV1::Input),
                ParsedInputV1::Scalar(v) => {
                    if v.is_finite() {
                        Ok(())
                    } else {
                        Err(make_error(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::Input,
                            "scalar must be finite",
                            false,
                        ))
                    }
                }
                ParsedInputV1::Text(text) => {
                    let mut payload = 0usize;
                    validate_text_field(text, &mut payload, corr, FamilyFieldV1::Input)
                }
                ParsedInputV1::Select(operands) => {
                    let count = count_operand_records(operands, corr)?;
                    if count > MAX_RECORDS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Operands,
                            format!("select operands exceed V1 limit {MAX_RECORDS_V1}"),
                            false,
                        ));
                    }
                    validate_operands(operands, corr)
                }
                ParsedInputV1::Family(FamilyOptionActionV1::SelectIds(ids)) => {
                    if ids.len() > MAX_RECORDS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Input,
                            format!("SelectIds count exceeds V1 limit {MAX_RECORDS_V1}"),
                            false,
                        ));
                    }
                    for &id in ids {
                        if is_nil_id(id) {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Input,
                                "SelectIds entries must be non-nil",
                                false,
                            ));
                        }
                    }
                    Ok(())
                }
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION_V1 {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedVersion,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        format!(
                            "unsupported ServiceReplyV1 schema_version {}; expected {}",
                            reply.schema_version, SCHEMA_VERSION_V1
                        ),
                        false,
                    ));
                }
                if reply.correlation.session_id == 0
                    || reply.correlation.service_request_id == 0
                    || reply.correlation.document_id == [0u8; 16]
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "service reply correlation requires nonzero session_id, service_request_id, and non-nil document_id",
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::NamedRefusal { error } => error.validate(),
                    FamilyServiceResultV1::ExplodeBlockResolved { exploded_groups } => {
                        if exploded_groups.len() > MAX_RECORDS_V1 {
                            return Err(make_error(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                format!(
                                    "service reply group count {} exceeds V1 record limit {MAX_RECORDS_V1}",
                                    exploded_groups.len()
                                ),
                                false,
                            ));
                        }
                        let mut total_items: usize = 0;
                        for g in exploded_groups {
                            if is_nil_id(g.source_instance_id) {
                                return Err(make_error(
                                    ErrorCodeV1::InvalidIdentity,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                    "exploded group source_instance_id must be non-nil",
                                    false,
                                ));
                            }
                            if let Some(gid) = g.group_id {
                                if is_nil_id(gid) {
                                    return Err(make_error(
                                        ErrorCodeV1::InvalidIdentity,
                                        corr,
                                        FamilyFieldV1::ServiceReply,
                                        "exploded group group_id must be non-nil",
                                        false,
                                    ));
                                }
                            }
                            total_items =
                                total_items.checked_add(g.items.len()).ok_or_else(|| {
                                    make_error(
                                        ErrorCodeV1::LimitExceeded,
                                        corr,
                                        FamilyFieldV1::ServiceReply,
                                        "service reply item count overflow",
                                        false,
                                    )
                                })?;
                            if total_items > MAX_OUTPUT_INSTANCES_V1 {
                                return Err(make_error(
                                    ErrorCodeV1::LimitExceeded,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                    "service reply exceeds output instance limit",
                                    false,
                                ));
                            }
                            let combined_records = exploded_groups
                                .len()
                                .checked_add(total_items)
                                .ok_or_else(|| {
                                make_error(
                                    ErrorCodeV1::LimitExceeded,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                    "service reply record count overflow",
                                    false,
                                )
                            })?;
                            if combined_records > MAX_RECORDS_V1 {
                                return Err(make_error(
                                    ErrorCodeV1::LimitExceeded,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                    format!(
                                        "service reply record count {combined_records} exceeds V1 limit {MAX_RECORDS_V1}"
                                    ),
                                    false,
                                ));
                            }
                            for item in &g.items {
                                validate_exploded_item(
                                    item,
                                    false,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                )?;
                            }
                        }
                        Ok(())
                    }
                }
            }
        }
    }
}
