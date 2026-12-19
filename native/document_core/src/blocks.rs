// SPDX-License-Identifier: GPL-3.0-or-later

//! Deterministic pure-Rust block definition/instance table and recursive
//! `explode_block` engine.
//!
//! All collections use `BTreeMap` and `BTreeSet` for deterministic iteration
//! order and to avoid seeded random state dependencies. Geometry transformations
//! preserve exact analytic curves and surfaces (converting non-uniformly
//! scaled circles into exact rational NURBS ellipses, never meshes, and
//! preserving `{Plane: 2, Cylinder: 1}` airtight topology on cylinders under
//! axis-orthogonal circular-preserving transforms).

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::{FRAC_PI_2, PI, SQRT_2, TAU};
use std::fmt;

/// Default maximum nesting depth for recursive block explosion.
pub const MAX_NESTING_DEPTH: usize = 64;
/// Upper ceiling for configurable maximum nesting depth.
pub const MAX_NESTING_DEPTH_CEILING: usize = 256;
/// Maximum members allowed in a single block definition.
pub const MAX_BLOCK_MEMBERS: usize = 65_536;
/// Maximum exploded output items produced in one explode operation.
pub const MAX_EXPLODED_OBJECTS: usize = 65_536;
/// Maximum total recursive traversal visits across one explode batch.
pub const MAX_TRAVERSAL_VISITS: usize = 262_144;
/// Determinant magnitude threshold below which an affine 3x3 block is singular.
pub const SINGULAR_DET_THRESHOLD: f64 = 1e-30;
/// Relative tolerance for similarity / orthogonality classification.
pub const SIMILARITY_REL_TOL: f64 = 1e-12;
/// Minimum norm for valid frame axis vectors.
const AXIS_NORM_EPS: f64 = 1e-12;
/// Tolerance for unit-length / orthogonality validation of frames.
const FRAME_ORTHO_TOL: f64 = 1e-9;

/// Stable 16-byte object identifier (all-zero is invalid/nil).
pub type ObjectId = [u8; 16];
/// Stable 16-byte block definition identifier (all-zero is invalid/nil).
pub type BlockDefId = [u8; 16];
/// Stable 16-byte group identifier (all-zero is invalid/nil).
pub type GroupId = [u8; 16];

const NIL_ID: [u8; 16] = [0u8; 16];

fn is_nil_id(id: [u8; 16]) -> bool {
    id == NIL_ID
}

