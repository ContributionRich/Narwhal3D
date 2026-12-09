//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure-math constraint projection, boundary displacement, and exact 2D
//! polygon-with-holes coverage for `MoveEdge` (`DirectionConstraint`) and
//! `MoveFace` (`ToBoundary`).
//!
//! All geometry handles and topology traversal remain in OCCT/Python; this
//! module performs deterministic unit-normal validation, projection,
//! ray-plane boundary displacement, and exact trimmed-polygon coverage across
//! a stateless C ABI over caller-owned buffers.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;

pub const SOLID_CONSTRAINTS_ABI_VERSION: u32 = 1;

pub const OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;

pub const EDGE_MODE_FIRST_FACE_NORMAL: u32 = 1;
pub const EDGE_MODE_SECOND_FACE_NORMAL: u32 = 2;
pub const EDGE_MODE_AVERAGE_FACES_NORMAL: u32 = 3;

pub const EDGE_ERR_NO_ADJACENT_FACES: i32 = 1;
pub const EDGE_ERR_CURVED_FACE: i32 = 2;
pub const EDGE_ERR_FEWER_THAN_TWO_FACES: i32 = 3;
pub const EDGE_ERR_DEGENERATE_OR_OPPOSING_NORMALS: i32 = 4;
pub const EDGE_ERR_AMBIGUOUS_FACES: i32 = 5;

pub const FACE_ERR_NON_PLANAR_FACE: i32 = 1;
pub const FACE_ERR_NON_PLANAR_BOUNDARY: i32 = 2;
pub const FACE_ERR_DEGENERATE_NORMAL: i32 = 3;
pub const FACE_ERR_PARALLEL_BOUNDARY: i32 = 4;
pub const FACE_ERR_ZERO_MOVE: i32 = 5;
pub const FACE_ERR_TILTED_BOUNDARY: i32 = 6;
pub const FACE_ERR_BOUNDARY_OUT_OF_REACH: i32 = 7;

/// OURS: Conservative bound on adjacent faces per edge passed across the ABI.
pub const MAX_ADJACENT_FACES: usize = 16;
/// OURS: Conservative bounds on trimmed planar face loops passed across the ABI.
pub const MAX_LOOPS: usize = 64;
pub const MAX_LOOP_POINTS: usize = 16_384;

const NORM_EPS: f64 = 1.0e-12;
const OPPOSING_EPS: f64 = 1.0e-9;
const PARALLEL_EPS: f64 = 1.0e-9;
/// OURS: Maximum `|u_f x u_b|` (sine of angle) accepted as a parallel boundary plane.
const TILT_EPS: f64 = 1.0e-6;
/// OURS: Geometric tolerance for exact 2D trimmed-loop coverage in the boundary plane.
const COVERAGE_TOL: f64 = 1.0e-6;
const ZERO_MOVE_EPS: f64 = 1.0e-12;
const PROJECTION_ZERO_EPS: f64 = 1.0e-14;

type Vec2 = [f64; 2];
type Vec3 = [f64; 3];

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum PointLocation {
    Outside,
    OnBoundary,
    StrictlyInside,
}

