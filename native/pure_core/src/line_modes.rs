//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure geometric solvers for the `Line` command's `Normal`, `Extension`,
//! `PointOnCurve`, and `2Curves` modes (Issue #34).
//!
//! All solvers are deterministic, dependency-free, panic-free, and expose a
//! caller-owned C ABI with checked pointer validation and overlap guards.

use std::ptr;

const OK: i32 = 0;
const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_DEGENERATE: i32 = 1;
const ERR_ZERO_LENGTH: i32 = 2;
const ERR_NO_SOLUTION: i32 = 3;

const EPS_LEN: f64 = 1e-12;
const EPS_RESIDUAL: f64 = 1e-9;
const MAX_CURVE_SAMPLES: usize = 4096;

/// Curve descriptor kinds for `narwhal_pure_core_line_mode_2curves_v1`.
pub const CURVE_LINE: u32 = 0;
pub const CURVE_ARC: u32 = 1;
pub const CURVE_SAMPLED_OPEN: u32 = 2;
pub const CURVE_SAMPLED_CLOSED: u32 = 3;

/// `Perpendicular` vs `Tangent` mode kind.
pub const KIND_PERPENDICULAR: u32 = 0;
pub const KIND_TANGENT: u32 = 1;

#[inline]
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn scale(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

#[inline]
fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    norm(sub(a, b))
}

#[inline]
fn normalize(a: [f64; 3]) -> Option<[f64; 3]> {
    let n = norm(a);
    if !n.is_finite() || n <= EPS_LEN {
        return None;
    }
    let u = [a[0] / n, a[1] / n, a[2] / n];
    if u.iter().all(|v| v.is_finite()) {
        Some(u)
    } else {
        None
    }
}

