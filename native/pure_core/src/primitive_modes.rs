//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure 3D primitive construction-mode solvers for `Sphere`, `Cylinder`, and `Cone`.
//!
//! Computes exact analytic centers, radii, and right-handed orthonormal base frames
//! (`xaxis`, `yaxis`, `zaxis`) for `2Point`, `3Point`, `Vertical`, `Orientation`,
//! `AroundCurve`, and `FitPoints` (3D least-squares sphere fit and PCA best-fit
//! plane + 2D least-squares circle fit).
//!
//! Output layout for every C ABI solver is 13 `f64` values written to a caller-owned
//! buffer: `[cx, cy, cz, radius, xx, xy, xz, yx, yy, yz, zx, zy, zz]`.
//! Python owns command prompting, exact OCCT/rhino3dm solid creation, recipes, and
//! single-step Undo recording.
#[cfg(test)]
use crate::detmath::DetMath;

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_INVALID: i32 = -1;
pub const ERR_DEGENERATE: i32 = -2;
pub const ERR_DEGENERATE_SIDE: i32 = -3;

/// Number of `f64` values in the serialized output frame.
pub const FRAME_LEN: usize = 13;

/// Number of `f64` values in serialized rectangle corners (`4 * 3`).
pub const RECT_CORNERS_LEN: usize = 12;

/// OURS: Conservative point-count admission cap for `FitPoints` to bound memory
/// and runtime on malformed or hostile inputs.
pub const MAX_FIT_POINTS: usize = 1_000_000;

const EPS: f64 = 1e-12;
const EIG_REL_TOL: f64 = 1e-12;
const COLLINEAR_TOL: f64 = 1e-24;

/// A solved primitive center, positive radius, and right-handed orthonormal frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrimitiveFrame {
    pub center: [f64; 3],
    pub radius: f64,
    pub xaxis: [f64; 3],
    pub yaxis: [f64; 3],
    pub zaxis: [f64; 3],
}

