//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: exact reflection (`mirror`) and linear/polar copy (`array`) policy,
//! transform generation, orientation-fix verification, and centroid/receipt
//! checks for `narwhal_model` batches.
//!
//! Array indexing convention (matching `native/command_core` `Array` and
//! `ArrayPolar`, which exclude the original object at `k = 0`):
//! - Linear array (`count` in `2..=64`): emits `count` copy transforms at
//!   `k * offset` for `k = 1..=count`, leaving `source` untouched at `k = 0`.
//! - Polar array (`count` in `2..=64`): emits `count` copy transforms at
//!   `k * step_angle_degrees` for `k = 1..=count` around `(axis_origin,
//!   unit(axis_direction))`, leaving `source` untouched at `0°`. Matching
//!   `native/pure_core::array_polar_spec::step_angle_deg(count + 1,
//!   angle_degrees)`: when `|angle_degrees| == 360°` (within `1e-9`),
//!   `step_angle_degrees = angle_degrees / (count + 1)` so the `count` copies
//!   plus the untouched original are evenly distributed without stacking copy
//!   `count` onto `0°`; for all other non-zero angles, `step_angle_degrees =
//!   angle_degrees / count`, placing copy `count` inclusively at `angle_degrees`.

use crate::modeling::{Action, Batch, Step};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MIN_ARRAY_COUNT: u32 = 2;
pub const MAX_ARRAY_COUNT: u32 = 64;

const MAX_COORD: f64 = 1e6;
const MIN_NORM_SQ: f64 = 1e-18;
const MIN_ANGLE_DEG: f64 = 1e-9;
const MAX_ANGLE_DEG: f64 = 3600.0;
const FULL_CIRCLE_DEG: f64 = 360.0;
const FULL_CIRCLE_TOL_DEG: f64 = 1e-9;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ArrayKind {
    Linear,
    Polar,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct MirrorTransformPlan {
    pub matrix: [f64; 16],
    pub unit_normal: [f64; 3],
    pub determinant: f64,
    pub inverts_orientation: bool,
    pub requires_orientation_fix: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ArrayTransformEntry {
    pub copy_index: u32,
    pub matrix: [f64; 16],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub angle_degrees: Option<f64>,
    pub determinant: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ArrayTransformPlan {
    pub kind: ArrayKind,
    pub count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_angle_degrees: Option<f64>,
    pub requires_orientation_fix: bool,
    pub copies: Vec<ArrayTransformEntry>,
}

/// Optional source geometry metadata derived from earlier primitive steps in the
/// same `Batch` (or trusted inspection) so receipt verification can cross-check
/// volume, solidity, and centroid independently of receipt-local hints.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceFactHint {
    pub solid: bool,
    pub volume: Option<f64>,
    pub centroid: Option<[f64; 3]>,
}

/// Closed polyhedral face with outward vertex winding (right-hand rule) used to
/// verify reflection orientation inversion and orientation-fix policy in Rust.
#[derive(Clone, Debug, PartialEq)]
pub struct OrientedFace {
    pub vertices: Vec<[f64; 3]>,
    pub face_type: &'static str,
}

/// Closed polyhedral solid used in pure-Rust mirror/array orientation proofs.
#[derive(Clone, Debug, PartialEq)]
pub struct OrientedSolid {
    pub faces: Vec<OrientedFace>,
}

/// Result of applying a mirror reflection to an [`OrientedSolid`].
#[derive(Clone, Debug, PartialEq)]
pub struct MirroredSolidResult {
    pub solid: OrientedSolid,
    pub determinant: f64,
    pub signed_volume: f64,
    pub outward_normals_verified: bool,
    pub orientation_fixed: bool,
    pub airtight: bool,
    pub face_types: std::collections::BTreeMap<&'static str, usize>,
}

fn bounded_scalar(v: f64) -> bool {
    v.is_finite() && v.abs() <= MAX_COORD
}

fn bounded_vec3(v: &[f64; 3]) -> bool {
    v.iter().all(|x| bounded_scalar(*x))
}

fn norm_sq(v: &[f64; 3]) -> f64 {
    let [x, y, z] = *v;
    x * x + y * y + z * z
}

fn normalize_vec3(v: &[f64; 3]) -> Option<[f64; 3]> {
    if !bounded_vec3(v) {
        return None;
    }
    let sq = norm_sq(v);
    if !sq.is_finite() || sq <= MIN_NORM_SQ {
        return None;
    }
    let len = sq.sqrt();
    if !len.is_finite() || len <= 1e-9 {
        return None;
    }
    let [x, y, z] = *v;
    let u = [x / len, y / len, z / len];
    if bounded_vec3(&u) { Some(u) } else { None }
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// Validate `mirror` plane arguments, returning a named refusal code on failure.
pub fn validate_mirror(origin: &[f64; 3], normal: &[f64; 3]) -> Result<(), &'static str> {
    if !bounded_vec3(origin) {
        return Err("invalid_mirror_plane_origin");
    }
    if normalize_vec3(normal).is_none() {
        return Err("invalid_mirror_plane_normal");
    }
    Ok(())
}

/// Validate `array` arguments, returning named refusal codes for invalid count,
/// missing/conflicting `linear` vs `polar` fields, or degenerate/non-finite parameters.
pub fn validate_array(
    kind: ArrayKind,
    count: u32,
    offset: Option<&[f64; 3]>,
    axis_origin: Option<&[f64; 3]>,
    axis_direction: Option<&[f64; 3]>,
    angle_degrees: Option<f64>,
    tolerance: f64,
) -> Result<(), &'static str> {
    if !(MIN_ARRAY_COUNT..=MAX_ARRAY_COUNT).contains(&count) {
        return Err("invalid_array_count");
    }
    let min_offset = if tolerance.is_finite() && tolerance > 0.0 {
        tolerance.max(1e-9)
    } else {
        1e-9
    };
    match kind {
        ArrayKind::Linear => {
            if axis_origin.is_some() || axis_direction.is_some() || angle_degrees.is_some() {
                return Err("conflicting_array_fields");
            }
            let Some(off) = offset else {
                return Err("missing_linear_array_offset");
            };
            if !bounded_vec3(off) {
                return Err("invalid_linear_array_offset");
            }
            let len_sq = norm_sq(off);
            if !len_sq.is_finite() || len_sq.sqrt() <= min_offset {
                return Err("invalid_linear_array_offset");
            }
            Ok(())
        }
        ArrayKind::Polar => {
            if offset.is_some() {
                return Err("conflicting_array_fields");
            }
            let (Some(origin), Some(direction), Some(angle)) =
                (axis_origin, axis_direction, angle_degrees)
            else {
                return Err("missing_polar_array_fields");
            };
            if !bounded_vec3(origin) {
                return Err("invalid_polar_array_axis_origin");
            }
            if normalize_vec3(direction).is_none() {
                return Err("invalid_polar_array_axis_direction");
            }
            if !angle.is_finite() || angle.abs() <= MIN_ANGLE_DEG || angle.abs() > MAX_ANGLE_DEG {
                return Err("invalid_polar_array_angle");
            }
            Ok(())
        }
    }
}

/// Determinant of the upper-left 3x3 linear part of a row-major 4x4 matrix.
pub fn determinant_3x3(m: &[f64; 16]) -> f64 {
    m[0] * (m[5] * m[10] - m[6] * m[9]) - m[1] * (m[4] * m[10] - m[6] * m[8])
        + m[2] * (m[4] * m[9] - m[5] * m[8])
}

/// Apply a row-major 4x4 affine matrix to a 3D point.
pub fn apply_matrix_point(m: &[f64; 16], p: [f64; 3]) -> [f64; 3] {
    [
        m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3],
        m[4] * p[0] + m[5] * p[1] + m[6] * p[2] + m[7],
        m[8] * p[0] + m[9] * p[1] + m[10] * p[2] + m[11],
    ]
}

