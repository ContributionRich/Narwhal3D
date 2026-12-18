//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Geometry solvers for `Circle` `AroundCurve`, `Orientation`, and `FitPoints`
//! options.
//!
//! All solvers are pure, deterministic, dependency-free f64 math with explicit
//! error codes and sound C ABI exports (no `&mut [T]` over uninitialized
//! caller-owned output buffers; overlap checks precede all reads and writes).
use crate::detmath::DetMath;

use std::mem::size_of;
use std::ptr;

pub const OK: i32 = 0;
pub const ERR_INVALID_POINTER: i32 = -1;
pub const ERR_NON_FINITE: i32 = -2;
pub const ERR_DEGENERATE_TANGENT: i32 = -3;
pub const ERR_DEGENERATE_NORMAL: i32 = -4;
pub const ERR_TOO_FEW_POINTS: i32 = -5;
pub const ERR_COLLINEAR_OR_COINCIDENT: i32 = -6;
pub const ERR_DEGENERATE_CIRCLE: i32 = -7;
pub const ERR_TOO_MANY_POINTS: i32 = -8;

const MAX_FIT_POINTS: usize = 1_000_000;
const EPS_LEN: f64 = 1e-12;

type Vec3 = [f64; 3];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CircleFrame {
    pub center: Vec3,
    pub xaxis: Vec3,
    pub yaxis: Vec3,
    pub zaxis: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CircleFit {
    pub frame: CircleFrame,
    pub radius: f64,
    pub max_deviation: f64,
}

#[inline]
fn all_finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

#[inline]
fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn norm(a: Vec3) -> f64 {
    dot(a, a).sqrt()
}

fn normalize(a: Vec3) -> Option<Vec3> {
    let len = norm(a);
    if !len.is_finite() || len <= EPS_LEN {
        return None;
    }
    let out = [a[0] / len, a[1] / len, a[2] / len];
    if all_finite(&out) {
        Some(out)
    } else {
        None
    }
}

/// Build a deterministic right-handed orthonormal frame whose `zaxis` is
/// parallel to `tangent` and whose origin is `center`.
///
/// OURS: up-vector stabilization uses World +Z `[0, 0, 1]` whenever
/// `|z.z| < 0.99`, switching deterministically to World +X `[1, 0, 0]` when
/// `tangent` is nearly parallel to World Z.
pub fn around_curve_frame(center: Vec3, tangent: Vec3) -> Result<CircleFrame, i32> {
    if !all_finite(&center) || !all_finite(&tangent) {
        return Err(ERR_NON_FINITE);
    }
    let zaxis = normalize(tangent).ok_or(ERR_DEGENERATE_TANGENT)?;
    let ref_up = if zaxis[2].abs() < 0.99 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let xaxis = normalize(cross(ref_up, zaxis)).ok_or(ERR_DEGENERATE_TANGENT)?;
    let yaxis = normalize(cross(zaxis, xaxis)).ok_or(ERR_DEGENERATE_TANGENT)?;
    Ok(CircleFrame {
        center,
        xaxis,
        yaxis,
        zaxis,
    })
}

/// Build a deterministic right-handed orthonormal frame centered at `center`
/// whose `zaxis` points from `center` toward `normal_point`.
///
/// OURS: `Orientation` is defined by `(center, normal_point, radius)` where
/// `normal_point - center` gives the circle plane normal.
pub fn orientation_frame(center: Vec3, normal_point: Vec3) -> Result<CircleFrame, i32> {
    if !all_finite(&center) || !all_finite(&normal_point) {
        return Err(ERR_NON_FINITE);
    }
    let dir = sub(normal_point, center);
    if !all_finite(&dir) {
        return Err(ERR_NON_FINITE);
    }
    around_curve_frame(center, dir).map_err(|code| {
        if code == ERR_DEGENERATE_TANGENT {
            ERR_DEGENERATE_NORMAL
        } else {
            code
        }
    })
}

/// Symmetric 3x3 Jacobi eigen-decomposition returning `(eigenvalues, eigenvectors)`
/// sorted in descending eigenvalue order (`evals[0] >= evals[1] >= evals[2]`).
fn jacobi_eigen_3x3(mut a: [[f64; 3]; 3]) -> ([f64; 3], [Vec3; 3]) {
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let trace = (a[0][0].abs() + a[1][1].abs() + a[2][2].abs()).max(1e-30);
    let tol = 1e-15 * trace;

    for _ in 0..64 {
        let pairs = [(0usize, 1usize), (0, 2), (1, 2)];
        let mut max_off = 0.0_f64;
        for (p, q) in pairs {
            max_off = max_off.max(a[p][q].abs());
        }
        if max_off <= tol {
            break;
        }
        for (p, q) in pairs {
            let apq = a[p][q];
            if apq.abs() <= tol * 0.1 {
                continue;
            }
            let app = a[p][p];
            let aqq = a[q][q];
            let tau = (aqq - app) / (2.0 * apq);
            let t = if tau >= 0.0 {
                1.0 / (tau + (1.0 + tau * tau).sqrt())
            } else {
                -1.0 / (-tau + (1.0 + tau * tau).sqrt())
            };
            let c = 1.0 / (1.0 + t * t).sqrt();
            let s = t * c;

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
    }

    let mut idx = [0usize, 1, 2];
    let diag = [a[0][0], a[1][1], a[2][2]];
    idx.sort_by(|&i, &j| diag[j].total_cmp(&diag[i]));

    let evals = [diag[idx[0]], diag[idx[1]], diag[idx[2]]];
    let evecs = [
        [v[0][idx[0]], v[1][idx[0]], v[2][idx[0]]],
        [v[0][idx[1]], v[1][idx[1]], v[2][idx[1]]],
        [v[0][idx[2]], v[1][idx[2]], v[2][idx[2]]],
    ];
    (evals, evecs)
}

/// Solve a 3x3 linear system `m * x = rhs` via Gaussian elimination with
/// partial pivoting.
fn solve_3x3(mut m: [[f64; 3]; 3], mut rhs: [f64; 3]) -> Option<[f64; 3]> {
    for col in 0..3 {
        let mut pivot_row = col;
        let mut pivot_abs = m[col][col].abs();
        for (row, r_vals) in m.iter().enumerate().skip(col + 1) {
            let val = r_vals[col].abs();
            if val > pivot_abs {
                pivot_abs = val;
                pivot_row = row;
            }
        }
        if !pivot_abs.is_finite() || pivot_abs <= 1e-24 {
            return None;
        }
        if pivot_row != col {
            m.swap(col, pivot_row);
            rhs.swap(col, pivot_row);
        }
        let diag = m[col][col];
        let pivot_vals = m[col];
        for row in (col + 1)..3 {
            let factor = m[row][col] / diag;
            m[row][col] = 0.0;
            for (entry, pv) in m[row].iter_mut().zip(pivot_vals.iter()).skip(col + 1) {
                *entry -= factor * *pv;
            }
            rhs[row] -= factor * rhs[col];
        }
    }
    let mut x = [0.0; 3];
    for i in (0..3).rev() {
        let mut sum = rhs[i];
        for k in (i + 1)..3 {
            sum -= m[i][k] * x[k];
        }
        x[i] = sum / m[i][i];
        if !x[i].is_finite() {
            return None;
        }
    }
    Some(x)
}

fn radial_cost(pts_2d: &[[f64; 2]], a: f64, b: f64, r: f64) -> f64 {
    let mut sum = 0.0;
    for &[x, y] in pts_2d {
        let e = (x - a).dhypot(y - b) - r;
        sum += e * e;
    }
    sum
}

/// Fit an exact 3D circle to `points` (>= 3 non-collinear finite 3D points).
///
/// Uses PCA/Jacobi eigen-decomposition for the best-fit 3D plane, followed by
/// Kasa algebraic initialization and Levenberg-Marquardt geometric least-squares
/// refinement in the plane. Reports the exact maximum 3D Euclidean distance
/// from any input point to the fitted circle.
pub fn fit_circle_points(points: &[Vec3]) -> Result<CircleFit, i32> {
    if points.len() < 3 {
        return Err(ERR_TOO_FEW_POINTS);
    }
    if points.len() > MAX_FIT_POINTS {
        return Err(ERR_TOO_MANY_POINTS);
    }
    for p in points {
        if !all_finite(p) {
            return Err(ERR_NON_FINITE);
        }
    }

    let n = points.len() as f64;
    let mut mean = [0.0_f64; 3];
    for p in points {
        mean[0] += p[0];
        mean[1] += p[1];
        mean[2] += p[2];
    }
    mean[0] /= n;
    mean[1] /= n;
    mean[2] /= n;
    if !all_finite(&mean) {
        return Err(ERR_NON_FINITE);
    }

    let mut cov = [[0.0_f64; 3]; 3];
    for p in points {
        let d = sub(*p, mean);
        cov[0][0] += d[0] * d[0];
        cov[0][1] += d[0] * d[1];
        cov[0][2] += d[0] * d[2];
        cov[1][1] += d[1] * d[1];
        cov[1][2] += d[1] * d[2];
        cov[2][2] += d[2] * d[2];
    }
    cov[1][0] = cov[0][1];
    cov[2][0] = cov[0][2];
    cov[2][1] = cov[1][2];

    let trace = cov[0][0] + cov[1][1] + cov[2][2];
    if !trace.is_finite() || trace <= 1e-24 {
        return Err(ERR_COLLINEAR_OR_COINCIDENT);
    }

    let (evals, evecs) = jacobi_eigen_3x3(cov);
    if !evals[0].is_finite()
        || !evals[1].is_finite()
        || evals[0] <= 1e-24
        || evals[1] <= 1e-12 * evals[0]
    {
        return Err(ERR_COLLINEAR_OR_COINCIDENT);
    }

    let xaxis = normalize(evecs[0]).ok_or(ERR_COLLINEAR_OR_COINCIDENT)?;
    let proj = dot(evecs[1], xaxis);
    let y_ortho = [
        evecs[1][0] - proj * xaxis[0],
        evecs[1][1] - proj * xaxis[1],
        evecs[1][2] - proj * xaxis[2],
    ];
    let yaxis = normalize(y_ortho).ok_or(ERR_COLLINEAR_OR_COINCIDENT)?;
    let zaxis = normalize(cross(xaxis, yaxis)).ok_or(ERR_COLLINEAR_OR_COINCIDENT)?;

    let mut pts_2d = Vec::with_capacity(points.len());
    let mut sum_r2 = 0.0_f64;
    for p in points {
        let d = sub(*p, mean);
        let x = dot(d, xaxis);
        let y = dot(d, yaxis);
        sum_r2 += x * x + y * y;
        pts_2d.push([x, y]);
    }
    let mean_r2 = sum_r2 / n;

    let mut s_xx = 0.0_f64;
    let mut s_xy = 0.0_f64;
    let mut s_yy = 0.0_f64;
    let mut s_xz = 0.0_f64;
    let mut s_yz = 0.0_f64;
    for &[x, y] in &pts_2d {
        let z = (x * x + y * y) - mean_r2;
        s_xx += x * x;
        s_xy += x * y;
        s_yy += y * y;
        s_xz += x * z;
        s_yz += y * z;
    }

    let det = s_xx * s_yy - s_xy * s_xy;
    if !det.is_finite() || det <= 1e-24 * (s_xx * s_yy).max(1e-300) {
        return Err(ERR_COLLINEAR_OR_COINCIDENT);
    }

    let mut a = (s_yy * s_xz - s_xy * s_yz) / (2.0 * det);
    let mut b = (s_xx * s_yz - s_xy * s_xz) / (2.0 * det);
    let r2 = a * a + b * b + mean_r2;
    if !r2.is_finite() || r2 <= 0.0 {
        return Err(ERR_DEGENERATE_CIRCLE);
    }
    let mut r = r2.sqrt();

    // Levenberg-Marquardt refinement minimizing true geometric radial error.
    let mut cost = radial_cost(&pts_2d, a, b, r);
    let mut lambda = 1e-9_f64;
    for _ in 0..64 {
        let mut h = [[0.0_f64; 3]; 3];
        let mut g = [0.0_f64; 3];
        for &[x, y] in &pts_2d {
            let dx = x - a;
            let dy = y - b;
            let dist = dx.dhypot(dy);
            let e = dist - r;
            let (jx, jy) = if dist > 1e-15 {
                (-dx / dist, -dy / dist)
            } else {
                (0.0, 0.0)
            };
            let j = [jx, jy, -1.0];
            for row in 0..3 {
                g[row] -= j[row] * e;
                for col in 0..3 {
                    h[row][col] += j[row] * j[col];
                }
            }
        }
        let mut accepted = false;
        for _ in 0..16 {
            let mut damped = h;
            for (i, row) in damped.iter_mut().enumerate() {
                row[i] += lambda * (row[i].abs().max(1.0));
            }
            if let Some(delta) = solve_3x3(damped, g) {
                let na = a + delta[0];
                let nb = b + delta[1];
                let nr = r + delta[2];
                if na.is_finite() && nb.is_finite() && nr.is_finite() && nr > EPS_LEN {
                    let new_cost = radial_cost(&pts_2d, na, nb, nr);
                    if new_cost.is_finite() && new_cost < cost {
                        let step =
                            (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2])
                                .sqrt();
                        a = na;
                        b = nb;
                        r = nr;
                        cost = new_cost;
                        lambda = (lambda * 0.25).max(1e-15);
                        accepted = true;
                        if step <= 1e-13 * (1.0 + r) {
                            break;
                        }
                        break;
                    }
                }
            }
            lambda *= 10.0;
            if lambda > 1e12 {
                break;
            }
        }
        if !accepted {
            break;
        }
    }

    if !r.is_finite() || r <= EPS_LEN {
        return Err(ERR_DEGENERATE_CIRCLE);
    }

    let center = [
        mean[0] + a * xaxis[0] + b * yaxis[0],
        mean[1] + a * xaxis[1] + b * yaxis[1],
        mean[2] + a * xaxis[2] + b * yaxis[2],
    ];
    if !all_finite(&center) {
        return Err(ERR_NON_FINITE);
    }

    let mut max_deviation = 0.0_f64;
    for p in points {
        let w = sub(*p, center);
        let wu = dot(w, xaxis);
        let wv = dot(w, yaxis);
        let wn = dot(w, zaxis);
        let dev = (wu.dhypot(wv) - r).dhypot(wn);
        if !dev.is_finite() {
            return Err(ERR_NON_FINITE);
        }
        if dev > max_deviation {
            max_deviation = dev;
        }
    }

    Ok(CircleFit {
        frame: CircleFrame {
            center,
            xaxis,
            yaxis,
            zaxis,
        },
        radius: r,
        max_deviation,
    })
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn pack_frame(frame: CircleFrame) -> [f64; 12] {
    [
        frame.center[0],
        frame.center[1],
        frame.center[2],
        frame.xaxis[0],
        frame.xaxis[1],
        frame.xaxis[2],
        frame.yaxis[0],
        frame.yaxis[1],
        frame.yaxis[2],
        frame.zaxis[0],
        frame.zaxis[1],
        frame.zaxis[2],
    ]
}

fn pack_fit(fit: CircleFit) -> [f64; 14] {
    let f = pack_frame(fit.frame);
    [
        f[0],
        f[1],
        f[2],
        f[3],
        f[4],
        f[5],
        f[6],
        f[7],
        f[8],
        f[9],
        f[10],
        f[11],
        fit.radius,
        fit.max_deviation,
    ]
}

/// C ABI export for `Circle AroundCurve` frame construction.
///
/// # Safety
/// - `center` must point to 3 readable `f64` values.
/// - `tangent` must point to 3 readable `f64` values.
/// - `out_frame` must point to 12 writable `f64` values (may be uninitialized)
///   and must not overlap `center` or `tangent`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_circle_around_curve_frame_v1(
    center: *const f64,
    tangent: *const f64,
    out_frame: *mut f64,
) -> i32 {
    if !crate::raw_span_is_valid(center, 3)
        || !crate::raw_span_is_valid(tangent, 3)
        || !crate::raw_span_is_valid(out_frame.cast_const(), 12)
    {
        return ERR_INVALID_POINTER;
    }
    let (Some(r_center), Some(r_tangent), Some(r_out)) = (
        byte_range(center, 3),
        byte_range(tangent, 3),
        byte_range(out_frame.cast_const(), 12),
    ) else {
        return ERR_INVALID_POINTER;
    };
    if ranges_overlap(r_center, r_out) || ranges_overlap(r_tangent, r_out) {
        return ERR_INVALID_POINTER;
    }
    let (Some(c_slice), Some(t_slice)) = (unsafe { crate::checked_slice(center, 3) }, unsafe {
        crate::checked_slice(tangent, 3)
    }) else {
        return ERR_INVALID_POINTER;
    };
    let frame = match around_curve_frame(
        [c_slice[0], c_slice[1], c_slice[2]],
        [t_slice[0], t_slice[1], t_slice[2]],
    ) {
        Ok(f) => f,
        Err(code) => return code,
    };
    let packed = pack_frame(frame);
    unsafe {
        ptr::copy_nonoverlapping(packed.as_ptr(), out_frame, 12);
    }
    OK
}

/// C ABI export for `Circle Orientation` frame construction.
///
/// # Safety
/// - `center` must point to 3 readable `f64` values.
/// - `normal_point` must point to 3 readable `f64` values.
/// - `out_frame` must point to 12 writable `f64` values (may be uninitialized)
///   and must not overlap `center` or `normal_point`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_circle_orientation_frame_v1(
    center: *const f64,
    normal_point: *const f64,
    out_frame: *mut f64,
) -> i32 {
    if !crate::raw_span_is_valid(center, 3)
        || !crate::raw_span_is_valid(normal_point, 3)
        || !crate::raw_span_is_valid(out_frame.cast_const(), 12)
    {
        return ERR_INVALID_POINTER;
    }
    let (Some(r_center), Some(r_normal), Some(r_out)) = (
        byte_range(center, 3),
        byte_range(normal_point, 3),
        byte_range(out_frame.cast_const(), 12),
    ) else {
        return ERR_INVALID_POINTER;
    };
    if ranges_overlap(r_center, r_out) || ranges_overlap(r_normal, r_out) {
        return ERR_INVALID_POINTER;
    }
    let (Some(c_slice), Some(n_slice)) = (unsafe { crate::checked_slice(center, 3) }, unsafe {
        crate::checked_slice(normal_point, 3)
    }) else {
        return ERR_INVALID_POINTER;
    };
    let frame = match orientation_frame(
        [c_slice[0], c_slice[1], c_slice[2]],
        [n_slice[0], n_slice[1], n_slice[2]],
    ) {
        Ok(f) => f,
        Err(code) => return code,
    };
    let packed = pack_frame(frame);
    unsafe {
        ptr::copy_nonoverlapping(packed.as_ptr(), out_frame, 12);
    }
    OK
}