#[inline]
fn finite3(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

#[inline]
fn ranges_overlap(a_ptr: usize, a_bytes: usize, b_ptr: usize, b_bytes: usize) -> bool {
    if a_bytes == 0 || b_bytes == 0 {
        return false;
    }
    let a_end = a_ptr.saturating_add(a_bytes);
    let b_end = b_ptr.saturating_add(b_bytes);
    a_ptr < b_end && b_ptr < a_end
}

#[inline]
fn read_vec3(ptr_in: *const f64) -> Option<[f64; 3]> {
    let slice = unsafe { crate::checked_slice(ptr_in, 3)? };
    let v = [slice[0], slice[1], slice[2]];
    if finite3(v) {
        Some(v)
    } else {
        None
    }
}

#[inline]
unsafe fn write_f64_array<const N: usize>(out: *mut f64, vals: [f64; N]) {
    for (i, val) in vals.into_iter().enumerate() {
        unsafe { ptr::write(out.add(i), val) };
    }
}

/// Compute the unit normal direction for `Line Normal`.
///
/// OURS: for a surface pick (`is_surface = true`), the unit surface normal is used directly.
/// For a curve pick (`is_surface = false`), the in-CPlane curve normal `normalize(cplane_normal x tangent)`
/// is used; if the tangent is parallel to `cplane_normal`, the curve's principal normal (curvature
/// orthogonalized against the tangent) is used, falling back to `normalize(cplane_xaxis x tangent)`.
pub fn solve_normal(
    is_surface: bool,
    primary_vec: [f64; 3],
    cplane_normal: [f64; 3],
    cplane_xaxis: [f64; 3],
    curvature_vec: [f64; 3],
) -> Result<[f64; 3], i32> {
    if !finite3(primary_vec)
        || !finite3(cplane_normal)
        || !finite3(cplane_xaxis)
        || !finite3(curvature_vec)
    {
        return Err(ERR_INPUT);
    }
    if is_surface {
        return normalize(primary_vec).ok_or(ERR_DEGENERATE);
    }
    let tan = normalize(primary_vec).ok_or(ERR_DEGENERATE)?;
    if let Some(n) = normalize(cross(cplane_normal, tan)) {
        return Ok(n);
    }
    // Curve tangent is parallel to the CPlane normal: use orthogonalized curvature if non-zero.
    let curv_perp = sub(curvature_vec, scale(tan, dot(curvature_vec, tan)));
    if let Some(n) = normalize(curv_perp) {
        return Ok(n);
    }
    normalize(cross(cplane_xaxis, tan)).ok_or(ERR_DEGENERATE)
}

/// Compute `(origin, unit_outward_dir)` for `Line Extension`.
///
/// OURS: extends from whichever curve endpoint is closer to `pick`, along the outward
/// unit tangent (`-TangentAtStart` at the start end, `+TangentAtEnd` at the end).
pub fn solve_extension(
    pick: [f64; 3],
    start_pt: [f64; 3],
    start_tan: [f64; 3],
    end_pt: [f64; 3],
    end_tan: [f64; 3],
) -> Result<([f64; 3], [f64; 3]), i32> {
    if !finite3(pick)
        || !finite3(start_pt)
        || !finite3(start_tan)
        || !finite3(end_pt)
        || !finite3(end_tan)
    {
        return Err(ERR_INPUT);
    }
    let d_start = dist(pick, start_pt);
    let d_end = dist(pick, end_pt);
    if d_start < d_end {
        let t = normalize(start_tan).ok_or(ERR_DEGENERATE)?;
        Ok((start_pt, scale(t, -1.0)))
    } else {
        let t = normalize(end_tan).ok_or(ERR_DEGENERATE)?;
        Ok((end_pt, t))
    }
}

/// Compute line endpoints `[p1, p2]` from an origin, unit direction, and either a picked point
/// (projected onto the direction) or a typed signed length.
pub fn project_end(
    origin: [f64; 3],
    dir: [f64; 3],
    end_input: [f64; 3],
    is_point: bool,
    both_sides: bool,
) -> Result<([f64; 3], [f64; 3]), i32> {
    if !finite3(origin)
        || !finite3(dir)
        || (is_point && !finite3(end_input))
        || (!is_point && !end_input[0].is_finite())
    {
        return Err(ERR_INPUT);
    }
    let u = normalize(dir).ok_or(ERR_DEGENERATE)?;
    let length = if is_point {
        dot(sub(end_input, origin), u)
    } else {
        end_input[0]
    };
    if !length.is_finite() {
        return Err(ERR_INPUT);
    }
    if length.abs() <= EPS_LEN {
        return Err(ERR_ZERO_LENGTH);
    }
    let p2 = add(origin, scale(u, length));
    let p1 = if both_sides {
        sub(scale(origin, 2.0), p2)
    } else {
        origin
    };
    if !finite3(p1) || !finite3(p2) {
        return Err(ERR_INPUT);
    }
    Ok((p1, p2))
}

/// Compute line endpoints `[p1, p2]` for `Line Perpendicular/Tangent -> PointOnCurve`.
///
/// OURS:
/// - `Tangent`: starts at `origin` on the curve and runs along `normalize(tangent)`; a picked point
///   projects onto that tangent line, and a typed number is a signed length along it.
/// - `Perpendicular`: starts at `origin` on the curve. A picked 3D point projects onto the plane
///   perpendicular to `tangent` (`v - dot(v, t) * t`, which matches the in-CPlane normal for CPlane
///   picks and preserves 3D picks). A typed number is a signed length along the in-CPlane curve normal.
#[allow(clippy::too_many_arguments)]
pub fn solve_point_on_curve(
    kind: u32,
    origin: [f64; 3],
    tangent: [f64; 3],
    cplane_normal: [f64; 3],
    cplane_xaxis: [f64; 3],
    curvature_vec: [f64; 3],
    end_input: [f64; 3],
    is_point: bool,
    both_sides: bool,
) -> Result<([f64; 3], [f64; 3]), i32> {
    if kind != KIND_PERPENDICULAR && kind != KIND_TANGENT {
        return Err(ERR_INPUT);
    }
    if !finite3(origin)
        || !finite3(tangent)
        || !finite3(cplane_normal)
        || !finite3(cplane_xaxis)
        || !finite3(curvature_vec)
        || (is_point && !finite3(end_input))
        || (!is_point && !end_input[0].is_finite())
    {
        return Err(ERR_INPUT);
    }
    let t = normalize(tangent).ok_or(ERR_DEGENERATE)?;
    if kind == KIND_TANGENT {
        return project_end(origin, t, end_input, is_point, both_sides);
    }
    if is_point {
        let v = sub(end_input, origin);
        let v_perp = sub(v, scale(t, dot(v, t)));
        let len = norm(v_perp);
        if !len.is_finite() {
            return Err(ERR_INPUT);
        }
        if len <= EPS_LEN {
            return Err(ERR_ZERO_LENGTH);
        }
        let p2 = add(origin, v_perp);
        let p1 = if both_sides {
            sub(scale(origin, 2.0), p2)
        } else {
            origin
        };
        return Ok((p1, p2));
    }
    let normal_dir = solve_normal(false, t, cplane_normal, cplane_xaxis, curvature_vec)?;
    project_end(origin, normal_dir, end_input, false, both_sides)
}

// ---------------------------------------------------------------------------
// 2Curves solver: exact Line, exact Circle/Arc, and C1 cubic Hermite sampled curves
// ---------------------------------------------------------------------------

enum CurveRep {
    Line {
        p0: [f64; 3],
        p1: [f64; 3],
        dir: [f64; 3],
        len: f64,
    },
    Arc {
        center: [f64; 3],
        xaxis: [f64; 3],
        yaxis: [f64; 3],
        radius: f64,
        a0: f64,
        a1: f64,
        closed: bool,
    },
    Hermite {
        s: Vec<f64>,
        pts: Vec<[f64; 3]>,
        tans: Vec<[f64; 3]>,
        total: f64,
        closed: bool,
    },
}

impl CurveRep {
    fn from_slice(kind: u32, data: &[f64]) -> Result<Self, i32> {
        if !data.iter().all(|v| v.is_finite()) {
            return Err(ERR_INPUT);
        }
        match kind {
            CURVE_LINE => {
                if data.len() != 6 {
                    return Err(ERR_INPUT);
                }
                let p0 = [data[0], data[1], data[2]];
                let p1 = [data[3], data[4], data[5]];
                let d = sub(p1, p0);
                let len = norm(d);
                if len <= EPS_LEN {
                    return Err(ERR_DEGENERATE);
                }
                Ok(Self::Line {
                    p0,
                    p1,
                    dir: scale(d, 1.0 / len),
                    len,
                })
            }
            CURVE_ARC => {
                if data.len() != 13 {
                    return Err(ERR_INPUT);
                }
                let center = [data[0], data[1], data[2]];
                let xaxis = normalize([data[3], data[4], data[5]]).ok_or(ERR_DEGENERATE)?;
                let yaxis = normalize([data[6], data[7], data[8]]).ok_or(ERR_DEGENERATE)?;
                let radius = data[9];
                let a0 = data[10];
                let a1 = data[11];
                let closed = data[12] != 0.0;
                if radius <= EPS_LEN || a1 <= a0 {
                    return Err(ERR_INPUT);
                }
                Ok(Self::Arc {
                    center,
                    xaxis,
                    yaxis,
                    radius,
                    a0,
                    a1,
                    closed,
                })
            }
            CURVE_SAMPLED_OPEN | CURVE_SAMPLED_CLOSED => {
                if data.len() < 12 || !data.len().is_multiple_of(6) {
                    return Err(ERR_INPUT);
                }
                let n = data.len() / 6;
                if n > MAX_CURVE_SAMPLES {
                    return Err(ERR_INPUT);
                }
                let mut pts = Vec::with_capacity(n);
                let mut tans = Vec::with_capacity(n);
                for chunk in data.chunks_exact(6) {
                    let p = [chunk[0], chunk[1], chunk[2]];
                    let t = normalize([chunk[3], chunk[4], chunk[5]]).ok_or(ERR_DEGENERATE)?;
                    pts.push(p);
                    tans.push(t);
                }
                let mut s = Vec::with_capacity(n);
                s.push(0.0);
                let mut total = 0.0;
                for i in 1..n {
                    let seg = dist(pts[i], pts[i - 1]);
                    total += seg.max(1e-12);
                    s.push(total);
                }
                if total <= EPS_LEN {
                    return Err(ERR_DEGENERATE);
                }
                Ok(Self::Hermite {
                    s,
                    pts,
                    tans,
                    total,
                    closed: kind == CURVE_SAMPLED_CLOSED,
                })
            }
            _ => Err(ERR_INPUT),
        }
    }

    fn domain(&self) -> (f64, f64, bool) {
        match self {
            Self::Line { len, .. } => (0.0, *len, false),
            Self::Arc { a0, a1, closed, .. } => (*a0, *a1, *closed),
            Self::Hermite { total, closed, .. } => (0.0, *total, *closed),
        }
    }

    fn wrap_or_clamp(&self, u: f64) -> f64 {
        let (t0, t1, closed) = self.domain();
        let span = t1 - t0;
        if closed && span > 0.0 {
            let mut r = (u - t0) % span;
            if r < 0.0 {
                r += span;
            }
            t0 + r
        } else {
            u.clamp(t0, t1)
        }
    }

    /// Evaluate `(position, unit_tangent)` at parameter `u`.
    fn eval(&self, u: f64) -> ([f64; 3], [f64; 3]) {
        let u = self.wrap_or_clamp(u);
        match self {
            Self::Line { p0, p1, dir, len } => {
                if u <= 0.0 {
                    (*p0, *dir)
                } else if u >= *len {
                    (*p1, *dir)
                } else {
                    (add(*p0, scale(*dir, u)), *dir)
                }
            }
            Self::Arc {
                center,
                xaxis,
                yaxis,
                radius,
                ..
            } => {
                let (s, c) = u.sin_cos();
                let pos = add(
                    *center,
                    add(scale(*xaxis, *radius * c), scale(*yaxis, *radius * s)),
                );
                let tan = add(scale(*xaxis, -s), scale(*yaxis, c));
                (pos, tan)
            }
            Self::Hermite { s, pts, tans, .. } => {
                let n = s.len();
                let idx = match s.binary_search_by(|v| v.total_cmp(&u)) {
                    Ok(i) => i.min(n - 2),
                    Err(i) => i.saturating_sub(1).min(n - 2),
                };
                let s0 = s[idx];
                let s1 = s[idx + 1];
                let h = (s1 - s0).max(1e-12);
                let tau = ((u - s0) / h).clamp(0.0, 1.0);
                let tau2 = tau * tau;
                let tau3 = tau2 * tau;
                let h00 = 2.0 * tau3 - 3.0 * tau2 + 1.0;
                let h10 = tau3 - 2.0 * tau2 + tau;
                let h01 = -2.0 * tau3 + 3.0 * tau2;
                let h11 = tau3 - tau2;
                let p0 = pts[idx];
                let p1 = pts[idx + 1];
                let m0 = tans[idx];
                let m1 = tans[idx + 1];
                let pos = [
                    h00 * p0[0] + h10 * h * m0[0] + h01 * p1[0] + h11 * h * m1[0],
                    h00 * p0[1] + h10 * h * m0[1] + h01 * p1[1] + h11 * h * m1[1],
                    h00 * p0[2] + h10 * h * m0[2] + h01 * p1[2] + h11 * h * m1[2],
                ];
                let dh00 = 6.0 * tau2 - 6.0 * tau;
                let dh10 = 3.0 * tau2 - 4.0 * tau + 1.0;
                let dh01 = -6.0 * tau2 + 6.0 * tau;
                let dh11 = 3.0 * tau2 - 2.0 * tau;
                let dp = [
                    (dh00 * p0[0] + dh01 * p1[0]) / h + dh10 * m0[0] + dh11 * m1[0],
                    (dh00 * p0[1] + dh01 * p1[1]) / h + dh10 * m0[1] + dh11 * m1[1],
                    (dh00 * p0[2] + dh01 * p1[2]) / h + dh10 * m0[2] + dh11 * m1[2],
                ];
                let tan = normalize(dp).unwrap_or(m0);
                (pos, tan)
            }
        }
    }

    /// Closest parameter `u` on this curve to `pick`.
    fn closest_param(&self, pick: [f64; 3]) -> f64 {
        match self {
            Self::Line { p0, dir, len, .. } => dot(sub(pick, *p0), *dir).clamp(0.0, *len),
            Self::Arc {
                center,
                xaxis,
                yaxis,
                a0,
                a1,
                closed,
                ..
            } => {
                let d = sub(pick, *center);
                let x = dot(d, *xaxis);
                let y = dot(d, *yaxis);
                let mut ang = y.atan2(x);
                let two_pi = std::f64::consts::TAU;
                while ang < *a0 {
                    ang += two_pi;
                }
                while ang > *a0 + two_pi {
                    ang -= two_pi;
                }
                if *closed || ang <= *a1 {
                    ang
                } else {
                    let (pa, _) = self.eval(*a0);
                    let (pb, _) = self.eval(*a1);
                    if dist(pick, pa) <= dist(pick, pb) {
                        *a0
                    } else {
                        *a1
                    }
                }
            }
            Self::Hermite { s, pts, .. } => {
                let mut best_i = 0usize;
                let mut best_d = f64::INFINITY;
                for (i, p) in pts.iter().enumerate() {
                    let d = dist(*p, pick);
                    if d < best_d {
                        best_d = d;
                        best_i = i;
                    }
                }
                let mut u = s[best_i];
                let (t0, t1, _) = self.domain();
                let h = 1e-6 * (t1 - t0).max(1.0);
                for _ in 0..20 {
                    let (p, t) = self.eval(u);
                    let f = dot(sub(p, pick), t);
                    let (u_hi, u_lo, denom) = self.fd_pair(u, h);
                    if denom.abs() <= 1e-15 {
                        break;
                    }
                    let (p_hi, t_hi) = self.eval(u_hi);
                    let (p_lo, t_lo) = self.eval(u_lo);
                    let df = (dot(sub(p_hi, pick), t_hi) - dot(sub(p_lo, pick), t_lo)) / denom;
                    if df.abs() <= 1e-15 {
                        break;
                    }
                    let step = (f / df).clamp(-0.25 * (t1 - t0), 0.25 * (t1 - t0));
                    u = self.wrap_or_clamp(u - step);
                    if step.abs() <= 1e-13 * (t1 - t0).max(1.0) {
                        break;
                    }
                }
                u
            }
        }
    }

    /// Return `(u_plus, u_minus, denom)` for central/one-sided finite differences around `u`.
    /// On closed curves, `eval` wraps internally so `denom = 2.0 * h` stays exact across the seam.
    /// On open curves, `u +/- h` are clamped to `[t0, t1]` and `denom = u_plus - u_minus`.
    fn fd_pair(&self, u: f64, h: f64) -> (f64, f64, f64) {
        let (t0, t1, closed) = self.domain();
        if closed {
            (u + h, u - h, 2.0 * h)
        } else {
            let u_plus = (u + h).clamp(t0, t1);
            let u_minus = (u - h).clamp(t0, t1);
            (u_plus, u_minus, u_plus - u_minus)
        }
    }
}

fn eval_2curves_residual(
    kind: u32,
    c1: &CurveRep,
    c2: &CurveRep,
    u: f64,
    v: f64,
    cplane_normal: [f64; 3],
) -> ([f64; 3], [f64; 3], [f64; 3], [f64; 3], f64, f64) {
    let (p1, t1) = c1.eval(u);
    let (p2, t2) = c2.eval(v);
    let vec = sub(p2, p1);
    if kind == KIND_PERPENDICULAR {
        (p1, t1, p2, t2, dot(vec, t1), dot(vec, t2))
    } else {
        (
            p1,
            t1,
            p2,
            t2,
            dot(cross(vec, t1), cplane_normal),
            dot(cross(vec, t2), cplane_normal),
        )
    }
}

fn verify_2curves_solution(
    kind: u32,
    p1: [f64; 3],
    t1: [f64; 3],
    p2: [f64; 3],
    t2: [f64; 3],
) -> bool {
    let vec = sub(p2, p1);
    let reach = norm(vec);
    if !reach.is_finite() || reach <= EPS_LEN {
        return false;
    }
    let dir = scale(vec, 1.0 / reach);
    if kind == KIND_PERPENDICULAR {
        dot(dir, t1).abs() <= EPS_RESIDUAL && dot(dir, t2).abs() <= EPS_RESIDUAL
    } else {
        norm(cross(dir, t1)) <= EPS_RESIDUAL && norm(cross(dir, t2)) <= EPS_RESIDUAL
    }
}

/// Solve 1D Newton on `c2` with `p1` fixed (used for parallel-line perpendiculars where the 2x2
/// Jacobian is rank-1).
fn solve_1d_perp_on_c2(c2: &CurveRep, p1: [f64; 3], v0: f64) -> f64 {
    let (v_lo, v_hi, _) = c2.domain();
    let span = (v_hi - v_lo).max(1.0);
    let h = 1e-6 * span;
    let mut v = c2.wrap_or_clamp(v0);
    for _ in 0..40 {
        let (p2, t2) = c2.eval(v);
        let f = dot(sub(p2, p1), t2);
        let (v_hi, v_lo, denom) = c2.fd_pair(v, h);
        if denom.abs() <= 1e-15 {
            break;
        }
        let (pa, ta) = c2.eval(v_hi);
        let (pb, tb) = c2.eval(v_lo);
        let df = (dot(sub(pa, p1), ta) - dot(sub(pb, p1), tb)) / denom;
        if df.abs() <= 1e-15 {
            break;
        }
        let step = (f / df).clamp(-0.25 * span, 0.25 * span);
        v = c2.wrap_or_clamp(v - step);
        if step.abs() <= 1e-14 * span {
            break;
        }
    }
    v
}

/// Solve for a line that is simultaneously perpendicular (`KIND_PERPENDICULAR`) or tangent
/// (`KIND_TANGENT`) to two curves near `(pick1, pick2)`.
///
/// OURS: starts a damped 2D Newton iteration from the closest parameters `(u0, v0)` to
/// `(pick1, pick2)`. For perpendicular mode with a singular 2x2 Jacobian (e.g. parallel lines),
/// fixes `u = u0` on curve 1 and solves 1D perpendicularity to curve 2. Refuses explicitly with
/// `ERR_NO_SOLUTION` when no finite non-zero solution satisfies the geometric condition within 1e-9.
#[allow(clippy::too_many_arguments)]
pub fn solve_2curves(
    kind: u32,
    c1_kind: u32,
    c1_data: &[f64],
    c2_kind: u32,
    c2_data: &[f64],
    pick1: [f64; 3],
    pick2: [f64; 3],
    cplane_normal: [f64; 3],
    both_sides: bool,
) -> Result<([f64; 3], [f64; 3]), i32> {
    if kind != KIND_PERPENDICULAR && kind != KIND_TANGENT {
        return Err(ERR_INPUT);
    }
    if !finite3(pick1) || !finite3(pick2) || !finite3(cplane_normal) {
        return Err(ERR_INPUT);
    }
    let n_cp = normalize(cplane_normal).ok_or(ERR_DEGENERATE)?;
    let c1 = CurveRep::from_slice(c1_kind, c1_data)?;
    let c2 = CurveRep::from_slice(c2_kind, c2_data)?;

    let u0 = c1.closest_param(pick1);
    let v0 = c2.closest_param(pick2);
    let (u_lo, u_hi, _) = c1.domain();
    let (v_lo, v_hi, _) = c2.domain();
    let u_span = (u_hi - u_lo).max(1.0);
    let v_span = (v_hi - v_lo).max(1.0);
    let hu = 1e-6 * u_span;
    let hv = 1e-6 * v_span;

    let mut u = u0;
    let mut v = v0;
    let mut singular = false;

    for _ in 0..80 {
        let (_, _, _, _, f1, f2) = eval_2curves_residual(kind, &c1, &c2, u, v, n_cp);
        let err = f1.hypot(f2);
        if err <= 1e-14 {
            break;
        }
        let (u_plus, u_minus, du_denom) = c1.fd_pair(u, hu);
        let (v_plus, v_minus, dv_denom) = c2.fd_pair(v, hv);
        if du_denom.abs() <= 1e-15 || dv_denom.abs() <= 1e-15 {
            break;
        }
        let (_, _, _, _, f1_up, f2_up) = eval_2curves_residual(kind, &c1, &c2, u_plus, v, n_cp);
        let (_, _, _, _, f1_um, f2_um) = eval_2curves_residual(kind, &c1, &c2, u_minus, v, n_cp);
        let (_, _, _, _, f1_vp, f2_vp) = eval_2curves_residual(kind, &c1, &c2, u, v_plus, n_cp);
        let (_, _, _, _, f1_vm, f2_vm) = eval_2curves_residual(kind, &c1, &c2, u, v_minus, n_cp);

        let j11 = (f1_up - f1_um) / du_denom;
        let j21 = (f2_up - f2_um) / du_denom;
        let j12 = (f1_vp - f1_vm) / dv_denom;
        let j22 = (f2_vp - f2_vm) / dv_denom;

        let det = j11 * j22 - j12 * j21;
        let scale_j = (j11 * j11 + j12 * j12 + j21 * j21 + j22 * j22).sqrt();
        if det.abs() <= 1e-12 * scale_j.max(1.0) {
            singular = true;
            break;
        }

        let du = (f1 * j22 - f2 * j12) / det;
        let dv = (j11 * f2 - j21 * f1) / det;
        let mut alpha = 1.0;
        let mut accepted = false;
        for _ in 0..10 {
            let un = c1.wrap_or_clamp(u - alpha * du);
            let vn = c2.wrap_or_clamp(v - alpha * dv);
            let (_, _, _, _, nf1, nf2) = eval_2curves_residual(kind, &c1, &c2, un, vn, n_cp);
            if nf1.hypot(nf2) < err || alpha <= 1e-3 {
                u = un;
                v = vn;
                accepted = true;
                break;
            }
            alpha *= 0.5;
        }
        if !accepted || (du.abs() <= 1e-14 * u_span && dv.abs() <= 1e-14 * v_span) {
            break;
        }
    }

    let (mut p1, t1, mut p2, t2, _, _) = eval_2curves_residual(kind, &c1, &c2, u, v, n_cp);
    if !verify_2curves_solution(kind, p1, t1, p2, t2) {
        if kind == KIND_PERPENDICULAR && singular {
            // Parallel-curve case: keep u0 on curve 1, solve 1D perpendicular on curve 2.
            let (p1_fixed, t1_fixed) = c1.eval(u0);
            let v_solved = solve_1d_perp_on_c2(&c2, p1_fixed, v0);
            let (p2_solved, t2_solved) = c2.eval(v_solved);
            if verify_2curves_solution(kind, p1_fixed, t1_fixed, p2_solved, t2_solved) {
                p1 = p1_fixed;
                p2 = p2_solved;
            } else {
                return Err(ERR_NO_SOLUTION);
            }
        } else {
            return Err(ERR_NO_SOLUTION);
        }
    }

    if both_sides {
        p1 = sub(scale(p1, 2.0), p2);
    }
    Ok((p1, p2))
}

// ---------------------------------------------------------------------------
// C ABI exports (caller-owned buffers, overlap-checked, MaybeUninit-sound)
// ---------------------------------------------------------------------------

/// Capability handshake for `line_modes` v1 exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_line_modes_v1_capability() -> u32 {
    1
}