/// Apply the 3x3 linear part of a row-major 4x4 affine matrix to a 3D direction vector.
pub fn apply_matrix_vector(m: &[f64; 16], v: [f64; 3]) -> [f64; 3] {
    [
        m[0] * v[0] + m[1] * v[1] + m[2] * v[2],
        m[4] * v[0] + m[5] * v[1] + m[6] * v[2],
        m[8] * v[0] + m[9] * v[1] + m[10] * v[2],
    ]
}

/// Compute the Householder reflection matrix `M = I - 2 n n^T` about the plane
/// `(origin, unit(normal))`. Because `det(M) = -1`, `inverts_orientation` and
/// `requires_orientation_fix` are always `true`.
pub fn mirror_matrix(
    origin: [f64; 3],
    normal: [f64; 3],
) -> Result<MirrorTransformPlan, &'static str> {
    validate_mirror(&origin, &normal)?;
    let n = normalize_vec3(&normal).ok_or("invalid_mirror_plane_normal")?;
    let [nx, ny, nz] = n;
    let r = [
        [1.0 - 2.0 * nx * nx, -2.0 * nx * ny, -2.0 * nx * nz],
        [-2.0 * ny * nx, 1.0 - 2.0 * ny * ny, -2.0 * ny * nz],
        [-2.0 * nz * nx, -2.0 * nz * ny, 1.0 - 2.0 * nz * nz],
    ];
    let d = 2.0 * dot3(n, origin);
    let t = [d * nx, d * ny, d * nz];
    let matrix = [
        r[0][0], r[0][1], r[0][2], t[0], r[1][0], r[1][1], r[1][2], t[1], r[2][0], r[2][1],
        r[2][2], t[2], 0.0, 0.0, 0.0, 1.0,
    ];
    if !matrix.iter().all(|v| v.is_finite()) {
        return Err("invalid_mirror_plane_origin");
    }
    let determinant = determinant_3x3(&matrix);
    if !determinant.is_finite() || (determinant + 1.0).abs() > 1e-9 {
        return Err("invalid_mirror_plane_normal");
    }
    Ok(MirrorTransformPlan {
        matrix,
        unit_normal: n,
        determinant,
        inverts_orientation: determinant < 0.0,
        requires_orientation_fix: determinant < 0.0,
    })
}

