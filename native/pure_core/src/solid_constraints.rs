//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure-math constraint projection and parallel-plane boundary displacement
//! for `MoveEdge` (`DirectionConstraint`) and `MoveFace` (`ToBoundary`).
//!
//! All geometry handles, topology traversal, and exact trimmed-boundary
//! coverage remain in OCCT/Python; this module performs deterministic
//! unit-normal validation, projection, and ray-plane boundary displacement
//! across a stateless C ABI over caller-owned buffers.
use crate::detmath::DetMath;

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

/// OURS: Conservative bound on adjacent faces per edge passed across the ABI.
pub const MAX_ADJACENT_FACES: usize = 16;

const NORM_EPS: f64 = 1.0e-12;
const OPPOSING_EPS: f64 = 1.0e-9;
const PARALLEL_EPS: f64 = 1.0e-9;
/// OURS: Maximum `|u_f x u_b|` (sine of angle) accepted as a parallel boundary plane.
const TILT_EPS: f64 = 1.0e-6;
const ZERO_MOVE_EPS: f64 = 1.0e-12;
const PROJECTION_ZERO_EPS: f64 = 1.0e-14;

type Vec3 = [f64; 3];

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
    v[0].dhypot(v[1]).dhypot(v[2])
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
/// parallel planar target boundary.
///
/// OURS: `ToBoundary` currently supports only parallel planar boundaries.
/// Non-planar faces/boundaries, move directions parallel to the boundary plane
/// (`|u_f . u_b| <= 1e-9`), tilted/non-parallel boundaries (`|u_f x u_b| > 1e-6`),
/// and zero-distance moves (`|t| <= 1e-12`) are refused explicitly by error code.
/// Exact trimmed-boundary coverage of the translated face footprint is verified
/// by the caller via OCCT (`occt_backend.face_covers_translated_face`).
pub fn move_face_to_boundary(
    face_origin: Vec3,
    face_normal: Option<Vec3>,
    boundary_origin: Vec3,
    boundary_normal: Option<Vec3>,
) -> Result<Vec3, i32> {
    if !finite_vec(face_origin) || !finite_vec(boundary_origin) {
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
/// must reference 3 readable `f64` values, and `out_vec` must reference 3
/// writable `f64` slots disjoint from all input buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_move_face_to_boundary_v1(
    face_planar: u8,
    face_origin: *const f64,
    face_normal: *const f64,
    boundary_planar: u8,
    boundary_origin: *const f64,
    boundary_normal: *const f64,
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

    let f_ori = [fo[0], fo[1], fo[2]];
    let f_norm_vec = [fn_raw[0], fn_raw[1], fn_raw[2]];
    let b_ori = [bo[0], bo[1], bo[2]];
    let b_norm_vec = [bn_raw[0], bn_raw[1], bn_raw[2]];
    if !finite_vec(f_norm_vec) || !finite_vec(b_norm_vec) {
        return ERR_INVALID;
    }

    let f_norm = (face_planar == 1).then_some(f_norm_vec);
    let b_norm = (boundary_planar == 1).then_some(b_norm_vec);
    match move_face_to_boundary(f_ori, f_norm, b_ori, b_norm) {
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

        let avg = move_edge_constrain(EDGE_MODE_AVERAGE_FACES_NORMAL, disp, &normals).unwrap();
        assert_vec_close(avg, [0.0, -1.0, 1.0], 1e-12);
    }

    // Ported from spike/test_move_face_edge_constraints.py: a seeded sweep of
    // tilted normals for all three modes, checked against the independent
    // definition axis * (disp . axis), plus the NaN boundary ABI refusal.
    #[test]
    fn move_edge_modes_match_independent_projection_sweep() {
        fn unit(v: [f64; 3]) -> [f64; 3] {
            let m = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            [v[0] / m, v[1] / m, v[2] / m]
        }
        let mut seed = 20_261_208_u64;
        let mut next = |lo: f64, hi: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            lo + (hi - lo) * ((seed >> 11) as f64 / (1u64 << 53) as f64)
        };
        let mut cases = vec![([2.0, -3.0, 4.0], [0.0, -2.0, 0.0], [0.0, 0.0, 3.0])];
        for _ in 0..25 {
            let n1 = [next(-5.0, 5.0), next(-5.0, 5.0), next(0.5, 5.0)];
            let n2 = [next(-5.0, 5.0), next(-5.0, 5.0), next(0.5, 5.0)];
            let d = [next(-10.0, 10.0), next(-10.0, 10.0), next(-10.0, 10.0)];
            cases.push((d, n1, n2));
        }
        for (disp, n1, n2) in cases {
            let (u1, u2) = (unit(n1), unit(n2));
            let avg = unit([u1[0] + u2[0], u1[1] + u2[1], u1[2] + u2[2]]);
            for (mode, axis) in [
                (EDGE_MODE_FIRST_FACE_NORMAL, u1),
                (EDGE_MODE_SECOND_FACE_NORMAL, u2),
                (EDGE_MODE_AVERAGE_FACES_NORMAL, avg),
            ] {
                let t = disp[0] * axis[0] + disp[1] * axis[1] + disp[2] * axis[2];
                let want = [axis[0] * t, axis[1] * t, axis[2] * t];
                let got = move_edge_constrain(mode, disp, &[Some(n1), Some(n2)]).unwrap();
                assert_vec_close(got, want, 1e-12);
            }
        }
        // FirstFaceNormal ignores a curved second face.
        let got = move_edge_constrain(
            EDGE_MODE_FIRST_FACE_NORMAL,
            [1.0, 2.0, 3.0],
            &[Some([0.0, 0.0, 1.0]), None],
        )
        .unwrap();
        assert_vec_close(got, [0.0, 0.0, 3.0], 1e-12);

        let fo = [2.0, 2.0, 3.0];
        let n = [0.0, 0.0, 1.0];
        let bo = [0.0, 0.0, f64::NAN];
        let mut out = [7.0; 3];
        let rc = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                fo.as_ptr(),
                n.as_ptr(),
                1,
                bo.as_ptr(),
                n.as_ptr(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_INVALID);
        assert_eq!(out, [7.0; 3]);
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
        let outward = move_face_to_boundary(
            [2.0, 2.0, 3.0],
            Some([0.0, 0.0, 1.0]),
            [2.0, 2.0, 7.5],
            Some([0.0, 0.0, -2.0]),
        )
        .unwrap();
        assert_vec_close(outward, [0.0, 0.0, 4.5], 1e-12);

        let inward = move_face_to_boundary(
            [2.0, 2.0, 10.0],
            Some([0.0, 0.0, 1.0]),
            [2.0, 2.0, 6.0],
            Some([0.0, 0.0, 1.0]),
        )
        .unwrap();
        assert_vec_close(inward, [0.0, 0.0, -4.0], 1e-12);

        let along_x = move_face_to_boundary(
            [3.0, 2.0, 2.0],
            Some([1.0, 0.0, 0.0]),
            [8.5, 2.0, 2.0],
            Some([-1.0, 0.0, 0.0]),
        )
        .unwrap();
        assert_vec_close(along_x, [5.5, 0.0, 0.0], 1e-12);
    }

    #[test]
    fn move_face_to_boundary_refuses_tilted_non_planar_parallel_and_zero() {
        // 30-degree tilted plane through (2, 2, 6): refused explicitly as tilted.
        let tilt_rad = 30.0_f64.to_radians();
        let tilted_normal = [0.0, -tilt_rad.dsin(), tilt_rad.dcos()];
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                [2.0, 2.0, 6.0],
                Some(tilted_normal),
            ),
            Err(FACE_ERR_TILTED_BOUNDARY)
        );

        assert_eq!(
            move_face_to_boundary(
                [0.0, 0.0, 0.0],
                None,
                [0.0, 0.0, 5.0],
                Some([0.0, 0.0, 1.0]),
            ),
            Err(FACE_ERR_NON_PLANAR_FACE)
        );
        assert_eq!(
            move_face_to_boundary(
                [0.0, 0.0, 0.0],
                Some([0.0, 0.0, 1.0]),
                [0.0, 0.0, 5.0],
                None,
            ),
            Err(FACE_ERR_NON_PLANAR_BOUNDARY)
        );
        assert_eq!(
            move_face_to_boundary(
                [0.0, 0.0, 0.0],
                Some([0.0, 0.0, 1.0]),
                [5.0, 0.0, 0.0],
                Some([1.0, 0.0, 0.0]),
            ),
            Err(FACE_ERR_PARALLEL_BOUNDARY)
        );
        assert_eq!(
            move_face_to_boundary(
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
                [2.0, 2.0, 3.0],
                Some([0.0, 0.0, 1.0]),
            ),
            Err(FACE_ERR_ZERO_MOVE)
        );
        assert_eq!(
            move_face_to_boundary(
                [0.0, 0.0, 0.0],
                Some([0.0, 0.0, 0.0]),
                [0.0, 0.0, 5.0],
                Some([0.0, 0.0, 1.0]),
            ),
            Err(FACE_ERR_DEGENERATE_NORMAL)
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
    fn ffi_face_to_boundary_handles_maybe_uninit_errors_and_overlaps() {
        let fo = [2.0, 2.0, 3.0];
        let fn_v = [0.0, 0.0, 1.0];
        let bo = [2.0, 2.0, 8.0];
        let bn_v = [0.0, 0.0, 1.0];

        let mut uninit_out = MaybeUninit::<[f64; 3]>::uninit();
        let rc_parallel = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                fo.as_ptr(),
                fn_v.as_ptr(),
                1,
                bo.as_ptr(),
                [1.0, 0.0, 0.0].as_ptr(),
                uninit_out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_parallel, FACE_ERR_PARALLEL_BOUNDARY);

        let rc_tilted = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                fo.as_ptr(),
                fn_v.as_ptr(),
                1,
                bo.as_ptr(),
                [0.0, -0.5, 0.866_025_403_784_438_6].as_ptr(),
                uninit_out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_tilted, FACE_ERR_TILTED_BOUNDARY);

        let rc_ok = unsafe {
            narwhal_pure_core_move_face_to_boundary_v1(
                1,
                fo.as_ptr(),
                fn_v.as_ptr(),
                1,
                bo.as_ptr(),
                bn_v.as_ptr(),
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
                1,
                aliased.as_ptr(),
                bn_v.as_ptr(),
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
                1,
                bo.as_ptr(),
                bn_v.as_ptr(),
                nan_sentinel.as_mut_ptr(),
            )
        };
        assert_eq!(rc_nan, ERR_INVALID);
        assert_eq!(nan_sentinel, [99.0, 99.0, 99.0]);
    }
}
