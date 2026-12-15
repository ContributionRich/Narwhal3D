//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Orthogonal least-squares plane fit and projected bounding rectangle for
//! `PlaneThroughPt`.
//!
//! OURS: The reference specification does not prescribe the fit metric, the
//! rectangle's in-plane orientation, or its size. We fit the orthogonal
//! least-squares plane through the centroid of the distinct input points
//! (normal = smallest-eigenvalue eigenvector of the 3x3 scatter/covariance
//! matrix), align the rectangle's X axis with the largest-eigenvalue
//! eigenvector, and size the rectangle to the axis-aligned bounding box of the
//! projected points in that frame. Coincident or collinear inputs (rank < 2)
//! are refused by name.

use std::collections::HashSet;
use std::mem::size_of;
use std::ptr;

pub const OK: i32 = 0;
pub const ERR_INVALID_POINTER: i32 = -1;
pub const ERR_NON_FINITE: i32 = -2;
pub const ERR_TOO_FEW_POINTS: i32 = -3;
pub const ERR_COLLINEAR: i32 = -4;
pub const ERR_TOO_MANY_POINTS: i32 = -5;

/// Practical ceiling on input point count to prevent unbounded allocations.
pub const MAX_POINTS: usize = 1_000_000;

/// Number of `f64` values written to the FFI output buffer:
/// `centroid(3) + xaxis(3) + yaxis(3) + normal(3) + 4 corners(12) = 24`.
pub const PLANE_FIT_OUT_LEN: usize = 24;

type Vec3 = [f64; 3];

/// Fitted plane frame and counter-clockwise bounding rectangle corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaneFit {
    pub centroid: Vec3,
    pub xaxis: Vec3,
    pub yaxis: Vec3,
    pub normal: Vec3,
    pub corners: [Vec3; 4],
}