fn rodrigues_3x3(unit_axis: [f64; 3], angle_rad: f64) -> [[f64; 3]; 3] {
    let [kx, ky, kz] = unit_axis;
    let (s, c) = angle_rad.sin_cos();
    let t = 1.0 - c;
    [
        [t * kx * kx + c, t * kx * ky - s * kz, t * kx * kz + s * ky],
        [t * kx * ky + s * kz, t * ky * ky + c, t * ky * kz - s * kx],
        [t * kx * kz - s * ky, t * ky * kz + s * kx, t * kz * kz + c],
    ]
}

fn mul_3x3(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [dot3(m[0], v), dot3(m[1], v), dot3(m[2], v)]
}

/// Generate exact row-major 4x4 affine transforms for all `count` array copies (`k = 1..=count`).
pub fn array_transforms(
    kind: ArrayKind,
    count: u32,
    offset: Option<[f64; 3]>,
    axis_origin: Option<[f64; 3]>,
    axis_direction: Option<[f64; 3]>,
    angle_degrees: Option<f64>,
    tolerance: f64,
) -> Result<ArrayTransformPlan, &'static str> {
    validate_array(
        kind,
        count,
        offset.as_ref(),
        axis_origin.as_ref(),
        axis_direction.as_ref(),
        angle_degrees,
        tolerance,
    )?;

    let mut copies = Vec::with_capacity(count as usize);
    match kind {
        ArrayKind::Linear => {
            let off = offset.ok_or("missing_linear_array_offset")?;
            for k in 1..=count {
                let fk = f64::from(k);
                let delta = [fk * off[0], fk * off[1], fk * off[2]];
                if !delta.iter().all(|v| v.is_finite()) {
                    return Err("invalid_linear_array_offset");
                }
                let matrix = [
                    1.0, 0.0, 0.0, delta[0], 0.0, 1.0, 0.0, delta[1], 0.0, 0.0, 1.0, delta[2], 0.0,
                    0.0, 0.0, 1.0,
                ];
                copies.push(ArrayTransformEntry {
                    copy_index: k,
                    matrix,
                    offset: Some(delta),
                    angle_degrees: None,
                    determinant: 1.0,
                });
            }
            Ok(ArrayTransformPlan {
                kind,
                count,
                step_angle_degrees: None,
                requires_orientation_fix: false,
                copies,
            })
        }
        ArrayKind::Polar => {
            let origin = axis_origin.ok_or("missing_polar_array_fields")?;
            let dir = axis_direction.ok_or("missing_polar_array_fields")?;
            let total_angle = angle_degrees.ok_or("missing_polar_array_fields")?;
            let unit_axis = normalize_vec3(&dir).ok_or("invalid_polar_array_axis_direction")?;

            // Matching `native/command_core/src/array_polar.rs` +
            // `native/pure_core/src/array_polar_spec.rs`: exclude the original at 0°,
            // so `|angle_degrees| == 360°` uses `count + 1` total items around the circle
            // (`angle / (count + 1)`), while partial/multi-turn angles place copy `count`
            // inclusively at `angle_degrees` (`angle / count`).
            let is_full_circle = (total_angle.abs() - FULL_CIRCLE_DEG).abs() <= FULL_CIRCLE_TOL_DEG;
            let divisor = if is_full_circle {
                f64::from(count) + 1.0
            } else {
                f64::from(count)
            };
            let step_deg = total_angle / divisor;
            if !step_deg.is_finite() || step_deg.abs() <= MIN_ANGLE_DEG {
                return Err("invalid_polar_array_angle");
            }

            for k in 1..=count {
                let angle_deg = f64::from(k) * step_deg;
                let angle_rad = angle_deg.to_radians();
                if !angle_deg.is_finite() || !angle_rad.is_finite() {
                    return Err("invalid_polar_array_angle");
                }
                let rot = rodrigues_3x3(unit_axis, angle_rad);
                let rc = mul_3x3(&rot, origin);
                let tr = sub3(origin, rc);
                let matrix = [
                    rot[0][0], rot[0][1], rot[0][2], tr[0], rot[1][0], rot[1][1], rot[1][2], tr[1],
                    rot[2][0], rot[2][1], rot[2][2], tr[2], 0.0, 0.0, 0.0, 1.0,
                ];
                if !matrix.iter().all(|v| v.is_finite()) {
                    return Err("invalid_polar_array_angle");
                }
                let det = determinant_3x3(&matrix);
                if !det.is_finite() || (det - 1.0).abs() > 1e-9 {
                    return Err("invalid_polar_array_axis_direction");
                }
                copies.push(ArrayTransformEntry {
                    copy_index: k,
                    matrix,
                    offset: None,
                    angle_degrees: Some(angle_deg),
                    determinant: det,
                });
            }
            Ok(ArrayTransformPlan {
                kind,
                count,
                step_angle_degrees: Some(step_deg),
                requires_orientation_fix: false,
                copies,
            })
        }
    }
}

