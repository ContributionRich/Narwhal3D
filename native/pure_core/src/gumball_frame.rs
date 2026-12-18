//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Deterministic per-object right-handed orthonormal Gumball frames (`GumballAlignment=Object`).
//!
//! All coordinates cross the C ABI as finite `f64` arrays in caller-owned buffers.
//! Every returned frame is 12 `f64` values `[origin(3), xaxis(3), yaxis(3), zaxis(3)]`
//! forming an exact right-handed orthonormal basis (`xaxis x yaxis = zaxis`).
//!
//! Frame conventions (`OURS:`):
//! * Planar curve / planar surface / planar face / picture plane:
//!   - `origin`: plane origin (or curve centroid in plane)
//!   - `xaxis`: normalized plane X axis (or projected chord/reference direction)
//!   - `zaxis`: normalized plane normal
//!   - `yaxis`: `zaxis x xaxis`
//! * Non-planar curve or straight line:
//!   - `origin`: curve start point `points[0]`
//!   - `xaxis`: unit start tangent
//!   - `yaxis`: stabilized normal perpendicular to `xaxis` (with deterministic world-up
//!     fallback `[0, 0, 1]`, or `[0, 1, 0]` when tangent aligns with world Z, for
//!     straight lines or inflection points)
//!   - `zaxis`: binormal `xaxis x yaxis`
//! * Oriented solid primitive (`box`, `cylinder`, `sphere`, `cone`, `truncated_cone`,
//!   `tube`, `torus`) with 4x4 affine recipe `xform`:
//!   - `origin`: transformed canonical `local_origin`
//!   - `xaxis`: normalized first linear column
//!   - `yaxis`: Gram-Schmidt orthogonalized second linear column
//!   - `zaxis`: `xaxis x yaxis`
#[cfg(test)]
use crate::detmath::DetMath;

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;
use std::ptr::copy_nonoverlapping;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_LAYOUT: i32 = -1;
pub const ERR_INPUT: i32 = -2;

pub const FRAME_LEN: usize = 12;
const MAX_CURVE_POINTS: usize = 1_000_000;
const EPS: f64 = 1e-12;
const NORMALIZE_EPS: f64 = 1e-12;

pub type Vec3 = [f64; 3];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectFrame {
    pub origin: Vec3,
    pub xaxis: Vec3,
    pub yaxis: Vec3,
    pub zaxis: Vec3,
}

impl ObjectFrame {
    pub fn to_array(self) -> [f64; FRAME_LEN] {
        [
            self.origin[0],
            self.origin[1],
            self.origin[2],
            self.xaxis[0],
            self.xaxis[1],
            self.xaxis[2],
            self.yaxis[0],
            self.yaxis[1],
            self.yaxis[2],
            self.zaxis[0],
            self.zaxis[1],
            self.zaxis[2],
        ]
    }
}

#[inline]
fn all_finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