impl PrimitiveFrame {
    pub fn to_array(self) -> [f64; FRAME_LEN] {
        [
            self.center[0],
            self.center[1],
            self.center[2],
            self.radius,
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

#[inline]
fn all_finite3(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

#[inline]
fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn scale3(v: [f64; 3], s: f64) -> [f64; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn norm3(v: [f64; 3]) -> f64 {
    dot3(v, v).sqrt()
}

fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    if !all_finite3(v) {
        return None;
    }
    let len = norm3(v);
    if !len.is_finite() || len <= EPS {
        return None;
    }
    let out = [v[0] / len, v[1] / len, v[2] / len];
    all_finite3(out).then_some(out)
}

/// Construct a deterministic right-handed orthonormal frame `(x, y, z)` from unit
/// normal `z` and preferred reference vectors.
///
/// OURS: When the preferred reference direction is parallel to `z`, fall back
/// deterministically to the world cardinal axis least aligned with `z`.
fn frame_from_normal(
    z: [f64; 3],
    preferred_x: Option<[f64; 3]>,
    fallback_x: Option<[f64; 3]>,
) -> Option<([f64; 3], [f64; 3], [f64; 3])> {
    let z = normalize3(z)?;
    let candidates = [
        preferred_x,
        fallback_x,
        Some([1.0, 0.0, 0.0]),
        Some([0.0, 1.0, 0.0]),
        Some([0.0, 0.0, 1.0]),
    ];
    for cand in candidates.into_iter().flatten() {
        if !all_finite3(cand) {
            continue;
        }
        let proj = sub3(cand, scale3(z, dot3(cand, z)));
        if let Some(x) = normalize3(proj) {
            if let Some(y) = normalize3(cross3(z, x)) {
                return Some((x, y, z));
            }
        }
    }
    None
}

fn validate_frame(frame: PrimitiveFrame) -> Result<PrimitiveFrame, i32> {
    if !all_finite3(frame.center)
        || !frame.radius.is_finite()
        || frame.radius <= EPS
        || !all_finite3(frame.xaxis)
        || !all_finite3(frame.yaxis)
        || !all_finite3(frame.zaxis)
    {
        return Err(ERR_DEGENERATE);
    }
    Ok(frame)
}

/// Solve `2Point` mode: center is midpoint of `p1` and `p2`, radius is half their
/// distance, and base circle lies parallel to `(plane_xaxis, plane_yaxis)`.
///
/// OURS: Keep the plane's `+Z` normal (`plane_xaxis x plane_yaxis`) unchanged so
/// cylinder/cone heights always follow the active CPlane normal.
pub fn solve_2point(
    p1: [f64; 3],
    p2: [f64; 3],
    plane_xaxis: [f64; 3],
    plane_yaxis: [f64; 3],
) -> Result<PrimitiveFrame, i32> {
    if !all_finite3(p1)
        || !all_finite3(p2)
        || !all_finite3(plane_xaxis)
        || !all_finite3(plane_yaxis)
    {
        return Err(ERR_INVALID);
    }
    let delta = sub3(p2, p1);
    let dist = norm3(delta);
    if !dist.is_finite() || dist <= EPS {
        return Err(ERR_DEGENERATE);
    }
    let Some(z) = normalize3(cross3(plane_xaxis, plane_yaxis)) else {
        return Err(ERR_DEGENERATE);
    };
    let Some((x, y, z)) = frame_from_normal(z, Some(plane_xaxis), Some(plane_yaxis)) else {
        return Err(ERR_DEGENERATE);
    };
    let center = [
        0.5 * (p1[0] + p2[0]),
        0.5 * (p1[1] + p2[1]),
        0.5 * (p1[2] + p2[2]),
    ];
    validate_frame(PrimitiveFrame {
        center,
        radius: 0.5 * dist,
        xaxis: x,
        yaxis: y,
        zaxis: z,
    })
}

/// Solve `3Point` mode: circumcenter, circumradius, and plane frame through
/// three non-collinear 3D points `p1`, `p2`, `p3`.
pub fn solve_3point(p1: [f64; 3], p2: [f64; 3], p3: [f64; 3]) -> Result<PrimitiveFrame, i32> {
    if !all_finite3(p1) || !all_finite3(p2) || !all_finite3(p3) {
        return Err(ERR_INVALID);
    }
    let u = sub3(p2, p1);
    let v = sub3(p3, p1);
    let n = cross3(u, v);
    let nn = dot3(n, n);
    let uu = dot3(u, u);
    let vv = dot3(v, v);
    if !nn.is_finite() || nn <= COLLINEAR_TOL * (uu * vv).max(1e-300) {
        return Err(ERR_DEGENERATE);
    }
    let a = cross3(v, n);
    let b = cross3(n, u);
    let denom = 2.0 * nn;
    let center = [
        p1[0] + (uu * a[0] + vv * b[0]) / denom,
        p1[1] + (uu * a[1] + vv * b[1]) / denom,
        p1[2] + (uu * a[2] + vv * b[2]) / denom,
    ];
    let radius = norm3(sub3(p1, center));
    let Some(z) = normalize3(n) else {
        return Err(ERR_DEGENERATE);
    };
    let Some(x) = normalize3(sub3(p1, center)) else {
        return Err(ERR_DEGENERATE);
    };
    let Some(y) = normalize3(cross3(z, x)) else {
        return Err(ERR_DEGENERATE);
    };
    validate_frame(PrimitiveFrame {
        center,
        radius,
        xaxis: x,
        yaxis: y,
        zaxis: z,
    })
}

/// Solve `Vertical` mode for a base circle standing perpendicular to the active
/// CPlane (mirroring `Circle Vertical`).
///
/// OURS: The base circle lies in the vertical plane `(center, u, n)` where `n` is
/// the CPlane normal and `u` is the horizontal unit vector from `center` toward
/// `pick`. The base normal is `u x n`, so cylinder/cone height runs perpendicular
/// to the vertical base circle. Pass `locked_radius == 0.0` to use `|pick - center|`.
pub fn solve_vertical(
    center: [f64; 3],
    pick: [f64; 3],
    plane_zaxis: [f64; 3],
    locked_radius: f64,
) -> Result<PrimitiveFrame, i32> {
    if !all_finite3(center)
        || !all_finite3(pick)
        || !all_finite3(plane_zaxis)
        || !locked_radius.is_finite()
        || locked_radius < 0.0
    {
        return Err(ERR_INVALID);
    }
    let Some(n) = normalize3(plane_zaxis) else {
        return Err(ERR_DEGENERATE);
    };
    let d = sub3(pick, center);
    let d_horiz = sub3(d, scale3(n, dot3(d, n)));
    let Some(u) = normalize3(d_horiz) else {
        return Err(ERR_DEGENERATE);
    };
    let Some(z) = normalize3(cross3(u, n)) else {
        return Err(ERR_DEGENERATE);
    };
    let radius = if locked_radius > 0.0 {
        locked_radius
    } else {
        norm3(d)
    };
    validate_frame(PrimitiveFrame {
        center,
        radius,
        xaxis: u,
        yaxis: n,
        zaxis: z,
    })
}

/// Solve `Orientation` mode: sphere center, pole direction `(axis_point - center)`,
/// and positive radius.
///
/// OURS: Refuses coincident `center` and `axis_point` (`ERR_DEGENERATE`) and
/// constructs a deterministic right-handed frame with `zaxis` along the pole.
pub fn solve_orientation(
    center: [f64; 3],
    axis_point: [f64; 3],
    radius: f64,
    fallback_x: [f64; 3],
    fallback_y: [f64; 3],
) -> Result<PrimitiveFrame, i32> {
    if !all_finite3(center)
        || !all_finite3(axis_point)
        || !radius.is_finite()
        || !all_finite3(fallback_x)
        || !all_finite3(fallback_y)
    {
        return Err(ERR_INVALID);
    }
    if radius <= EPS {
        return Err(ERR_DEGENERATE);
    }
    let Some(z) = normalize3(sub3(axis_point, center)) else {
        return Err(ERR_DEGENERATE);
    };
    let Some((x, y, z)) = frame_from_normal(z, Some(fallback_x), Some(fallback_y)) else {
        return Err(ERR_DEGENERATE);
    };
    validate_frame(PrimitiveFrame {
        center,
        radius,
        xaxis: x,
        yaxis: y,
        zaxis: z,
    })
}

/// Solve `AroundCurve` mode: base circle centered at `point_on_curve` in the plane
/// perpendicular to `tangent`, with positive `radius`.
///
/// OURS: `zaxis` is the unit curve tangent; `xaxis` is built by projecting `ref_up`
/// perpendicular to `zaxis` with deterministic world-axis fallback.
pub fn solve_around_curve(
    point_on_curve: [f64; 3],
    tangent: [f64; 3],
    radius: f64,
    ref_up: [f64; 3],
) -> Result<PrimitiveFrame, i32> {
    if !all_finite3(point_on_curve)
        || !all_finite3(tangent)
        || !radius.is_finite()
        || !all_finite3(ref_up)
    {
        return Err(ERR_INVALID);
    }
    if radius <= EPS {
        return Err(ERR_DEGENERATE);
    }
    let Some(z) = normalize3(tangent) else {
        return Err(ERR_DEGENERATE);
    };
    let Some((x, y, z)) = frame_from_normal(z, Some(ref_up), None) else {
        return Err(ERR_DEGENERATE);
    };
    validate_frame(PrimitiveFrame {
        center: point_on_curve,
        radius,
        xaxis: x,
        yaxis: y,
        zaxis: z,
    })
}

/// Jacobi eigen-decomposition of a 3x3 symmetric matrix `m`.
/// Returns eigenvalues sorted descending `l0 >= l1 >= l2` and corresponding
/// right-handed orthonormal eigenvectors `(e0, e1, e2)`.
fn jacobi_sym3(mut a: [[f64; 3]; 3]) -> ([f64; 3], [[f64; 3]; 3]) {
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..64 {
        // Pick largest off-diagonal entry.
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
    // Ensure right-handed basis e0 x e1 = e2.
    if dot3(cross3(e0, e1), e2) < 0.0 {
        e2 = scale3(e2, -1.0);
    }
    // OURS: Canonicalize plane normal orientation deterministically so coplanar
    // XY inputs yield +Z rather than an arbitrary sign.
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

/// Solve `FitPoints` for `Sphere`: 3D algebraic least-squares (Kasa) sphere fit
/// over `>= 4` non-coplanar points.
///
/// OURS: Uses centroid-shifted normal equations solved via symmetric 3x3 Jacobi
/// eigen-decomposition, refusing coplanar/collinear/coincident inputs when the
/// smallest scatter eigenvalue is below `1e-12 * max_eigenvalue`.
pub fn solve_fit_sphere(points: &[[f64; 3]]) -> Result<PrimitiveFrame, i32> {
    if points.len() > MAX_FIT_POINTS {
        return Err(ERR_INVALID);
    }
    for &p in points {
        if !all_finite3(p) {
            return Err(ERR_INVALID);
        }
    }
    if points.len() < 4 {
        return Err(ERR_DEGENERATE);
    }

    let n = points.len() as f64;
    let mut mean = [0.0; 3];
    for &p in points {
        mean[0] += p[0];
        mean[1] += p[1];
        mean[2] += p[2];
    }
    mean = scale3(mean, 1.0 / n);

    let mut scatter = [[0.0; 3]; 3];
    let mut rhs = [0.0; 3];
    let mut sum_sq = 0.0;
    for &p in points {
        let q = sub3(p, mean);
        let q2 = dot3(q, q);
        sum_sq += q2;
        rhs[0] += q[0] * q2;
        rhs[1] += q[1] * q2;
        rhs[2] += q[2] * q2;
        for i in 0..3 {
            for j in 0..3 {
                scatter[i][j] += q[i] * q[j];
            }
        }
    }

    let (evals, evecs) = jacobi_sym3(scatter);
    if !evals[0].is_finite() || evals[0] <= COLLINEAR_TOL || evals[2] <= EIG_REL_TOL * evals[0] {
        return Err(ERR_DEGENERATE);
    }

    // Solve 2 * S * c = rhs in the eigenbasis of S.
    let mut c = [0.0; 3];
    for k in 0..3 {
        let coeff = dot3(evecs[k], rhs) / (2.0 * evals[k]);
        c = add3(c, scale3(evecs[k], coeff));
    }
    let r_sq = (sum_sq / n) + dot3(c, c);
    if !r_sq.is_finite() || r_sq <= EPS * EPS {
        return Err(ERR_DEGENERATE);
    }
    let center = add3(mean, c);
    validate_frame(PrimitiveFrame {
        center,
        radius: r_sq.sqrt(),
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 1.0, 0.0],
        zaxis: [0.0, 0.0, 1.0],
    })
}

/// Solve `FitPoints` for `Cylinder` / `Cone` base circle: PCA best-fit plane
/// combined with 2D algebraic least-squares (Kasa) circle fit over `>= 3`
/// non-collinear points.
///
/// OURS: Projects points onto the top two principal axes `(e0, e1)` of the
/// centroid-shifted scatter matrix (where the 2D scatter matrix is diagonal),
/// refusing collinear or coincident inputs when `lambda_1 <= 1e-12 * lambda_0`.
pub fn solve_fit_circle(points: &[[f64; 3]]) -> Result<PrimitiveFrame, i32> {
    if points.len() > MAX_FIT_POINTS {
        return Err(ERR_INVALID);
    }
    for &p in points {
        if !all_finite3(p) {
            return Err(ERR_INVALID);
        }
    }
    if points.len() < 3 {
        return Err(ERR_DEGENERATE);
    }

    let n = points.len() as f64;
    let mut mean = [0.0; 3];
    for &p in points {
        mean[0] += p[0];
        mean[1] += p[1];
        mean[2] += p[2];
    }
    mean = scale3(mean, 1.0 / n);

    let mut scatter = [[0.0; 3]; 3];
    for &p in points {
        let q = sub3(p, mean);
        for i in 0..3 {
            for j in 0..3 {
                scatter[i][j] += q[i] * q[j];
            }
        }
    }

    let (evals, evecs) = jacobi_sym3(scatter);
    if !evals[0].is_finite() || evals[0] <= COLLINEAR_TOL || evals[1] <= EIG_REL_TOL * evals[0] {
        return Err(ERR_DEGENERATE);
    }
    let e0 = evecs[0];
    let e1 = evecs[1];
    let e2 = evecs[2];

    let mut ru = 0.0;
    let mut rv = 0.0;
    let mut sum_uv2 = 0.0;
    for &p in points {
        let q = sub3(p, mean);
        let u = dot3(q, e0);
        let v = dot3(q, e1);
        let uv2 = u * u + v * v;
        sum_uv2 += uv2;
        ru += u * uv2;
        rv += v * uv2;
    }

    let cu = ru / (2.0 * evals[0]);
    let cv = rv / (2.0 * evals[1]);
    let r_sq = (sum_uv2 / n) + cu * cu + cv * cv;
    if !r_sq.is_finite() || r_sq <= EPS * EPS {
        return Err(ERR_DEGENERATE);
    }
    let center = add3(mean, add3(scale3(e0, cu), scale3(e1, cv)));
    validate_frame(PrimitiveFrame {
        center,
        radius: r_sq.sqrt(),
        xaxis: e0,
        yaxis: e1,
        zaxis: e2,
    })
}

fn read_vec3(ptr: *const f64) -> Option<[f64; 3]> {
    let slice = unsafe { checked_slice(ptr, 3) }?;
    Some([slice[0], slice[1], slice[2]])
}

/// Solve `Rectangle` / `Plane` `EdgeMidpoint` mode: given the midpoint `M` of
/// the first edge, an endpoint `E` of that edge, a location `S` on the opposite
/// side, and the active CPlane basis `(plane_xaxis, plane_yaxis)`, return the
/// four world-space corners `[P0, P1, P2, P3]` in order around the rectangle.
///
/// OURS (#450): Project both the half-edge `E - M` and the side offset `S - M`
/// into the active CPlane `(x, y)` plane so rotated and non-World CPlanes
/// rotate the corners cleanly while preserving `M`'s elevation. The first edge
/// spans `P0 = M - h` to `P1 = M + h` (full length `2 * |h|`). The width vector
/// `w` is the in-plane component of `S - M` perpendicular to `u = h / |h|`,
/// giving `P2 = M + h + w` and `P3 = M - h + w`.
///
/// Refuses with:
/// - `ERR_INVALID` on non-finite coordinates;
/// - `ERR_DEGENERATE` on a degenerate CPlane basis or zero-length half-edge (`|h| <= EPS`);
/// - `ERR_DEGENERATE_SIDE` when `S` lies on the edge line (`|w| <= EPS * |s|.max(1.0)`).
pub fn solve_rect_edge_midpoint(
    midpoint: [f64; 3],
    edge_end: [f64; 3],
    side_point: [f64; 3],
    plane_xaxis: [f64; 3],
    plane_yaxis: [f64; 3],
) -> Result<[[f64; 3]; 4], i32> {
    if !all_finite3(midpoint)
        || !all_finite3(edge_end)
        || !all_finite3(side_point)
        || !all_finite3(plane_xaxis)
        || !all_finite3(plane_yaxis)
    {
        return Err(ERR_INVALID);
    }
    let Some(z) = normalize3(cross3(plane_xaxis, plane_yaxis)) else {
        return Err(ERR_DEGENERATE);
    };
    let Some((x, y, _z)) = frame_from_normal(z, Some(plane_xaxis), Some(plane_yaxis)) else {
        return Err(ERR_DEGENERATE);
    };

    let raw_h = sub3(edge_end, midpoint);
    let hu = dot3(raw_h, x);
    let hv = dot3(raw_h, y);
    let h = add3(scale3(x, hu), scale3(y, hv));
    let h_len = norm3(h);
    if !h_len.is_finite() || h_len <= EPS {
        return Err(ERR_DEGENERATE);
    }
    let u = scale3(h, 1.0 / h_len);

    let raw_s = sub3(side_point, midpoint);
    let su = dot3(raw_s, x);
    let sv = dot3(raw_s, y);
    let s = add3(scale3(x, su), scale3(y, sv));
    let s_len = norm3(s);
    if !s_len.is_finite() {
        return Err(ERR_INVALID);
    }
    let w = sub3(s, scale3(u, dot3(s, u)));
    let w_len = norm3(w);
    if !w_len.is_finite() || w_len <= EPS * s_len.max(1.0) {
        return Err(ERR_DEGENERATE_SIDE);
    }

    let p0 = sub3(midpoint, h);
    let p1 = add3(midpoint, h);
    let p2 = add3(p1, w);
    let p3 = add3(p0, w);
    if !all_finite3(p0) || !all_finite3(p1) || !all_finite3(p2) || !all_finite3(p3) {
        return Err(ERR_DEGENERATE);
    }
    Ok([p0, p1, p2, p3])
}

fn validate_out_and_overlaps_n(
    inputs: &[(*const f64, usize)],
    out: *mut f64,
    out_len: usize,
    min_len: usize,
) -> Result<(), i32> {
    if !raw_span_is_valid(out.cast_const(), out_len) {
        return Err(ERR_INVALID);
    }
    for &(in_ptr, in_len) in inputs {
        if !raw_span_is_valid(in_ptr, in_len) {
            return Err(ERR_INVALID);
        }
        if ranges_overlap(in_ptr, in_len, out.cast_const(), out_len) {
            return Err(ERR_INVALID);
        }
    }
    if out_len < min_len {
        return Err(ERR_SHORT);
    }
    if out.is_null() {
        return Err(ERR_INVALID);
    }
    Ok(())
}

fn validate_out_and_overlaps(
    inputs: &[(*const f64, usize)],
    out: *mut f64,
    out_len: usize,
) -> Result<(), i32> {
    validate_out_and_overlaps_n(inputs, out, out_len, FRAME_LEN)
}

/// C ABI wrapper for [`solve_rect_edge_midpoint`].
///
/// Writes 12 `f64` values `[p0x, p0y, p0z, p1x, p1y, p1z, p2x, p2y, p2z, p3x, p3y, p3z]`
/// on success (`OK`), and writes nothing on any error.
///
/// # Safety
/// `midpoint`, `edge_end`, `side_point`, `plane_x`, and `plane_y` must each reference
/// 3 initialized `f64` values; `out` must reference `out_len` writable `f64` slots
/// disjoint from all input spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_rect_edge_midpoint_v1(
    midpoint: *const f64,
    edge_end: *const f64,
    side_point: *const f64,
    plane_x: *const f64,
    plane_y: *const f64,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if let Err(code) = validate_out_and_overlaps_n(
        &[
            (midpoint, 3),
            (edge_end, 3),
            (side_point, 3),
            (plane_x, 3),
            (plane_y, 3),
        ],
        out,
        out_len,
        RECT_CORNERS_LEN,
    ) {
        return code;
    }
    let (Some(m), Some(e), Some(s), Some(px), Some(py)) = (
        read_vec3(midpoint),
        read_vec3(edge_end),
        read_vec3(side_point),
        read_vec3(plane_x),
        read_vec3(plane_y),
    ) else {
        return ERR_INVALID;
    };
    match solve_rect_edge_midpoint(m, e, s, px, py) {
        Ok(corners) => {
            let flat: [f64; RECT_CORNERS_LEN] = [
                corners[0][0],
                corners[0][1],
                corners[0][2],
                corners[1][0],
                corners[1][1],
                corners[1][2],
                corners[2][0],
                corners[2][1],
                corners[2][2],
                corners[3][0],
                corners[3][1],
                corners[3][2],
            ];
            unsafe {
                std::ptr::copy_nonoverlapping(flat.as_ptr(), out, RECT_CORNERS_LEN);
            }
            OK
        }
        Err(code) => code,
    }
}

unsafe fn write_frame(out: *mut f64, frame: PrimitiveFrame) -> i32 {
    let arr = frame.to_array();
    unsafe {
        std::ptr::copy_nonoverlapping(arr.as_ptr(), out, FRAME_LEN);
    }
    OK
}

/// C ABI wrapper for [`solve_2point`].
///
/// # Safety
/// `p1`, `p2`, `plane_x`, and `plane_y` must each reference 3 initialized `f64`
/// values; `out` must reference `out_len` writable `f64` slots disjoint from all
/// input spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_primitive_2point_v1(
    p1: *const f64,
    p2: *const f64,
    plane_x: *const f64,
    plane_y: *const f64,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if let Err(code) = validate_out_and_overlaps(
        &[(p1, 3), (p2, 3), (plane_x, 3), (plane_y, 3)],
        out,
        out_len,
    ) {
        return code;
    }
    let (Some(v1), Some(v2), Some(vx), Some(vy)) = (
        read_vec3(p1),
        read_vec3(p2),
        read_vec3(plane_x),
        read_vec3(plane_y),
    ) else {
        return ERR_INVALID;
    };
    match solve_2point(v1, v2, vx, vy) {
        Ok(frame) => unsafe { write_frame(out, frame) },
        Err(code) => code,
    }
}

/// C ABI wrapper for [`solve_3point`].
///
/// # Safety
/// `p1`, `p2`, and `p3` must each reference 3 initialized `f64` values; `out` must
/// reference `out_len` writable `f64` slots disjoint from all input spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_primitive_3point_v1(
    p1: *const f64,
    p2: *const f64,
    p3: *const f64,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if let Err(code) = validate_out_and_overlaps(&[(p1, 3), (p2, 3), (p3, 3)], out, out_len) {
        return code;
    }
    let (Some(v1), Some(v2), Some(v3)) = (read_vec3(p1), read_vec3(p2), read_vec3(p3)) else {
        return ERR_INVALID;
    };
    match solve_3point(v1, v2, v3) {
        Ok(frame) => unsafe { write_frame(out, frame) },
        Err(code) => code,
    }
}

/// C ABI wrapper for [`solve_vertical`].
///
/// # Safety
/// `center`, `pick`, and `plane_z` must each reference 3 initialized `f64` values;
/// `out` must reference `out_len` writable `f64` slots disjoint from all input spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_primitive_vertical_v1(
    center: *const f64,
    pick: *const f64,
    plane_z: *const f64,
    locked_radius: f64,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if let Err(code) =
        validate_out_and_overlaps(&[(center, 3), (pick, 3), (plane_z, 3)], out, out_len)
    {
        return code;
    }
    let (Some(c), Some(p), Some(z)) = (read_vec3(center), read_vec3(pick), read_vec3(plane_z))
    else {
        return ERR_INVALID;
    };
    match solve_vertical(c, p, z, locked_radius) {
        Ok(frame) => unsafe { write_frame(out, frame) },
        Err(code) => code,
    }
}

/// C ABI wrapper for [`solve_orientation`].
///
/// # Safety
/// `center`, `axis_point`, `fallback_x`, and `fallback_y` must each reference 3
/// initialized `f64` values; `out` must reference `out_len` writable `f64` slots
/// disjoint from all input spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_primitive_orientation_v1(
    center: *const f64,
    axis_point: *const f64,
    radius: f64,
    fallback_x: *const f64,
    fallback_y: *const f64,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if let Err(code) = validate_out_and_overlaps(
        &[
            (center, 3),
            (axis_point, 3),
            (fallback_x, 3),
            (fallback_y, 3),
        ],
        out,
        out_len,
    ) {
        return code;
    }
    let (Some(c), Some(a), Some(fx), Some(fy)) = (
        read_vec3(center),
        read_vec3(axis_point),
        read_vec3(fallback_x),
        read_vec3(fallback_y),
    ) else {
        return ERR_INVALID;
    };
    match solve_orientation(c, a, radius, fx, fy) {
        Ok(frame) => unsafe { write_frame(out, frame) },
        Err(code) => code,
    }
}