/// Compute the unit normal direction for `Line Normal`.
///
/// # Safety
///
/// All input pointers must reference 3 readable `f64` values and `out_dir` must reference
/// 3 writable `f64` slots (may be uninitialized) that do not overlap any input buffer.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_line_mode_normal_v1(
    is_surface: u32,
    primary_vec: *const f64,
    cplane_normal: *const f64,
    cplane_xaxis: *const f64,
    curvature_vec: *const f64,
    out_dir: *mut f64,
) -> i32 {
    if !crate::raw_span_is_valid(primary_vec, 3)
        || !crate::raw_span_is_valid(cplane_normal, 3)
        || !crate::raw_span_is_valid(cplane_xaxis, 3)
        || !crate::raw_span_is_valid(curvature_vec, 3)
        || !crate::raw_span_is_valid(out_dir.cast_const(), 3)
    {
        return ERR_NULL;
    }
    let out_addr = out_dir as usize;
    let bytes3 = 3 * std::mem::size_of::<f64>();
    for in_ptr in [primary_vec, cplane_normal, cplane_xaxis, curvature_vec] {
        if ranges_overlap(in_ptr as usize, bytes3, out_addr, bytes3) {
            return ERR_NULL;
        }
    }
    if is_surface > 1 {
        return ERR_INPUT;
    }
    let (Some(pv), Some(cn), Some(cx), Some(cv)) = (
        read_vec3(primary_vec),
        read_vec3(cplane_normal),
        read_vec3(cplane_xaxis),
        read_vec3(curvature_vec),
    ) else {
        return ERR_INPUT;
    };
    match solve_normal(is_surface == 1, pv, cn, cx, cv) {
        Ok(dir) => {
            unsafe { write_f64_array(out_dir, dir) };
            OK
        }
        Err(code) => code,
    }
}