/// C ABI export for `Circle FitPoints` 3D best-fit circle solver.
///
/// # Safety
/// - `points` must point to `point_count * 3` readable `f64` values (or be null
///   when `point_count == 0`).
/// - `out_fit` must point to 14 writable `f64` values (may be uninitialized)
///   and must not overlap `points`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_circle_fit_points_v1(
    points: *const f64,
    point_count: usize,
    out_fit: *mut f64,
) -> i32 {
    if !crate::raw_span_is_valid(out_fit.cast_const(), 14) {
        return ERR_INVALID_POINTER;
    }
    let Some(coord_count) = point_count.checked_mul(3) else {
        return ERR_INVALID_POINTER;
    };
    if !crate::raw_span_is_valid(points, coord_count) {
        return ERR_INVALID_POINTER;
    }
    let (Some(r_pts), Some(r_out)) = (
        byte_range(points, coord_count),
        byte_range(out_fit.cast_const(), 14),
    ) else {
        return ERR_INVALID_POINTER;
    };
    if ranges_overlap(r_pts, r_out) {
        return ERR_INVALID_POINTER;
    }
    if point_count < 3 {
        return ERR_TOO_FEW_POINTS;
    }
    if point_count > MAX_FIT_POINTS {
        return ERR_TOO_MANY_POINTS;
    }
    let Some(raw) = (unsafe { crate::checked_slice(points, coord_count) }) else {
        return ERR_INVALID_POINTER;
    };
    let mut pts = Vec::with_capacity(point_count);
    for chunk in raw.chunks_exact(3) {
        pts.push([chunk[0], chunk[1], chunk[2]]);
    }
    let fit = match fit_circle_points(&pts) {
        Ok(f) => f,
        Err(code) => return code,
    };
    let packed = pack_fit(fit);
    unsafe {
        ptr::copy_nonoverlapping(packed.as_ptr(), out_fit, 14);
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn assert_orthonormal_right_handed(frame: CircleFrame, expected_z: Vec3) {
        assert!((norm(frame.xaxis) - 1.0).abs() < 1e-12);
        assert!((norm(frame.yaxis) - 1.0).abs() < 1e-12);
        assert!((norm(frame.zaxis) - 1.0).abs() < 1e-12);
        assert!(dot(frame.xaxis, frame.yaxis).abs() < 1e-12);
        assert!(dot(frame.xaxis, frame.zaxis).abs() < 1e-12);
        assert!(dot(frame.yaxis, frame.zaxis).abs() < 1e-12);
        let c = cross(frame.xaxis, frame.yaxis);
        assert!(norm(sub(c, frame.zaxis)) < 1e-12);
        let ez = normalize(expected_z).unwrap();
        assert!(norm(sub(frame.zaxis, ez)) < 1e-12);
    }

    #[test]
    fn around_curve_frame_handles_general_and_vertical_tangents() {
        let f1 = around_curve_frame([1.0, 2.0, 3.0], [3.0, 4.0, 0.0]).unwrap();
        assert_eq!(f1.center, [1.0, 2.0, 3.0]);
        assert_orthonormal_right_handed(f1, [3.0, 4.0, 0.0]);

        // Nearly parallel to World +Z triggers deterministic +X fallback.
        let f2 = around_curve_frame([0.0, 0.0, 5.0], [0.0, 0.0, 2.0]).unwrap();
        assert_orthonormal_right_handed(f2, [0.0, 0.0, 1.0]);

        let f3 = around_curve_frame([0.0, 0.0, -5.0], [0.0, 0.0, -3.0]).unwrap();
        assert_orthonormal_right_handed(f3, [0.0, 0.0, -1.0]);

        assert_eq!(
            around_curve_frame([0.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
            Err(ERR_DEGENERATE_TANGENT)
        );
        assert_eq!(
            around_curve_frame([f64::NAN, 0.0, 0.0], [1.0, 0.0, 0.0]),
            Err(ERR_NON_FINITE)
        );
    }

    #[test]
    fn orientation_frame_matches_normal_direction_and_refuses_coincident() {
        let f = orientation_frame([1.0, -2.0, 3.0], [1.0, 2.0, 6.0]).unwrap();
        assert_eq!(f.center, [1.0, -2.0, 3.0]);
        assert_orthonormal_right_handed(f, [0.0, 4.0, 3.0]);

        assert_eq!(
            orientation_frame([1.0, 2.0, 3.0], [1.0, 2.0, 3.0]),
            Err(ERR_DEGENERATE_NORMAL)
        );
        assert_eq!(
            orientation_frame([1.0, 2.0, 3.0], [1.0, f64::INFINITY, 3.0]),
            Err(ERR_NON_FINITE)
        );
    }

    #[test]
    fn fit_points_exact_xy_and_tilted_3d_circles() {
        let xy = [
            [5.0, 0.0, 0.0],
            [0.0, 5.0, 0.0],
            [-5.0, 0.0, 0.0],
            [0.0, -5.0, 0.0],
        ];
        let fit = fit_circle_points(&xy).unwrap();
        assert!(norm(sub(fit.frame.center, [0.0, 0.0, 0.0])) < 1e-12);
        assert!((fit.radius - 5.0).abs() < 1e-12);
        assert!(fit.max_deviation < 1e-12);
        assert!((fit.frame.zaxis[2].abs() - 1.0).abs() < 1e-12);

        // Tilted 3D circle centered at (1, 2, 3), radius 4, normal (0, -0.8, 0.6)
        let c0 = [1.0, 2.0, 3.0];
        let u = [1.0, 0.0, 0.0];
        let v = [0.0, 0.6, 0.8];
        let r0 = 4.0;
        let angles: [f64; 6] = [0.1, 0.9, 1.8, 2.7, 3.9, 5.2];
        let pts: Vec<Vec3> = angles
            .iter()
            .map(|&t| {
                [
                    c0[0] + r0 * (t.dcos() * u[0] + t.dsin() * v[0]),
                    c0[1] + r0 * (t.dcos() * u[1] + t.dsin() * v[1]),
                    c0[2] + r0 * (t.dcos() * u[2] + t.dsin() * v[2]),
                ]
            })
            .collect();
        let fit3d = fit_circle_points(&pts).unwrap();
        assert!(norm(sub(fit3d.frame.center, c0)) < 1e-11);
        assert!((fit3d.radius - r0).abs() < 1e-11);
        assert!(fit3d.max_deviation < 1e-11);
        let expected_n = cross(u, v);
        assert!((dot(fit3d.frame.zaxis, expected_n).abs() - 1.0).abs() < 1e-11);
    }

    #[test]
    fn fit_points_noisy_circle_reports_positive_max_deviation() {
        let mut pts = Vec::new();
        for k in 0..8 {
            let t = (k as f64) * std::f64::consts::TAU / 8.0;
            let dr = if k % 2 == 0 { 0.1 } else { -0.1 };
            let r = 10.0 + dr;
            pts.push([r * t.dcos(), r * t.dsin(), 0.0]);
        }
        let fit = fit_circle_points(&pts).unwrap();
        assert!(norm(sub(fit.frame.center, [0.0, 0.0, 0.0])) < 1e-9);
        assert!((fit.radius - 10.0).abs() < 1e-9);
        assert!((fit.max_deviation - 0.1).abs() < 1e-9);
    }

    #[test]
    fn fit_points_refuses_degenerate_inputs() {
        assert_eq!(
            fit_circle_points(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]),
            Err(ERR_TOO_FEW_POINTS)
        );
        assert_eq!(
            fit_circle_points(&[[0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [2.0, 2.0, 2.0]]),
            Err(ERR_COLLINEAR_OR_COINCIDENT)
        );
        assert_eq!(
            fit_circle_points(&[[2.0, 2.0, 2.0], [2.0, 2.0, 2.0], [2.0, 2.0, 2.0]]),
            Err(ERR_COLLINEAR_OR_COINCIDENT)
        );
        assert_eq!(
            fit_circle_points(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, f64::NAN, 0.0]]),
            Err(ERR_NON_FINITE)
        );
    }

    #[test]
    fn ffi_handles_maybe_uninit_outputs_and_rejects_overlap() {
        // AroundCurve with MaybeUninit output
        let center = [1.0, 2.0, 3.0];
        let tangent = [0.0, 1.0, 0.0];
        let mut out_uninit = MaybeUninit::<[f64; 12]>::uninit();
        let rc = unsafe {
            narwhal_pure_core_circle_around_curve_frame_v1(
                center.as_ptr(),
                tangent.as_ptr(),
                out_uninit.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc, OK);
        let out = unsafe { out_uninit.assume_init() };
        assert_eq!(&out[0..3], &center);
        assert!((out[10] - 1.0).abs() < 1e-12);

        // Overlap rejection for AroundCurve
        let mut shared = [0.0_f64; 12];
        shared[0..3].copy_from_slice(&center);
        shared[3..6].copy_from_slice(&tangent);
        let rc_overlap = unsafe {
            narwhal_pure_core_circle_around_curve_frame_v1(
                shared.as_ptr(),
                shared.as_ptr().add(3),
                shared.as_mut_ptr(),
            )
        };
        assert_eq!(rc_overlap, ERR_INVALID_POINTER);

        // Orientation with MaybeUninit output + error path
        let mut out_orient = MaybeUninit::<[f64; 12]>::uninit();
        let rc_err = unsafe {
            narwhal_pure_core_circle_orientation_frame_v1(
                center.as_ptr(),
                center.as_ptr(),
                out_orient.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc_err, ERR_DEGENERATE_NORMAL);

        let normal_pt = [1.0, 2.0, 7.0];
        let rc_ok = unsafe {
            narwhal_pure_core_circle_orientation_frame_v1(
                center.as_ptr(),
                normal_pt.as_ptr(),
                out_orient.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc_ok, OK);
        let orient = unsafe { out_orient.assume_init() };
        assert!((orient[11] - 1.0).abs() < 1e-12);

        // FitPoints with MaybeUninit output, error path, and overlap rejection
        let pts: [f64; 12] = [5.0, 0.0, 0.0, 0.0, 5.0, 0.0, -5.0, 0.0, 0.0, 0.0, -5.0, 0.0];
        let mut out_fit = MaybeUninit::<[f64; 14]>::uninit();
        let rc_few = unsafe {
            narwhal_pure_core_circle_fit_points_v1(
                pts.as_ptr(),
                2,
                out_fit.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc_few, ERR_TOO_FEW_POINTS);

        let rc_fit = unsafe {
            narwhal_pure_core_circle_fit_points_v1(
                pts.as_ptr(),
                4,
                out_fit.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc_fit, OK);
        let fit = unsafe { out_fit.assume_init() };
        assert!((fit[12] - 5.0).abs() < 1e-12);
        assert!(fit[13] < 1e-12);

        let mut fit_overlap = [0.0_f64; 14];
        fit_overlap[0..12].copy_from_slice(&pts);
        let rc_fit_overlap = unsafe {
            narwhal_pure_core_circle_fit_points_v1(
                fit_overlap.as_ptr(),
                4,
                fit_overlap.as_mut_ptr(),
            )
        };
        assert_eq!(rc_fit_overlap, ERR_INVALID_POINTER);
    }
}