/// C ABI wrapper for [`solve_around_curve`].
///
/// # Safety
/// `point_on_curve`, `tangent`, and `ref_up` must each reference 3 initialized `f64`
/// values; `out` must reference `out_len` writable `f64` slots disjoint from all
/// input spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_primitive_around_curve_v1(
    point_on_curve: *const f64,
    tangent: *const f64,
    radius: f64,
    ref_up: *const f64,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if let Err(code) = validate_out_and_overlaps(
        &[(point_on_curve, 3), (tangent, 3), (ref_up, 3)],
        out,
        out_len,
    ) {
        return code;
    }
    let (Some(p), Some(t), Some(up)) = (
        read_vec3(point_on_curve),
        read_vec3(tangent),
        read_vec3(ref_up),
    ) else {
        return ERR_INVALID;
    };
    match solve_around_curve(p, t, radius, up) {
        Ok(frame) => unsafe { write_frame(out, frame) },
        Err(code) => code,
    }
}

fn unpack_points(points_xyz: *const f64, point_count: usize) -> Result<Vec<[f64; 3]>, i32> {
    if point_count > MAX_FIT_POINTS {
        return Err(ERR_INVALID);
    }
    let Some(total) = point_count.checked_mul(3) else {
        return Err(ERR_INVALID);
    };
    let Some(slice) = (unsafe { checked_slice(points_xyz, total) }) else {
        return Err(ERR_INVALID);
    };
    let mut pts = Vec::with_capacity(point_count);
    for chunk in slice.chunks_exact(3) {
        pts.push([chunk[0], chunk[1], chunk[2]]);
    }
    Ok(pts)
}