fn finite_vec(v: Vec3) -> bool {
    v.iter().all(|c| c.is_finite())
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(v: Vec3, s: f64) -> Vec3 {
    [v[0] * s, v[1] * s, v[2] * s]
}

fn norm(v: Vec3) -> f64 {
    v[0].hypot(v[1]).hypot(v[2])
}

fn normalize(v: Vec3, eps: f64) -> Option<Vec3> {
    if !finite_vec(v) {
        return None;
    }
    let len = norm(v);
    if !len.is_finite() || len <= eps {
        return None;
    }
    let unit = [v[0] / len, v[1] / len, v[2] / len];
    finite_vec(unit).then_some(unit)
}

fn plane_basis(unit_normal: Vec3) -> Option<(Vec3, Vec3)> {
    let ref_axis = if unit_normal[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let u = normalize(cross(unit_normal, ref_axis), NORM_EPS)?;
    let v = cross(unit_normal, u);
    finite_vec(v).then_some((u, v))
}

fn cross2(a: Vec2, b: Vec2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn dist2(a: Vec2, b: Vec2) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn lerp2(a: Vec2, b: Vec2, t: f64) -> Vec2 {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

fn point_on_segment_2d(p: Vec2, a: Vec2, b: Vec2, tol: f64) -> bool {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len_sq = dx * dx + dy * dy;
    if !len_sq.is_finite() || len_sq <= tol * tol {
        return dist2(p, a) <= tol;
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len_sq).clamp(0.0, 1.0);
    let q = [a[0] + dx * t, a[1] + dy * t];
    dist2(p, q) <= tol
}

fn classify_point_in_loop(p: Vec2, poly: &[Vec2], tol: f64) -> PointLocation {
    let n = poly.len();
    if n < 3 {
        return PointLocation::Outside;
    }
    for i in 0..n {
        if point_on_segment_2d(p, poly[i], poly[(i + 1) % n], tol) {
            return PointLocation::OnBoundary;
        }
    }
    let mut inside = false;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x_intersect = a[0] + (p[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
            if p[0] < x_intersect {
                inside = !inside;
            }
        }
    }
    if inside {
        PointLocation::StrictlyInside
    } else {
        PointLocation::Outside
    }
}

fn classify_point_in_region(p: Vec2, loops: &[Vec<Vec2>], tol: f64) -> PointLocation {
    let Some(outer) = loops.first() else {
        return PointLocation::Outside;
    };
    let holes = &loops[1..];
    match classify_point_in_loop(p, outer, tol) {
        PointLocation::Outside => PointLocation::Outside,
        PointLocation::OnBoundary => {
            for hole in holes {
                if classify_point_in_loop(p, hole, tol) == PointLocation::StrictlyInside {
                    return PointLocation::Outside;
                }
            }
            PointLocation::OnBoundary
        }
        PointLocation::StrictlyInside => {
            for hole in holes {
                match classify_point_in_loop(p, hole, tol) {
                    PointLocation::StrictlyInside => return PointLocation::Outside,
                    PointLocation::OnBoundary => return PointLocation::OnBoundary,
                    PointLocation::Outside => {}
                }
            }
            PointLocation::StrictlyInside
        }
    }
}

/// Inspect segment `(a0, a1)` against segment `(b0, b1)`:
/// returns `(proper_crossing, splits_on_a)`.
fn segment_relation(a0: Vec2, a1: Vec2, b0: Vec2, b1: Vec2, tol: f64) -> (bool, [Option<f64>; 2]) {
    let d1 = [a1[0] - a0[0], a1[1] - a0[1]];
    let d2 = [b1[0] - b0[0], b1[1] - b0[1]];
    let len1 = d1[0].hypot(d1[1]);
    let len2 = d2[0].hypot(d2[1]);
    if len1 <= tol || len2 <= tol {
        return (false, [None, None]);
    }
    let eps_t = (tol / len1).min(0.25);
    let eps_u = (tol / len2).min(0.25);
    let denom = cross2(d1, d2);
    let scale_sq = len1.max(len2).max(1.0).powi(2);

    if denom.abs() > 1.0e-12 * scale_sq {
        let diff = [b0[0] - a0[0], b0[1] - a0[1]];
        let t = cross2(diff, d2) / denom;
        let u = cross2(diff, d1) / denom;
        if t.is_finite() && u.is_finite() {
            let crossing = t > eps_t && t < 1.0 - eps_t && u > eps_u && u < 1.0 - eps_u;
            let split = if t > eps_t && t < 1.0 - eps_t && u >= -eps_u && u <= 1.0 + eps_u {
                Some(t)
            } else {
                None
            };
            return (crossing, [split, None]);
        }
        return (false, [None, None]);
    }

    // Parallel / collinear segments: record any endpoint of B lying on A.
    let mut splits = [None, None];
    let len1_sq = len1 * len1;
    for (slot, pt) in [b0, b1].iter().enumerate() {
        if point_on_segment_2d(*pt, a0, a1, tol) {
            let t = ((pt[0] - a0[0]) * d1[0] + (pt[1] - a0[1]) * d1[1]) / len1_sq;
            if t.is_finite() && t > eps_t && t < 1.0 - eps_t {
                splits[slot] = Some(t);
            }
        }
    }
    (false, splits)
}

fn find_region_interior_point(loops: &[Vec<Vec2>], tol: f64) -> Option<Vec2> {
    let outer = loops.first()?;
    if outer.len() < 3 {
        return None;
    }
    // Fast path: centroid of outer loop (succeeds immediately for convex/star faces without central hole).
    let inv_n = 1.0 / (outer.len() as f64);
    let centroid = [
        outer.iter().map(|p| p[0]).sum::<f64>() * inv_n,
        outer.iter().map(|p| p[1]).sum::<f64>() * inv_n,
    ];
    if classify_point_in_region(centroid, loops, tol) == PointLocation::StrictlyInside {
        return Some(centroid);
    }

    // Exact horizontal scanline across all distinct vertex Y levels.
    let mut ys: Vec<f64> = loops
        .iter()
        .flat_map(|loop_pts| loop_pts.iter().map(|p| p[1]))
        .collect();
    ys.sort_by(f64::total_cmp);
    ys.dedup_by(|a, b| (*a - *b).abs() <= tol);

    let mut xs = Vec::new();
    for pair in ys.windows(2) {
        if pair[1] - pair[0] <= 2.0 * tol {
            continue;
        }
        let y_mid = 0.5 * (pair[0] + pair[1]);
        xs.clear();
        for loop_pts in loops {
            let n = loop_pts.len();
            for i in 0..n {
                let a = loop_pts[i];
                let b = loop_pts[(i + 1) % n];
                if (a[1] > y_mid) != (b[1] > y_mid) {
                    let x = a[0] + (y_mid - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
                    if x.is_finite() {
                        xs.push(x);
                    }
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        for span in xs.windows(2) {
            if span[1] - span[0] <= 2.0 * tol {
                continue;
            }
            let pt = [0.5 * (span[0] + span[1]), y_mid];
            if classify_point_in_region(pt, loops, tol) == PointLocation::StrictlyInside {
                return Some(pt);
            }
        }
    }
    None
}

fn find_loop_interior_point(poly: &[Vec2], tol: f64) -> Option<Vec2> {
    let single = [poly.to_vec()];
    find_region_interior_point(&single, tol)
}

/// Exact 2D trimmed-polygon coverage test: returns `true` iff every point of
/// polygonal region `face_loops` (outer loop + optional holes) is covered by
/// polygonal region `boundary_loops` (outer loop + optional holes) within `tol`.
fn region_covers_region(face_loops: &[Vec<Vec2>], boundary_loops: &[Vec<Vec2>], tol: f64) -> bool {
    if face_loops.is_empty() || boundary_loops.is_empty() {
        return false;
    }

    // 1. Every vertex of F must lie inside or on B (and not strictly inside any hole of B).
    for f_loop in face_loops {
        if f_loop.len() < 3 {
            return false;
        }
        for &v in f_loop {
            if classify_point_in_region(v, boundary_loops, tol) == PointLocation::Outside {
                return false;
            }
        }
    }
    for b_loop in boundary_loops {
        if b_loop.len() < 3 {
            return false;
        }
    }

    // 2. No edge of F may transversely cross any edge of B, and every sub-segment
    //    midpoint of F (split at touch points with B) must lie in B.
    let mut splits = Vec::new();
    for f_loop in face_loops {
        let fn_len = f_loop.len();
        for i in 0..fn_len {
            let a0 = f_loop[i];
            let a1 = f_loop[(i + 1) % fn_len];
            splits.clear();
            splits.push(0.0);
            splits.push(1.0);
            for b_loop in boundary_loops {
                let bn_len = b_loop.len();
                for j in 0..bn_len {
                    let b0 = b_loop[j];
                    let b1 = b_loop[(j + 1) % bn_len];
                    let (crossing, touch) = segment_relation(a0, a1, b0, b1, tol);
                    if crossing {
                        return false;
                    }
                    for t in touch.into_iter().flatten() {
                        splits.push(t);
                    }
                }
            }
            splits.sort_by(f64::total_cmp);
            splits.dedup_by(|x, y| (*x - *y).abs() <= 1.0e-9);
            for pair in splits.windows(2) {
                let mid = lerp2(a0, a1, 0.5 * (pair[0] + pair[1]));
                if classify_point_in_region(mid, boundary_loops, tol) == PointLocation::Outside {
                    return false;
                }
            }
        }
    }

    // 3. No vertex of B (outer or hole) may lie strictly inside F.
    for b_loop in boundary_loops {
        for &v in b_loop {
            if classify_point_in_region(v, face_loops, tol) == PointLocation::StrictlyInside {
                return false;
            }
        }
    }

    // 4. No sub-segment of B (outer or hole) may pass through the strict interior of F.
    for b_loop in boundary_loops {
        let bn_len = b_loop.len();
        for j in 0..bn_len {
            let b0 = b_loop[j];
            let b1 = b_loop[(j + 1) % bn_len];
            splits.clear();
            splits.push(0.0);
            splits.push(1.0);
            for f_loop in face_loops {
                let fn_len = f_loop.len();
                for i in 0..fn_len {
                    let a0 = f_loop[i];
                    let a1 = f_loop[(i + 1) % fn_len];
                    let (crossing, touch) = segment_relation(b0, b1, a0, a1, tol);
                    if crossing {
                        return false;
                    }
                    for t in touch.into_iter().flatten() {
                        splits.push(t);
                    }
                }
            }
            splits.sort_by(f64::total_cmp);
            splits.dedup_by(|x, y| (*x - *y).abs() <= 1.0e-9);
            for pair in splits.windows(2) {
                let mid = lerp2(b0, b1, 0.5 * (pair[0] + pair[1]));
                if classify_point_in_region(mid, face_loops, tol) == PointLocation::StrictlyInside {
                    return false;
                }
            }
        }
    }

    // 5. A strictly interior point of F must lie in B (catches coincident hole == F).
    let Some(face_interior) = find_region_interior_point(face_loops, tol) else {
        return false;
    };
    if classify_point_in_region(face_interior, boundary_loops, tol) == PointLocation::Outside {
        return false;
    }

    // 6. No hole of B may have a strictly interior point inside F (belt-and-suspenders
    //    for holes whose vertices all touch the boundary of F).
    for hole in &boundary_loops[1..] {
        if let Some(hole_interior) = find_loop_interior_point(hole, tol) {
            if classify_point_in_region(hole_interior, face_loops, tol)
                == PointLocation::StrictlyInside
            {
                return false;
            }
        }
    }

    true
}

fn project_loops_3d_to_2d(loops: &[&[Vec3]], u: Vec3, v: Vec3) -> Option<Vec<Vec<Vec2>>> {
    if loops.len() > MAX_LOOPS {
        return None;
    }
    let mut total_points = 0usize;
    let mut projected = Vec::with_capacity(loops.len());
    for loop_pts in loops {
        if loop_pts.len() < 3 {
            return None;
        }
        total_points = total_points.checked_add(loop_pts.len())?;
        if total_points > MAX_LOOP_POINTS {
            return None;
        }
        let mut pts2 = Vec::with_capacity(loop_pts.len());
        for &p in *loop_pts {
            if !finite_vec(p) {
                return None;
            }
            let pu = dot(p, u);
            let pv = dot(p, v);
            if !pu.is_finite() || !pv.is_finite() {
                return None;
            }
            pts2.push([pu, pv]);
        }
        projected.push(pts2);
    }
    Some(projected)
}

fn ranges_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<U>()) else {
        return true;
    };
    let a0 = a as usize;
    let b0 = b as usize;
    let (Some(a1), Some(b1)) = (a0.checked_add(a_bytes), b0.checked_add(b_bytes)) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

/// Project `displacement` along the chosen adjacent-face normal constraint.
///
/// OURS: Adjacent faces are supplied in deterministic ascending `unique_faces`
/// order (independent of viewport pick order). `AverageFacesNormal` normalizes
/// both face normals independently before summing and rejects opposing/canceling
/// pairs (`|u1 + u2| <= 1e-9`).
pub fn move_edge_constrain(
    mode: u32,
    displacement: Vec3,
    adjacent_normals: &[Option<Vec3>],
) -> Result<Vec3, i32> {
    if !finite_vec(displacement) || adjacent_normals.len() > MAX_ADJACENT_FACES {
        return Err(ERR_INVALID);
    }
    if !matches!(
        mode,
        EDGE_MODE_FIRST_FACE_NORMAL | EDGE_MODE_SECOND_FACE_NORMAL | EDGE_MODE_AVERAGE_FACES_NORMAL
    ) {
        return Err(ERR_INVALID);
    }
    for n in adjacent_normals.iter().flatten() {
        if !finite_vec(*n) {
            return Err(ERR_INVALID);
        }
    }

    let count = adjacent_normals.len();
    if count == 0 {
        return Err(EDGE_ERR_NO_ADJACENT_FACES);
    }
    if count > 2 {
        return Err(EDGE_ERR_AMBIGUOUS_FACES);
    }

    let axis = match mode {
        EDGE_MODE_FIRST_FACE_NORMAL => {
            let Some(n1) = adjacent_normals[0] else {
                return Err(EDGE_ERR_CURVED_FACE);
            };
            normalize(n1, NORM_EPS).ok_or(EDGE_ERR_DEGENERATE_OR_OPPOSING_NORMALS)?
        }
        EDGE_MODE_SECOND_FACE_NORMAL => {
            if count < 2 {
                return Err(EDGE_ERR_FEWER_THAN_TWO_FACES);
            }
            let Some(n2) = adjacent_normals[1] else {
                return Err(EDGE_ERR_CURVED_FACE);
            };
            normalize(n2, NORM_EPS).ok_or(EDGE_ERR_DEGENERATE_OR_OPPOSING_NORMALS)?
        }
        EDGE_MODE_AVERAGE_FACES_NORMAL => {
            if count < 2 {
                return Err(EDGE_ERR_FEWER_THAN_TWO_FACES);
            }
            let Some(n1) = adjacent_normals[0] else {
                return Err(EDGE_ERR_CURVED_FACE);
            };
            let Some(n2) = adjacent_normals[1] else {
                return Err(EDGE_ERR_CURVED_FACE);
            };
            let u1 = normalize(n1, NORM_EPS).ok_or(EDGE_ERR_DEGENERATE_OR_OPPOSING_NORMALS)?;
            let u2 = normalize(n2, NORM_EPS).ok_or(EDGE_ERR_DEGENERATE_OR_OPPOSING_NORMALS)?;
            let sum = [u1[0] + u2[0], u1[1] + u2[1], u1[2] + u2[2]];
            normalize(sum, OPPOSING_EPS).ok_or(EDGE_ERR_DEGENERATE_OR_OPPOSING_NORMALS)?
        }
        _ => return Err(ERR_INVALID),
    };

    let projected_dist = dot(displacement, axis);
    if !projected_dist.is_finite() {
        return Err(ERR_INVALID);
    }
    let zero_threshold = norm(scale(displacement, PROJECTION_ZERO_EPS)).max(PROJECTION_ZERO_EPS);
    if projected_dist.abs() <= zero_threshold {
        return Ok([0.0, 0.0, 0.0]);
    }
    let result = scale(axis, projected_dist);
    if !finite_vec(result) {
        return Err(ERR_INVALID);
    }
    Ok(result)
}

/// Compute the translation vector moving a planar face along its normal to a
/// parallel planar target boundary, optionally verifying exact 2D trimmed-loop
/// coverage (outer loop + hole loops) in the boundary plane.
///
/// OURS: `ToBoundary` currently supports only parallel planar boundaries whose
/// trimmed surface covers the translated face footprint. Non-planar
/// faces/boundaries, move directions parallel to the boundary plane
/// (`|u_f . u_b| <= 1e-9`), tilted/non-parallel boundaries (`|u_f x u_b| > 1e-6`),
/// out-of-reach boundaries that do not cover the translated face (triangles,
/// diamonds, holed frames, partial overlaps, distant faces), and zero-distance
/// moves (`|t| <= 1e-12`) are refused explicitly by error code.
///
/// When both `face_loops` and `boundary_loops` are non-empty, exact 2D
/// polygon-with-holes coverage is verified directly here. When both are empty,
/// the caller is responsible for verifying exact OCCT trimmed-face coverage
/// (e.g. `BRepAlgoAPI_Common` area equality) for arbitrary curved/holed faces.
/// Passing one non-empty and the other empty is rejected with `ERR_INVALID`.
pub fn move_face_to_boundary(
    face_origin: Vec3,
    face_normal: Option<Vec3>,
    face_loops: &[&[Vec3]],
    boundary_origin: Vec3,
    boundary_normal: Option<Vec3>,
    boundary_loops: &[&[Vec3]],
) -> Result<Vec3, i32> {
    if !finite_vec(face_origin) || !finite_vec(boundary_origin) {
        return Err(ERR_INVALID);
    }
    if face_loops.is_empty() != boundary_loops.is_empty() {
        return Err(ERR_INVALID);
    }
    let Some(nf_raw) = face_normal else {
        return Err(FACE_ERR_NON_PLANAR_FACE);
    };
    let Some(nb_raw) = boundary_normal else {
        return Err(FACE_ERR_NON_PLANAR_BOUNDARY);
    };
    if !finite_vec(nf_raw) || !finite_vec(nb_raw) {
        return Err(ERR_INVALID);
    }
    let nf = normalize(nf_raw, NORM_EPS).ok_or(FACE_ERR_DEGENERATE_NORMAL)?;
    let nb = normalize(nb_raw, NORM_EPS).ok_or(FACE_ERR_DEGENERATE_NORMAL)?;

    let denom = dot(nf, nb);
    if !denom.is_finite() {
        return Err(ERR_INVALID);
    }
    if denom.abs() <= PARALLEL_EPS {
        return Err(FACE_ERR_PARALLEL_BOUNDARY);
    }
    let sin_tilt = norm(cross(nf, nb));
    if !sin_tilt.is_finite() {
        return Err(ERR_INVALID);
    }
    if sin_tilt > TILT_EPS {
        return Err(FACE_ERR_TILTED_BOUNDARY);
    }

    if !face_loops.is_empty() {
        let (u_axis, v_axis) = plane_basis(nb).ok_or(ERR_INVALID)?;
        let face_2d = project_loops_3d_to_2d(face_loops, u_axis, v_axis).ok_or(ERR_INVALID)?;
        let boundary_2d =
            project_loops_3d_to_2d(boundary_loops, u_axis, v_axis).ok_or(ERR_INVALID)?;
        if !region_covers_region(&face_2d, &boundary_2d, COVERAGE_TOL) {
            return Err(FACE_ERR_BOUNDARY_OUT_OF_REACH);
        }
    }

    let delta = sub(boundary_origin, face_origin);
    let signed_dist = dot(delta, nb);
    let t = signed_dist / denom;
    if !t.is_finite() {
        return Err(ERR_INVALID);
    }
    if t.abs() <= ZERO_MOVE_EPS {
        return Err(FACE_ERR_ZERO_MOVE);
    }
    let result = scale(nf, t);
    if !finite_vec(result) {
        return Err(ERR_INVALID);
    }
    Ok(result)
}

/// Stable ABI version for solid constraint exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_solid_constraints_abi() -> u32 {
    SOLID_CONSTRAINTS_ABI_VERSION
}

/// Project a 3D displacement vector along a `MoveEdge` adjacent-face normal constraint.
///
/// Returns `0` on success (writing 3 `f64` values to `out_vec`), a positive
/// `EDGE_ERR_*` code on geometric refusal, or `-1` on invalid ABI input/overlap.
/// On any non-zero return code `out_vec` is never written.
///
/// # Safety
/// `displacement` must reference 3 readable `f64` values, `face_normals` must
/// reference `face_count * 3` readable `f64` values (or be null if `face_count == 0`),
/// `face_planar` must reference `face_count` readable `u8` values (or be null if
/// `face_count == 0`), and `out_vec` must reference 3 writable `f64` slots disjoint
/// from all input buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_move_edge_constrain_v1(
    mode: u32,
    displacement: *const f64,
    face_normals: *const f64,
    face_planar: *const u8,
    face_count: usize,
    out_vec: *mut f64,
) -> i32 {
    if face_count > MAX_ADJACENT_FACES
        || displacement.is_null()
        || out_vec.is_null()
        || !raw_span_is_valid(out_vec.cast_const(), 3)
    {
        return ERR_INVALID;
    }
    let Some(normal_len) = face_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    if ranges_overlap(displacement, 3, out_vec.cast_const(), 3)
        || ranges_overlap(face_normals, normal_len, out_vec.cast_const(), 3)
        || ranges_overlap(face_planar, face_count, out_vec.cast_const(), 3)
    {
        return ERR_INVALID;
    }
    let Some(disp_slice) = (unsafe { checked_slice(displacement, 3) }) else {
        return ERR_INVALID;
    };
    let Some(normals_slice) = (unsafe { checked_slice(face_normals, normal_len) }) else {
        return ERR_INVALID;
    };
    let Some(planar_slice) = (unsafe { checked_slice(face_planar, face_count) }) else {
        return ERR_INVALID;
    };

    let mut normals = Vec::with_capacity(face_count);
    for (i, &flag) in planar_slice.iter().enumerate() {
        if flag > 1 {
            return ERR_INVALID;
        }
        let base = i * 3;
        let vec = [
            normals_slice[base],
            normals_slice[base + 1],
            normals_slice[base + 2],
        ];
        if flag == 1 {
            normals.push(Some(vec));
        } else {
            if !finite_vec(vec) {
                return ERR_INVALID;
            }
            normals.push(None);
        }
    }

    let disp = [disp_slice[0], disp_slice[1], disp_slice[2]];
    match move_edge_constrain(mode, disp, &normals) {
        Ok(vec) => {
            unsafe {
                std::ptr::copy_nonoverlapping(vec.as_ptr(), out_vec, 3);
            }
            OK
        }
        Err(code) => code,
    }
}

unsafe fn decode_loops_ffi(
    points_ptr: *const f64,
    counts_ptr: *const usize,
    loop_count: usize,
    out_vec: *const f64,
) -> Option<Vec<Vec<Vec3>>> {
    if loop_count == 0 {
        return Some(Vec::new());
    }
    if loop_count > MAX_LOOPS || points_ptr.is_null() || counts_ptr.is_null() {
        return None;
    }
    if ranges_overlap(counts_ptr, loop_count, out_vec, 3) {
        return None;
    }
    let counts = unsafe { checked_slice(counts_ptr, loop_count) }?;
    let mut total_pts = 0usize;
    for &c in counts {
        if c < 3 {
            return None;
        }
        total_pts = total_pts.checked_add(c)?;
        if total_pts > MAX_LOOP_POINTS {
            return None;
        }
    }
    let coord_len = total_pts.checked_mul(3)?;
    if ranges_overlap(points_ptr, coord_len, out_vec, 3) {
        return None;
    }
    let coords = unsafe { checked_slice(points_ptr, coord_len) }?;
    let mut loops = Vec::with_capacity(loop_count);
    let mut offset = 0usize;
    for &c in counts {
        let mut pts = Vec::with_capacity(c);
        for _ in 0..c {
            let v = [coords[offset], coords[offset + 1], coords[offset + 2]];
            if !finite_vec(v) {
                return None;
            }
            pts.push(v);
            offset += 3;
        }
        loops.push(pts);
    }
    Some(loops)
}

/// Compute `MoveFace` `ToBoundary` displacement along the moved face's normal,
/// with optional exact 2D polygon-with-holes coverage verification.
///
/// Returns `0` on success (writing 3 `f64` values to `out_vec`), a positive
/// `FACE_ERR_*` code on geometric refusal, or `-1` on invalid ABI input/overlap.
/// On any non-zero return code `out_vec` is never written.
///
/// # Safety
/// Each of `face_origin`, `face_normal`, `boundary_origin`, and `boundary_normal`
/// must reference 3 readable `f64` values. When `face_loop_count > 0`,
/// `face_loop_counts` must reference `face_loop_count` readable `usize` values
/// and `face_loop_points` must reference `sum(face_loop_counts) * 3` readable
/// `f64` values (and likewise for `boundary_loop_*`). `out_vec` must reference
/// 3 writable `f64` slots disjoint from all input buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_move_face_to_boundary_v1(
    face_planar: u8,
    face_origin: *const f64,
    face_normal: *const f64,
    face_loop_points: *const f64,
    face_loop_counts: *const usize,
    face_loop_count: usize,
    boundary_planar: u8,
    boundary_origin: *const f64,
    boundary_normal: *const f64,
    boundary_loop_points: *const f64,
    boundary_loop_counts: *const usize,
    boundary_loop_count: usize,
    out_vec: *mut f64,
) -> i32 {
    if face_planar > 1
        || boundary_planar > 1
        || face_origin.is_null()
        || face_normal.is_null()
        || boundary_origin.is_null()
        || boundary_normal.is_null()
        || out_vec.is_null()
        || !raw_span_is_valid(out_vec.cast_const(), 3)
    {
        return ERR_INVALID;
    }
    if ranges_overlap(face_origin, 3, out_vec.cast_const(), 3)
        || ranges_overlap(face_normal, 3, out_vec.cast_const(), 3)
        || ranges_overlap(boundary_origin, 3, out_vec.cast_const(), 3)
        || ranges_overlap(boundary_normal, 3, out_vec.cast_const(), 3)
    {
        return ERR_INVALID;
    }
    let Some(fo) = (unsafe { checked_slice(face_origin, 3) }) else {
        return ERR_INVALID;
    };
    let Some(fn_raw) = (unsafe { checked_slice(face_normal, 3) }) else {
        return ERR_INVALID;
    };
    let Some(bo) = (unsafe { checked_slice(boundary_origin, 3) }) else {
        return ERR_INVALID;
    };
    let Some(bn_raw) = (unsafe { checked_slice(boundary_normal, 3) }) else {
        return ERR_INVALID;
    };
    let Some(f_loops_owned) = (unsafe {
        decode_loops_ffi(
            face_loop_points,
            face_loop_counts,
            face_loop_count,
            out_vec.cast_const(),
        )
    }) else {
        return ERR_INVALID;
    };
    let Some(b_loops_owned) = (unsafe {
        decode_loops_ffi(
            boundary_loop_points,
            boundary_loop_counts,
            boundary_loop_count,
            out_vec.cast_const(),
        )
    }) else {
        return ERR_INVALID;
    };

    let f_ori = [fo[0], fo[1], fo[2]];
    let f_norm_vec = [fn_raw[0], fn_raw[1], fn_raw[2]];
    let b_ori = [bo[0], bo[1], bo[2]];
    let b_norm_vec = [bn_raw[0], bn_raw[1], bn_raw[2]];
    if !finite_vec(f_norm_vec) || !finite_vec(b_norm_vec) {
        return ERR_INVALID;
    }

    let f_norm = (face_planar == 1).then_some(f_norm_vec);
    let b_norm = (boundary_planar == 1).then_some(b_norm_vec);
    let f_loop_refs: Vec<&[Vec3]> = f_loops_owned.iter().map(Vec::as_slice).collect();
    let b_loop_refs: Vec<&[Vec3]> = b_loops_owned.iter().map(Vec::as_slice).collect();
    match move_face_to_boundary(f_ori, f_norm, &f_loop_refs, b_ori, b_norm, &b_loop_refs) {
        Ok(vec) => {
            unsafe {
                std::ptr::copy_nonoverlapping(vec.as_ptr(), out_vec, 3);
            }
            OK
        }
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn assert_vec_close(actual: [f64; 3], expected: [f64; 3], tol: f64) {
        for i in 0..3 {
            assert!(
                (actual[i] - expected[i]).abs() <= tol,
                "coord {i}: expected {}, got {}",
                expected[i],
                actual[i]
            );
        }
    }

    fn rect_loop(x0: f64, y0: f64, x1: f64, y1: f64, z: f64) -> [Vec3; 4] {
        [[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]]
    }

    #[test]
    fn move_edge_first_second_and_average_face_normals_project_correctly() {
        let normals = [Some([0.0, -3.0, 0.0]), Some([0.0, 0.0, 5.0])];
        let disp = [2.5, 1.0, 3.0];

        let first = move_edge_constrain(EDGE_MODE_FIRST_FACE_NORMAL, disp, &normals).unwrap();
        assert_vec_close(first, [0.0, 1.0, 0.0], 1e-12);

        let second = move_edge_constrain(EDGE_MODE_SECOND_FACE_NORMAL, disp, &normals).unwrap();
        assert_vec_close(second, [0.0, 0.0, 3.0], 1e-12);

        let avg = move_edge_constrain(EDGE_MODE_AVERAGE_FACES_NORMAL, disp, &normals).unwrap();
        assert_vec_close(avg, [0.0, -1.0, 1.0], 1e-12);
    }

    #[test]
    fn move_edge_orthogonal_displacement_yields_exact_zero() {
        let normals = [Some([0.0, 0.0, 1.0]), Some([1.0, 0.0, 0.0])];
        let got =
            move_edge_constrain(EDGE_MODE_FIRST_FACE_NORMAL, [5.0, -2.0, 0.0], &normals).unwrap();
        assert_eq!(got, [0.0, 0.0, 0.0]);

        let huge = move_edge_constrain(
            EDGE_MODE_SECOND_FACE_NORMAL,
            [1.3e308, 1.3e308, 0.0],
            &normals,
        )
        .unwrap();
        assert_eq!(huge, [1.3e308, 0.0, 0.0]);
    }

    #[test]
    fn move_edge_refuses_missing_opposing_curved_and_ambiguous_faces() {
        let disp = [1.0, 2.0, 3.0];
        assert_eq!(
            move_edge_constrain(EDGE_MODE_FIRST_FACE_NORMAL, disp, &[]),
            Err(EDGE_ERR_NO_ADJACENT_FACES)
        );
        let one_face = [Some([0.0, 0.0, 1.0])];
        assert_eq!(
            move_edge_constrain(EDGE_MODE_FIRST_FACE_NORMAL, disp, &one_face),
            Ok([0.0, 0.0, 3.0])
        );
        assert_eq!(
            move_edge_constrain(EDGE_MODE_SECOND_FACE_NORMAL, disp, &one_face),
            Err(EDGE_ERR_FEWER_THAN_TWO_FACES)
        );
        assert_eq!(
            move_edge_constrain(EDGE_MODE_AVERAGE_FACES_NORMAL, disp, &one_face),
            Err(EDGE_ERR_FEWER_THAN_TWO_FACES)
        );

        let opposing = [Some([0.0, 0.0, 1.0]), Some([0.0, 0.0, -1.0])];
        assert_eq!(
            move_edge_constrain(EDGE_MODE_AVERAGE_FACES_NORMAL, disp, &opposing),
            Err(EDGE_ERR_DEGENERATE_OR_OPPOSING_NORMALS)
        );

        let degenerate = [Some([0.0, 0.0, 0.0]), Some([0.0, 0.0, 1.0])];
        assert_eq!(
            move_edge_constrain(EDGE_MODE_FIRST_FACE_NORMAL, disp, &degenerate),
            Err(EDGE_ERR_DEGENERATE_OR_OPPOSING_NORMALS)
        );

        let curved_second = [Some([0.0, 0.0, 1.0]), None];
        assert_eq!(
            move_edge_constrain(EDGE_MODE_FIRST_FACE_NORMAL, disp, &curved_second),
            Ok([0.0, 0.0, 3.0])
        );
        assert_eq!(
            move_edge_constrain(EDGE_MODE_SECOND_FACE_NORMAL, disp, &curved_second),
            Err(EDGE_ERR_CURVED_FACE)
        );
        assert_eq!(
            move_edge_constrain(EDGE_MODE_AVERAGE_FACES_NORMAL, disp, &curved_second),
            Err(EDGE_ERR_CURVED_FACE)
        );

        let three = [
            Some([1.0, 0.0, 0.0]),
            Some([0.0, 1.0, 0.0]),
            Some([0.0, 0.0, 1.0]),
        ];
        assert_eq!(
            move_edge_constrain(EDGE_MODE_FIRST_FACE_NORMAL, disp, &three),
            Err(EDGE_ERR_AMBIGUOUS_FACES)
        );
    }

    #[test]
    fn move_face_to_boundary_computes_exact_outward_and_inward_parallel_displacements() {
        let face_outer = rect_loop(0.0, 0.0, 4.0, 4.0, 3.0);
        let outward_outer = rect_loop(-1.0, -1.0, 5.0, 5.0, 7.5);
        let outward = move_face_to_boundary(
            [2.0, 2.0, 3.0],
            Some([0.0, 0.0, 1.0]),
            &[&face_outer],
            [2.0, 2.0, 7.5],
            Some([0.0, 0.0, -2.0]),
            &[&outward_outer],
        )
        .unwrap();
        assert_vec_close(outward, [0.0, 0.0, 4.5], 1e-12);

        let tall_outer = rect_loop(0.0, 0.0, 4.0, 4.0, 10.0);
        let inward_outer = rect_loop(0.0, 0.0, 4.0, 4.0, 6.0);
        let inward = move_face_to_boundary(
            [2.0, 2.0, 10.0],
            Some([0.0, 0.0, 1.0]),
            &[&tall_outer],
            [2.0, 2.0, 6.0],
            Some([0.0, 0.0, 1.0]),
            &[&inward_outer],
        )
        .unwrap();
        assert_vec_close(inward, [0.0, 0.0, -4.0], 1e-12);

        // Holed boundary whose hole lies completely outside the face footprint still covers it.
        let cover_outer = rect_loop(-1.0, -1.0, 5.0, 5.0, 8.0);
        let outside_hole = rect_loop(4.2, 4.2, 4.8, 4.8, 8.0);
        let ok_hole = move_face_to_boundary(
            [2.0, 2.0, 3.0],
            Some([0.0, 0.0, 1.0]),
            &[&face_outer],
            [2.0, 2.0, 8.0],
            Some([0.0, 0.0, 1.0]),
            &[&cover_outer, &outside_hole],
        )
        .unwrap();
        assert_vec_close(ok_hole, [0.0, 0.0, 5.0], 1e-12);
    }

    #[test]
    fn move_face_to_boundary_refuses_triangle_diamond_and_holed_frame_boundaries() {
        // 4x4x3 box top face at z = 3; all three boundaries have AABBs enclosing [0,4]x[0,4]
        // but none of them covers the translated face footprint at z = 8.
        let face_outer = rect_loop(0.0, 0.0, 4.0, 4.0, 3.0);

        // 1. Triangle (-1,-1), (5,-1), (-1,5): face corner (4,4) lies outside it.
        let triangle = [[-1.0, -1.0, 8.0], [5.0, -1.0, 8.0], [-1.0, 5.0, 8.0]];
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                &[&face_outer],
                [1.0, 1.0, 8.0],
                Some([0.0, 0.0, 1.0]),
                &[&triangle],
            ),
            Err(FACE_ERR_BOUNDARY_OUT_OF_REACH)
        );

        // 2. Diamond (2,-1.5), (5.5,2), (2,5.5), (-1.5,2): all 4 face corners lie outside it.
        let diamond = [
            [2.0, -1.5, 8.0],
            [5.5, 2.0, 8.0],
            [2.0, 5.5, 8.0],
            [-1.5, 2.0, 8.0],
        ];
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                &[&face_outer],
                [2.0, 2.0, 8.0],
                Some([0.0, 0.0, 1.0]),
                &[&diamond],
            ),
            Err(FACE_ERR_BOUNDARY_OUT_OF_REACH)
        );

        // 3. Holed frame (-1,-1)-(5,5) with hole (-0.5,-0.5)-(4.5,4.5) over the whole face.
        let frame_outer = rect_loop(-1.0, -1.0, 5.0, 5.0, 8.0);
        let big_hole = rect_loop(-0.5, -0.5, 4.5, 4.5, 8.0);
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                &[&face_outer],
                [2.0, 2.0, 8.0],
                Some([0.0, 0.0, 1.0]),
                &[&frame_outer, &big_hole],
            ),
            Err(FACE_ERR_BOUNDARY_OUT_OF_REACH)
        );

        // 4. Small central hole (1,1)-(3,3) inside face (all 4 face corners lie on frame).
        let small_hole = rect_loop(1.0, 1.0, 3.0, 3.0, 8.0);
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                &[&face_outer],
                [2.0, 2.0, 8.0],
                Some([0.0, 0.0, 1.0]),
                &[&frame_outer, &small_hole],
            ),
            Err(FACE_ERR_BOUNDARY_OUT_OF_REACH)
        );

        // 5. Exact coincident hole (0,0)-(4,4) matching face boundary.
        let exact_hole = rect_loop(0.0, 0.0, 4.0, 4.0, 8.0);
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                &[&face_outer],
                [2.0, 2.0, 8.0],
                Some([0.0, 0.0, 1.0]),
                &[&frame_outer, &exact_hole],
            ),
            Err(FACE_ERR_BOUNDARY_OUT_OF_REACH)
        );

        // 6. Inscribed diamond hole (2,0)-(4,2)-(2,4)-(0,2) touching only face edge midpoints.
        let inscribed_hole = [
            [2.0, 0.0, 8.0],
            [4.0, 2.0, 8.0],
            [2.0, 4.0, 8.0],
            [0.0, 2.0, 8.0],
        ];
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                &[&face_outer],
                [2.0, 2.0, 8.0],
                Some([0.0, 0.0, 1.0]),
                &[&frame_outer, &inscribed_hole],
            ),
            Err(FACE_ERR_BOUNDARY_OUT_OF_REACH)
        );

        // 7. Concave C-shape whose notch intrudes into the face even though all 4 corners are inside.
        let c_shape = [
            [-1.0, -1.0, 8.0],
            [5.0, -1.0, 8.0],
            [5.0, 1.5, 8.0],
            [2.0, 1.5, 8.0],
            [2.0, 2.5, 8.0],
            [5.0, 2.5, 8.0],
            [5.0, 5.0, 8.0],
            [-1.0, 5.0, 8.0],
        ];
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                &[&face_outer],
                [2.0, 2.0, 8.0],
                Some([0.0, 0.0, 1.0]),
                &[&c_shape],
            ),
            Err(FACE_ERR_BOUNDARY_OUT_OF_REACH)
        );
    }

    #[test]
    fn move_face_to_boundary_refuses_tilted_distant_partial_non_planar_parallel_and_zero() {
        let face_outer = rect_loop(0.0, 0.0, 4.0, 4.0, 3.0);
        let cover_outer = rect_loop(-1.0, -1.0, 5.0, 5.0, 8.0);

        // 30-degree tilted plane through (2, 2, 6): refused explicitly as tilted.
        let tilt_rad = 30.0_f64.to_radians();
        let tilted_normal = [0.0, -tilt_rad.sin(), tilt_rad.cos()];
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                &[&face_outer],
                [2.0, 2.0, 6.0],
                Some(tilted_normal),
                &[&cover_outer],
            ),
            Err(FACE_ERR_TILTED_BOUNDARY)
        );

        // Distant small planar surface at (100..104, 100..104, 8): refused as out of reach.
        let distant_outer = rect_loop(100.0, 100.0, 104.0, 104.0, 8.0);
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                &[&face_outer],
                [102.0, 102.0, 8.0],
                Some([0.0, 0.0, 1.0]),
                &[&distant_outer],
            ),
            Err(FACE_ERR_BOUNDARY_OUT_OF_REACH)
        );

        // Partially overlapping parallel boundary at (2..6, 0..4, 8): does not cover face.
        let partial_outer = rect_loop(2.0, 0.0, 6.0, 4.0, 8.0);
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                &[&face_outer],
                [4.0, 2.0, 8.0],
                Some([0.0, 0.0, 1.0]),
                &[&partial_outer],
            ),
            Err(FACE_ERR_BOUNDARY_OUT_OF_REACH)
        );

        assert_eq!(
            move_face_to_boundary(
                [0.0, 0.0, 0.0],
                None,
                &[],
                [0.0, 0.0, 5.0],
                Some([0.0, 0.0, 1.0]),
                &[],
            ),
            Err(FACE_ERR_NON_PLANAR_FACE)
        );
        assert_eq!(
            move_face_to_boundary(
                [0.0, 0.0, 0.0],
                Some([0.0, 0.0, 1.0]),
                &[],
                [0.0, 0.0, 5.0],
                None,
                &[],
            ),
            Err(FACE_ERR_NON_PLANAR_BOUNDARY)
        );
        assert_eq!(
            move_face_to_boundary(
                [0.0, 0.0, 0.0],
                Some([0.0, 0.0, 1.0]),
                &[],
                [5.0, 0.0, 0.0],
                Some([1.0, 0.0, 0.0]),
                &[],
            ),
            Err(FACE_ERR_PARALLEL_BOUNDARY)
        );
        let coplanar_outer = rect_loop(0.0, 0.0, 4.0, 4.0, 3.0);
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                &[&face_outer],
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                &[&coplanar_outer],
            ),
            Err(FACE_ERR_ZERO_MOVE)
        );
        assert_eq!(
            move_face_to_boundary(
                [0.0, 0.0, 0.0],
                Some([0.0, 0.0, 0.0]),
                &[],
                [0.0, 0.0, 5.0],
                Some([0.0, 0.0, 1.0]),
                &[],
            ),
            Err(FACE_ERR_DEGENERATE_NORMAL)
        );
        // Mismatched empty vs non-empty loops is rejected as invalid input.
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                &[&face_outer],
                [2.0, 2.0, 8.0],
                Some([0.0, 0.0, 1.0]),
                &[],
            ),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn ffi_edge_constrain_handles_maybe_uninit_errors_and_overlaps() {
        assert_eq!(narwhal_pure_core_solid_constraints_abi(), 1);
        let disp = [1.0, 2.0, 3.0];
        let normals = [0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let planar = [1u8, 1u8];

        let mut uninit_out = MaybeUninit::<[f64; 3]>::uninit();
        let rc_err = unsafe {
            narwhal_pure_core_move_edge_constrain_v1(
                EDGE_MODE_SECOND_FACE_NORMAL,
                disp.as_ptr(),
                normals.as_ptr(),
                planar.as_ptr(),
                1,
                uninit_out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_err, EDGE_ERR_FEWER_THAN_TWO_FACES);

        let rc_ok = unsafe {
            narwhal_pure_core_move_edge_constrain_v1(
                EDGE_MODE_AVERAGE_FACES_NORMAL,
                disp.as_ptr(),
                normals.as_ptr(),
                planar.as_ptr(),
                2,
                uninit_out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_ok, OK);
        let initialized = unsafe { uninit_out.assume_init() };
        assert_vec_close(initialized, [0.0, 2.5, 2.5], 1e-12);

        let mut aliased = [1.0, 2.0, 3.0];
        let rc_overlap = unsafe {
            narwhal_pure_core_move_edge_constrain_v1(
                EDGE_MODE_FIRST_FACE_NORMAL,
                aliased.as_ptr(),
                normals.as_ptr(),
                planar.as_ptr(),
                2,
                aliased.as_mut_ptr(),
            )
        };
        assert_eq!(rc_overlap, ERR_INVALID);
        assert_eq!(aliased, [1.0, 2.0, 3.0]);

        let bad_planar = [1u8, 2u8];
        let mut sentinel = [42.0_f64; 3];
        let rc_bad_flag = unsafe {
            narwhal_pure_core_move_edge_constrain_v1(
                EDGE_MODE_FIRST_FACE_NORMAL,
                disp.as_ptr(),
                normals.as_ptr(),
                bad_planar.as_ptr(),
                2,
                sentinel.as_mut_ptr(),
            )
        };
        assert_eq!(rc_bad_flag, ERR_INVALID);
        assert_eq!(sentinel, [42.0, 42.0, 42.0]);
    }

    #[test]
    fn ffi_face_to_boundary_handles_maybe_uninit_errors_loops_and_overlaps() {
        let fo = [2.0, 2.0, 3.0];
        let fn_v = [0.0, 0.0, 1.0];
        let bo = [2.0, 2.0, 8.0];
        let bn_v = [0.0, 0.0, 1.0];

        let face_pts = [0.0, 0.0, 3.0, 4.0, 0.0, 3.0, 4.0, 4.0, 3.0, 0.0, 4.0, 3.0];
        let face_counts = [4usize];
        let cover_pts = [
            -1.0, -1.0, 8.0, 5.0, -1.0, 8.0, 5.0, 5.0, 8.0, -1.0, 5.0, 8.0,
        ];
        let cover_counts = [4usize];
        let tri_pts = [-1.0, -1.0, 8.0, 5.0, -1.0, 8.0, -1.0, 5.0, 8.0];
        let tri_counts = [3usize];

        let mut uninit_out = MaybeUninit::<[f64; 3]>::uninit();
        let rc_parallel = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                fo.as_ptr(),
                fn_v.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                1,
                bo.as_ptr(),
                [1.0, 0.0, 0.0].as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                uninit_out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_parallel, FACE_ERR_PARALLEL_BOUNDARY);

        let rc_tilted = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                fo.as_ptr(),
                fn_v.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                1,
                bo.as_ptr(),
                [0.0, -0.5, 0.866_025_403_784_438_6].as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                uninit_out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_tilted, FACE_ERR_TILTED_BOUNDARY);

        let rc_tri = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                fo.as_ptr(),
                fn_v.as_ptr(),
                face_pts.as_ptr(),
                face_counts.as_ptr(),
                1,
                1,
                bo.as_ptr(),
                bn_v.as_ptr(),
                tri_pts.as_ptr(),
                tri_counts.as_ptr(),
                1,
                uninit_out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_tri, FACE_ERR_BOUNDARY_OUT_OF_REACH);

        let rc_ok = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                fo.as_ptr(),
                fn_v.as_ptr(),
                face_pts.as_ptr(),
                face_counts.as_ptr(),
                1,
                1,
                bo.as_ptr(),
                bn_v.as_ptr(),
                cover_pts.as_ptr(),
                cover_counts.as_ptr(),
                1,
                uninit_out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_ok, OK);
        let initialized = unsafe { uninit_out.assume_init() };
        assert_vec_close(initialized, [0.0, 0.0, 5.0], 1e-12);

        let mut aliased = [2.0, 2.0, 8.0];
        let rc_overlap = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                fo.as_ptr(),
                fn_v.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                1,
                aliased.as_ptr(),
                bn_v.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                aliased.as_mut_ptr(),
            )
        };
        assert_eq!(rc_overlap, ERR_INVALID);
        assert_eq!(aliased, [2.0, 2.0, 8.0]);

        let mut nan_sentinel = [99.0_f64; 3];
        let rc_nan = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                [f64::NAN, 0.0, 0.0].as_ptr(),
                fn_v.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                1,
                bo.as_ptr(),
                bn_v.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                nan_sentinel.as_mut_ptr(),
            )
        };
        assert_eq!(rc_nan, ERR_INVALID);
        assert_eq!(nan_sentinel, [99.0, 99.0, 99.0]);
    }
}