/// Compute `[origin.x, origin.y, origin.z, dir.x, dir.y, dir.z]` for `Line Extension`.
///
/// # Safety
///
/// All input pointers must reference 3 readable `f64` values and `out_origin_dir` must
/// reference 6 writable `f64` slots (may be uninitialized) disjoint from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_line_mode_extension_v1(
    pick: *const f64,
    start_pt: *const f64,
    start_tan: *const f64,
    end_pt: *const f64,
    end_tan: *const f64,
    out_origin_dir: *mut f64,
) -> i32 {
    if !crate::raw_span_is_valid(pick, 3)
        || !crate::raw_span_is_valid(start_pt, 3)
        || !crate::raw_span_is_valid(start_tan, 3)
        || !crate::raw_span_is_valid(end_pt, 3)
        || !crate::raw_span_is_valid(end_tan, 3)
        || !crate::raw_span_is_valid(out_origin_dir.cast_const(), 6)
    {
        return ERR_NULL;
    }
    let out_addr = out_origin_dir as usize;
    let bytes3 = 3 * std::mem::size_of::<f64>();
    let bytes6 = 6 * std::mem::size_of::<f64>();
    for in_ptr in [pick, start_pt, start_tan, end_pt, end_tan] {
        if ranges_overlap(in_ptr as usize, bytes3, out_addr, bytes6) {
            return ERR_NULL;
        }
    }
    let (Some(pk), Some(sp), Some(st), Some(ep), Some(et)) = (
        read_vec3(pick),
        read_vec3(start_pt),
        read_vec3(start_tan),
        read_vec3(end_pt),
        read_vec3(end_tan),
    ) else {
        return ERR_INPUT;
    };
    match solve_extension(pk, sp, st, ep, et) {
        Ok((orig, dir)) => {
            unsafe {
                write_f64_array(
                    out_origin_dir,
                    [orig[0], orig[1], orig[2], dir[0], dir[1], dir[2]],
                )
            };
            OK
        }
        Err(code) => code,
    }
}