#[inline]
fn sub3(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn add3(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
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
fn is_finite3(v: Vec3) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

#[inline]
fn canonical_bits(x: f64) -> u64 {
    if x == 0.0 {
        0.0_f64.to_bits()
    } else {
        x.to_bits()
    }
}

/// Jacobi eigen-decomposition of a 3x3 symmetric matrix `a`.
///
/// Returns eigenvalues sorted descending `l0 >= l1 >= l2` and corresponding
/// right-handed orthonormal eigenvectors `(e0, e1, e2)`.
fn jacobi_sym3(mut a: [[f64; 3]; 3]) -> ([f64; 3], [Vec3; 3]) {
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..64 {
        let (p, q) = {
            let a01 = a[0][1].abs();
            let a02 = a[0][2].abs();
            let a12 = a[1][2].abs();
            if a01 >= a02 && a01 >= a12 {
                (0, 1)
            } else if a02 >= a12 {
                (0, 2)
            } else {
                (1, 2)
            }
        };
        let apq = a[p][q];
        if apq.abs() <= 1e-15 * (a[p][p].abs() + a[q][q].abs()).max(1e-300) {
            break;
        }
        let tau = (a[q][q] - a[p][p]) / (2.0 * apq);
        let t = if tau >= 0.0 {
            1.0 / (tau + (1.0 + tau * tau).sqrt())
        } else {
            -1.0 / (-tau + (1.0 + tau * tau).sqrt())
        };
        let c = 1.0 / (1.0 + t * t).sqrt();
        let s = t * c;

        let app = a[p][p];
        let aqq = a[q][q];
        a[p][p] = app - t * apq;
        a[q][q] = aqq + t * apq;
        a[p][q] = 0.0;
        a[q][p] = 0.0;

        let r = 3 - p - q;
        let arp = a[r][p];
        let arq = a[r][q];
        a[r][p] = c * arp - s * arq;
        a[p][r] = a[r][p];
        a[r][q] = s * arp + c * arq;
        a[q][r] = a[r][q];
        for row in &mut v {
            let vrp = row[p];
            let vrq = row[q];
            row[p] = c * vrp - s * vrq;
            row[q] = s * vrp + c * vrq;
        }
    }

    let mut pairs = [
        (a[0][0], [v[0][0], v[1][0], v[2][0]]),
        (a[1][1], [v[0][1], v[1][1], v[2][1]]),
        (a[2][2], [v[0][2], v[1][2], v[2][2]]),
    ];
    pairs.sort_by(|x, y| y.0.total_cmp(&x.0));

    let evals = [pairs[0].0, pairs[1].0, pairs[2].0];
    let e0 = pairs[0].1;
    let mut e1 = pairs[1].1;
    let mut e2 = pairs[2].1;
    // Ensure right-handed frame e0 x e1 = e2.
    if dot3(cross3(e0, e1), e2) < 0.0 {
        e2 = scale3(e2, -1.0);
    }
    // OURS: Canonicalize plane normal sign deterministically so coplanar XY
    // inputs yield +Z rather than an arbitrary sign; flip e1 alongside e2 to
    // keep (e0, e1, e2) right-handed and preserve e0 as in-plane X.
    let flip = if e2[2].abs() > 1e-9 {
        e2[2] < 0.0
    } else if e2[1].abs() > 1e-9 {
        e2[1] < 0.0
    } else {
        e2[0] < 0.0
    };
    if flip {
        e2 = scale3(e2, -1.0);
        e1 = scale3(e1, -1.0);
    }
    (evals, [e0, e1, e2])
}

/// Fit an orthogonal least-squares plane and its projected axis-aligned
/// bounding rectangle through `points`.
///
/// Exact duplicate points are deduplicated before fitting so repeated picks of
/// the same coordinates do not skew the centroid or pass the `< 3` check.
pub fn fit_plane_through_points(points: &[Vec3]) -> Result<PlaneFit, i32> {
    if points.len() > MAX_POINTS {
        return Err(ERR_TOO_MANY_POINTS);
    }
    let mut distinct = Vec::with_capacity(points.len());
    let mut seen = HashSet::with_capacity(points.len());
    for &p in points {
        if !is_finite3(p) {
            return Err(ERR_NON_FINITE);
        }
        let key = [
            canonical_bits(p[0]),
            canonical_bits(p[1]),
            canonical_bits(p[2]),
        ];
        if seen.insert(key) {
            distinct.push(p);
        }
    }
    if distinct.len() < 3 {
        return Err(ERR_TOO_FEW_POINTS);
    }

    let inv_n = 1.0 / (distinct.len() as f64);
    let mut sum = [0.0; 3];
    for &p in &distinct {
        sum[0] += p[0];
        sum[1] += p[1];
        sum[2] += p[2];
    }
    let centroid = [sum[0] * inv_n, sum[1] * inv_n, sum[2] * inv_n];
    if !is_finite3(centroid) {
        return Err(ERR_NON_FINITE);
    }

    let mut scatter = [[0.0_f64; 3]; 3];
    for &p in &distinct {
        let d = sub3(p, centroid);
        scatter[0][0] += d[0] * d[0];
        scatter[0][1] += d[0] * d[1];
        scatter[0][2] += d[0] * d[2];
        scatter[1][1] += d[1] * d[1];
        scatter[1][2] += d[1] * d[2];
        scatter[2][2] += d[2] * d[2];
    }
    scatter[1][0] = scatter[0][1];
    scatter[2][0] = scatter[0][2];
    scatter[2][1] = scatter[1][2];

    for row in &scatter {
        if !is_finite3(*row) {
            return Err(ERR_NON_FINITE);
        }
    }

    let (evals, [xaxis, yaxis, normal]) = jacobi_sym3(scatter);
    if !evals[0].is_finite() || !evals[1].is_finite() || !evals[2].is_finite() {
        return Err(ERR_NON_FINITE);
    }
    if evals[0] <= 1e-24 || evals[1] <= 1e-12 * evals[0] {
        return Err(ERR_COLLINEAR);
    }

    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut v_min = f64::INFINITY;
    let mut v_max = f64::NEG_INFINITY;
    for &p in &distinct {
        let d = sub3(p, centroid);
        let u = dot3(d, xaxis);
        let v = dot3(d, yaxis);
        if u < u_min {
            u_min = u;
        }
        if u > u_max {
            u_max = u;
        }
        if v < v_min {
            v_min = v;
        }
        if v > v_max {
            v_max = v;
        }
    }
    if !(u_max - u_min > 1e-12 && v_max - v_min > 1e-12) {
        return Err(ERR_COLLINEAR);
    }

    let corner = |u: f64, v: f64| add3(add3(centroid, scale3(xaxis, u)), scale3(yaxis, v));
    let corners = [
        corner(u_min, v_min),
        corner(u_max, v_min),
        corner(u_max, v_max),
        corner(u_min, v_max),
    ];
    if !is_finite3(xaxis)
        || !is_finite3(yaxis)
        || !is_finite3(normal)
        || !corners.iter().all(|&c| is_finite3(c))
    {
        return Err(ERR_NON_FINITE);
    }

    Ok(PlaneFit {
        centroid,
        xaxis,
        yaxis,
        normal,
        corners,
    })
}

fn pack_fit(fit: PlaneFit) -> [f64; PLANE_FIT_OUT_LEN] {
    [
        fit.centroid[0],
        fit.centroid[1],
        fit.centroid[2],
        fit.xaxis[0],
        fit.xaxis[1],
        fit.xaxis[2],
        fit.yaxis[0],
        fit.yaxis[1],
        fit.yaxis[2],
        fit.normal[0],
        fit.normal[1],
        fit.normal[2],
        fit.corners[0][0],
        fit.corners[0][1],
        fit.corners[0][2],
        fit.corners[1][0],
        fit.corners[1][1],
        fit.corners[1][2],
        fit.corners[2][0],
        fit.corners[2][1],
        fit.corners[2][2],
        fit.corners[3][0],
        fit.corners[3][1],
        fit.corners[3][2],
    ]
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// C ABI export for `PlaneThroughPt`: fits an orthogonal least-squares plane
/// and projected bounding rectangle through `point_count` 3D points.
///
/// Output layout in `out_fit` (24 `f64` values):
/// - `0..3`: centroid `(cx, cy, cz)`
/// - `3..6`: in-plane X axis (largest-eigenvalue eigenvector)
/// - `6..9`: in-plane Y axis (second-eigenvalue eigenvector)
/// - `9..12`: plane normal (smallest-eigenvalue eigenvector)
/// - `12..24`: four counter-clockwise rectangle corners `(c0, c1, c2, c3)`
///
/// # Safety
/// - `points` must point to `point_count * 3` readable `f64` values (or be null
///   when `point_count == 0`).
/// - `out_fit` must point to 24 writable `f64` values (may be uninitialized)
///   and must not overlap `points`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_plane_fit_points_v1(
    points: *const f64,
    point_count: usize,
    out_fit: *mut f64,
) -> i32 {
    if !crate::raw_span_is_valid(out_fit.cast_const(), PLANE_FIT_OUT_LEN) {
        return ERR_INVALID_POINTER;
    }
    if point_count > MAX_POINTS {
        return ERR_TOO_MANY_POINTS;
    }
    let Some(coord_count) = point_count.checked_mul(3) else {
        return ERR_INVALID_POINTER;
    };
    if !crate::raw_span_is_valid(points, coord_count) {
        return ERR_INVALID_POINTER;
    }
    if coord_count > 0 {
        let (Some(r_pts), Some(r_out)) = (
            byte_range(points, coord_count),
            byte_range(out_fit.cast_const(), PLANE_FIT_OUT_LEN),
        ) else {
            return ERR_INVALID_POINTER;
        };
        if ranges_overlap(r_pts, r_out) {
            return ERR_INVALID_POINTER;
        }
    }
    let Some(raw) = (unsafe { crate::checked_slice(points, coord_count) }) else {
        return ERR_INVALID_POINTER;
    };
    let mut pts = Vec::with_capacity(point_count);
    for chunk in raw.chunks_exact(3) {
        pts.push([chunk[0], chunk[1], chunk[2]]);
    }
    let fit = match fit_plane_through_points(&pts) {
        Ok(f) => f,
        Err(code) => return code,
    };
    let packed = pack_fit(fit);
    unsafe {
        ptr::copy_nonoverlapping(packed.as_ptr(), out_fit, PLANE_FIT_OUT_LEN);
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dist3(a: Vec3, b: Vec3) -> f64 {
        let d = sub3(a, b);
        dot3(d, d).sqrt()
    }

    fn rect_area(corners: [Vec3; 4]) -> f64 {
        let w = dist3(corners[1], corners[0]);
        let h = dist3(corners[3], corners[0]);
        w * h
    }

    #[test]
    fn horizontal_rectangle_matches_input_extremes_and_area_8() {
        let pts = [
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, 2.0, 0.0],
            [0.0, 2.0, 0.0],
            [2.0, 1.0, 0.0],
        ];
        let fit = fit_plane_through_points(&pts).expect("valid horizontal points");
        assert!(dist3(fit.centroid, [2.0, 1.0, 0.0]) < 1e-12);
        assert!(dist3(fit.normal, [0.0, 0.0, 1.0]) < 1e-12);
        assert!((rect_area(fit.corners) - 8.0).abs() < 1e-12);
        for c in fit.corners {
            assert!(c[2].abs() < 1e-12);
        }
        let expected_corners = [
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, 2.0, 0.0],
            [0.0, 2.0, 0.0],
        ];
        for ec in expected_corners {
            assert!(
                fit.corners.iter().any(|&c| dist3(c, ec) < 1e-12),
                "missing expected corner {ec:?} in {:?}",
                fit.corners
            );
        }
    }

    #[test]
    fn tilted_plane_matches_hand_computed_normal_within_1e_9() {
        // Exact plane: z = 1.0 + 0.2*x - 0.2*y => 0.2*x - 0.2*y - z + 1 = 0
        // Unit normal (+Z canonical): (-0.2, 0.2, 1.0) / sqrt(1.08)
        let pts = [
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.2],
            [0.0, 1.0, 0.8],
            [1.0, 1.0, 1.0],
        ];
        let fit = fit_plane_through_points(&pts).expect("valid tilted plane");
        let denom = (1.08_f64).sqrt();
        let expected_normal = [-0.2 / denom, 0.2 / denom, 1.0 / denom];
        assert!(
            dist3(fit.normal, expected_normal) < 1e-12,
            "got {:?}, expected {:?}",
            fit.normal,
            expected_normal
        );
        // Every input point lies in the fitted plane.
        for p in pts {
            let signed_dist = dot3(sub3(p, fit.centroid), fit.normal);
            assert!(signed_dist.abs() < 1e-12);
        }
        // Frame is right-handed and orthonormal.
        assert!((dot3(fit.xaxis, fit.xaxis) - 1.0).abs() < 1e-12);
        assert!((dot3(fit.yaxis, fit.yaxis) - 1.0).abs() < 1e-12);
        assert!((dot3(fit.normal, fit.normal) - 1.0).abs() < 1e-12);
        assert!(dot3(fit.xaxis, fit.yaxis).abs() < 1e-12);
        assert!(dot3(fit.xaxis, fit.normal).abs() < 1e-12);
        assert!(dot3(fit.yaxis, fit.normal).abs() < 1e-12);
        assert!(dist3(cross3(fit.xaxis, fit.yaxis), fit.normal) < 1e-12);
    }

    #[test]
    fn noisy_points_minimize_orthogonal_squared_distance() {
        let pts = [
            [0.0, 0.0, 0.1],
            [2.0, 0.0, -0.1],
            [2.0, 3.0, 0.1],
            [0.0, 3.0, -0.1],
            [1.0, 1.5, 0.05],
            [1.0, 0.5, -0.05],
        ];
        let fit = fit_plane_through_points(&pts).expect("valid noisy cloud");
        let sse = |n: Vec3| -> f64 {
            let len = dot3(n, n).sqrt();
            let nu = scale3(n, 1.0 / len);
            pts.iter()
                .map(|&p| {
                    let d = dot3(sub3(p, fit.centroid), nu);
                    d * d
                })
                .sum()
        };
        let base = sse(fit.normal);
        for eps in [1e-3, -1e-3] {
            for axis in [fit.xaxis, fit.yaxis] {
                let perturbed = add3(fit.normal, scale3(axis, eps));
                assert!(sse(perturbed) >= base - 1e-15);
            }
        }
    }

    #[test]
    fn refuses_too_few_collinear_coincident_and_non_finite() {
        assert_eq!(fit_plane_through_points(&[]), Err(ERR_TOO_FEW_POINTS));
        assert_eq!(
            fit_plane_through_points(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]),
            Err(ERR_TOO_FEW_POINTS)
        );
        // Duplicates collapse to 2 distinct points.
        assert_eq!(
            fit_plane_through_points(&[
                [0.0, 0.0, 0.0],
                [-0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0]
            ]),
            Err(ERR_TOO_FEW_POINTS)
        );
        // Collinear in 3D.
        assert_eq!(
            fit_plane_through_points(&[[0.0, 0.0, 0.0], [1.0, 2.0, 3.0], [2.0, 4.0, 6.0]]),
            Err(ERR_COLLINEAR)
        );
        // Non-finite.
        assert_eq!(
            fit_plane_through_points(&[[0.0, 0.0, 0.0], [f64::NAN, 1.0, 0.0], [0.0, 1.0, 0.0]]),
            Err(ERR_NON_FINITE)
        );
        assert_eq!(
            fit_plane_through_points(&[
                [0.0, 0.0, 0.0],
                [1.0, f64::INFINITY, 0.0],
                [0.0, 1.0, 0.0]
            ]),
            Err(ERR_NON_FINITE)
        );
    }

    #[test]
    fn ffi_rejects_null_overlap_overflow_and_returns_valid_output() {
        let pts = [0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 4.0, 2.0, 0.0, 0.0, 2.0, 0.0];
        let mut out = [0.0_f64; PLANE_FIT_OUT_LEN];
        assert_eq!(
            unsafe { narwhal_pure_core_plane_fit_points_v1(pts.as_ptr(), 4, ptr::null_mut()) },
            ERR_INVALID_POINTER
        );
        assert_eq!(
            unsafe { narwhal_pure_core_plane_fit_points_v1(ptr::null(), 4, out.as_mut_ptr()) },
            ERR_INVALID_POINTER
        );
        assert_eq!(
            unsafe { narwhal_pure_core_plane_fit_points_v1(ptr::null(), 0, out.as_mut_ptr()) },
            ERR_TOO_FEW_POINTS
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_plane_fit_points_v1(
                    pts.as_ptr(),
                    MAX_POINTS + 1,
                    out.as_mut_ptr(),
                )
            },
            ERR_TOO_MANY_POINTS
        );
        // Overlapping input and output buffers must be refused.
        let mut shared = [0.0_f64; PLANE_FIT_OUT_LEN];
        shared[..12].copy_from_slice(&pts);
        assert_eq!(
            unsafe {
                narwhal_pure_core_plane_fit_points_v1(shared.as_ptr(), 4, shared.as_mut_ptr())
            },
            ERR_INVALID_POINTER
        );
        // Valid call succeeds.
        assert_eq!(
            unsafe { narwhal_pure_core_plane_fit_points_v1(pts.as_ptr(), 4, out.as_mut_ptr()) },
            OK
        );
        assert!((out[9] - 0.0).abs() < 1e-12);
        assert!((out[10] - 0.0).abs() < 1e-12);
        assert!((out[11] - 1.0).abs() < 1e-12);
    }
}