/// Errors returned by block definition, instance, and explosion operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockError {
    NilId(&'static str),
    DuplicateDefinition(BlockDefId),
    DuplicateObject(ObjectId),
    DuplicateMember(ObjectId),
    UnknownDefinition(BlockDefId),
    UnknownObject(ObjectId),
    NotAnInstance(ObjectId),
    CycleDetected(BlockDefId),
    MaxDepthExceeded { depth: usize, max_depth: usize },
    NonFiniteValue(&'static str),
    InvalidAffineRow,
    SingularTransform,
    InvalidGeometry(&'static str),
    LimitExceeded(&'static str),
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NilId(what) => write!(f, "{what} identifier must not be nil"),
            Self::DuplicateDefinition(_) => write!(f, "duplicate block definition identifier"),
            Self::DuplicateObject(_) => write!(f, "duplicate document object identifier"),
            Self::DuplicateMember(_) => {
                write!(f, "duplicate member identifier in block definition")
            }
            Self::UnknownDefinition(_) => write!(f, "block definition does not exist"),
            Self::UnknownObject(_) => write!(f, "document object does not exist"),
            Self::NotAnInstance(_) => write!(f, "object is not a block instance"),
            Self::CycleDetected(_) => write!(f, "block definition reference cycle detected"),
            Self::MaxDepthExceeded { depth, max_depth } => {
                write!(f, "block nesting depth {depth} exceeds limit {max_depth}")
            }
            Self::NonFiniteValue(what) => write!(f, "{what} contains non-finite coordinates"),
            Self::InvalidAffineRow => write!(f, "transform bottom row must be [0, 0, 0, 1]"),
            Self::SingularTransform => write!(f, "transform linear part is singular"),
            Self::InvalidGeometry(reason) => write!(f, "invalid geometry: {reason}"),
            Self::LimitExceeded(what) => write!(f, "resource limit exceeded: {what}"),
        }
    }
}

impl std::error::Error for BlockError {}

/// Row-major 4x4 affine transformation matrix.
///
/// Elements `0..3`, `4..7`, `8..11` store the 3x3 linear block, `3, 7, 11` store
/// translation, and `12..16` must be `[0.0, 0.0, 0.0, 1.0]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform4x4(pub [f64; 16]);

impl Default for Transform4x4 {
    fn default() -> Self {
        Self::identity()
    }
}

impl Transform4x4 {
    /// Returns the 4x4 identity transform.
    pub const fn identity() -> Self {
        Self([
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 0.0, 1.0,
        ])
    }

    /// Constructs and validates a row-major 4x4 affine transform.
    pub fn from_row_major(m: [f64; 16]) -> Result<Self, BlockError> {
        let t = Self(m);
        t.validate()?;
        Ok(t)
    }

    /// Constructs a pure translation transform.
    pub fn translation(dx: f64, dy: f64, dz: f64) -> Result<Self, BlockError> {
        Self::from_row_major([
            1.0, 0.0, 0.0, dx, //
            0.0, 1.0, 0.0, dy, //
            0.0, 0.0, 1.0, dz, //
            0.0, 0.0, 0.0, 1.0,
        ])
    }

    /// Constructs an axis-aligned scaling transform.
    pub fn scale(sx: f64, sy: f64, sz: f64) -> Result<Self, BlockError> {
        Self::from_row_major([
            sx, 0.0, 0.0, 0.0, //
            0.0, sy, 0.0, 0.0, //
            0.0, 0.0, sz, 0.0, //
            0.0, 0.0, 0.0, 1.0,
        ])
    }

    /// Constructs a rotation about the Z axis by `angle_rad` radians.
    pub fn rotation_z(angle_rad: f64) -> Result<Self, BlockError> {
        if !angle_rad.is_finite() {
            return Err(BlockError::NonFiniteValue("rotation angle"));
        }
        let (s, c) = angle_rad.sin_cos();
        Self::from_row_major([
            c, -s, 0.0, 0.0, //
            s, c, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 0.0, 1.0,
        ])
    }

    /// Constructs a rotation about the X axis by `angle_rad` radians.
    pub fn rotation_x(angle_rad: f64) -> Result<Self, BlockError> {
        if !angle_rad.is_finite() {
            return Err(BlockError::NonFiniteValue("rotation angle"));
        }
        let (s, c) = angle_rad.sin_cos();
        Self::from_row_major([
            1.0, 0.0, 0.0, 0.0, //
            0.0, c, -s, 0.0, //
            0.0, s, c, 0.0, //
            0.0, 0.0, 0.0, 1.0,
        ])
    }

    /// Constructs a rotation about the Y axis by `angle_rad` radians.
    pub fn rotation_y(angle_rad: f64) -> Result<Self, BlockError> {
        if !angle_rad.is_finite() {
            return Err(BlockError::NonFiniteValue("rotation angle"));
        }
        let (s, c) = angle_rad.sin_cos();
        Self::from_row_major([
            c, 0.0, s, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            -s, 0.0, c, 0.0, //
            0.0, 0.0, 0.0, 1.0,
        ])
    }

    /// Validates finiteness, affine bottom row, and non-singularity.
    pub fn validate(&self) -> Result<(), BlockError> {
        let m = &self.0;
        if !m.iter().all(|v| v.is_finite()) {
            return Err(BlockError::NonFiniteValue("transform"));
        }
        if m[12] != 0.0 || m[13] != 0.0 || m[14] != 0.0 || m[15] != 1.0 {
            return Err(BlockError::InvalidAffineRow);
        }
        let det = self.determinant_unchecked();
        if !det.is_finite() {
            return Err(BlockError::NonFiniteValue("transform determinant"));
        }
        if det.abs() <= SINGULAR_DET_THRESHOLD {
            return Err(BlockError::SingularTransform);
        }
        Ok(())
    }

    fn determinant_unchecked(&self) -> f64 {
        let m = &self.0;
        m[0] * (m[5] * m[10] - m[6] * m[9]) - m[1] * (m[4] * m[10] - m[6] * m[8])
            + m[2] * (m[4] * m[9] - m[5] * m[8])
    }

    /// Returns the determinant of the 3x3 linear block.
    pub fn determinant(&self) -> Result<f64, BlockError> {
        self.validate()?;
        Ok(self.determinant_unchecked())
    }

    /// Composes `self * inner` (applying `inner` first, then `self`).
    pub fn compose(&self, inner: &Self) -> Result<Self, BlockError> {
        self.validate()?;
        inner.validate()?;
        let a = &self.0;
        let b = &inner.0;
        let out = [
            a[0] * b[0] + a[1] * b[4] + a[2] * b[8],
            a[0] * b[1] + a[1] * b[5] + a[2] * b[9],
            a[0] * b[2] + a[1] * b[6] + a[2] * b[10],
            a[0] * b[3] + a[1] * b[7] + a[2] * b[11] + a[3],
            a[4] * b[0] + a[5] * b[4] + a[6] * b[8],
            a[4] * b[1] + a[5] * b[5] + a[6] * b[9],
            a[4] * b[2] + a[5] * b[6] + a[6] * b[10],
            a[4] * b[3] + a[5] * b[7] + a[6] * b[11] + a[7],
            a[8] * b[0] + a[9] * b[4] + a[10] * b[8],
            a[8] * b[1] + a[9] * b[5] + a[10] * b[9],
            a[8] * b[2] + a[9] * b[6] + a[10] * b[10],
            a[8] * b[3] + a[9] * b[7] + a[10] * b[11] + a[11],
            0.0,
            0.0,
            0.0,
            1.0,
        ];
        Self::from_row_major(out)
    }

    /// Transforms a 3D point using the full affine matrix.
    pub fn transform_point(&self, p: [f64; 3]) -> Result<[f64; 3], BlockError> {
        self.validate()?;
        if !all_finite_3(p) {
            return Err(BlockError::NonFiniteValue("point"));
        }
        let m = &self.0;
        let out = [
            m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3],
            m[4] * p[0] + m[5] * p[1] + m[6] * p[2] + m[7],
            m[8] * p[0] + m[9] * p[1] + m[10] * p[2] + m[11],
        ];
        if !all_finite_3(out) {
            return Err(BlockError::NonFiniteValue("transformed point"));
        }
        Ok(out)
    }

    /// Transforms a 3D direction vector using the 3x3 linear block only.
    pub fn transform_vector(&self, v: [f64; 3]) -> Result<[f64; 3], BlockError> {
        self.validate()?;
        if !all_finite_3(v) {
            return Err(BlockError::NonFiniteValue("vector"));
        }
        let m = &self.0;
        let out = [
            m[0] * v[0] + m[1] * v[1] + m[2] * v[2],
            m[4] * v[0] + m[5] * v[1] + m[6] * v[2],
            m[8] * v[0] + m[9] * v[1] + m[10] * v[2],
        ];
        if !all_finite_3(out) {
            return Err(BlockError::NonFiniteValue("transformed vector"));
        }
        Ok(out)
    }

    /// Returns `Some(scale)` if the 3x3 linear block is a similarity
    /// (orthogonal columns of equal positive norm `scale`), or `None` if it
    /// introduces non-uniform scaling or shear.
    pub fn similarity_scale(&self) -> Result<Option<f64>, BlockError> {
        self.validate()?;
        let m = &self.0;
        let cols = [[m[0], m[4], m[8]], [m[1], m[5], m[9]], [m[2], m[6], m[10]]];
        let mut g = [[0.0_f64; 3]; 3];
        for (i, col_i) in cols.iter().enumerate() {
            for (j, col_j) in cols.iter().enumerate() {
                let d = dot(*col_i, *col_j);
                if !d.is_finite() {
                    return Err(BlockError::NonFiniteValue("gram entry"));
                }
                if let Some(row) = g.get_mut(i) {
                    if let Some(cell) = row.get_mut(j) {
                        *cell = d;
                    }
                }
            }
        }
        let s2 = (g[0][0] + g[1][1] + g[2][2]) / 3.0;
        if !s2.is_finite() {
            return Err(BlockError::NonFiniteValue("similarity scale"));
        }
        if s2 <= 0.0 {
            return Ok(None);
        }
        let tol = SIMILARITY_REL_TOL * s2;
        for (i, row) in g.iter().enumerate() {
            for (j, &val) in row.iter().enumerate() {
                let target = if i == j { s2 } else { 0.0 };
                if (val - target).abs() > tol {
                    return Ok(None);
                }
            }
        }
        Ok(Some(s2.sqrt()))
    }

    /// Maximum elementwise absolute difference between two transforms.
    pub fn max_abs_diff(&self, other: &Self) -> f64 {
        self.0
            .iter()
            .zip(other.0.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f64, f64::max)
    }
}