/// Project an end pick or signed length onto `(origin, dir)`, writing `[p1, p2]`.
///
/// # Safety
///
/// Input pointers must reference 3 readable `f64` values and `out_endpoints` must reference
/// 6 writable `f64` slots (may be uninitialized) disjoint from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_line_project_end_v1(
    origin: *const f64,
    dir: *const f64,
    end_input: *const f64,
    is_point: u32,
    both_sides: u32,
    out_endpoints: *mut f64,
) -> i32 {
    if !crate::raw_span_is_valid(origin, 3)
        || !crate::raw_span_is_valid(dir, 3)
        || !crate::raw_span_is_valid(end_input, 3)
        || !crate::raw_span_is_valid(out_endpoints.cast_const(), 6)
    {
        return ERR_NULL;
    }
    let out_addr = out_endpoints as usize;
    let bytes3 = 3 * std::mem::size_of::<f64>();
    let bytes6 = 6 * std::mem::size_of::<f64>();
    for in_ptr in [origin, dir, end_input] {
        if ranges_overlap(in_ptr as usize, bytes3, out_addr, bytes6) {
            return ERR_NULL;
        }
    }
    if is_point > 1 || both_sides > 1 {
        return ERR_INPUT;
    }
    let (Some(orig), Some(d)) = (read_vec3(origin), read_vec3(dir)) else {
        return ERR_INPUT;
    };
    let end_slice = match unsafe { crate::checked_slice(end_input, 3) } {
        Some(s) => [s[0], s[1], s[2]],
        None => return ERR_NULL,
    };
    match project_end(orig, d, end_slice, is_point == 1, both_sides == 1) {
        Ok((p1, p2)) => {
            unsafe { write_f64_array(out_endpoints, [p1[0], p1[1], p1[2], p2[0], p2[1], p2[2]]) };
            OK
        }
        Err(code) => code,
    }
}