/// Compute the expected centroid after mirroring `source_centroid` across
/// `(origin, unit(normal))`.
pub fn expected_mirror_centroid(
    origin: [f64; 3],
    normal: [f64; 3],
    source_centroid: [f64; 3],
) -> Result<[f64; 3], &'static str> {
    if !bounded_vec3(&source_centroid) {
        return Err("modeling_mirror_centroid_unverified");
    }
    let plan = mirror_matrix(origin, normal)?;
    Ok(apply_matrix_point(&plan.matrix, source_centroid))
}

/// Compute the expected centroids for all copies in a validated `ArrayTransformPlan`.
pub fn expected_array_centroids(
    plan: &ArrayTransformPlan,
    source_centroid: [f64; 3],
) -> Result<Vec<[f64; 3]>, &'static str> {
    if !bounded_vec3(&source_centroid) {
        return Err("modeling_array_centroid_unverified");
    }
    Ok(plan
        .copies
        .iter()
        .map(|copy| apply_matrix_point(&copy.matrix, source_centroid))
        .collect())
}

impl OrientedSolid {
    /// Construct an axis-aligned box solid `[origin, origin + size]` with outward
    /// counter-clockwise face winding.
    pub fn from_box(origin: [f64; 3], size: [f64; 3]) -> Self {
        let [x0, y0, z0] = origin;
        let [dx, dy, dz] = size;
        let x1 = x0 + dx;
        let y1 = y0 + dy;
        let z1 = z0 + dz;
        let p000 = [x0, y0, z0];
        let p100 = [x1, y0, z0];
        let p110 = [x1, y1, z0];
        let p010 = [x0, y1, z0];
        let p001 = [x0, y0, z1];
        let p101 = [x1, y0, z1];
        let p111 = [x1, y1, z1];
        let p011 = [x0, y1, z1];
        Self {
            faces: vec![
                // -Z bottom
                OrientedFace {
                    vertices: vec![p000, p010, p110, p100],
                    face_type: "PLANE",
                },
                // +Z top
                OrientedFace {
                    vertices: vec![p001, p101, p111, p011],
                    face_type: "PLANE",
                },
                // -Y front
                OrientedFace {
                    vertices: vec![p000, p100, p101, p001],
                    face_type: "PLANE",
                },
                // +Y back
                OrientedFace {
                    vertices: vec![p010, p011, p111, p110],
                    face_type: "PLANE",
                },
                // -X left
                OrientedFace {
                    vertices: vec![p000, p001, p011, p010],
                    face_type: "PLANE",
                },
                // +X right
                OrientedFace {
                    vertices: vec![p100, p110, p111, p101],
                    face_type: "PLANE",
                },
            ],
        }
    }

    /// Signed volume via divergence theorem: positive when face windings point
    /// outward, negative when inverted inward.
    pub fn signed_volume(&self) -> f64 {
        let mut sum = 0.0;
        for face in &self.faces {
            let Some(&v0) = face.vertices.first() else {
                continue;
            };
            for i in 1..face.vertices.len().saturating_sub(1) {
                if let (Some(&v1), Some(&v2)) = (face.vertices.get(i), face.vertices.get(i + 1)) {
                    sum += dot3(v0, cross3(v1, v2));
                }
            }
        }
        sum / 6.0
    }

    /// Centroid of vertices (exact for symmetric boxes / prisms).
    pub fn centroid(&self) -> Option<[f64; 3]> {
        let mut acc = [0.0; 3];
        let mut n = 0usize;
        for face in &self.faces {
            for &v in &face.vertices {
                acc = add3(acc, v);
                n += 1;
            }
        }
        if n == 0 {
            None
        } else {
            let f = n as f64;
            Some([acc[0] / f, acc[1] / f, acc[2] / f])
        }
    }

    /// True iff every face has a non-degenerate normal pointing outward from the
    /// solid interior (verified against `centroid()` on convex boxes/prisms and
    /// positive signed volume).
    pub fn all_normals_outward(&self) -> bool {
        let Some(center) = self.centroid() else {
            return false;
        };
        if self.faces.is_empty() || self.signed_volume() <= 0.0 {
            return false;
        }
        for face in &self.faces {
            let (Some(&a), Some(&b), Some(&c)) = (
                face.vertices.first(),
                face.vertices.get(1),
                face.vertices.get(2),
            ) else {
                return false;
            };
            let normal = cross3(sub3(b, a), sub3(c, a));
            if norm_sq(&normal) <= MIN_NORM_SQ {
                return false;
            }
            let mut face_center = [0.0; 3];
            for &v in &face.vertices {
                face_center = add3(face_center, v);
            }
            let count = face.vertices.len() as f64;
            face_center = [
                face_center[0] / count,
                face_center[1] / count,
                face_center[2] / count,
            ];
            if dot3(normal, sub3(face_center, center)) <= 0.0 {
                return false;
            }
        }
        true
    }

    pub fn face_types(&self) -> std::collections::BTreeMap<&'static str, usize> {
        let mut counts = std::collections::BTreeMap::new();
        for face in &self.faces {
            *counts.entry(face.face_type).or_insert(0) += 1;
        }
        counts
    }

    /// Reverse every face's vertex winding to restore outward normals after an
    /// orientation-inverting reflection (`det = -1`).
    pub fn reverse_orientation(&mut self) {
        for face in &mut self.faces {
            face.vertices.reverse();
        }
    }
}