fn all_finite_3(v: [f64; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

fn normalize(a: [f64; 3]) -> Result<[f64; 3], BlockError> {
    if !all_finite_3(a) {
        return Err(BlockError::NonFiniteValue("axis vector"));
    }
    let len = norm(a);
    if !len.is_finite() || len <= AXIS_NORM_EPS {
        return Err(BlockError::InvalidGeometry("degenerate axis vector"));
    }
    let out = [a[0] / len, a[1] / len, a[2] / len];
    if !all_finite_3(out) {
        return Err(BlockError::NonFiniteValue("normalized axis vector"));
    }
    Ok(out)
}

fn validate_orthonormal_frame(x: [f64; 3], y: [f64; 3], z: [f64; 3]) -> Result<(), BlockError> {
    if !all_finite_3(x) || !all_finite_3(y) || !all_finite_3(z) {
        return Err(BlockError::NonFiniteValue("frame axis"));
    }
    if (norm(x) - 1.0).abs() > FRAME_ORTHO_TOL
        || (norm(y) - 1.0).abs() > FRAME_ORTHO_TOL
        || (norm(z) - 1.0).abs() > FRAME_ORTHO_TOL
    {
        return Err(BlockError::InvalidGeometry(
            "frame axes must be unit length",
        ));
    }
    if dot(x, y).abs() > FRAME_ORTHO_TOL
        || dot(x, z).abs() > FRAME_ORTHO_TOL
        || dot(y, z).abs() > FRAME_ORTHO_TOL
    {
        return Err(BlockError::InvalidGeometry("frame axes must be orthogonal"));
    }
    Ok(())
}

/// Analytic or NURBS surface face discriminator for exact BRep topologies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SurfaceKind {
    Plane,
    Cylinder,
    Cone,
    Sphere,
    Torus,
    BSpline,
}

/// Exact analytic circle in 3D space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CircleGeometry {
    pub center: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub z_axis: [f64; 3],
    pub radius: f64,
}