/// Solve `Line Perpendicular/Tangent -> PointOnCurve`, writing `[p1, p2]`.
///
/// # Safety
///
/// All input pointers must reference 3 readable `f64` values and `out_endpoints` must reference
/// 6 writable `f64` slots (may be uninitialized) disjoint from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_line_mode_point_on_curve_v1(
    kind: u32,
    origin: *const f64,
    tangent: *const f64,
    cplane_normal: *const f64,
    cplane_xaxis: *const f64,
    curvature_vec: *const f64,
    end_input: *const f64,
    is_point: u32,
    both_sides: u32,
    out_endpoints: *mut f64,
) -> i32 {
    if !crate::raw_span_is_valid(origin, 3)
        || !crate::raw_span_is_valid(tangent, 3)
        || !crate::raw_span_is_valid(cplane_normal, 3)
        || !crate::raw_span_is_valid(cplane_xaxis, 3)
        || !crate::raw_span_is_valid(curvature_vec, 3)
        || !crate::raw_span_is_valid(end_input, 3)
        || !crate::raw_span_is_valid(out_endpoints.cast_const(), 6)
    {
        return ERR_NULL;
    }
    let out_addr = out_endpoints as usize;
    let bytes3 = 3 * std::mem::size_of::<f64>();
    let bytes6 = 6 * std::mem::size_of::<f64>();
    for in_ptr in [
        origin,
        tangent,
        cplane_normal,
        cplane_xaxis,
        curvature_vec,
        end_input,
    ] {
        if ranges_overlap(in_ptr as usize, bytes3, out_addr, bytes6) {
            return ERR_NULL;
        }
    }
    if is_point > 1 || both_sides > 1 {
        return ERR_INPUT;
    }
    let (Some(orig), Some(tan), Some(cn), Some(cx), Some(cv)) = (
        read_vec3(origin),
        read_vec3(tangent),
        read_vec3(cplane_normal),
        read_vec3(cplane_xaxis),
        read_vec3(curvature_vec),
    ) else {
        return ERR_INPUT;
    };
    let end_slice = match unsafe { crate::checked_slice(end_input, 3) } {
        Some(s) => [s[0], s[1], s[2]],
        None => return ERR_NULL,
    };
    match solve_point_on_curve(
        kind,
        orig,
        tan,
        cn,
        cx,
        cv,
        end_slice,
        is_point == 1,
        both_sides == 1,
    ) {
        Ok((p1, p2)) => {
            unsafe { write_f64_array(out_endpoints, [p1[0], p1[1], p1[2], p2[0], p2[1], p2[2]]) };
            OK
        }
        Err(code) => code,
    }
}