#[inline]
fn add3(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn sub3(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn scale3(v: Vec3, s: f64) -> Vec3 {
    [v[0] * s, v[1] * s, v[2] * s]
}

#[inline]
fn dot3(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn norm3(v: Vec3) -> f64 {
    dot3(v, v).sqrt()
}

#[inline]
fn unit3(v: Vec3) -> Option<Vec3> {
    if !all_finite(&v) {
        return None;
    }
    let n = norm3(v);
    if !n.is_finite() || n <= NORMALIZE_EPS {
        return None;
    }
    let inv = 1.0 / n;
    let out = [v[0] * inv, v[1] * inv, v[2] * inv];
    if !all_finite(&out) {
        return None;
    }
    Some(out)
}

#[inline]
fn read_vec3(slice: &[f64]) -> Vec3 {
    [slice[0], slice[1], slice[2]]
}

fn spans_overlap(a: *const f64, a_len: usize, b: *const f64, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<f64>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<f64>()) else {
        return true;
    };
    let a0 = a as usize;
    let b0 = b as usize;
    let (Some(a1), Some(b1)) = (a0.checked_add(a_bytes), b0.checked_add(b_bytes)) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

/// Build an exact right-handed orthonormal frame from `(origin, x_hint, y_hint)`.
///
/// `OURS:` Preserves `x_hint` as X and the plane normal `x_hint x y_hint` as Z,
/// recomputing `y = z x x` so non-orthogonal hints (e.g. sheared Picture frames)
/// yield a strictly orthonormal frame.
pub fn frame_from_plane(origin: Vec3, x_hint: Vec3, y_hint: Vec3) -> Option<ObjectFrame> {
    if !all_finite(&origin) {
        return None;
    }
    let x = unit3(x_hint)?;
    let y_check = unit3(y_hint)?;
    let z = unit3(cross3(x, y_check))?;
    let y = unit3(cross3(z, x))?;
    Some(ObjectFrame {
        origin,
        xaxis: x,
        yaxis: y,
        zaxis: z,
    })
}

/// Build an exact right-handed orthonormal frame from `(origin, normal)` and an
/// optional reference direction `ref_dir` projected onto the plane.
///
/// `OURS:` Uses `ref_dir` when perpendicular-projection length clears tolerance,
/// otherwise falls back deterministically to canonical axes `[1,0,0]`, `[0,1,0]`, `[0,0,1]`.
pub fn frame_from_normal(origin: Vec3, normal: Vec3, ref_dir: Option<Vec3>) -> Option<ObjectFrame> {
    if !all_finite(&origin) {
        return None;
    }
    let z = unit3(normal)?;
    let mut candidates: [Option<Vec3>; 4] = [
        None,
        Some([1.0, 0.0, 0.0]),
        Some([0.0, 1.0, 0.0]),
        Some([0.0, 0.0, 1.0]),
    ];
    if let Some(r) = ref_dir {
        if !all_finite(&r) {
            return None;
        }
        candidates[0] = unit3(r);
    }
    for cand in candidates.into_iter().flatten() {
        let proj = sub3(cand, scale3(z, dot3(cand, z)));
        if let Some(x) = unit3(proj) {
            let y = unit3(cross3(z, x))?;
            return Some(ObjectFrame {
                origin,
                xaxis: x,
                yaxis: y,
                zaxis: z,
            });
        }
    }
    None
}

/// Build an exact right-handed orthonormal frame from a 4x4 row-major affine transform
/// `xform` and canonical `local_origin`.
///
/// `OURS:` Rejects non-affine perspective rows (`|M30..M32| > 1e-9` or `|M33| <= 1e-12`)
/// and singular/collapsed linear blocks, then Gram-Schmidt orthonormalizes columns 0 and 1
/// and sets `z = x x y`.
pub fn frame_from_xform(xform: &[f64; 16], local_origin: Vec3) -> Option<ObjectFrame> {
    if !all_finite(xform) || !all_finite(&local_origin) {
        return None;
    }
    if xform[12].abs() > 1e-9 || xform[13].abs() > 1e-9 || xform[14].abs() > 1e-9 {
        return None;
    }
    let w = xform[15];
    if w.abs() <= EPS {
        return None;
    }
    let c0 = [xform[0], xform[4], xform[8]];
    let c1 = [xform[1], xform[5], xform[9]];
    let c2 = [xform[2], xform[6], xform[10]];
    let n0 = norm3(c0);
    let n1 = norm3(c1);
    let n2 = norm3(c2);
    if n0 <= EPS || n1 <= EPS || n2 <= EPS {
        return None;
    }
    let det = dot3(c0, cross3(c1, c2));
    if !det.is_finite() || det.abs() <= EPS * n0 * n1 * n2 {
        return None;
    }

    let x = unit3(c0)?;
    let y_orth = sub3(c1, scale3(x, dot3(c1, x)));
    let y = unit3(y_orth)?;
    let z = unit3(cross3(x, y))?;
    let y = unit3(cross3(z, x))?;

    let inv_w = 1.0 / w;
    let ox = (xform[0] * local_origin[0]
        + xform[1] * local_origin[1]
        + xform[2] * local_origin[2]
        + xform[3])
        * inv_w;
    let oy = (xform[4] * local_origin[0]
        + xform[5] * local_origin[1]
        + xform[6] * local_origin[2]
        + xform[7])
        * inv_w;
    let oz = (xform[8] * local_origin[0]
        + xform[9] * local_origin[1]
        + xform[10] * local_origin[2]
        + xform[11])
        * inv_w;
    let origin = [ox, oy, oz];
    if !all_finite(&origin) {
        return None;
    }
    Some(ObjectFrame {
        origin,
        xaxis: x,
        yaxis: y,
        zaxis: z,
    })
}

/// Build an exact right-handed orthonormal frame for a curve given sampled points
/// and optional start tangent / start normal hints.
///
/// `OURS:`
/// - When `planar_tol > 0`, tests whether the points form a non-collinear planar curve
///   via Newell's normal around the distinct-point centroid. If planar, `origin` is that
///   centroid, `zaxis` is the Newell normal, and `xaxis` comes from `tangent_hint` (or
///   first non-degenerate chord) projected onto the plane.
/// - Otherwise (straight line or 3D non-planar curve), `origin` is `points[0]`, `xaxis`
///   is unit start tangent, `yaxis` is stabilized normal (`normal_hint` or first
///   non-collinear chord, falling back to world `+Z`, or `+Y` when vertical), and
///   `zaxis = xaxis x yaxis`.
pub fn frame_from_curve_points(
    points: &[Vec3],
    tangent_hint: Option<Vec3>,
    normal_hint: Option<Vec3>,
    planar_tol: f64,
) -> Option<ObjectFrame> {
    if points.len() < 2 || !planar_tol.is_finite() || planar_tol < 0.0 {
        return None;
    }
    for p in points {
        if !all_finite(p) {
            return None;
        }
    }
    if let Some(t) = tangent_hint {
        if !all_finite(&t) {
            return None;
        }
    }
    if let Some(n) = normal_hint {
        if !all_finite(&n) {
            return None;
        }
    }

    // Planar branch when planar_tol > 0 and points are non-collinear and planar.
    if planar_tol > 0.0 && points.len() >= 3 {
        let p0 = points[0];
        let p_last = points[points.len() - 1];
        let distinct_count = if norm3(sub3(p_last, p0)) <= EPS && points.len() > 2 {
            points.len() - 1
        } else {
            points.len()
        };
        let mut centroid = [0.0; 3];
        for p in &points[..distinct_count] {
            centroid = add3(centroid, *p);
        }
        centroid = scale3(centroid, 1.0 / (distinct_count as f64));
        if all_finite(&centroid) {
            let mut span = 0.0_f64;
            let mut newell = [0.0; 3];
            for i in 0..distinct_count {
                let a = sub3(points[i], centroid);
                let b = sub3(points[(i + 1) % distinct_count], centroid);
                span = span.max(norm3(a));
                newell = add3(newell, cross3(a, b));
            }
            let area_norm = norm3(newell);
            if span > EPS && area_norm > 1e-9 * span * span {
                if let Some(z) = unit3(newell) {
                    let max_dev = points
                        .iter()
                        .map(|p| dot3(sub3(*p, centroid), z).abs())
                        .fold(0.0_f64, f64::max);
                    if max_dev <= planar_tol {
                        let mut x_seed = tangent_hint.and_then(unit3);
                        if x_seed.is_none()
                            || x_seed
                                .map(|t| norm3(sub3(t, scale3(z, dot3(t, z)))) <= NORMALIZE_EPS)
                                .unwrap_or(true)
                        {
                            x_seed = points[1..]
                                .iter()
                                .map(|p| sub3(*p, p0))
                                .find(|d| norm3(sub3(*d, scale3(z, dot3(*d, z)))) > NORMALIZE_EPS);
                        }
                        return frame_from_normal(centroid, z, x_seed);
                    }
                }
            }
        }
    }

    // Non-planar curve or straight line: start-tangent frame.
    let origin = points[0];
    let x = match tangent_hint.and_then(unit3) {
        Some(t) => t,
        None => {
            let chord = points[1..]
                .iter()
                .map(|p| sub3(*p, origin))
                .find_map(unit3)?;
            chord
        }
    };

    let candidate_normal = normal_hint
        .filter(|n| norm3(sub3(*n, scale3(x, dot3(*n, x)))) > NORMALIZE_EPS)
        .or_else(|| {
            points[1..]
                .iter()
                .map(|p| sub3(*p, origin))
                .find(|d| norm3(sub3(*d, scale3(x, dot3(*d, x)))) > NORMALIZE_EPS)
        });

    let y_perp = match candidate_normal {
        Some(n) => sub3(n, scale3(x, dot3(n, x))),
        None => {
            let world_up = if dot3(x, [0.0, 0.0, 1.0]).abs() < 0.999 {
                [0.0, 0.0, 1.0]
            } else {
                [0.0, 1.0, 0.0]
            };
            sub3(world_up, scale3(x, dot3(world_up, x)))
        }
    };

    let y = unit3(y_perp)?;
    let z = unit3(cross3(x, y))?;
    let y = unit3(cross3(z, x))?;
    Some(ObjectFrame {
        origin,
        xaxis: x,
        yaxis: y,
        zaxis: z,
    })
}

unsafe fn write_frame_checked(frame: ObjectFrame, out: *mut f64, out_len: usize) -> i32 {
    if out_len < FRAME_LEN {
        return ERR_SHORT;
    }
    let arr = frame.to_array();
    // Safety: caller-validated aligned non-overlapping span of at least FRAME_LEN writable f64s.
    unsafe { copy_nonoverlapping(arr.as_ptr(), out, FRAME_LEN) };
    OK
}

fn validate_out_and_overlaps(inputs: &[(*const f64, usize)], out: *mut f64, out_len: usize) -> i32 {
    if out_len > 0 && !raw_span_is_valid(out.cast_const(), out_len) {
        return ERR_LAYOUT;
    }
    for &(ptr, len) in inputs {
        if !raw_span_is_valid(ptr, len) {
            return ERR_LAYOUT;
        }
        if spans_overlap(ptr, len, out.cast_const(), out_len) {
            return ERR_LAYOUT;
        }
    }
    if out_len < FRAME_LEN {
        return ERR_SHORT;
    }
    OK
}

/// Compute a right-handed orthonormal frame from a packed plane `[origin(3), x_hint(3), y_hint(3)]`.
///
/// Writes 12 `f64` values `[origin, x, y, z]` to `out`. Returns `0` on success, `1` if `out_len < 12`,
/// `-1` on invalid pointer/length/alignment/overlap, and `-2` on degenerate/non-finite input.
/// On non-zero return, `out` is never modified.
///
/// # Safety
/// `plane9` must reference 9 readable `f64` values and `out` must reference `out_len` writable
/// `f64` values in disjoint caller-owned buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_gumball_frame_from_plane_v1(
    plane9: *const f64,
    plane_len: usize,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if plane_len != 9 {
        return ERR_LAYOUT;
    }
    let pre = validate_out_and_overlaps(&[(plane9, plane_len)], out, out_len);
    if pre != OK {
        return pre;
    }
    let Some(p) = (unsafe { checked_slice(plane9, plane_len) }) else {
        return ERR_LAYOUT;
    };
    let Some(frame) = frame_from_plane(
        read_vec3(&p[0..3]),
        read_vec3(&p[3..6]),
        read_vec3(&p[6..9]),
    ) else {
        return ERR_INPUT;
    };
    unsafe { write_frame_checked(frame, out, out_len) }
}

/// Compute a right-handed orthonormal frame from `[origin(3), normal(3)]` and optional `ref_dir` (`0` or `3` `f64`s).
///
/// Writes 12 `f64` values `[origin, x, y, z]` to `out`. Returns `0` on success, `1` if `out_len < 12`,
/// `-1` on invalid pointer/length/alignment/overlap, and `-2` on degenerate/non-finite input.
/// On non-zero return, `out` is never modified.
///
/// # Safety
/// `origin_normal6` must reference 6 readable `f64` values, `ref_dir` must reference `ref_len`
/// readable `f64` values (0 or 3), and `out` must reference `out_len` writable `f64` values in
/// disjoint caller-owned buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_gumball_frame_from_normal_v1(
    origin_normal6: *const f64,
    origin_normal_len: usize,
    ref_dir: *const f64,
    ref_len: usize,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if origin_normal_len != 6 || (ref_len != 0 && ref_len != 3) {
        return ERR_LAYOUT;
    }
    let pre = validate_out_and_overlaps(
        &[(origin_normal6, origin_normal_len), (ref_dir, ref_len)],
        out,
        out_len,
    );
    if pre != OK {
        return pre;
    }
    let Some(on) = (unsafe { checked_slice(origin_normal6, origin_normal_len) }) else {
        return ERR_LAYOUT;
    };
    let Some(rf) = (unsafe { checked_slice(ref_dir, ref_len) }) else {
        return ERR_LAYOUT;
    };
    let ref_vec = (ref_len == 3).then(|| read_vec3(rf));
    let Some(frame) = frame_from_normal(read_vec3(&on[0..3]), read_vec3(&on[3..6]), ref_vec) else {
        return ERR_INPUT;
    };
    unsafe { write_frame_checked(frame, out, out_len) }
}

/// Compute a right-handed orthonormal frame from sampled curve points (`point_count * 3` `f64`s)
/// and optional `hints` (`0`, `3` = `[tangent(3)]`, or `6` = `[tangent(3), normal(3)]` `f64`s).
///
/// Writes 12 `f64` values `[origin, x, y, z]` to `out`. Returns `0` on success, `1` if `out_len < 12`,
/// `-1` on invalid pointer/length/alignment/overlap, and `-2` on degenerate/non-finite input.
/// On non-zero return, `out` is never modified.
///
/// # Safety
/// `points` must reference `point_count * 3` readable `f64` values, `hints` must reference `hints_len`
/// readable `f64` values, and `out` must reference `out_len` writable `f64` values in disjoint
/// caller-owned buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_gumball_frame_from_curve_points_v1(
    points: *const f64,
    point_count: usize,
    hints: *const f64,
    hints_len: usize,
    planar_tol: f64,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if point_count > MAX_CURVE_POINTS || (hints_len != 0 && hints_len != 3 && hints_len != 6) {
        return ERR_LAYOUT;
    }
    let Some(points_len) = point_count.checked_mul(3) else {
        return ERR_LAYOUT;
    };
    let pre = validate_out_and_overlaps(&[(points, points_len), (hints, hints_len)], out, out_len);
    if pre != OK {
        return pre;
    }
    if point_count < 2 {
        return ERR_INPUT;
    }
    let Some(pts_flat) = (unsafe { checked_slice(points, points_len) }) else {
        return ERR_LAYOUT;
    };
    let Some(hints_slice) = (unsafe { checked_slice(hints, hints_len) }) else {
        return ERR_LAYOUT;
    };
    let mut pts = Vec::with_capacity(point_count);
    for chunk in pts_flat.chunks_exact(3) {
        pts.push([chunk[0], chunk[1], chunk[2]]);
    }
    let tangent_hint = (hints_len >= 3).then(|| read_vec3(&hints_slice[0..3]));
    let normal_hint = (hints_len == 6).then(|| read_vec3(&hints_slice[3..6]));
    let Some(frame) = frame_from_curve_points(&pts, tangent_hint, normal_hint, planar_tol) else {
        return ERR_INPUT;
    };
    unsafe { write_frame_checked(frame, out, out_len) }
}

