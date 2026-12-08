//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure-math constraint projection and boundary displacement for `MoveEdge`
//! (`DirectionConstraint`) and `MoveFace` (`ToBoundary`).
//!
//! All geometry handles and topology traversal remain in OCCT/Python; this
//! module performs deterministic unit-normal validation, projection, and
//! ray-plane boundary displacement across a stateless C ABI over caller-owned
//! buffers.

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

const NORM_EPS: f64 = 1.0e-12;
const OPPOSING_EPS: f64 = 1.0e-9;
const PARALLEL_EPS: f64 = 1.0e-9;
/// OURS: Maximum `|u_f x u_b|` (sine of angle) accepted as a parallel boundary plane.
const TILT_EPS: f64 = 1.0e-6;
/// OURS: Tolerance on projected 2D footprint coverage in the boundary plane.
const REACH_TOL: f64 = 1.0e-6;
const ZERO_MOVE_EPS: f64 = 1.0e-12;
const PROJECTION_ZERO_EPS: f64 = 1.0e-14;

type Vec3 = [f64; 3];
type BBox3 = [f64; 6];

fn finite_vec(v: Vec3) -> bool {
    v.iter().all(|c| c.is_finite())
}

fn valid_bbox(b: BBox3) -> bool {
    b.iter().all(|c| c.is_finite()) && b[0] <= b[3] && b[1] <= b[4] && b[2] <= b[5]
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

fn project_bbox_uv(bbox: BBox3, u: Vec3, v: Vec3) -> Option<(f64, f64, f64, f64)> {
    let xs = [bbox[0], bbox[3]];
    let ys = [bbox[1], bbox[4]];
    let zs = [bbox[2], bbox[5]];
    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut v_min = f64::INFINITY;
    let mut v_max = f64::NEG_INFINITY;
    for &x in &xs {
        for &y in &ys {
            for &z in &zs {
                let p = [x, y, z];
                let pu = dot(p, u);
                let pv = dot(p, v);
                if !pu.is_finite() || !pv.is_finite() {
                    return None;
                }
                u_min = u_min.min(pu);
                u_max = u_max.max(pu);
                v_min = v_min.min(pv);
                v_max = v_max.max(pv);
            }
        }
    }
    Some((u_min, u_max, v_min, v_max))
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
/// parallel planar target boundary whose trimmed surface covers the translated
/// face footprint.
///
/// OURS: `ToBoundary` currently supports only parallel planar boundaries whose
/// projected 2D bounding footprint covers the moved face's projected footprint.
/// Non-planar faces/boundaries, move directions parallel to the boundary plane
/// (`|u_f . u_b| <= 1e-9`), tilted/non-parallel boundaries (`|u_f x u_b| > 1e-6`),
/// out-of-reach boundaries whose footprint does not cover the translated face,
/// and zero-distance moves (`|t| <= 1e-12`) are refused explicitly by error code.
pub fn move_face_to_boundary(
    face_origin: Vec3,
    face_normal: Option<Vec3>,
    face_bbox: BBox3,
    boundary_origin: Vec3,
    boundary_normal: Option<Vec3>,
    boundary_bbox: BBox3,
) -> Result<Vec3, i32> {
    if !finite_vec(face_origin)
        || !finite_vec(boundary_origin)
        || !valid_bbox(face_bbox)
        || !valid_bbox(boundary_bbox)
    {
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

    let (u_axis, v_axis) = plane_basis(nb).ok_or(ERR_INVALID)?;
    let (fu_min, fu_max, fv_min, fv_max) =
        project_bbox_uv(face_bbox, u_axis, v_axis).ok_or(ERR_INVALID)?;
    let (bu_min, bu_max, bv_min, bv_max) =
        project_bbox_uv(boundary_bbox, u_axis, v_axis).ok_or(ERR_INVALID)?;
    if bu_min > fu_min + REACH_TOL
        || bu_max < fu_max - REACH_TOL
        || bv_min > fv_min + REACH_TOL
        || bv_max < fv_max - REACH_TOL
    {
        return Err(FACE_ERR_BOUNDARY_OUT_OF_REACH);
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

/// Compute `MoveFace` `ToBoundary` displacement along the moved face's normal.
///
/// Returns `0` on success (writing 3 `f64` values to `out_vec`), a positive
/// `FACE_ERR_*` code on geometric refusal, or `-1` on invalid ABI input/overlap.
/// On any non-zero return code `out_vec` is never written.
///
/// # Safety
/// Each of `face_origin`, `face_normal`, `boundary_origin`, and `boundary_normal`
/// must reference 3 readable `f64` values, each of `face_bbox` and `boundary_bbox`
/// must reference 6 readable `f64` values (`[xmin, ymin, zmin, xmax, ymax, zmax]`),
/// and `out_vec` must reference 3 writable `f64` slots disjoint from all six input spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_move_face_to_boundary_v1(
    face_planar: u8,
    face_origin: *const f64,
    face_normal: *const f64,
    face_bbox: *const f64,
    boundary_planar: u8,
    boundary_origin: *const f64,
    boundary_normal: *const f64,
    boundary_bbox: *const f64,
    out_vec: *mut f64,
) -> i32 {
    if face_planar > 1
        || boundary_planar > 1
        || face_origin.is_null()
        || face_normal.is_null()
        || face_bbox.is_null()
        || boundary_origin.is_null()
        || boundary_normal.is_null()
        || boundary_bbox.is_null()
        || out_vec.is_null()
        || !raw_span_is_valid(out_vec.cast_const(), 3)
    {
        return ERR_INVALID;
    }
    if ranges_overlap(face_origin, 3, out_vec.cast_const(), 3)
        || ranges_overlap(face_normal, 3, out_vec.cast_const(), 3)
        || ranges_overlap(face_bbox, 6, out_vec.cast_const(), 3)
        || ranges_overlap(boundary_origin, 3, out_vec.cast_const(), 3)
        || ranges_overlap(boundary_normal, 3, out_vec.cast_const(), 3)
        || ranges_overlap(boundary_bbox, 6, out_vec.cast_const(), 3)
    {
        return ERR_INVALID;
    }
    let Some(fo) = (unsafe { checked_slice(face_origin, 3) }) else {
        return ERR_INVALID;
    };
    let Some(fn_raw) = (unsafe { checked_slice(face_normal, 3) }) else {
        return ERR_INVALID;
    };
    let Some(fb) = (unsafe { checked_slice(face_bbox, 6) }) else {
        return ERR_INVALID;
    };
    let Some(bo) = (unsafe { checked_slice(boundary_origin, 3) }) else {
        return ERR_INVALID;
    };
    let Some(bn_raw) = (unsafe { checked_slice(boundary_normal, 3) }) else {
        return ERR_INVALID;
    };
    let Some(bb) = (unsafe { checked_slice(boundary_bbox, 6) }) else {
        return ERR_INVALID;
    };

    let f_ori = [fo[0], fo[1], fo[2]];
    let f_norm_vec = [fn_raw[0], fn_raw[1], fn_raw[2]];
    let f_box = [fb[0], fb[1], fb[2], fb[3], fb[4], fb[5]];
    let b_ori = [bo[0], bo[1], bo[2]];
    let b_norm_vec = [bn_raw[0], bn_raw[1], bn_raw[2]];
    let b_box = [bb[0], bb[1], bb[2], bb[3], bb[4], bb[5]];
    if !finite_vec(f_norm_vec) || !finite_vec(b_norm_vec) {
        return ERR_INVALID;
    }

    let f_norm = (face_planar == 1).then_some(f_norm_vec);
    let b_norm = (boundary_planar == 1).then_some(b_norm_vec);
    match move_face_to_boundary(f_ori, f_norm, f_box, b_ori, b_norm, b_box) {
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

    #[test]
    fn move_edge_first_second_and_average_face_normals_project_correctly() {
        let normals = [Some([0.0, -3.0, 0.0]), Some([0.0, 0.0, 5.0])];
        let disp = [2.5, 1.0, 3.0];

        let first = move_edge_constrain(EDGE_MODE_FIRST_FACE_NORMAL, disp, &normals).unwrap();
        assert_vec_close(first, [0.0, 1.0, 0.0], 1e-12);

        let second = move_edge_constrain(EDGE_MODE_SECOND_FACE_NORMAL, disp, &normals).unwrap();
        assert_vec_close(second, [0.0, 0.0, 3.0], 1e-12);

        // u1 = (0, -1, 0), u2 = (0, 0, 1), axis = (0, -1/sqrt(2), 1/sqrt(2))
        // dot((2.5, 1, 3), axis) = 2 / sqrt(2) -> projection = (0, -1, 1)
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
        let face_box = [0.0, 0.0, 3.0, 4.0, 4.0, 3.0];
        let outward_box = [-1.0, -1.0, 7.5, 5.0, 5.0, 7.5];
        let outward = move_face_to_boundary(
            [2.0, 2.0, 3.0],
            Some([0.0, 0.0, 1.0]),
            face_box,
            [2.0, 2.0, 7.5],
            Some([0.0, 0.0, -2.0]),
            outward_box,
        )
        .unwrap();
        assert_vec_close(outward, [0.0, 0.0, 4.5], 1e-12);

        let tall_face_box = [0.0, 0.0, 10.0, 4.0, 4.0, 10.0];
        let inward_box = [0.0, 0.0, 6.0, 4.0, 4.0, 6.0];
        let inward = move_face_to_boundary(
            [2.0, 2.0, 10.0],
            Some([0.0, 0.0, 1.0]),
            tall_face_box,
            [2.0, 2.0, 6.0],
            Some([0.0, 0.0, 1.0]),
            inward_box,
        )
        .unwrap();
        assert_vec_close(inward, [0.0, 0.0, -4.0], 1e-12);
    }

    #[test]
    fn move_face_to_boundary_refuses_tilted_distant_partial_non_planar_parallel_and_zero() {
        let face_box = [0.0, 0.0, 3.0, 4.0, 4.0, 3.0];
        let cover_box = [-1.0, -1.0, 8.0, 5.0, 5.0, 8.0];

        // 30-degree tilted plane through (2, 2, 6): refused explicitly as tilted.
        let tilt_rad = 30.0_f64.to_radians();
        let tilted_normal = [0.0, -tilt_rad.sin(), tilt_rad.cos()];
        let tilted_box = [-1.0, -1.0, 4.0, 5.0, 5.0, 8.0];
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                face_box,
                [2.0, 2.0, 6.0],
                Some(tilted_normal),
                tilted_box,
            ),
            Err(FACE_ERR_TILTED_BOUNDARY)
        );

        // Distant small planar surface at (100..104, 100..104, 8): refused as out of reach.
        let distant_box = [100.0, 100.0, 8.0, 104.0, 104.0, 8.0];
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                face_box,
                [102.0, 102.0, 8.0],
                Some([0.0, 0.0, 1.0]),
                distant_box,
            ),
            Err(FACE_ERR_BOUNDARY_OUT_OF_REACH)
        );

        // Partially overlapping parallel boundary at (2..6, 0..4, 8): does not cover face.
        let partial_box = [2.0, 0.0, 8.0, 6.0, 4.0, 8.0];
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                face_box,
                [4.0, 2.0, 8.0],
                Some([0.0, 0.0, 1.0]),
                partial_box,
            ),
            Err(FACE_ERR_BOUNDARY_OUT_OF_REACH)
        );

        assert_eq!(
            move_face_to_boundary(
                [0.0, 0.0, 0.0],
                None,
                face_box,
                [0.0, 0.0, 5.0],
                Some([0.0, 0.0, 1.0]),
                cover_box,
            ),
            Err(FACE_ERR_NON_PLANAR_FACE)
        );
        assert_eq!(
            move_face_to_boundary(
                [0.0, 0.0, 0.0],
                Some([0.0, 0.0, 1.0]),
                face_box,
                [0.0, 0.0, 5.0],
                None,
                cover_box,
            ),
            Err(FACE_ERR_NON_PLANAR_BOUNDARY)
        );
        assert_eq!(
            move_face_to_boundary(
                [0.0, 0.0, 0.0],
                Some([0.0, 0.0, 1.0]),
                face_box,
                [5.0, 0.0, 0.0],
                Some([1.0, 0.0, 0.0]),
                [5.0, 0.0, 0.0, 5.0, 4.0, 4.0],
            ),
            Err(FACE_ERR_PARALLEL_BOUNDARY)
        );
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                face_box,
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                [0.0, 0.0, 3.0, 4.0, 4.0, 3.0],
            ),
            Err(FACE_ERR_ZERO_MOVE)
        );
        assert_eq!(
            move_face_to_boundary(
                [0.0, 0.0, 0.0],
                Some([0.0, 0.0, 0.0]),
                face_box,
                [0.0, 0.0, 5.0],
                Some([0.0, 0.0, 1.0]),
                cover_box,
            ),
            Err(FACE_ERR_DEGENERATE_NORMAL)
        );
        // Inverted bbox (min > max) is rejected as invalid input.
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                [4.0, 0.0, 3.0, 0.0, 4.0, 3.0],
                [2.0, 2.0, 8.0],
                Some([0.0, 0.0, 1.0]),
                cover_box,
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

        // Overlapping input/output buffer is rejected before reading or writing.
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

        // Null pointer or invalid planar flag is rejected.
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
    fn ffi_face_to_boundary_handles_maybe_uninit_errors_and_overlaps() {
        let fo = [2.0, 2.0, 3.0];
        let fn_v = [0.0, 0.0, 1.0];
        let fb = [0.0, 0.0, 3.0, 4.0, 4.0, 3.0];
        let bo = [2.0, 2.0, 8.0];
        let bn_v = [0.0, 0.0, 1.0];
        let bb = [-1.0, -1.0, 8.0, 5.0, 5.0, 8.0];
        let distant_bb = [100.0, 100.0, 8.0, 104.0, 104.0, 8.0];

        let mut uninit_out = MaybeUninit::<[f64; 3]>::uninit();
        let rc_parallel = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                fo.as_ptr(),
                fn_v.as_ptr(),
                fb.as_ptr(),
                1,
                bo.as_ptr(),
                [1.0, 0.0, 0.0].as_ptr(),
                bb.as_ptr(),
                uninit_out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_parallel, FACE_ERR_PARALLEL_BOUNDARY);

        let rc_tilted = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                fo.as_ptr(),
                fn_v.as_ptr(),
                fb.as_ptr(),
                1,
                bo.as_ptr(),
                [0.0, -0.5, 0.866_025_403_784_438_6].as_ptr(),
                bb.as_ptr(),
                uninit_out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_tilted, FACE_ERR_TILTED_BOUNDARY);

        let rc_distant = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                fo.as_ptr(),
                fn_v.as_ptr(),
                fb.as_ptr(),
                1,
                [102.0, 102.0, 8.0].as_ptr(),
                bn_v.as_ptr(),
                distant_bb.as_ptr(),
                uninit_out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_distant, FACE_ERR_BOUNDARY_OUT_OF_REACH);

        let rc_ok = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                fo.as_ptr(),
                fn_v.as_ptr(),
                fb.as_ptr(),
                1,
                bo.as_ptr(),
                bn_v.as_ptr(),
                bb.as_ptr(),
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
                fb.as_ptr(),
                1,
                aliased.as_ptr(),
                bn_v.as_ptr(),
                bb.as_ptr(),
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
                fb.as_ptr(),
                1,
                bo.as_ptr(),
                bn_v.as_ptr(),
                bb.as_ptr(),
                nan_sentinel.as_mut_ptr(),
            )
        };
        assert_eq!(rc_nan, ERR_INVALID);
        assert_eq!(nan_sentinel, [99.0, 99.0, 99.0]);
    }
}