impl CircleGeometry {
    /// World XY circle centered at `[0, 0, 0]`.
    pub fn world_xy(center: [f64; 3], radius: f64) -> Result<Self, BlockError> {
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
    pub fn validate(&self) -> Result<(), BlockError> {
        if !all_finite_3(self.center) {
            return Err(BlockError::NonFiniteValue("circle center"));
        }
        if !self.radius.is_finite() {
            return Err(BlockError::NonFiniteValue("circle radius"));
        }
        if self.radius <= 0.0 {
            return Err(BlockError::InvalidGeometry(
                "circle radius must be positive",
            ));
        }
        validate_orthonormal_frame(self.x_axis, self.y_axis, self.z_axis)
    }

    /// Evaluates the circle at angle `theta` in radians.
    pub fn evaluate(&self, theta: f64) -> Result<[f64; 3], BlockError> {
        if !theta.is_finite() {
            return Err(BlockError::NonFiniteValue("circle parameter"));
        }
        let (s, c) = theta.sin_cos();
        let out = [
            self.center[0] + self.radius * (c * self.x_axis[0] + s * self.y_axis[0]),
            self.center[1] + self.radius * (c * self.x_axis[1] + s * self.y_axis[1]),
            self.center[2] + self.radius * (c * self.x_axis[2] + s * self.y_axis[2]),
        ];
        if !all_finite_3(out) {
            return Err(BlockError::NonFiniteValue("evaluated circle point"));
        }
        Ok(out)
    }

    /// Converts this circle to its exact 9-pole degree-2 rational NURBS form.
    pub fn to_nurbs(&self) -> Result<NurbsCurveGeometry, BlockError> {
        self.validate()?;
        let r = self.radius;
        let u = [r * self.x_axis[0], r * self.x_axis[1], r * self.x_axis[2]];
        let v = [r * self.y_axis[0], r * self.y_axis[1], r * self.y_axis[2]];
        let c = self.center;
        let add = |du: f64, dv: f64| -> [f64; 3] {
            [
                c[0] + du * u[0] + dv * v[0],
                c[1] + du * u[1] + dv * v[1],
                c[2] + du * u[2] + dv * v[2],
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
    pub poles: Vec<[f64; 3]>,
    pub weights: Vec<f64>,
    pub knots: Vec<f64>,
    pub kind: NurbsCurveKind,
}

impl NurbsCurveGeometry {
    /// Validates degree, pole/weight/knot counts, positivity of weights, and
    /// monotonicity of knots.
    pub fn validate(&self) -> Result<(), BlockError> {
        if self.degree == 0 {
            return Err(BlockError::InvalidGeometry("NURBS degree must be >= 1"));
        }
        if self.poles.len() <= self.degree {
            return Err(BlockError::InvalidGeometry(
                "NURBS pole count must exceed degree",
            ));
        }
        if self.poles.len() != self.weights.len() {
            return Err(BlockError::InvalidGeometry(
                "NURBS pole and weight counts must match",
            ));
        }
        let expected_knots = self
            .poles
            .len()
            .checked_add(self.degree)
            .and_then(|n| n.checked_add(1))
            .ok_or(BlockError::LimitExceeded("NURBS knot count overflow"))?;
        if self.knots.len() != expected_knots {
            return Err(BlockError::InvalidGeometry(
                "NURBS knot vector length must equal pole_count + degree + 1",
            ));
        }
        for p in &self.poles {
            if !all_finite_3(*p) {
                return Err(BlockError::NonFiniteValue("NURBS pole"));
            }
        }
        for &w in &self.weights {
            if !w.is_finite() {
                return Err(BlockError::NonFiniteValue("NURBS weight"));
            }
            if w <= 0.0 {
                return Err(BlockError::InvalidGeometry("NURBS weight must be positive"));
            }
            if !self.rational && (w - 1.0).abs() > 1e-12 {
                return Err(BlockError::InvalidGeometry(
                    "non-rational NURBS weights must equal 1.0",
                ));
            }
        }
        let mut prev: Option<f64> = None;
        for &k in &self.knots {
            if !k.is_finite() {
                return Err(BlockError::NonFiniteValue("NURBS knot"));
            }
            if let Some(p) = prev {
                if k < p {
                    return Err(BlockError::InvalidGeometry(
                        "NURBS knots must be non-decreasing",
                    ));
                }
            }
            prev = Some(k);
        }
        let u_min = self
            .knots
            .get(self.degree)
            .copied()
            .ok_or(BlockError::InvalidGeometry("missing domain start knot"))?;
        let u_max = self
            .knots
            .get(self.poles.len())
            .copied()
            .ok_or(BlockError::InvalidGeometry("missing domain end knot"))?;
        if u_max <= u_min {
            return Err(BlockError::InvalidGeometry(
                "NURBS parameter domain must be positive",
            ));
        }
        Ok(())
    }

    /// Evaluates the exact rational NURBS curve at parameter `u` via homogeneous de Boor.
    pub fn evaluate(&self, u: f64) -> Result<[f64; 3], BlockError> {
        self.validate()?;
        if !u.is_finite() {
            return Err(BlockError::NonFiniteValue("NURBS evaluation parameter"));
        }
        let n = self.poles.len();
        let p = self.degree;
        let u_min = *self
            .knots
            .get(p)
            .ok_or(BlockError::InvalidGeometry("missing start knot"))?;
        let u_max = *self
            .knots
            .get(n)
            .ok_or(BlockError::InvalidGeometry("missing end knot"))?;
        let t = u.clamp(u_min, u_max);

        let mut span = p;
        if t >= u_max {
            span = n - 1;
            while span > p {
                let knot_span = self
                    .knots
                    .get(span)
                    .copied()
                    .ok_or(BlockError::InvalidGeometry("knot span out of bounds"))?;
                if knot_span < u_max {
                    break;
                }
                span -= 1;
            }
        } else {
            while span + 1 < n {
                let next_knot = self
                    .knots
                    .get(span + 1)
                    .copied()
                    .ok_or(BlockError::InvalidGeometry("knot span out of bounds"))?;
                if next_knot > t {
                    break;
                }
                span += 1;
            }
        }

        let mut d: Vec<[f64; 4]> = Vec::with_capacity(p + 1);
        for offset in 0..=p {
            let idx = span + offset - p;
            let pole = self
                .poles
                .get(idx)
                .copied()
                .ok_or(BlockError::InvalidGeometry(
                    "NURBS pole index out of bounds",
                ))?;
            let w = if self.rational {
                self.weights
                    .get(idx)
                    .copied()
                    .ok_or(BlockError::InvalidGeometry(
                        "NURBS weight index out of bounds",
                    ))?
            } else {
                1.0
            };
            d.push([pole[0] * w, pole[1] * w, pole[2] * w, w]);
        }

        for r in 1..=p {
            for j in (r..=p).rev() {
                let lo =
                    self.knots
                        .get(j + span - p)
                        .copied()
                        .ok_or(BlockError::InvalidGeometry(
                            "NURBS knot index out of bounds",
                        ))?;
                let hi = self.knots.get(j + 1 + span - r).copied().ok_or(
                    BlockError::InvalidGeometry("NURBS knot index out of bounds"),
                )?;
                let denom = hi - lo;
                let alpha = if denom.abs() == 0.0 {
                    0.0
                } else {
                    (t - lo) / denom
                };
                let left = d
                    .get(j - 1)
                    .copied()
                    .ok_or(BlockError::InvalidGeometry("de Boor index out of bounds"))?;
                let right = d
                    .get(j)
                    .copied()
                    .ok_or(BlockError::InvalidGeometry("de Boor index out of bounds"))?;
                let blended = [
                    (1.0 - alpha) * left[0] + alpha * right[0],
                    (1.0 - alpha) * left[1] + alpha * right[1],
                    (1.0 - alpha) * left[2] + alpha * right[2],
                    (1.0 - alpha) * left[3] + alpha * right[3],
                ];
                if let Some(slot) = d.get_mut(j) {
                    *slot = blended;
                }
            }
        }

        let hom = d
            .get(p)
            .copied()
            .ok_or(BlockError::InvalidGeometry("de Boor result missing"))?;
        if !hom[3].is_finite() || hom[3] <= 0.0 {
            return Err(BlockError::InvalidGeometry(
                "homogeneous denominator must be positive",
            ));
        }
        let out = [hom[0] / hom[3], hom[1] / hom[3], hom[2] / hom[3]];
        if !all_finite_3(out) {
            return Err(BlockError::NonFiniteValue("evaluated NURBS point"));
        }
        Ok(out)
    }

    /// Affine-transforms all control points while keeping weights and knots exact.
    pub fn transform(&self, m: &Transform4x4) -> Result<Self, BlockError> {
        self.validate()?;
        m.validate()?;
        let mut poles = Vec::with_capacity(self.poles.len());
        for &p in &self.poles {
            poles.push(m.transform_point(p)?);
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
    pub base_center: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub z_axis: [f64; 3],
    pub radius: f64,
    pub height: f64,
}

impl CylinderGeometry {
    /// World Z-aligned cylinder with base at `base_center`.
    pub fn world_z(base_center: [f64; 3], radius: f64, height: f64) -> Result<Self, BlockError> {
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
    pub fn validate(&self) -> Result<(), BlockError> {
        if !all_finite_3(self.base_center) {
            return Err(BlockError::NonFiniteValue("cylinder base center"));
        }
        if !self.radius.is_finite() || !self.height.is_finite() {
            return Err(BlockError::NonFiniteValue("cylinder dimensions"));
        }
        if self.radius <= 0.0 || self.height <= 0.0 {
            return Err(BlockError::InvalidGeometry(
                "cylinder radius and height must be positive",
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
    pub fn face_counts(&self) -> BTreeMap<SurfaceKind, usize> {
        let mut counts = BTreeMap::new();
        counts.insert(SurfaceKind::Plane, 2);
        counts.insert(SurfaceKind::Cylinder, 1);
        counts
    }
}

/// Exact BRep topology and mass record for general or non-similarity-transformed solids.
#[derive(Clone, Debug, PartialEq)]
pub struct BrepGeometry {
    pub face_counts: BTreeMap<SurfaceKind, usize>,
    pub airtight: bool,
    pub volume: Option<f64>,
    pub origin_transform: Transform4x4,
}

impl BrepGeometry {
    /// Validates face counts, volume finiteness, and stored transform.
    pub fn validate(&self) -> Result<(), BlockError> {
        self.origin_transform.validate()?;
        if self.face_counts.is_empty() {
            return Err(BlockError::InvalidGeometry(
                "BRep must have at least one face",
            ));
        }
        if let Some(v) = self.volume {
            if !v.is_finite() || v <= 0.0 {
                return Err(BlockError::InvalidGeometry(
                    "BRep volume must be finite and positive",
                ));
            }
        }
        Ok(())
    }
}

/// Exact geometric member representation inside a block or exploded document.
#[derive(Clone, Debug, PartialEq)]
pub enum BlockGeometry {
    Point([f64; 3]),
    Line { start: [f64; 3], end: [f64; 3] },
    Polyline { points: Vec<[f64; 3]>, closed: bool },
    Circle(CircleGeometry),
    NurbsCurve(NurbsCurveGeometry),
    Cylinder(CylinderGeometry),
    Brep(BrepGeometry),
}

impl BlockGeometry {
    /// Validates internal invariants of this geometry.
    pub fn validate(&self) -> Result<(), BlockError> {
        match self {
            Self::Point(p) => {
                if !all_finite_3(*p) {
                    return Err(BlockError::NonFiniteValue("point"));
                }
            }
            Self::Line { start, end } => {
                if !all_finite_3(*start) || !all_finite_3(*end) {
                    return Err(BlockError::NonFiniteValue("line endpoint"));
                }
            }
            Self::Polyline { points, .. } => {
                if points.len() < 2 {
                    return Err(BlockError::InvalidGeometry(
                        "polyline requires at least 2 points",
                    ));
                }
                for p in points {
                    if !all_finite_3(*p) {
                        return Err(BlockError::NonFiniteValue("polyline point"));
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

    /// Returns exact face topology counts when this geometry is a BRep or analytic solid.
    pub fn face_counts(&self) -> Option<BTreeMap<SurfaceKind, usize>> {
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

    /// Applies an exact affine transformation, preserving analytic types when
    /// compatible and converting non-similarity circles to exact rational NURBS ellipses.
    pub fn transform(&self, m: &Transform4x4) -> Result<Self, BlockError> {
        self.validate()?;
        m.validate()?;
        match self {
            Self::Point(p) => Ok(Self::Point(m.transform_point(*p)?)),
            Self::Line { start, end } => Ok(Self::Line {
                start: m.transform_point(*start)?,
                end: m.transform_point(*end)?,
            }),
            Self::Polyline { points, closed } => {
                let mut out = Vec::with_capacity(points.len());
                for &p in points {
                    out.push(m.transform_point(p)?);
                }
                Ok(Self::Polyline {
                    points: out,
                    closed: *closed,
                })
            }
            Self::Circle(c) => {
                let tx = m.transform_vector(c.x_axis)?;
                let ty = m.transform_vector(c.y_axis)?;
                let rx = norm(tx);
                let ry = norm(ty);
                if rx > AXIS_NORM_EPS
                    && ry > AXIS_NORM_EPS
                    && (rx - ry).abs() <= SIMILARITY_REL_TOL * rx.max(ry)
                    && dot(tx, ty).abs() <= SIMILARITY_REL_TOL * rx * ry
                {
                    let center = m.transform_point(c.center)?;
                    let x_axis = normalize(tx)?;
                    let y_axis = normalize(ty)?;
                    let z_axis = normalize(cross(x_axis, y_axis))?;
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
                let tx = m.transform_vector(cyl.x_axis)?;
                let ty = m.transform_vector(cyl.y_axis)?;
                let tz = m.transform_vector(cyl.z_axis)?;
                let rx = norm(tx);
                let ry = norm(ty);
                let rz = norm(tz);
                if rx > AXIS_NORM_EPS
                    && ry > AXIS_NORM_EPS
                    && rz > AXIS_NORM_EPS
                    && (rx - ry).abs() <= SIMILARITY_REL_TOL * rx.max(ry)
                    && dot(tx, ty).abs() <= SIMILARITY_REL_TOL * rx * ry
                    && dot(tx, tz).abs() <= SIMILARITY_REL_TOL * rx * rz
                    && dot(ty, tz).abs() <= SIMILARITY_REL_TOL * ry * rz
                {
                    let base_center = m.transform_point(cyl.base_center)?;
                    let x_axis = normalize(tx)?;
                    let mut y_axis = normalize(ty)?;
                    let z_axis = normalize(tz)?;
                    if dot(cross(x_axis, y_axis), z_axis) < 0.0 {
                        y_axis = [-y_axis[0], -y_axis[1], -y_axis[2]];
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
                    let det = m.determinant()?.abs();
                    let new_vol = cyl.volume() * det;
                    let mut face_counts = BTreeMap::new();
                    face_counts.insert(SurfaceKind::Plane, 2);
                    face_counts.insert(SurfaceKind::BSpline, 1);
                    let local_to_world = Transform4x4::from_row_major([
                        cyl.x_axis[0] * cyl.radius,
                        cyl.y_axis[0] * cyl.radius,
                        cyl.z_axis[0] * cyl.height,
                        cyl.base_center[0],
                        cyl.x_axis[1] * cyl.radius,
                        cyl.y_axis[1] * cyl.radius,
                        cyl.z_axis[1] * cyl.height,
                        cyl.base_center[1],
                        cyl.x_axis[2] * cyl.radius,
                        cyl.y_axis[2] * cyl.radius,
                        cyl.z_axis[2] * cyl.height,
                        cyl.base_center[2],
                        0.0,
                        0.0,
                        0.0,
                        1.0,
                    ])?;
                    let brep = BrepGeometry {
                        face_counts,
                        airtight: true,
                        volume: Some(new_vol),
                        origin_transform: m.compose(&local_to_world)?,
                    };
                    brep.validate()?;
                    Ok(Self::Brep(brep))
                }
            }
            Self::Brep(b) => {
                let det = m.determinant()?.abs();
                let composed = m.compose(&b.origin_transform)?;
                let new_vol = b.volume.map(|v| v * det);
                let face_counts = if m.similarity_scale()?.is_some() {
                    b.face_counts.clone()
                } else {
                    let mut mapped = BTreeMap::new();
                    for (&kind, &count) in &b.face_counts {
                        let out_kind = match kind {
                            SurfaceKind::Plane => SurfaceKind::Plane,
                            _ => SurfaceKind::BSpline,
                        };
                        let entry = mapped.entry(out_kind).or_insert(0usize);
                        *entry = entry
                            .checked_add(count)
                            .ok_or(BlockError::LimitExceeded("BRep face count overflow"))?;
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

/// One member inside a block definition.
#[derive(Clone, Debug, PartialEq)]
pub enum BlockMember {
    Geometry {
        id: ObjectId,
        geometry: BlockGeometry,
        layer_id: Option<ObjectId>,
        name: Option<String>,
    },
    Instance {
        id: ObjectId,
        block_def_id: BlockDefId,
        transform: Transform4x4,
        layer_id: Option<ObjectId>,
        name: Option<String>,
    },
}

impl BlockMember {
    /// Returns the member's local identifier.
    pub fn id(&self) -> ObjectId {
        match self {
            Self::Geometry { id, .. } | Self::Instance { id, .. } => *id,
        }
    }

    fn validate(&self) -> Result<(), BlockError> {
        let id = self.id();
        if is_nil_id(id) {
            return Err(BlockError::NilId("block member"));
        }
        match self {
            Self::Geometry {
                geometry, layer_id, ..
            } => {
                if let Some(lid) = layer_id {
                    if is_nil_id(*lid) {
                        return Err(BlockError::NilId("layer"));
                    }
                }
                geometry.validate()?;
            }
            Self::Instance {
                block_def_id,
                transform,
                layer_id,
                ..
            } => {
                if is_nil_id(*block_def_id) {
                    return Err(BlockError::NilId("block definition"));
                }
                if let Some(lid) = layer_id {
                    if is_nil_id(*lid) {
                        return Err(BlockError::NilId("layer"));
                    }
                }
                transform.validate()?;
            }
        }
        Ok(())
    }
}

/// A named block definition containing ordered geometry and nested instance members.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockDefinition {
    pub id: BlockDefId,
    pub name: String,
    pub base_point: [f64; 3],
    pub members: Vec<BlockMember>,
}

impl BlockDefinition {
    /// Validates definition ID, base point, member count, and all member records.
    pub fn validate(&self) -> Result<(), BlockError> {
        if is_nil_id(self.id) {
            return Err(BlockError::NilId("block definition"));
        }
        if !all_finite_3(self.base_point) {
            return Err(BlockError::NonFiniteValue("block base point"));
        }
        if self.members.len() > MAX_BLOCK_MEMBERS {
            return Err(BlockError::LimitExceeded("block definition member count"));
        }
        let mut seen = BTreeSet::new();
        for member in &self.members {
            member.validate()?;
            if !seen.insert(member.id()) {
                return Err(BlockError::DuplicateMember(member.id()));
            }
        }
        Ok(())
    }
}

/// A placed block instance in a document.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockInstance {
    pub id: ObjectId,
    pub block_def_id: BlockDefId,
    pub transform: Transform4x4,
    pub layer_id: Option<ObjectId>,
    pub name: Option<String>,
}

impl BlockInstance {
    /// Validates instance ID, definition ID, optional layer ID, and transform.
    pub fn validate(&self) -> Result<(), BlockError> {
        if is_nil_id(self.id) {
            return Err(BlockError::NilId("block instance"));
        }
        if is_nil_id(self.block_def_id) {
            return Err(BlockError::NilId("block definition"));
        }
        if let Some(lid) = self.layer_id {
            if is_nil_id(lid) {
                return Err(BlockError::NilId("layer"));
            }
        }
        self.transform.validate()
    }
}

/// A top-level object in [`BlockTable`].
#[derive(Clone, Debug, PartialEq)]
pub enum DocumentObject {
    Geometry {
        id: ObjectId,
        geometry: BlockGeometry,
        layer_id: Option<ObjectId>,
        name: Option<String>,
    },
    Instance(BlockInstance),
}

impl DocumentObject {
    /// Returns the object's stable identifier.
    pub fn id(&self) -> ObjectId {
        match self {
            Self::Geometry { id, .. } => *id,
            Self::Instance(inst) => inst.id,
        }
    }

    fn validate(&self) -> Result<(), BlockError> {
        if is_nil_id(self.id()) {
            return Err(BlockError::NilId("document object"));
        }
        match self {
            Self::Geometry {
                geometry, layer_id, ..
            } => {
                if let Some(lid) = layer_id {
                    if is_nil_id(*lid) {
                        return Err(BlockError::NilId("layer"));
                    }
                }
                geometry.validate()
            }
            Self::Instance(inst) => inst.validate(),
        }
    }
}

/// Recursion mode for block explosion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExplodeMode {
    /// Explode nested block instances recursively down to plain geometry objects.
    Recursive,
    /// Explode only one level, leaving nested sub-instances as transformed instances.
    OneLevel,
}

/// Options controlling `explode_block` and `explode_selection`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExplodeOptions {
    pub mode: ExplodeMode,
    pub group_output: bool,
    pub max_depth: usize,
}

impl ExplodeOptions {
    /// Maps command-level `AllBlocks` (`false` -> `OneLevel`, `true` -> `Recursive`).
    pub fn from_all_blocks(all_blocks: bool, group_output: bool) -> Self {
        Self {
            mode: if all_blocks {
                ExplodeMode::Recursive
            } else {
                ExplodeMode::OneLevel
            },
            group_output,
            max_depth: MAX_NESTING_DEPTH,
        }
    }
}

impl Default for ExplodeOptions {
    fn default() -> Self {
        Self {
            mode: ExplodeMode::Recursive,
            group_output: false,
            max_depth: MAX_NESTING_DEPTH,
        }
    }
}

/// A transformed plain geometry object produced by exploding a block instance.
#[derive(Clone, Debug, PartialEq)]
pub struct ExplodedGeometry {
    pub source_member_id: ObjectId,
    pub geometry: BlockGeometry,
    pub applied_transform: Transform4x4,
    pub layer_id: Option<ObjectId>,
    pub name: Option<String>,
    pub depth: usize,
}

/// A transformed nested block instance emitted when `ExplodeMode::OneLevel` is used.
#[derive(Clone, Debug, PartialEq)]
pub struct ExplodedInstance {
    pub source_member_id: ObjectId,
    pub block_def_id: BlockDefId,
    pub transform: Transform4x4,
    pub layer_id: Option<ObjectId>,
    pub name: Option<String>,
    pub depth: usize,
}

/// One output item emitted by exploding a block instance.
#[derive(Clone, Debug, PartialEq)]
pub enum ExplodedItem {
    Geometry(ExplodedGeometry),
    Instance(ExplodedInstance),
}

/// Output of exploding a single selected block instance.
#[derive(Clone, Debug, PartialEq)]
pub struct ExplodeResult {
    pub source_instance_id: ObjectId,
    pub items: Vec<ExplodedItem>,
}

/// Output of exploding a selection of document objects (possibly mixed with non-instances).
#[derive(Clone, Debug, PartialEq)]
pub struct ExplodeBatchResult {
    pub instance_results: Vec<ExplodeResult>,
    pub ignored_non_instance_ids: Vec<ObjectId>,
    pub ignored_non_instance_count: usize,
    pub group_output: bool,
}

/// Result of transactionally applying an explosion to a [`BlockTable`].
#[derive(Clone, Debug, PartialEq)]
pub struct AppliedExplode {
    pub consumed_instance_ids: Vec<ObjectId>,
    pub created_object_ids: Vec<ObjectId>,
    pub created_groups: BTreeMap<GroupId, Vec<ObjectId>>,
    pub ignored_non_instance_count: usize,
}

/// Deterministic document table of block definitions, instances, plain objects, and groups.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockTable {
    definitions: BTreeMap<BlockDefId, BlockDefinition>,
    objects: BTreeMap<ObjectId, DocumentObject>,
    object_order: Vec<ObjectId>,
    groups: BTreeMap<GroupId, Vec<ObjectId>>,
}

impl BlockTable {
    /// Creates an empty block table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a block definition.
    pub fn define_block(&mut self, def: BlockDefinition) -> Result<(), BlockError> {
        def.validate()?;
        if self.definitions.contains_key(&def.id) {
            return Err(BlockError::DuplicateDefinition(def.id));
        }
        self.definitions.insert(def.id, def);
        Ok(())
    }

    /// Inserts a top-level document object (geometry or block instance).
    pub fn insert_object(&mut self, obj: DocumentObject) -> Result<(), BlockError> {
        obj.validate()?;
        let id = obj.id();
        if self.objects.contains_key(&id) {
            return Err(BlockError::DuplicateObject(id));
        }
        self.objects.insert(id, obj);
        self.object_order.push(id);
        Ok(())
    }

    /// Returns a block definition by ID.
    pub fn definition(&self, id: &BlockDefId) -> Option<&BlockDefinition> {
        self.definitions.get(id)
    }

    /// Returns a document object by ID.
    pub fn object(&self, id: &ObjectId) -> Option<&DocumentObject> {
        self.objects.get(id)
    }

    /// Returns all top-level document object IDs in deterministic insertion order.
    pub fn object_ids(&self) -> &[ObjectId] {
        &self.object_order
    }

    /// Returns the total number of top-level document objects.
    pub fn object_count(&self) -> usize {
        self.objects.len()
    }

    /// Returns all groups and their ordered member IDs.
    pub fn groups(&self) -> &BTreeMap<GroupId, Vec<ObjectId>> {
        &self.groups
    }

    /// Purely computes the exploded outputs for a single block instance without mutating `self`.
    pub fn explode_block(
        &self,
        instance_id: ObjectId,
        options: ExplodeOptions,
    ) -> Result<ExplodeResult, BlockError> {
        if is_nil_id(instance_id) {
            return Err(BlockError::NilId("block instance"));
        }
        if options.max_depth > MAX_NESTING_DEPTH_CEILING {
            return Err(BlockError::LimitExceeded("max_depth exceeds ceiling"));
        }
        let Some(obj) = self.objects.get(&instance_id) else {
            return Err(BlockError::UnknownObject(instance_id));
        };
        let DocumentObject::Instance(inst) = obj else {
            return Err(BlockError::NotAnInstance(instance_id));
        };
        inst.validate()?;

        let mut items = Vec::new();
        let mut active_stack = BTreeSet::new();
        let mut visit_budget = MAX_TRAVERSAL_VISITS;
        self.expand_instance(
            inst.block_def_id,
            inst.transform,
            0,
            options,
            &mut active_stack,
            &mut visit_budget,
            &mut items,
        )?;
        Ok(ExplodeResult {
            source_instance_id: instance_id,
            items,
        })
    }

    fn explode_block_with_budget(
        &self,
        instance_id: ObjectId,
        options: ExplodeOptions,
        visit_budget: &mut usize,
    ) -> Result<ExplodeResult, BlockError> {
        if is_nil_id(instance_id) {
            return Err(BlockError::NilId("block instance"));
        }
        let Some(obj) = self.objects.get(&instance_id) else {
            return Err(BlockError::UnknownObject(instance_id));
        };
        let DocumentObject::Instance(inst) = obj else {
            return Err(BlockError::NotAnInstance(instance_id));
        };
        inst.validate()?;

        let mut items = Vec::new();
        let mut active_stack = BTreeSet::new();
        self.expand_instance(
            inst.block_def_id,
            inst.transform,
            0,
            options,
            &mut active_stack,
            visit_budget,
            &mut items,
        )?;
        Ok(ExplodeResult {
            source_instance_id: instance_id,
            items,
        })
    }

    /// Purely computes the exploded outputs for a selection of object IDs, ignoring
    /// non-instances and counting them deterministically.
    pub fn explode_selection(
        &self,
        selected_ids: &[ObjectId],
        options: ExplodeOptions,
    ) -> Result<ExplodeBatchResult, BlockError> {
        if options.max_depth > MAX_NESTING_DEPTH_CEILING {
            return Err(BlockError::LimitExceeded("max_depth exceeds ceiling"));
        }
        let mut seen = BTreeSet::new();
        let mut instance_ids = Vec::new();
        let mut ignored_non_instance_ids = Vec::new();

        for &id in selected_ids {
            if is_nil_id(id) {
                return Err(BlockError::NilId("selected object"));
            }
            if !seen.insert(id) {
                continue;
            }
            let Some(obj) = self.objects.get(&id) else {
                return Err(BlockError::UnknownObject(id));
            };
            match obj {
                DocumentObject::Instance(_) => instance_ids.push(id),
                DocumentObject::Geometry { .. } => ignored_non_instance_ids.push(id),
            }
        }

        let mut total_outputs: usize = 0;
        let mut visit_budget = MAX_TRAVERSAL_VISITS;
        let mut instance_results = Vec::with_capacity(instance_ids.len());
        for inst_id in instance_ids {
            let result = self.explode_block_with_budget(inst_id, options, &mut visit_budget)?;
            total_outputs = total_outputs
                .checked_add(result.items.len())
                .ok_or(BlockError::LimitExceeded("exploded output count overflow"))?;
            if total_outputs > MAX_EXPLODED_OBJECTS {
                return Err(BlockError::LimitExceeded("exploded output object count"));
            }
            instance_results.push(result);
        }

        let ignored_non_instance_count = ignored_non_instance_ids.len();
        Ok(ExplodeBatchResult {
            instance_results,
            ignored_non_instance_ids,
            ignored_non_instance_count,
            group_output: options.group_output,
        })
    }

    /// Atomically explodes all block instances in `selected_ids`, replacing them
    /// in `self` with their transformed members and optional per-instance groups.
    ///
    /// If any validation, cycle, depth, or transform check fails, `self` is left
    /// completely unchanged.
    pub fn apply_explode<F>(
        &mut self,
        selected_ids: &[ObjectId],
        options: ExplodeOptions,
        mut next_id: F,
    ) -> Result<AppliedExplode, BlockError>
    where
        F: FnMut() -> ObjectId,
    {
        let batch = self.explode_selection(selected_ids, options)?;
        if batch.instance_results.is_empty() {
            return Ok(AppliedExplode {
                consumed_instance_ids: Vec::new(),
                created_object_ids: Vec::new(),
                created_groups: BTreeMap::new(),
                ignored_non_instance_count: batch.ignored_non_instance_count,
            });
        }

        let mut new_objects: Vec<DocumentObject> = Vec::new();
        let mut new_groups: BTreeMap<GroupId, Vec<ObjectId>> = BTreeMap::new();
        let mut consumed_ids: Vec<ObjectId> = Vec::with_capacity(batch.instance_results.len());
        let mut allocated_ids = BTreeSet::new();

        let mut alloc_unique = || -> Result<ObjectId, BlockError> {
            for _ in 0..16 {
                let candidate = next_id();
                if is_nil_id(candidate) {
                    return Err(BlockError::NilId("allocated identifier"));
                }
                if !self.objects.contains_key(&candidate)
                    && !self.groups.contains_key(&candidate)
                    && allocated_ids.insert(candidate)
                {
                    return Ok(candidate);
                }
            }
            Err(BlockError::LimitExceeded(
                "unable to allocate unique object or group identifier",
            ))
        };

        for res in &batch.instance_results {
            consumed_ids.push(res.source_instance_id);
            let mut group_members = Vec::with_capacity(res.items.len());
            for item in &res.items {
                let new_obj_id = alloc_unique()?;
                let doc_obj = match item {
                    ExplodedItem::Geometry(g) => DocumentObject::Geometry {
                        id: new_obj_id,
                        geometry: g.geometry.clone(),
                        layer_id: g.layer_id,
                        name: g.name.clone(),
                    },
                    ExplodedItem::Instance(inst) => DocumentObject::Instance(BlockInstance {
                        id: new_obj_id,
                        block_def_id: inst.block_def_id,
                        transform: inst.transform,
                        layer_id: inst.layer_id,
                        name: inst.name.clone(),
                    }),
                };
                doc_obj.validate()?;
                group_members.push(new_obj_id);
                new_objects.push(doc_obj);
            }
            if batch.group_output {
                let group_id = alloc_unique()?;
                new_groups.insert(group_id, group_members);
            }
        }

        // All allocations and validations succeeded; commit atomically.
        let consumed_set: BTreeSet<ObjectId> = consumed_ids.iter().copied().collect();
        for id in &consumed_ids {
            self.objects.remove(id);
        }
        self.object_order.retain(|id| !consumed_set.contains(id));
        for members in self.groups.values_mut() {
            members.retain(|id| !consumed_set.contains(id));
        }
        self.groups.retain(|_, members| !members.is_empty());

        let mut created_object_ids = Vec::with_capacity(new_objects.len());
        for obj in new_objects {
            let id = obj.id();
            self.objects.insert(id, obj);
            self.object_order.push(id);
            created_object_ids.push(id);
        }
        for (gid, members) in &new_groups {
            self.groups.insert(*gid, members.clone());
        }

        Ok(AppliedExplode {
            consumed_instance_ids: consumed_ids,
            created_object_ids,
            created_groups: new_groups,
            ignored_non_instance_count: batch.ignored_non_instance_count,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn expand_instance(
        &self,
        block_def_id: BlockDefId,
        outer_xform: Transform4x4,
        depth: usize,
        options: ExplodeOptions,
        active_stack: &mut BTreeSet<BlockDefId>,
        visit_budget: &mut usize,
        out: &mut Vec<ExplodedItem>,
    ) -> Result<(), BlockError> {
        *visit_budget = visit_budget
            .checked_sub(1)
            .ok_or(BlockError::LimitExceeded("block traversal visit budget"))?;
        if depth > options.max_depth {
            return Err(BlockError::MaxDepthExceeded {
                depth,
                max_depth: options.max_depth,
            });
        }
        if !active_stack.insert(block_def_id) {
            return Err(BlockError::CycleDetected(block_def_id));
        }
        let result = self.expand_definition_members(
            block_def_id,
            outer_xform,
            depth,
            options,
            active_stack,
            visit_budget,
            out,
        );
        active_stack.remove(&block_def_id);
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn expand_definition_members(
        &self,
        block_def_id: BlockDefId,
        outer_xform: Transform4x4,
        depth: usize,
        options: ExplodeOptions,
        active_stack: &mut BTreeSet<BlockDefId>,
        visit_budget: &mut usize,
        out: &mut Vec<ExplodedItem>,
    ) -> Result<(), BlockError> {
        let Some(def) = self.definitions.get(&block_def_id) else {
            return Err(BlockError::UnknownDefinition(block_def_id));
        };
        def.validate()?;

        let effective_outer = if def.base_point == [0.0, 0.0, 0.0] {
            outer_xform
        } else {
            let shift = Transform4x4::translation(
                -def.base_point[0],
                -def.base_point[1],
                -def.base_point[2],
            )?;
            outer_xform.compose(&shift)?
        };

        for member in &def.members {
            *visit_budget = visit_budget
                .checked_sub(1)
                .ok_or(BlockError::LimitExceeded("block traversal visit budget"))?;
            match member {
                BlockMember::Geometry {
                    id,
                    geometry,
                    layer_id,
                    name,
                } => {
                    if out.len() >= MAX_EXPLODED_OBJECTS {
                        return Err(BlockError::LimitExceeded("exploded output object count"));
                    }
                    let transformed = geometry.transform(&effective_outer)?;
                    out.push(ExplodedItem::Geometry(ExplodedGeometry {
                        source_member_id: *id,
                        geometry: transformed,
                        applied_transform: effective_outer,
                        layer_id: *layer_id,
                        name: name.clone(),
                        depth,
                    }));
                }
                BlockMember::Instance {
                    id,
                    block_def_id: child_def_id,
                    transform: inner_xform,
                    layer_id,
                    name,
                } => {
                    let composed = effective_outer.compose(inner_xform)?;
                    match options.mode {
                        ExplodeMode::OneLevel => {
                            if !self.definitions.contains_key(child_def_id) {
                                return Err(BlockError::UnknownDefinition(*child_def_id));
                            }
                            if out.len() >= MAX_EXPLODED_OBJECTS {
                                return Err(BlockError::LimitExceeded(
                                    "exploded output object count",
                                ));
                            }
                            out.push(ExplodedItem::Instance(ExplodedInstance {
                                source_member_id: *id,
                                block_def_id: *child_def_id,
                                transform: composed,
                                layer_id: *layer_id,
                                name: name.clone(),
                                depth: depth + 1,
                            }));
                        }
                        ExplodeMode::Recursive => {
                            self.expand_instance(
                                *child_def_id,
                                composed,
                                depth + 1,
                                options,
                                active_stack,
                                visit_budget,
                                out,
                            )?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