/// Apply mirror reflection `M = I - 2 n n^T` to an [`OrientedSolid`], applying
/// the mandatory orientation fix (`reverse_orientation`) when `apply_orientation_fix`
/// is true. Skipping the orientation fix leaves `signed_volume < 0`, inward normals,
/// and `orientation_fixed = false` (used both as the production policy check and
/// as a mutation-testable boundary).
pub fn mirror_oriented_solid(
    solid: &OrientedSolid,
    origin: [f64; 3],
    normal: [f64; 3],
    apply_orientation_fix: bool,
) -> Result<MirroredSolidResult, &'static str> {
    let plan = mirror_matrix(origin, normal)?;
    let mut mirrored = OrientedSolid {
        faces: solid
            .faces
            .iter()
            .map(|face| OrientedFace {
                vertices: face
                    .vertices
                    .iter()
                    .map(|&v| apply_matrix_point(&plan.matrix, v))
                    .collect(),
                face_type: face.face_type,
            })
            .collect(),
    };
    let orientation_fixed = if plan.requires_orientation_fix && apply_orientation_fix {
        mirrored.reverse_orientation();
        true
    } else {
        false
    };
    let signed_volume = mirrored.signed_volume();
    let outward_normals_verified = mirrored.all_normals_outward();
    let airtight = signed_volume > 0.0 && outward_normals_verified;
    let face_types = mirrored.face_types();
    Ok(MirroredSolidResult {
        solid: mirrored,
        determinant: plan.determinant,
        signed_volume,
        outward_normals_verified,
        orientation_fixed,
        airtight,
        face_types,
    })
}

/// Derive source geometry hints from an earlier primitive step in the same `Batch`.
pub fn source_hint_for_step(batch: &Batch, source_ref: &str) -> Option<SourceFactHint> {
    let step = batch.steps.iter().find(|s| s.id == source_ref)?;
    match &step.action {
        Action::Box { origin, size } => Some(SourceFactHint {
            solid: true,
            volume: Some(size[0] * size[1] * size[2]),
            centroid: Some([
                origin[0] + size[0] * 0.5,
                origin[1] + size[1] * 0.5,
                origin[2] + size[2] * 0.5,
            ]),
        }),
        Action::Sphere { center, radius } => Some(SourceFactHint {
            solid: true,
            volume: Some(4.0 / 3.0 * std::f64::consts::PI * radius.powi(3)),
            centroid: Some(*center),
        }),
        Action::Cylinder {
            center,
            radius,
            height,
        } => Some(SourceFactHint {
            solid: true,
            volume: Some(std::f64::consts::PI * radius * radius * height),
            centroid: Some([center[0], center[1], center[2] + height * 0.5]),
        }),
        Action::Cone {
            center,
            radius,
            height,
        } => Some(SourceFactHint {
            solid: true,
            volume: Some(std::f64::consts::PI * radius * radius * height / 3.0),
            centroid: Some([center[0], center[1], center[2] + height * 0.25]),
        }),
        _ => None,
    }
}

fn scalar_near(a: f64, b: f64, tolerance: f64) -> bool {
    a.is_finite() && b.is_finite() && (a - b).abs() <= tolerance.max(1e-6).max(b.abs() * 1e-6)
}

fn vec3_near(a: [f64; 3], b: [f64; 3], tolerance: f64) -> bool {
    let scale = a
        .iter()
        .chain(b.iter())
        .fold(0.0_f64, |acc, v| acc.max(v.abs()));
    let eps = tolerance.max(1e-5).max(scale * 1e-5);
    a.iter()
        .zip(b.iter())
        .all(|(x, y)| x.is_finite() && y.is_finite() && (x - y).abs() <= eps)
}

fn parse_vec3(value: Option<&Value>) -> Option<[f64; 3]> {
    let arr = value?.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    let x = arr.first()?.as_f64()?;
    let y = arr.get(1)?.as_f64()?;
    let z = arr.get(2)?.as_f64()?;
    if bounded_vec3(&[x, y, z]) {
        Some([x, y, z])
    } else {
        None
    }
}