/// Compute a right-handed orthonormal frame from a 16-`f64` row-major affine matrix and optional
/// `local_origin` (`0` or `3` `f64`s).
///
/// Writes 12 `f64` values `[origin, x, y, z]` to `out`. Returns `0` on success, `1` if `out_len < 12`,
/// `-1` on invalid pointer/length/alignment/overlap, and `-2` on singular/non-affine/non-finite input.
/// On non-zero return, `out` is never modified.
///
/// # Safety
/// `xform16` must reference 16 readable `f64` values, `local_origin` must reference `local_len`
/// readable `f64` values (0 or 3), and `out` must reference `out_len` writable `f64` values in
/// disjoint caller-owned buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_gumball_frame_from_xform_v1(
    xform16: *const f64,
    xform_len: usize,
    local_origin: *const f64,
    local_len: usize,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if xform_len != 16 || (local_len != 0 && local_len != 3) {
        return ERR_LAYOUT;
    }
    let pre = validate_out_and_overlaps(
        &[(xform16, xform_len), (local_origin, local_len)],
        out,
        out_len,
    );
    if pre != OK {
        return pre;
    }
    let Some(xf) = (unsafe { checked_slice(xform16, xform_len) }) else {
        return ERR_LAYOUT;
    };
    let Some(loc) = (unsafe { checked_slice(local_origin, local_len) }) else {
        return ERR_LAYOUT;
    };
    let Ok(matrix) = <[f64; 16]>::try_from(xf) else {
        return ERR_LAYOUT;
    };
    let origin_local = if local_len == 3 {
        read_vec3(loc)
    } else {
        [0.0, 0.0, 0.0]
    };
    let Some(frame) = frame_from_xform(&matrix, origin_local) else {
        return ERR_INPUT;
    };
    unsafe { write_frame_checked(frame, out, out_len) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn assert_orthonormal_right_handed(frame: ObjectFrame, tol: f64) {
        assert!((norm3(frame.xaxis) - 1.0).abs() < tol);
        assert!((norm3(frame.yaxis) - 1.0).abs() < tol);
        assert!((norm3(frame.zaxis) - 1.0).abs() < tol);
        assert!(dot3(frame.xaxis, frame.yaxis).abs() < tol);
        assert!(dot3(frame.yaxis, frame.zaxis).abs() < tol);
        assert!(dot3(frame.zaxis, frame.xaxis).abs() < tol);
        let c = cross3(frame.xaxis, frame.yaxis);
        assert!(norm3(sub3(c, frame.zaxis)) < tol);
    }

    fn assert_vec_close(actual: Vec3, expected: Vec3, tol: f64) {
        assert!(
            norm3(sub3(actual, expected)) < tol,
            "actual={actual:?} expected={expected:?}"
        );
    }

    #[test]
    fn plane_and_normal_frames_are_orthonormal_and_reject_degenerate() {
        let f = frame_from_plane([1.0, 2.0, 3.0], [2.0, 0.0, 0.0], [1.0, 3.0, 0.0]).unwrap();
        assert_orthonormal_right_handed(f, 1e-12);
        assert_vec_close(f.origin, [1.0, 2.0, 3.0], 1e-12);
        assert_vec_close(f.xaxis, [1.0, 0.0, 0.0], 1e-12);
        assert_vec_close(f.yaxis, [0.0, 1.0, 0.0], 1e-12);
        assert_vec_close(f.zaxis, [0.0, 0.0, 1.0], 1e-12);

        assert!(frame_from_plane([0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]).is_none());
        assert!(frame_from_plane([f64::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).is_none());

        let fnrm = frame_from_normal([4.0, 5.0, 6.0], [0.0, 0.0, 2.0], None).unwrap();
        assert_orthonormal_right_handed(fnrm, 1e-12);
        assert_vec_close(fnrm.zaxis, [0.0, 0.0, 1.0], 1e-12);
        assert_vec_close(fnrm.xaxis, [1.0, 0.0, 0.0], 1e-12);

        // Normal parallel to X falls back deterministically to Y for X projection
        let fnrm_x = frame_from_normal([0.0; 3], [1.0, 0.0, 0.0], Some([1.0, 0.0, 0.0])).unwrap();
        assert_orthonormal_right_handed(fnrm_x, 1e-12);
        assert_vec_close(fnrm_x.zaxis, [1.0, 0.0, 0.0], 1e-12);
        assert_vec_close(fnrm_x.xaxis, [0.0, 1.0, 0.0], 1e-12);
    }

    #[test]
    fn curve_points_handles_planar_3d_nonplanar_and_straight_lines() {
        // Planar rectangle in tilted plane (45 deg about X)
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let rect = [
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, 2.0 * s, 2.0 * s],
            [0.0, 2.0 * s, 2.0 * s],
            [0.0, 0.0, 0.0],
        ];
        let fp = frame_from_curve_points(&rect, None, None, 1e-6).unwrap();
        assert_orthonormal_right_handed(fp, 1e-12);
        assert_vec_close(fp.xaxis, [1.0, 0.0, 0.0], 1e-12);
        assert_vec_close(fp.zaxis, [0.0, -s, s], 1e-12);

        // Straight horizontal line -> world-up fallback (+Z as Y, -Y as Z)
        let line_x = [[1.0, 2.0, 3.0], [6.0, 2.0, 3.0]];
        let fl = frame_from_curve_points(&line_x, None, None, 1e-6).unwrap();
        assert_orthonormal_right_handed(fl, 1e-12);
        assert_vec_close(fl.origin, [1.0, 2.0, 3.0], 1e-12);
        assert_vec_close(fl.xaxis, [1.0, 0.0, 0.0], 1e-12);
        assert_vec_close(fl.yaxis, [0.0, 0.0, 1.0], 1e-12);
        assert_vec_close(fl.zaxis, [0.0, -1.0, 0.0], 1e-12);

        // Vertical straight line -> falls back to world +Y as normal
        let line_z = [[0.0, 0.0, 0.0], [0.0, 0.0, 5.0]];
        let fz = frame_from_curve_points(&line_z, None, None, 1e-6).unwrap();
        assert_orthonormal_right_handed(fz, 1e-12);
        assert_vec_close(fz.xaxis, [0.0, 0.0, 1.0], 1e-12);
        assert_vec_close(fz.yaxis, [0.0, 1.0, 0.0], 1e-12);

        // Non-planar 3D helix points: start tangent + curvature/sample normal
        let helix = [
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 1.0],
            [-1.0, 0.0, 2.0],
            [0.0, -1.0, 3.0],
        ];
        let fh =
            frame_from_curve_points(&helix, Some([0.0, 1.0, 1.0]), Some([-1.0, 0.0, 0.0]), 1e-6)
                .unwrap();
        assert_orthonormal_right_handed(fh, 1e-12);
        assert_vec_close(fh.origin, [1.0, 0.0, 0.0], 1e-12);
        assert_vec_close(fh.xaxis, [0.0, s, s], 1e-12);
        assert_vec_close(fh.yaxis, [-1.0, 0.0, 0.0], 1e-12);

        // Coincident points are refused
        assert!(
            frame_from_curve_points(&[[1.0, 1.0, 1.0], [1.0, 1.0, 1.0]], None, None, 1e-6)
                .is_none()
        );
    }

    #[test]
    fn xform_frame_tracks_rotation_translation_and_rejects_singular() {
        let theta = std::f64::consts::FRAC_PI_4;
        let (c, s) = (theta.dcos(), theta.dsin());
        // Rotate by 45 deg about Z, scale (2, 3, 4), translate (10, 20, 30)
        let xform = [
            2.0 * c,
            -3.0 * s,
            0.0,
            10.0,
            2.0 * s,
            3.0 * c,
            0.0,
            20.0,
            0.0,
            0.0,
            4.0,
            30.0,
            0.0,
            0.0,
            0.0,
            1.0,
        ];
        let f = frame_from_xform(&xform, [1.0, 2.0, 0.5]).unwrap();
        assert_orthonormal_right_handed(f, 1e-12);
        assert_vec_close(f.xaxis, [c, s, 0.0], 1e-12);
        assert_vec_close(f.yaxis, [-s, c, 0.0], 1e-12);
        assert_vec_close(f.zaxis, [0.0, 0.0, 1.0], 1e-12);
        assert_vec_close(
            f.origin,
            [10.0 + 2.0 * c - 6.0 * s, 20.0 + 2.0 * s + 6.0 * c, 32.0],
            1e-12,
        );

        // Singular matrix refused
        let singular = [
            1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        assert!(frame_from_xform(&singular, [0.0; 3]).is_none());
    }

    #[test]
    fn ffi_uses_maybe_uninit_safely_and_guards_short_null_and_overlap() {
        let plane = [1.0, 2.0, 3.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let mut short_uninit = [MaybeUninit::<f64>::uninit(); 11];
        let code_short = unsafe {
            narwhal_pure_core_gumball_frame_from_plane_v1(
                plane.as_ptr(),
                9,
                short_uninit.as_mut_ptr().cast::<f64>(),
                11,
            )
        };
        assert_eq!(code_short, ERR_SHORT);

        let mut uninit_out = [MaybeUninit::<f64>::uninit(); FRAME_LEN];
        let code_ok = unsafe {
            narwhal_pure_core_gumball_frame_from_plane_v1(
                plane.as_ptr(),
                9,
                uninit_out.as_mut_ptr().cast::<f64>(),
                FRAME_LEN,
            )
        };
        assert_eq!(code_ok, OK);
        let initialized = unsafe { uninit_out.map(|m| m.assume_init()) };
        assert_eq!(
            initialized,
            [1.0, 2.0, 3.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
        );

        // Null pointer refused
        let code_null = unsafe {
            narwhal_pure_core_gumball_frame_from_normal_v1(
                std::ptr::null(),
                6,
                std::ptr::null(),
                0,
                uninit_out.as_mut_ptr().cast::<f64>(),
                FRAME_LEN,
            )
        };
        assert_eq!(code_null, ERR_LAYOUT);

        // Overlap refused before reading/writing
        let sentinel = -777.5_f64;
        let mut overlap = [sentinel; 16];
        overlap[0..12]
            .copy_from_slice(&[1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        let code_overlap = unsafe {
            narwhal_pure_core_gumball_frame_from_xform_v1(
                overlap.as_ptr(),
                16,
                std::ptr::null(),
                0,
                overlap.as_mut_ptr(),
                FRAME_LEN,
            )
        };
        assert_eq!(code_overlap, ERR_LAYOUT);
        assert_eq!(overlap[12..16], [sentinel; 4]);

        // Curve points ERR_SHORT + OK with MaybeUninit
        let pts = [0.0, 0.0, 0.0, 2.0, 0.0, 0.0];
        let mut short_curve = [MaybeUninit::<f64>::uninit(); 4];
        assert_eq!(
            unsafe {
                narwhal_pure_core_gumball_frame_from_curve_points_v1(
                    pts.as_ptr(),
                    2,
                    std::ptr::null(),
                    0,
                    1e-6,
                    short_curve.as_mut_ptr().cast::<f64>(),
                    4,
                )
            },
            ERR_SHORT
        );
        let mut curve_out = [MaybeUninit::<f64>::uninit(); FRAME_LEN];
        assert_eq!(
            unsafe {
                narwhal_pure_core_gumball_frame_from_curve_points_v1(
                    pts.as_ptr(),
                    2,
                    std::ptr::null(),
                    0,
                    1e-6,
                    curve_out.as_mut_ptr().cast::<f64>(),
                    FRAME_LEN,
                )
            },
            OK
        );
        let curve_vals = unsafe { curve_out.map(|m| m.assume_init()) };
        assert_vec_close(read_vec3(&curve_vals[3..6]), [1.0, 0.0, 0.0], 1e-12);
    }
}