/// Solve `Line Perpendicular/Tangent -> 2Curves`, writing `[p1, p2]`.
///
/// # Safety
///
/// `c1_data` must reference `c1_len` readable `f64` values, `c2_data` must reference `c2_len`
/// readable `f64` values, `pick1`/`pick2`/`cplane_normal` must reference 3 readable `f64` values,
/// and `out_endpoints` must reference 6 writable `f64` slots (may be uninitialized) disjoint
/// from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_line_mode_2curves_v1(
    kind: u32,
    c1_kind: u32,
    c1_data: *const f64,
    c1_len: usize,
    c2_kind: u32,
    c2_data: *const f64,
    c2_len: usize,
    pick1: *const f64,
    pick2: *const f64,
    cplane_normal: *const f64,
    both_sides: u32,
    out_endpoints: *mut f64,
) -> i32 {
    if !crate::raw_span_is_valid(c1_data, c1_len)
        || !crate::raw_span_is_valid(c2_data, c2_len)
        || !crate::raw_span_is_valid(pick1, 3)
        || !crate::raw_span_is_valid(pick2, 3)
        || !crate::raw_span_is_valid(cplane_normal, 3)
        || !crate::raw_span_is_valid(out_endpoints.cast_const(), 6)
    {
        return ERR_NULL;
    }
    let out_addr = out_endpoints as usize;
    let f64_size = std::mem::size_of::<f64>();
    let bytes3 = 3 * f64_size;
    let bytes6 = 6 * f64_size;
    let c1_bytes = c1_len.saturating_mul(f64_size);
    let c2_bytes = c2_len.saturating_mul(f64_size);
    if ranges_overlap(c1_data as usize, c1_bytes, out_addr, bytes6)
        || ranges_overlap(c2_data as usize, c2_bytes, out_addr, bytes6)
        || ranges_overlap(pick1 as usize, bytes3, out_addr, bytes6)
        || ranges_overlap(pick2 as usize, bytes3, out_addr, bytes6)
        || ranges_overlap(cplane_normal as usize, bytes3, out_addr, bytes6)
    {
        return ERR_NULL;
    }
    if both_sides > 1 {
        return ERR_INPUT;
    }
    let (Some(c1_slice), Some(c2_slice)) =
        (unsafe { crate::checked_slice(c1_data, c1_len) }, unsafe {
            crate::checked_slice(c2_data, c2_len)
        })
    else {
        return ERR_NULL;
    };
    let (Some(pk1), Some(pk2), Some(cn)) =
        (read_vec3(pick1), read_vec3(pick2), read_vec3(cplane_normal))
    else {
        return ERR_INPUT;
    };
    match solve_2curves(
        kind,
        c1_kind,
        c1_slice,
        c2_kind,
        c2_slice,
        pk1,
        pk2,
        cn,
        both_sides == 1,
    ) {
        Ok((p1, p2)) => {
            unsafe { write_f64_array(out_endpoints, [p1[0], p1[1], p1[2], p2[0], p2[1], p2[2]]) };
            OK
        }
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn assert_near3(a: [f64; 3], b: [f64; 3], tol: f64) {
        assert!(
            dist(a, b) <= tol,
            "expected {a:?} near {b:?} within {tol}, dist={}",
            dist(a, b)
        );
    }

    fn circle_desc(cx: f64, cy: f64, cz: f64, r: f64) -> [f64; 13] {
        [
            cx,
            cy,
            cz,
            1.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
            r,
            0.0,
            std::f64::consts::TAU,
            1.0,
        ]
    }

    #[test]
    fn normal_surface_and_curve_variants() {
        let d = solve_normal(
            true,
            [0.0, 0.0, 5.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0; 3],
        )
        .unwrap();
        assert_near3(d, [0.0, 0.0, 1.0], 1e-12);

        // Curve along +X in Top CPlane -> normal +Y.
        let d = solve_normal(
            false,
            [2.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0; 3],
        )
        .unwrap();
        assert_near3(d, [0.0, 1.0, 0.0], 1e-12);

        // Vertical curve along +Z in Top CPlane: curvature fallback.
        let d = solve_normal(
            false,
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0, 3.0, 0.0],
        )
        .unwrap();
        assert_near3(d, [0.0, 1.0, 0.0], 1e-12);

        // Vertical straight line along +Z: xaxis x tangent fallback -> -Y.
        let d = solve_normal(
            false,
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0; 3],
        )
        .unwrap();
        assert_near3(d, [0.0, -1.0, 0.0], 1e-12);

        assert_eq!(
            solve_normal(
                true,
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0],
                [0.0; 3]
            ),
            Err(ERR_DEGENERATE)
        );
    }

    #[test]
    fn extension_picks_nearest_end_and_outward_tangent() {
        let (orig, dir) = solve_extension(
            [9.5, 0.1, 0.0],
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
        )
        .unwrap();
        assert_near3(orig, [10.0, 0.0, 0.0], 1e-12);
        assert_near3(dir, [1.0, 0.0, 0.0], 1e-12);

        let (orig, dir) = solve_extension(
            [0.2, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
        )
        .unwrap();
        assert_near3(orig, [0.0, 0.0, 0.0], 1e-12);
        assert_near3(dir, [-1.0, 0.0, 0.0], 1e-12);
    }

    #[test]
    fn point_on_curve_perp_and_tangent() {
        // Perpendicular from (2,0,0) on X-axis with 3D pick (5,0,4) -> (2,0,0) to (2,0,4).
        let (p1, p2) = solve_point_on_curve(
            KIND_PERPENDICULAR,
            [2.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0; 3],
            [5.0, 0.0, 4.0],
            true,
            false,
        )
        .unwrap();
        assert_near3(p1, [2.0, 0.0, 0.0], 1e-12);
        assert_near3(p2, [2.0, 0.0, 4.0], 1e-12);

        // Tangent from (2,0,0) on X-axis with typed length 3, BothSides=true -> (-1,0,0) to (5,0,0).
        let (p1, p2) = solve_point_on_curve(
            KIND_TANGENT,
            [2.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0; 3],
            [3.0, 0.0, 0.0],
            false,
            true,
        )
        .unwrap();
        assert_near3(p1, [-1.0, 0.0, 0.0], 1e-12);
        assert_near3(p2, [5.0, 0.0, 0.0], 1e-12);

        // Pick along the tangent itself for Perpendicular -> zero perpendicular component.
        assert_eq!(
            solve_point_on_curve(
                KIND_PERPENDICULAR,
                [2.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0],
                [0.0; 3],
                [6.0, 0.0, 0.0],
                true,
                false,
            ),
            Err(ERR_ZERO_LENGTH)
        );
    }

    #[test]
    fn two_curves_perpendicular_circles_and_lines() {
        let c1 = circle_desc(0.0, 0.0, 0.0, 2.0);
        let c2 = circle_desc(10.0, 0.0, 0.0, 3.0);
        let (p1, p2) = solve_2curves(
            KIND_PERPENDICULAR,
            CURVE_ARC,
            &c1,
            CURVE_ARC,
            &c2,
            [2.0, 0.3, 0.0],
            [7.0, 0.2, 0.0],
            [0.0, 0.0, 1.0],
            false,
        )
        .unwrap();
        assert_near3(p1, [2.0, 0.0, 0.0], 1e-9);
        assert_near3(p2, [7.0, 0.0, 0.0], 1e-9);

        // Two parallel lines: y = 0 and y = 5, pick1 near x = 3.
        let l1 = [0.0, 0.0, 0.0, 10.0, 0.0, 0.0];
        let l2 = [0.0, 5.0, 0.0, 10.0, 5.0, 0.0];
        let (p1, p2) = solve_2curves(
            KIND_PERPENDICULAR,
            CURVE_LINE,
            &l1,
            CURVE_LINE,
            &l2,
            [3.0, 0.1, 0.0],
            [4.0, 4.9, 0.0],
            [0.0, 0.0, 1.0],
            false,
        )
        .unwrap();
        assert_near3(p1, [3.0, 0.0, 0.0], 1e-9);
        assert_near3(p2, [3.0, 5.0, 0.0], 1e-9);

        // Two skew 3D lines: (t, 0, 0) and (0, s, 4) -> unique common perp (0,0,0) to (0,0,4).
        let s1 = [-5.0, 0.0, 0.0, 5.0, 0.0, 0.0];
        let s2 = [0.0, -5.0, 4.0, 0.0, 5.0, 4.0];
        let (p1, p2) = solve_2curves(
            KIND_PERPENDICULAR,
            CURVE_LINE,
            &s1,
            CURVE_LINE,
            &s2,
            [2.0, 0.0, 0.0],
            [0.0, 3.0, 4.0],
            [0.0, 0.0, 1.0],
            false,
        )
        .unwrap();
        assert_near3(p1, [0.0, 0.0, 0.0], 1e-9);
        assert_near3(p2, [0.0, 0.0, 4.0], 1e-9);
    }

    #[test]
    fn two_curves_tangent_circles_and_refusals() {
        // Equal circles r=2 at (0,0,0) and (10,0,0): external top tangent (0,2,0) -> (10,2,0).
        let c1 = circle_desc(0.0, 0.0, 0.0, 2.0);
        let c2 = circle_desc(10.0, 0.0, 0.0, 2.0);
        let (p1, p2) = solve_2curves(
            KIND_TANGENT,
            CURVE_ARC,
            &c1,
            CURVE_ARC,
            &c2,
            [0.3, 2.0, 0.0],
            [9.7, 2.0, 0.0],
            [0.0, 0.0, 1.0],
            false,
        )
        .unwrap();
        assert_near3(p1, [0.0, 2.0, 0.0], 1e-9);
        assert_near3(p2, [10.0, 2.0, 0.0], 1e-9);

        // Unequal circles r1=2 at (0,0,0), r2=4 at (10,0,0): external top tangent.
        // cos(theta) = (r1 - r2)/d = -0.2, sin(theta) = sqrt(0.96).
        let c2_big = circle_desc(10.0, 0.0, 0.0, 4.0);
        let (p1, p2) = solve_2curves(
            KIND_TANGENT,
            CURVE_ARC,
            &c1,
            CURVE_ARC,
            &c2_big,
            [-0.5, 2.0, 0.0],
            [9.0, 4.0, 0.0],
            [0.0, 0.0, 1.0],
            false,
        )
        .unwrap();
        let sin_t = (1.0_f64 - 0.04).sqrt();
        assert_near3(p1, [-0.4, 2.0 * sin_t, 0.0], 1e-9);
        assert_near3(p2, [10.0 - 0.8, 4.0 * sin_t, 0.0], 1e-9);

        // Concentric circles: no common tangent exists.
        let c_outer = circle_desc(0.0, 0.0, 0.0, 5.0);
        assert_eq!(
            solve_2curves(
                KIND_TANGENT,
                CURVE_ARC,
                &c1,
                CURVE_ARC,
                &c_outer,
                [0.0, 2.0, 0.0],
                [0.0, 5.0, 0.0],
                [0.0, 0.0, 1.0],
                false,
            ),
            Err(ERR_NO_SOLUTION)
        );
    }

    #[test]
    fn ffi_maybe_uninit_and_overlap_soundness() {
        assert_eq!(narwhal_pure_core_line_modes_v1_capability(), 1);

        let pv = [0.0, 0.0, 2.0];
        let cn = [0.0, 0.0, 1.0];
        let cx = [1.0, 0.0, 0.0];
        let cv = [0.0, 0.0, 0.0];
        let mut out_dir = MaybeUninit::<[f64; 3]>::uninit();
        let rc = unsafe {
            narwhal_pure_core_line_mode_normal_v1(
                1,
                pv.as_ptr(),
                cn.as_ptr(),
                cx.as_ptr(),
                cv.as_ptr(),
                out_dir.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc, OK);
        let dir = unsafe { out_dir.assume_init() };
        assert_near3(dir, [0.0, 0.0, 1.0], 1e-12);

        // Overlap rejection: aliasing primary_vec and out_dir must fail with ERR_NULL.
        let mut shared = [0.0, 0.0, 2.0];
        let rc_overlap = unsafe {
            narwhal_pure_core_line_mode_normal_v1(
                1,
                shared.as_ptr(),
                cn.as_ptr(),
                cx.as_ptr(),
                cv.as_ptr(),
                shared.as_mut_ptr(),
            )
        };
        assert_eq!(rc_overlap, ERR_NULL);

        // MaybeUninit output for 2Curves FFI.
        let c1 = circle_desc(0.0, 0.0, 0.0, 2.0);
        let c2 = circle_desc(10.0, 0.0, 0.0, 2.0);
        let pk1 = [0.2, 2.0, 0.0];
        let pk2 = [9.8, 2.0, 0.0];
        let mut out_pts = MaybeUninit::<[f64; 6]>::uninit();
        let rc2 = unsafe {
            narwhal_pure_core_line_mode_2curves_v1(
                KIND_TANGENT,
                CURVE_ARC,
                c1.as_ptr(),
                c1.len(),
                CURVE_ARC,
                c2.as_ptr(),
                c2.len(),
                pk1.as_ptr(),
                pk2.as_ptr(),
                cn.as_ptr(),
                0,
                out_pts.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc2, OK);
        let pts = unsafe { out_pts.assume_init() };
        assert_near3([pts[0], pts[1], pts[2]], [0.0, 2.0, 0.0], 1e-9);
        assert_near3([pts[3], pts[4], pts[5]], [10.0, 2.0, 0.0], 1e-9);

        // Overlap rejection on 2Curves: out_endpoints overlapping c1_data.
        let mut c1_mut = c1;
        let rc2_overlap = unsafe {
            narwhal_pure_core_line_mode_2curves_v1(
                KIND_TANGENT,
                CURVE_ARC,
                c1_mut.as_ptr(),
                c1_mut.len(),
                CURVE_ARC,
                c2.as_ptr(),
                c2.len(),
                pk1.as_ptr(),
                pk2.as_ptr(),
                cn.as_ptr(),
                0,
                c1_mut.as_mut_ptr(),
            )
        };
        assert_eq!(rc2_overlap, ERR_NULL);
    }

    #[test]
    fn two_curves_closed_seam_jacobian_regression() {
        // 1. Offset circles with pick1 directly on circle 1's angle=0 seam (2, 0, 0).
        let c1 = circle_desc(0.0, 0.0, 0.0, 2.0);
        let c2 = circle_desc(10.0, 0.5, 0.0, 2.0);
        let (p1, p2) = solve_2curves(
            KIND_PERPENDICULAR,
            CURVE_ARC,
            &c1,
            CURVE_ARC,
            &c2,
            [2.0, 0.0, 0.0],
            [8.0, 0.5, 0.0],
            [0.0, 0.0, 1.0],
            false,
        )
        .unwrap();
        let d_ctr = (10.0_f64).hypot(0.5);
        let ux = 10.0 / d_ctr;
        let uy = 0.5 / d_ctr;
        assert_near3(p1, [2.0 * ux, 2.0 * uy, 0.0], 1e-9);
        assert_near3(p2, [10.0 - 2.0 * ux, 0.5 - 2.0 * uy, 0.0], 1e-9);

        // 2. Closed Hermite ellipse (a=4, b=2, seam at (4,0,0)) + circle at (10,0,0) r=2.
        let n = 128usize;
        let mut ellipse = Vec::with_capacity(6 * (n + 1));
        for i in 0..=n {
            let th = std::f64::consts::TAU * (i as f64) / (n as f64);
            let (s, c) = th.sin_cos();
            let px = 4.0 * c;
            let py = 2.0 * s;
            let tx = -4.0 * s;
            let ty = 2.0 * c;
            let tn = tx.hypot(ty);
            ellipse.extend_from_slice(&[px, py, 0.0, tx / tn, ty / tn, 0.0]);
        }
        let c2_x = circle_desc(10.0, 0.0, 0.0, 2.0);
        let (p1, p2) = solve_2curves(
            KIND_PERPENDICULAR,
            CURVE_SAMPLED_CLOSED,
            &ellipse,
            CURVE_ARC,
            &c2_x,
            [3.9, 0.1, 0.0],
            [8.0, 0.1, 0.0],
            [0.0, 0.0, 1.0],
            false,
        )
        .unwrap();
        assert_near3(p1, [4.0, 0.0, 0.0], 1e-7);
        assert_near3(p2, [8.0, 0.0, 0.0], 1e-7);

        // 3. Tangent directly across the angle=0 seam on both circles:
        //    circles at (0,0,0) and (0,10,0) r=2 have exact right tangent (2,0,0)-(2,10,0).
        let c2_y = circle_desc(0.0, 10.0, 0.0, 2.0);
        let (p1, p2) = solve_2curves(
            KIND_TANGENT,
            CURVE_ARC,
            &c1,
            CURVE_ARC,
            &c2_y,
            [2.0, 1e-7, 0.0],
            [2.0, 10.0 - 1e-7, 0.0],
            [0.0, 0.0, 1.0],
            false,
        )
        .unwrap();
        assert_near3(p1, [2.0, 0.0, 0.0], 1e-9);
        assert_near3(p2, [2.0, 10.0, 0.0], 1e-9);
    }
}