/// Verify a published `mirror` step receipt against exact reflection policy.
pub fn verify_mirror_receipt(
    step: &Step,
    fact: &Value,
    source_hint: Option<&SourceFactHint>,
    tolerance: f64,
) -> Result<(), &'static str> {
    let Action::Mirror { origin, normal, .. } = &step.action else {
        return Ok(());
    };
    validate_mirror(origin, normal)?;
    if fact.get("valid").and_then(Value::as_bool) != Some(true) {
        return Err("modeling_receipt_invalid");
    }

    let source_solid = fact
        .get("source_solid")
        .and_then(Value::as_bool)
        .or_else(|| source_hint.map(|h| h.solid))
        .unwrap_or(false);
    let fact_solid = fact.get("solid").and_then(Value::as_bool) == Some(true);
    let expect_solid = source_solid || fact_solid;

    if expect_solid {
        if !fact_solid || fact.get("airtight").and_then(Value::as_bool) != Some(true) {
            return Err("modeling_solid_unverified");
        }
        let Some(vol) = fact.get("volume").and_then(Value::as_f64) else {
            return Err("modeling_solid_unverified");
        };
        if !vol.is_finite() || vol <= 0.0 {
            return Err("modeling_solid_unverified");
        }
        if fact.get("orientation_fixed").and_then(Value::as_bool) != Some(true) {
            return Err("modeling_mirror_orientation_unverified");
        }
        if fact
            .get("outward_normals_verified")
            .and_then(Value::as_bool)
            != Some(true)
        {
            return Err("modeling_mirror_orientation_unverified");
        }
        let expected_vol = fact
            .get("source_volume")
            .and_then(Value::as_f64)
            .or_else(|| source_hint.and_then(|h| h.volume));
        if let Some(src_vol) = expected_vol
            && !scalar_near(vol, src_vol, tolerance)
        {
            return Err("modeling_dimensions_unverified");
        }
        if let Some(src_faces) = fact.get("source_face_types").filter(|v| !v.is_null()) {
            let Some(actual_faces) = fact.get("face_types").filter(|v| !v.is_null()) else {
                return Err("modeling_mirror_face_types_unverified");
            };
            if actual_faces != src_faces {
                return Err("modeling_mirror_face_types_unverified");
            }
        }
    }

    let source_centroid =
        parse_vec3(fact.get("source_centroid")).or_else(|| source_hint.and_then(|h| h.centroid));
    if let (Some(src_c), Some(actual_c)) = (source_centroid, parse_vec3(fact.get("centroid"))) {
        let expected_c = expected_mirror_centroid(*origin, *normal, src_c)?;
        if !vec3_near(actual_c, expected_c, tolerance) {
            return Err("modeling_mirror_centroid_unverified");
        }
    } else if source_centroid.is_some() && fact.get("centroid").is_some() {
        return Err("modeling_mirror_centroid_unverified");
    }

    Ok(())
}