/// C ABI wrapper for [`solve_fit_sphere`].
///
/// # Safety
/// `points_xyz` must reference `3 * point_count` initialized `f64` values; `out`
/// must reference `out_len` writable `f64` slots disjoint from `points_xyz`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_primitive_fit_sphere_v1(
    points_xyz: *const f64,
    point_count: usize,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if point_count > MAX_FIT_POINTS {
        return ERR_INVALID;
    }
    let Some(total) = point_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    if let Err(code) = validate_out_and_overlaps(&[(points_xyz, total)], out, out_len) {
        return code;
    }
    let pts = match unpack_points(points_xyz, point_count) {
        Ok(v) => v,
        Err(code) => return code,
    };
    match solve_fit_sphere(&pts) {
        Ok(frame) => unsafe { write_frame(out, frame) },
        Err(code) => code,
    }
}

/// C ABI wrapper for [`solve_fit_circle`].
///
/// # Safety
/// `points_xyz` must reference `3 * point_count` initialized `f64` values; `out`
/// must reference `out_len` writable `f64` slots disjoint from `points_xyz`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_primitive_fit_circle_v1(
    points_xyz: *const f64,
    point_count: usize,
    out: *mut f64,
    out_len: usize,
) -> i32 {
    if point_count > MAX_FIT_POINTS {
        return ERR_INVALID;
    }
    let Some(total) = point_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    if let Err(code) = validate_out_and_overlaps(&[(points_xyz, total)], out, out_len) {
        return code;
    }
    let pts = match unpack_points(points_xyz, point_count) {
        Ok(v) => v,
        Err(code) => return code,
    };
    match solve_fit_circle(&pts) {
        Ok(frame) => unsafe { write_frame(out, frame) },
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn approx(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    fn approx3(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        approx(a[0], b[0], tol) && approx(a[1], b[1], tol) && approx(a[2], b[2], tol)
    }

    fn assert_orthonormal_rh(frame: PrimitiveFrame) {
        assert!(approx(norm3(frame.xaxis), 1.0, 1e-12));
        assert!(approx(norm3(frame.yaxis), 1.0, 1e-12));
        assert!(approx(norm3(frame.zaxis), 1.0, 1e-12));
        assert!(approx(dot3(frame.xaxis, frame.yaxis), 0.0, 1e-12));
        assert!(approx(dot3(frame.xaxis, frame.zaxis), 0.0, 1e-12));
        assert!(approx(dot3(frame.yaxis, frame.zaxis), 0.0, 1e-12));
        assert!(approx3(
            cross3(frame.xaxis, frame.yaxis),
            frame.zaxis,
            1e-12
        ));
    }

    #[test]
    fn solve_2point_midpoint_radius_and_cplane_frame() {
        let f = solve_2point(
            [1.0, 2.0, 3.0],
            [7.0, 2.0, 3.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        )
        .unwrap();
        assert!(approx3(f.center, [4.0, 2.0, 3.0], 1e-12));
        assert!(approx(f.radius, 3.0, 1e-12));
        assert!(approx3(f.zaxis, [0.0, -1.0, 0.0], 1e-12));
        assert_orthonormal_rh(f);

        assert_eq!(
            solve_2point(
                [1.0, 2.0, 3.0],
                [1.0, 2.0, 3.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0]
            ),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            solve_2point(
                [f64::NAN, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0]
            ),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn solve_3point_tilted_plane_and_collinear_refusal() {
        // Circle of radius 5 centered at (1, 2, 3) in a tilted plane.
        let p1 = [1.0 + 5.0, 2.0, 3.0];
        let p2 = [1.0, 2.0 + 3.0, 3.0 + 4.0];
        let p3 = [1.0 - 5.0, 2.0, 3.0];
        let f = solve_3point(p1, p2, p3).unwrap();
        assert!(approx3(f.center, [1.0, 2.0, 3.0], 1e-12));
        assert!(approx(f.radius, 5.0, 1e-12));
        assert_orthonormal_rh(f);
        assert!(approx(dot3(sub3(p2, f.center), f.zaxis), 0.0, 1e-12));

        assert_eq!(
            solve_3point([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [2.0, 2.0, 2.0]),
            Err(ERR_DEGENERATE)
        );
    }

    #[test]
    fn solve_vertical_unlocked_and_locked_radius() {
        let f = solve_vertical([0.0, 0.0, 0.0], [3.0, 4.0, 0.0], [0.0, 0.0, 1.0], 0.0).unwrap();
        assert!(approx3(f.center, [0.0, 0.0, 0.0], 1e-12));
        assert!(approx(f.radius, 5.0, 1e-12));
        assert!(approx3(f.xaxis, [0.6, 0.8, 0.0], 1e-12));
        assert!(approx3(f.yaxis, [0.0, 0.0, 1.0], 1e-12));
        assert!(approx3(f.zaxis, [0.8, -0.6, 0.0], 1e-12));
        assert_orthonormal_rh(f);

        let f_locked =
            solve_vertical([1.0, 2.0, 3.0], [4.0, 2.0, 3.0], [0.0, 0.0, 1.0], 7.5).unwrap();
        assert!(approx(f_locked.radius, 7.5, 1e-12));
        assert!(approx3(f_locked.xaxis, [1.0, 0.0, 0.0], 1e-12));
        assert_orthonormal_rh(f_locked);

        let f_locked_origin =
            solve_vertical([0.0, 0.0, 0.0], [3.0, 0.0, 0.0], [0.0, 0.0, 1.0], 8.0).unwrap();
        assert!(approx(f_locked_origin.radius, 8.0, 1e-12));
        assert_orthonormal_rh(f_locked_origin);

        // Pick directly along CPlane normal -> degenerate direction.
        assert_eq!(
            solve_vertical([0.0, 0.0, 0.0], [0.0, 0.0, 5.0], [0.0, 0.0, 1.0], 0.0),
            Err(ERR_DEGENERATE)
        );
        assert_eq!(
            solve_vertical([0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 0.0, 1.0], -1.0),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn solve_orientation_and_around_curve_frames() {
        let f = solve_orientation(
            [1.0, 2.0, 3.0],
            [1.0, 5.0, 7.0],
            2.5,
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
        )
        .unwrap();
        assert!(approx3(f.center, [1.0, 2.0, 3.0], 1e-12));
        assert!(approx(f.radius, 2.5, 1e-12));
        assert!(approx3(f.zaxis, [0.0, 0.6, 0.8], 1e-12));
        assert_orthonormal_rh(f);

        assert_eq!(
            solve_orientation(
                [1.0, 2.0, 3.0],
                [1.0, 2.0, 3.0],
                2.5,
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ),
            Err(ERR_DEGENERATE)
        );

        // AroundCurve with tangent perpendicular to ref_up.
        let ac_xy =
            solve_around_curve([2.0, 0.0, 1.0], [0.0, 5.0, 0.0], 1.5, [0.0, 0.0, 1.0]).unwrap();
        assert!(approx3(ac_xy.center, [2.0, 0.0, 1.0], 1e-12));
        assert!(approx(ac_xy.radius, 1.5, 1e-12));
        assert!(approx(ac_xy.zaxis[1], 1.0, 1e-12));
        assert_orthonormal_rh(ac_xy);
        assert_eq!(
            solve_around_curve([2.0, 0.0, 1.0], [0.0, 0.0, 0.0], 1.5, [0.0, 0.0, 1.0]),
            Err(ERR_DEGENERATE)
        );

        // AroundCurve with tangent parallel to ref_up still builds a valid frame.
        let ac =
            solve_around_curve([2.0, 0.0, 0.0], [0.0, 0.0, 4.0], 1.25, [0.0, 0.0, 1.0]).unwrap();
        assert!(approx3(ac.center, [2.0, 0.0, 0.0], 1e-12));
        assert!(approx(ac.radius, 1.25, 1e-12));
        assert!(approx3(ac.zaxis, [0.0, 0.0, 1.0], 1e-12));
        assert_orthonormal_rh(ac);

        assert_eq!(
            solve_around_curve([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], 1.0, [0.0, 0.0, 1.0]),
            Err(ERR_DEGENERATE)
        );
    }

    #[test]
    fn solve_fit_sphere_recovers_exact_sphere_and_refuses_coplanar() {
        let c = [2.0, -3.0, 5.0];
        let r = 4.5;
        let pts = [
            [c[0] + r, c[1], c[2]],
            [c[0] - r, c[1], c[2]],
            [c[0], c[1] + r, c[2]],
            [c[0], c[1] - r, c[2]],
            [c[0], c[1], c[2] + r],
            [c[0], c[1], c[2] - r],
        ];
        let f = solve_fit_sphere(&pts).unwrap();
        assert!(approx3(f.center, c, 1e-11));
        assert!(approx(f.radius, r, 1e-11));
        assert_orthonormal_rh(f);

        // Asymmetric off-origin 5-point sphere (mean != center, exercises rhs != 0).
        let asym_pts = [
            [7.5, -1.5, 4.0],
            [-0.5, 2.5, 4.0],
            [2.5, -4.5, 8.0],
            [5.5, -1.5, 0.0],
            [-1.5, -1.5, 7.0],
        ];
        let f_asym = solve_fit_sphere(&asym_pts).unwrap();
        assert!(approx3(f_asym.center, [2.5, -1.5, 4.0], 1e-11));
        assert!(approx(f_asym.radius, 5.0, 1e-11));
        assert_orthonormal_rh(f_asym);

        // Fewer than 4 points -> degenerate.
        assert_eq!(solve_fit_sphere(&pts[..3]), Err(ERR_DEGENERATE));
        // Coplanar 4 points (all z == 5.0) -> degenerate.
        assert_eq!(solve_fit_sphere(&pts[..4]), Err(ERR_DEGENERATE));
    }

    #[test]
    fn solve_fit_circle_recovers_tilted_circle_and_refuses_collinear() {
        // Circle of radius 3 centered at (1, 2, 3) in plane with normal (0, 0.6, 0.8).
        let center = [1.0, 2.0, 3.0];
        let u = [1.0, 0.0, 0.0];
        let v = [0.0, 0.8, -0.6];
        let r = 3.0;
        let mut pts = Vec::new();
        for k in 0..8 {
            let a = std::f64::consts::TAU * (k as f64) / 8.0;
            pts.push(add3(
                center,
                add3(scale3(u, r * a.dcos()), scale3(v, r * a.dsin())),
            ));
        }
        let f = solve_fit_circle(&pts).unwrap();
        assert!(approx3(f.center, center, 1e-11));
        assert!(approx(f.radius, r, 1e-11));
        assert_orthonormal_rh(f);
        assert!(approx(dot3(f.zaxis, [0.0, 0.6, 0.8]).abs(), 1.0, 1e-11));

        // Collinear points -> degenerate.
        let line = [[0.0, 0.0, 0.0], [1.0, 2.0, 3.0], [2.0, 4.0, 6.0]];
        assert_eq!(solve_fit_circle(&line), Err(ERR_DEGENERATE));
        assert_eq!(solve_fit_circle(&line[..2]), Err(ERR_DEGENERATE));
        assert_eq!(
            solve_fit_circle(&[[0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [2.0, 2.0, 2.0]]),
            Err(ERR_DEGENERATE)
        );
    }

    #[test]
    fn ffi_accepts_maybe_uninit_for_short_and_ok_and_rejects_overlap() {
        let p1 = [0.0, 0.0, 0.0];
        let p2 = [4.0, 0.0, 0.0];
        let px = [1.0, 0.0, 0.0];
        let py = [0.0, 1.0, 0.0];

        let mut short_buf = [MaybeUninit::<f64>::uninit(); 4];
        let rc_short = unsafe {
            narwhal_pure_core_primitive_2point_v1(
                p1.as_ptr(),
                p2.as_ptr(),
                px.as_ptr(),
                py.as_ptr(),
                short_buf.as_mut_ptr().cast::<f64>(),
                short_buf.len(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);

        let mut out_buf = [MaybeUninit::<f64>::uninit(); FRAME_LEN];
        let rc_ok = unsafe {
            narwhal_pure_core_primitive_2point_v1(
                p1.as_ptr(),
                p2.as_ptr(),
                px.as_ptr(),
                py.as_ptr(),
                out_buf.as_mut_ptr().cast::<f64>(),
                out_buf.len(),
            )
        };
        assert_eq!(rc_ok, OK);
        let vals: [f64; FRAME_LEN] = std::array::from_fn(|i| unsafe { out_buf[i].assume_init() });
        assert!(approx3([vals[0], vals[1], vals[2]], [2.0, 0.0, 0.0], 1e-12));
        assert!(approx(vals[3], 2.0, 1e-12));

        // Overlapping input and output must be rejected without mutating buffer.
        let mut shared = [0.0f64; FRAME_LEN];
        shared[0] = 1.0;
        shared[3] = 5.0;
        let before = shared;
        let rc_overlap = unsafe {
            narwhal_pure_core_primitive_2point_v1(
                shared.as_ptr(),
                shared.as_ptr().add(3),
                px.as_ptr(),
                py.as_ptr(),
                shared.as_mut_ptr(),
                shared.len(),
            )
        };
        assert_eq!(rc_overlap, ERR_INVALID);
        assert_eq!(shared, before);

        // Fit-sphere MaybeUninit + overlap check.
        let sphere_pts: [f64; 12] = [1.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let mut s_out = [MaybeUninit::<f64>::uninit(); FRAME_LEN];
        let rc_s_short = unsafe {
            narwhal_pure_core_primitive_fit_sphere_v1(
                sphere_pts.as_ptr(),
                4,
                s_out.as_mut_ptr().cast::<f64>(),
                FRAME_LEN - 1,
            )
        };
        assert_eq!(rc_s_short, ERR_SHORT);
        let rc_s_ok = unsafe {
            narwhal_pure_core_primitive_fit_sphere_v1(
                sphere_pts.as_ptr(),
                4,
                s_out.as_mut_ptr().cast::<f64>(),
                FRAME_LEN,
            )
        };
        assert_eq!(rc_s_ok, OK);
        let s_vals: [f64; FRAME_LEN] = std::array::from_fn(|i| unsafe { s_out[i].assume_init() });
        assert!(approx(s_vals[3], 1.0, 1e-12));

        let mut s_shared = [0.0f64; FRAME_LEN];
        let rc_s_overlap = unsafe {
            narwhal_pure_core_primitive_fit_sphere_v1(
                s_shared.as_ptr(),
                4,
                s_shared.as_mut_ptr(),
                FRAME_LEN,
            )
        };
        assert_eq!(rc_s_overlap, ERR_INVALID);
    }

    #[test]
    fn rect_edge_midpoint_world_top_positive_and_negative_side() {
        let px = [1.0, 0.0, 0.0];
        let py = [0.0, 1.0, 0.0];

        let corners =
            solve_rect_edge_midpoint([0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [2.0, 3.0, 0.0], px, py)
                .expect("world top positive side");
        assert!(approx3(corners[0], [-5.0, 0.0, 0.0], 1e-12));
        assert!(approx3(corners[1], [5.0, 0.0, 0.0], 1e-12));
        assert!(approx3(corners[2], [5.0, 3.0, 0.0], 1e-12));
        assert!(approx3(corners[3], [-5.0, 3.0, 0.0], 1e-12));

        let neg =
            solve_rect_edge_midpoint([0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [2.0, -3.0, 0.0], px, py)
                .expect("world top negative side");
        assert!(approx3(neg[0], [-5.0, 0.0, 0.0], 1e-12));
        assert!(approx3(neg[1], [5.0, 0.0, 0.0], 1e-12));
        assert!(approx3(neg[2], [5.0, -3.0, 0.0], 1e-12));
        assert!(approx3(neg[3], [-5.0, -3.0, 0.0], 1e-12));
    }

    #[test]
    fn rect_edge_midpoint_rotated_cplane_30_deg() {
        let angle = std::f64::consts::FRAC_PI_6; // 30 degrees about Z
        let (s, c) = angle.dsin_cos();
        let px = [c, s, 0.0];
        let py = [-s, c, 0.0];
        let m = [0.0, 0.0, 0.0];
        let e = [5.0 * px[0], 5.0 * px[1], 0.0];
        let side = [2.0 * px[0] + 3.0 * py[0], 2.0 * px[1] + 3.0 * py[1], 0.0];

        let corners = solve_rect_edge_midpoint(m, e, side, px, py).expect("rotated CPlane");
        let exp = [
            [-5.0 * px[0], -5.0 * px[1], 0.0],
            [5.0 * px[0], 5.0 * px[1], 0.0],
            [5.0 * px[0] + 3.0 * py[0], 5.0 * px[1] + 3.0 * py[1], 0.0],
            [-5.0 * px[0] + 3.0 * py[0], -5.0 * px[1] + 3.0 * py[1], 0.0],
        ];
        for i in 0..4 {
            assert!(approx3(corners[i], exp[i], 1e-12));
        }
    }

    #[test]
    fn rect_edge_midpoint_preserves_midpoint_elevation() {
        let px = [1.0, 0.0, 0.0];
        let py = [0.0, 1.0, 0.0];
        let corners =
            solve_rect_edge_midpoint([0.0, 0.0, 5.0], [5.0, 0.0, 10.0], [2.0, 3.0, -4.0], px, py)
                .expect("elevation preservation");
        assert!(approx3(corners[0], [-5.0, 0.0, 5.0], 1e-12));
        assert!(approx3(corners[1], [5.0, 0.0, 5.0], 1e-12));
        assert!(approx3(corners[2], [5.0, 3.0, 5.0], 1e-12));
        assert!(approx3(corners[3], [-5.0, 3.0, 5.0], 1e-12));
    }

    #[test]
    fn rect_edge_midpoint_rejects_degenerate_and_non_finite() {
        let px = [1.0, 0.0, 0.0];
        let py = [0.0, 1.0, 0.0];
        // Zero-length edge (E == M)
        assert_eq!(
            solve_rect_edge_midpoint([1.0, 2.0, 0.0], [1.0, 2.0, 0.0], [1.0, 5.0, 0.0], px, py),
            Err(ERR_DEGENERATE)
        );
        // Side point on the edge line
        assert_eq!(
            solve_rect_edge_midpoint([0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [9.0, 0.0, 0.0], px, py),
            Err(ERR_DEGENERATE_SIDE)
        );
        // Degenerate CPlane basis
        assert_eq!(
            solve_rect_edge_midpoint([0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [2.0, 3.0, 0.0], px, px),
            Err(ERR_DEGENERATE)
        );
        // Non-finite inputs
        assert_eq!(
            solve_rect_edge_midpoint(
                [f64::NAN, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [2.0, 3.0, 0.0],
                px,
                py
            ),
            Err(ERR_INVALID)
        );
        assert_eq!(
            solve_rect_edge_midpoint(
                [0.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [2.0, f64::INFINITY, 0.0],
                px,
                py
            ),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn ffi_rect_edge_midpoint_safety_and_zero_writes_on_error() {
        let m = [0.0, 0.0, 0.0];
        let e = [5.0, 0.0, 0.0];
        let s = [2.0, 3.0, 0.0];
        let px = [1.0, 0.0, 0.0];
        let py = [0.0, 1.0, 0.0];

        // Short buffer with MaybeUninit -> ERR_SHORT
        let mut short_buf = [MaybeUninit::<f64>::uninit(); RECT_CORNERS_LEN - 1];
        let rc_short = unsafe {
            narwhal_pure_core_rect_edge_midpoint_v1(
                m.as_ptr(),
                e.as_ptr(),
                s.as_ptr(),
                px.as_ptr(),
                py.as_ptr(),
                short_buf.as_mut_ptr().cast::<f64>(),
                short_buf.len(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);

        // Valid MaybeUninit output buffer -> OK with exact corners
        let mut out_buf = [MaybeUninit::<f64>::uninit(); RECT_CORNERS_LEN];
        let rc_ok = unsafe {
            narwhal_pure_core_rect_edge_midpoint_v1(
                m.as_ptr(),
                e.as_ptr(),
                s.as_ptr(),
                px.as_ptr(),
                py.as_ptr(),
                out_buf.as_mut_ptr().cast::<f64>(),
                out_buf.len(),
            )
        };
        assert_eq!(rc_ok, OK);
        let vals: [f64; RECT_CORNERS_LEN] =
            std::array::from_fn(|i| unsafe { out_buf[i].assume_init() });
        assert!(approx3(
            [vals[0], vals[1], vals[2]],
            [-5.0, 0.0, 0.0],
            1e-12
        ));
        assert!(approx3([vals[3], vals[4], vals[5]], [5.0, 0.0, 0.0], 1e-12));
        assert!(approx3([vals[6], vals[7], vals[8]], [5.0, 3.0, 0.0], 1e-12));
        assert!(approx3(
            [vals[9], vals[10], vals[11]],
            [-5.0, 3.0, 0.0],
            1e-12
        ));

        // Null pointer rejection + zero writes on error
        let sentinel = [42.25f64; RECT_CORNERS_LEN];
        let mut guarded = sentinel;
        let rc_null_in = unsafe {
            narwhal_pure_core_rect_edge_midpoint_v1(
                std::ptr::null(),
                e.as_ptr(),
                s.as_ptr(),
                px.as_ptr(),
                py.as_ptr(),
                guarded.as_mut_ptr(),
                guarded.len(),
            )
        };
        assert_eq!(rc_null_in, ERR_INVALID);
        assert_eq!(guarded, sentinel);

        let rc_null_out = unsafe {
            narwhal_pure_core_rect_edge_midpoint_v1(
                m.as_ptr(),
                e.as_ptr(),
                s.as_ptr(),
                px.as_ptr(),
                py.as_ptr(),
                std::ptr::null_mut(),
                RECT_CORNERS_LEN,
            )
        };
        assert_eq!(rc_null_out, ERR_INVALID);

        // Non-finite input -> ERR_INVALID, zero writes
        let bad_e = [f64::NAN, 0.0, 0.0];
        let rc_nan = unsafe {
            narwhal_pure_core_rect_edge_midpoint_v1(
                m.as_ptr(),
                bad_e.as_ptr(),
                s.as_ptr(),
                px.as_ptr(),
                py.as_ptr(),
                guarded.as_mut_ptr(),
                guarded.len(),
            )
        };
        assert_eq!(rc_nan, ERR_INVALID);
        assert_eq!(guarded, sentinel);

        // Degenerate input -> ERR_DEGENERATE_SIDE, zero writes
        let col_s = [7.0, 0.0, 0.0];
        let rc_deg = unsafe {
            narwhal_pure_core_rect_edge_midpoint_v1(
                m.as_ptr(),
                e.as_ptr(),
                col_s.as_ptr(),
                px.as_ptr(),
                py.as_ptr(),
                guarded.as_mut_ptr(),
                guarded.len(),
            )
        };
        assert_eq!(rc_deg, ERR_DEGENERATE_SIDE);
        assert_eq!(guarded, sentinel);

        // Overlapping input/output -> ERR_INVALID, zero writes
        let mut shared = [7.0f64; RECT_CORNERS_LEN];
        shared[0] = 0.0;
        shared[3] = 5.0;
        let before = shared;
        let rc_overlap = unsafe {
            narwhal_pure_core_rect_edge_midpoint_v1(
                shared.as_ptr(),
                shared.as_ptr().add(3),
                s.as_ptr(),
                px.as_ptr(),
                py.as_ptr(),
                shared.as_mut_ptr(),
                shared.len(),
            )
        };
        assert_eq!(rc_overlap, ERR_INVALID);
        assert_eq!(shared, before);
    }
}