/// Verify all `count` published receipts for an `array` step against exact
/// copy count, solidity/airtightness, volume & face-type preservation, and
/// N-copy centroid positions.
pub fn verify_array_receipt(
    step: &Step,
    facts: &[&Value],
    source_hint: Option<&SourceFactHint>,
    tolerance: f64,
) -> Result<(), &'static str> {
    let Action::Array {
        kind,
        count,
        offset,
        axis_origin,
        axis_direction,
        angle_degrees,
        ..
    } = &step.action
    else {
        return Ok(());
    };
    let plan = array_transforms(
        *kind,
        *count,
        *offset,
        *axis_origin,
        *axis_direction,
        *angle_degrees,
        tolerance,
    )?;
    if facts.len() != *count as usize {
        return Err("modeling_receipt_invalid");
    }

    let first_fact = facts.first().copied().ok_or("modeling_receipt_invalid")?;
    let any_solid = facts
        .iter()
        .any(|f| f.get("solid").and_then(Value::as_bool) == Some(true));
    let source_solid = facts
        .iter()
        .any(|f| f.get("source_solid").and_then(Value::as_bool) == Some(true))
        || source_hint.is_some_and(|h| h.solid);
    let expect_solid = any_solid || source_solid;

    let expected_vol = facts
        .iter()
        .find_map(|f| f.get("source_volume").and_then(Value::as_f64))
        .or_else(|| source_hint.and_then(|h| h.volume))
        .or_else(|| first_fact.get("volume").and_then(Value::as_f64));

    let expected_faces = facts
        .iter()
        .find_map(|f| f.get("source_face_types").filter(|v| !v.is_null()))
        .or_else(|| first_fact.get("face_types").filter(|v| !v.is_null()));

    let source_centroid = facts
        .iter()
        .find_map(|f| parse_vec3(f.get("source_centroid")))
        .or_else(|| source_hint.and_then(|h| h.centroid));

    for (idx, (fact, copy_plan)) in facts.iter().zip(&plan.copies).enumerate() {
        if fact.get("valid").and_then(Value::as_bool) != Some(true) {
            return Err("modeling_receipt_invalid");
        }
        if let Some(copy_idx) = fact.get("copy_index")
            && copy_idx.as_u64() != Some(u64::from(copy_plan.copy_index))
        {
            return Err("modeling_array_copy_index_unverified");
        }
        if expect_solid {
            if fact.get("solid").and_then(Value::as_bool) != Some(true)
                || fact.get("airtight").and_then(Value::as_bool) != Some(true)
            {
                return Err("modeling_solid_unverified");
            }
            let Some(vol) = fact.get("volume").and_then(Value::as_f64) else {
                return Err("modeling_solid_unverified");
            };
            if !vol.is_finite() || vol <= 0.0 {
                return Err("modeling_solid_unverified");
            }
            if let Some(exp_vol) = expected_vol
                && !scalar_near(vol, exp_vol, tolerance)
            {
                return Err("modeling_dimensions_unverified");
            }
            if let Some(exp_faces) = expected_faces {
                let Some(actual_faces) = fact.get("face_types").filter(|v| !v.is_null()) else {
                    return Err("modeling_array_face_types_unverified");
                };
                if actual_faces != exp_faces {
                    return Err("modeling_array_face_types_unverified");
                }
            }
        }
        if let Some(src_c) = source_centroid {
            if let Some(actual_c) = parse_vec3(fact.get("centroid")) {
                let expected_c = apply_matrix_point(&copy_plan.matrix, src_c);
                if !vec3_near(actual_c, expected_c, tolerance) {
                    return Err("modeling_array_centroid_unverified");
                }
            } else if fact.get("centroid").is_some()
                || (idx == 0 && facts.iter().any(|f| f.get("centroid").is_some()))
            {
                return Err("modeling_array_centroid_unverified");
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mirror_reflection_matrix_has_negative_determinant_and_inverts_unless_fixed() {
        let solid = OrientedSolid::from_box([2.0, 1.0, 0.0], [4.0, 6.0, 8.0]);
        assert!((solid.signed_volume() - 192.0).abs() < 1e-12);
        assert!(solid.all_normals_outward());

        // Mirror across plane x = 0 (origin [0,0,0], normal [1,0,0])
        let fixed = mirror_oriented_solid(&solid, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], true).unwrap();
        assert!((fixed.determinant + 1.0).abs() < 1e-12);
        assert!(fixed.orientation_fixed);
        assert!(fixed.airtight);
        assert!(fixed.outward_normals_verified);
        assert!((fixed.signed_volume - 192.0).abs() < 1e-12);
        assert_eq!(fixed.face_types.get("PLANE"), Some(&6));
        let c = fixed.solid.centroid().unwrap();
        assert!((c[0] + 4.0).abs() < 1e-12);
        assert!((c[1] - 4.0).abs() < 1e-12);
        assert!((c[2] - 4.0).abs() < 1e-12);

        // Skipping the orientation fix after mirroring MUST leave inverted signed
        // volume and inward normals!
        let unfixed =
            mirror_oriented_solid(&solid, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], false).unwrap();
        assert!(!unfixed.orientation_fixed);
        assert!(!unfixed.airtight);
        assert!(!unfixed.outward_normals_verified);
        assert!((unfixed.signed_volume + 192.0).abs() < 1e-12);
    }

    #[test]
    fn oblique_mirror_plane_reflects_point_and_preserves_distance() {
        let origin = [3.0, -2.0, 5.0];
        let normal = [1.0, 1.0, 0.0];
        let plan = mirror_matrix(origin, normal).unwrap();
        assert!((plan.determinant + 1.0).abs() < 1e-12);
        assert!(plan.inverts_orientation);
        assert!(plan.requires_orientation_fix);
        let p = [7.0, 0.0, 5.0];
        // Vector from origin to p is (4, 2, 0). Dot with n=(1/sqrt2, 1/sqrt2, 0) is 3*sqrt2.
        // Reflected: p - 2*(3*sqrt2)*n = (7,0,5) - (6,6,0) = (1, -6, 5).
        let q = apply_matrix_point(&plan.matrix, p);
        assert!((q[0] - 1.0).abs() < 1e-12);
        assert!((q[1] + 6.0).abs() < 1e-12);
        assert!((q[2] - 5.0).abs() < 1e-12);
        // Applying reflection twice is identity.
        let round = apply_matrix_point(&plan.matrix, q);
        assert!((round[0] - p[0]).abs() < 1e-12);
        assert!((round[1] - p[1]).abs() < 1e-12);
        assert!((round[2] - p[2]).abs() < 1e-12);
    }

    #[test]
    fn linear_and_polar_arrays_produce_exact_transforms_and_centroids() {
        let lin = array_transforms(
            ArrayKind::Linear,
            3,
            Some([10.0, -5.0, 2.0]),
            None,
            None,
            None,
            0.001,
        )
        .unwrap();
        assert_eq!(lin.copies.len(), 3);
        let centroids = expected_array_centroids(&lin, [1.0, 2.0, 3.0]).unwrap();
        assert_eq!(
            centroids,
            vec![[11.0, -3.0, 5.0], [21.0, -8.0, 7.0], [31.0, -13.0, 9.0]]
        );

        // Full-circle polar array of 3 copies around Z: total = 4 items => 90°, 180°, 270°.
        let pol = array_transforms(
            ArrayKind::Polar,
            3,
            None,
            Some([0.0, 0.0, 0.0]),
            Some([0.0, 0.0, 5.0]),
            Some(360.0),
            0.001,
        )
        .unwrap();
        assert_eq!(pol.copies.len(), 3);
        assert!((pol.step_angle_degrees.unwrap() - 90.0).abs() < 1e-12);
        let p_centroids = expected_array_centroids(&pol, [10.0, 0.0, 4.0]).unwrap();
        assert!(vec3_near(p_centroids[0], [0.0, 10.0, 4.0], 1e-9));
        assert!(vec3_near(p_centroids[1], [-10.0, 0.0, 4.0], 1e-9));
        assert!(vec3_near(p_centroids[2], [0.0, -10.0, 4.0], 1e-9));
    }

    #[test]
    fn validation_refuses_all_invalid_inputs_by_name() {
        assert_eq!(
            validate_mirror(&[0.0, 0.0, 0.0], &[0.0, 0.0, 0.0]),
            Err("invalid_mirror_plane_normal")
        );
        assert_eq!(
            validate_mirror(&[0.0, 0.0, 0.0], &[f64::NAN, 0.0, 1.0]),
            Err("invalid_mirror_plane_normal")
        );
        assert_eq!(
            validate_mirror(&[f64::INFINITY, 0.0, 0.0], &[0.0, 0.0, 1.0]),
            Err("invalid_mirror_plane_origin")
        );
        assert_eq!(
            validate_array(
                ArrayKind::Linear,
                1,
                Some(&[1.0, 0.0, 0.0]),
                None,
                None,
                None,
                0.001
            ),
            Err("invalid_array_count")
        );
        assert_eq!(
            validate_array(
                ArrayKind::Linear,
                65,
                Some(&[1.0, 0.0, 0.0]),
                None,
                None,
                None,
                0.001
            ),
            Err("invalid_array_count")
        );
        assert_eq!(
            validate_array(
                ArrayKind::Linear,
                3,
                Some(&[0.0, 0.0, 0.0]),
                None,
                None,
                None,
                0.001
            ),
            Err("invalid_linear_array_offset")
        );
        assert_eq!(
            validate_array(ArrayKind::Linear, 3, None, None, None, None, 0.001),
            Err("missing_linear_array_offset")
        );
        assert_eq!(
            validate_array(
                ArrayKind::Linear,
                3,
                Some(&[1.0, 0.0, 0.0]),
                Some(&[0.0, 0.0, 0.0]),
                None,
                None,
                0.001
            ),
            Err("conflicting_array_fields")
        );
        assert_eq!(
            validate_array(
                ArrayKind::Polar,
                3,
                Some(&[1.0, 0.0, 0.0]),
                Some(&[0.0, 0.0, 0.0]),
                Some(&[0.0, 0.0, 1.0]),
                Some(180.0),
                0.001
            ),
            Err("conflicting_array_fields")
        );
        assert_eq!(
            validate_array(
                ArrayKind::Polar,
                3,
                None,
                Some(&[0.0, 0.0, 0.0]),
                None,
                Some(180.0),
                0.001
            ),
            Err("missing_polar_array_fields")
        );
        assert_eq!(
            validate_array(
                ArrayKind::Polar,
                3,
                None,
                Some(&[0.0, 0.0, 0.0]),
                Some(&[0.0, 0.0, 0.0]),
                Some(180.0),
                0.001
            ),
            Err("invalid_polar_array_axis_direction")
        );
        assert_eq!(
            validate_array(
                ArrayKind::Polar,
                3,
                None,
                Some(&[0.0, 0.0, 0.0]),
                Some(&[0.0, 0.0, 1.0]),
                Some(0.0),
                0.001
            ),
            Err("invalid_polar_array_angle")
        );
        assert_eq!(
            validate_array(
                ArrayKind::Polar,
                3,
                None,
                Some(&[0.0, 0.0, 0.0]),
                Some(&[0.0, 0.0, 1.0]),
                Some(f64::NAN),
                0.001
            ),
            Err("invalid_polar_array_angle")
        );
    }

    #[test]
    fn mirror_receipt_verification_refuses_unfixed_orientation_and_face_type_drift() {
        let step = Step {
            id: "m1".into(),
            name: "Mirrored".into(),
            publish: true,
            replace: None,
            action: Action::Mirror {
                source: "00000000-0000-0000-0000-000000000001".into(),
                origin: [0.0, 0.0, 0.0],
                normal: [1.0, 0.0, 0.0],
            },
        };
        let valid_fact = json!({
            "step": "m1",
            "object_id": "00000000-0000-0000-0000-000000000002",
            "valid": true,
            "solid": true,
            "airtight": true,
            "volume": 100.0,
            "source_volume": 100.0,
            "source_solid": true,
            "face_types": {"CYLINDER": 1, "PLANE": 2},
            "source_face_types": {"CYLINDER": 1, "PLANE": 2},
            "orientation_fixed": true,
            "outward_normals_verified": true,
            "source_centroid": [5.0, 2.0, 3.0],
            "centroid": [-5.0, 2.0, 3.0]
        });
        assert_eq!(
            verify_mirror_receipt(&step, &valid_fact, None, 0.001),
            Ok(())
        );

        let mut unfixed = valid_fact.clone();
        unfixed["orientation_fixed"] = json!(false);
        assert_eq!(
            verify_mirror_receipt(&step, &unfixed, None, 0.001),
            Err("modeling_mirror_orientation_unverified")
        );

        let mut bad_faces = valid_fact.clone();
        bad_faces["face_types"] = json!({"PLANE": 6});
        assert_eq!(
            verify_mirror_receipt(&step, &bad_faces, None, 0.001),
            Err("modeling_mirror_face_types_unverified")
        );

        let mut bad_centroid = valid_fact;
        bad_centroid["centroid"] = json!([5.0, 2.0, 3.0]);
        assert_eq!(
            verify_mirror_receipt(&step, &bad_centroid, None, 0.001),
            Err("modeling_mirror_centroid_unverified")
        );
    }
}
