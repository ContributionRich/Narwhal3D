//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure deterministic G2 smooth-corner geometry for `ExtrudeCrvTapered Corners=Smooth`.
//!
//! OURS: For a closed planar polygonal profile extruded along `dir_vec` with draft
//! angle `draft_deg` and taper direction `inward`, each sharp corner is replaced at
//! both the base plane and the offset top plane by a single-span degree-5 Bezier
//! blend curve whose first three poles `(P0, P1, P2)` are collinear and evenly spaced
//! along the incoming straight edge and whose last three poles `(P3, P4, P5)` are
//! collinear and evenly spaced along the outgoing straight edge.
//!
//! Because `C''(0) = 0` and `C''(1) = 0` identically on both base and top curves,
//! the ruled degree-(5, 1) NURBS surface `S(u, v) = (1 - v) C_0(u) + v C_1(u)` has
//! vanishing second fundamental form (`L = M = N = 0`) along the entire seam edges
//! `u = 0` and `u = 1`, yielding exact G1 (matching normal) and exact G2 (matching
//! zero normal curvature in every tangent direction) continuity with both adjacent
//! tapered planar side faces.
//!
//! OURS: Corner setback distance at each vertex `i` is
//! `r_i = min(H * tan(|draft|), 0.25 * min(L_{i-1}, L_i))` independently on the base
//! and top polygons, guaranteeing non-overlapping blends, positive remaining planar
//! side lengths, and non-singular ruling everywhere (`|S_u x S_v| > 0`).
use crate::detmath::DetMath;

use crate::{checked_slice, raw_span_is_valid};
use std::mem::{size_of, MaybeUninit};

pub const TAPERED_SMOOTH_ABI_VERSION: u32 = 1;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_INVALID: i32 = -1;
pub const ERR_NON_PLANAR: i32 = -2;
pub const ERR_DEGENERATE: i32 = -3;
pub const ERR_COLLAPSED: i32 = -4;

/// OURS: Conservative upper bound on polygon vertex count for pure-core admission.
pub const MAX_PROFILE_VERTICES: usize = 65_536;
/// Number of `f64` coordinates per corner blend (6 base poles + 6 top poles, 3 coords each).
pub const FLOATS_PER_CORNER: usize = 36;

const EPS_LEN: f64 = 1e-12;
const EPS_PLANAR: f64 = 1e-6;
const EPS_COLLINEAR: f64 = 1e-6;
const EPS_EDGE: f64 = 1e-9;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CornerBlend {
    pub base_poles: [[f64; 3]; 6],
    pub top_poles: [[f64; 3]; 6],
    /// Outward unit normal of the incoming tapered planar side face (meets `u = 0`).
    pub incoming_plane_normal: [f64; 3],
    /// Outward unit normal of the outgoing tapered planar side face (meets `u = 1`).
    pub outgoing_plane_normal: [f64; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaperedSmoothPlan {
    pub corners: Vec<CornerBlend>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceJet {
    pub point: [f64; 3],
    pub du: [f64; 3],
    pub dv: [f64; 3],
    pub duu: [f64; 3],
    pub duv: [f64; 3],
    pub dvv: [f64; 3],
}

#[inline]
fn is_finite3(v: [f64; 3]) -> bool {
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
fn scale3(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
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
fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

#[inline]
fn unit3(a: [f64; 3]) -> Option<[f64; 3]> {
    let m = norm3(a);
    if !m.is_finite() || m <= EPS_LEN {
        return None;
    }
    let u = scale3(a, 1.0 / m);
    is_finite3(u).then_some(u)
}

fn plane_basis(d_hat: [f64; 3]) -> Option<([f64; 3], [f64; 3])> {
    let ref_vec = if d_hat[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let u = unit3(cross3(d_hat, ref_vec))?;
    let v = unit3(cross3(d_hat, u))?;
    Some((u, v))
}

fn segments_intersect_2d(a0: [f64; 2], a1: [f64; 2], b0: [f64; 2], b1: [f64; 2]) -> bool {
    const EPS: f64 = 1e-9;
    let orient = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let on_seg = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        r[0] >= p[0].min(q[0]) - EPS
            && r[0] <= p[0].max(q[0]) + EPS
            && r[1] >= p[1].min(q[1]) - EPS
            && r[1] <= p[1].max(q[1]) + EPS
    };
    if a0[0].max(a1[0]) + EPS < b0[0].min(b1[0])
        || b0[0].max(b1[0]) + EPS < a0[0].min(a1[0])
        || a0[1].max(a1[1]) + EPS < b0[1].min(b1[1])
        || b0[1].max(b1[1]) + EPS < a0[1].min(a1[1])
    {
        return false;
    }
    let o1 = orient(a0, a1, b0);
    let o2 = orient(a0, a1, b1);
    let o3 = orient(b0, b1, a0);
    let o4 = orient(b0, b1, a1);
    if ((o1 > EPS && o2 < -EPS) || (o1 < -EPS && o2 > EPS))
        && ((o3 > EPS && o4 < -EPS) || (o3 < -EPS && o4 > EPS))
    {
        return true;
    }
    if o1.abs() <= EPS && on_seg(a0, a1, b0) {
        return true;
    }
    if o2.abs() <= EPS && on_seg(a0, a1, b1) {
        return true;
    }
    if o3.abs() <= EPS && on_seg(b0, b1, a0) {
        return true;
    }
    if o4.abs() <= EPS && on_seg(b0, b1, a1) {
        return true;
    }
    false
}

fn polygon_self_intersects_2d(
    verts: &[[f64; 3]],
    origin: [f64; 3],
    u_axis: [f64; 3],
    v_axis: [f64; 3],
) -> bool {
    let m = verts.len();
    if m < 4 {
        return false;
    }
    let pts2d: Vec<[f64; 2]> = verts
        .iter()
        .map(|&p| {
            let rel = sub3(p, origin);
            [dot3(rel, u_axis), dot3(rel, v_axis)]
        })
        .collect();
    for i in 0..m {
        let i_next = (i + 1) % m;
        for j in (i + 2)..m {
            let j_next = (j + 1) % m;
            if j_next == i {
                continue;
            }
            if segments_intersect_2d(pts2d[i], pts2d[i_next], pts2d[j], pts2d[j_next]) {
                return true;
            }
        }
    }
    false
}

fn corner_bezier_poles(v: [f64; 3], t_in: [f64; 3], t_out: [f64; 3], r: f64) -> [[f64; 3]; 6] {
    let one_third = r / 3.0;
    let two_thirds = (2.0 * r) / 3.0;
    [
        sub3(v, scale3(t_in, r)),
        sub3(v, scale3(t_in, two_thirds)),
        sub3(v, scale3(t_in, one_third)),
        add3(v, scale3(t_out, one_third)),
        add3(v, scale3(t_out, two_thirds)),
        add3(v, scale3(t_out, r)),
    ]
}

/// Build the exact G2 smooth-corner plan for a closed planar polygonal profile.
///
/// `raw_points` may optionally repeat the first vertex at the end to close the loop.
/// `dir_vec` is the full extrusion vector (length = height > 0).
/// `draft_deg` is the nonzero draft angle in degrees (`0 < |draft_deg| < 90`).
/// `inward` is `true` for inward taper and `false` for outward taper.
pub fn plan_tapered_smooth(
    raw_points: &[[f64; 3]],
    dir_vec: [f64; 3],
    draft_deg: f64,
    inward: bool,
) -> Result<TaperedSmoothPlan, i32> {
    if raw_points.len() < 3 || raw_points.len() > MAX_PROFILE_VERTICES {
        return Err(ERR_DEGENERATE);
    }
    if !is_finite3(dir_vec) || !draft_deg.is_finite() {
        return Err(ERR_INVALID);
    }
    let height = norm3(dir_vec);
    if !height.is_finite() || height <= EPS_LEN {
        return Err(ERR_INVALID);
    }
    let alpha = draft_deg.abs().to_radians();
    if !alpha.is_finite() || alpha <= 0.0 || alpha >= std::f64::consts::FRAC_PI_2 {
        return Err(ERR_INVALID);
    }
    let d_hat = scale3(dir_vec, 1.0 / height);
    if !is_finite3(d_hat) {
        return Err(ERR_INVALID);
    }
    for &p in raw_points {
        if !is_finite3(p) {
            return Err(ERR_INVALID);
        }
    }

    // Deduplicate consecutive coincident points and strip closing duplicate.
    let mut cleaned: Vec<[f64; 3]> = Vec::with_capacity(raw_points.len());
    for &p in raw_points {
        if let Some(&prev) = cleaned.last() {
            if norm3(sub3(p, prev)) <= EPS_LEN {
                continue;
            }
        }
        cleaned.push(p);
    }
    while cleaned.len() > 1 {
        let first = cleaned[0];
        let last = cleaned[cleaned.len() - 1];
        if norm3(sub3(first, last)) <= EPS_LEN {
            cleaned.pop();
        } else {
            break;
        }
    }
    if cleaned.len() < 3 {
        return Err(ERR_DEGENERATE);
    }

    // Check planarity perpendicular to extrusion direction.
    let origin = cleaned[0];
    for &p in &cleaned[1..] {
        let dev = dot3(sub3(p, origin), d_hat).abs();
        if !dev.is_finite() || dev > EPS_PLANAR {
            return Err(ERR_NON_PLANAR);
        }
    }

    // Remove redundant collinear vertices (turn angle ~ 0).
    let mut verts: Vec<[f64; 3]> = Vec::with_capacity(cleaned.len());
    let n_clean = cleaned.len();
    for i in 0..n_clean {
        let prev = cleaned[(i + n_clean - 1) % n_clean];
        let curr = cleaned[i];
        let next = cleaned[(i + 1) % n_clean];
        let Some(t_in) = unit3(sub3(curr, prev)) else {
            return Err(ERR_DEGENERATE);
        };
        let Some(t_out) = unit3(sub3(next, curr)) else {
            return Err(ERR_DEGENERATE);
        };
        let sin_turn = dot3(cross3(t_in, t_out), d_hat);
        let cos_turn = dot3(t_in, t_out);
        if sin_turn.abs() <= EPS_COLLINEAR && cos_turn > 0.0 {
            continue;
        }
        if sin_turn.abs() <= EPS_COLLINEAR && cos_turn <= 0.0 {
            // 180-degree spike / foldback.
            return Err(ERR_DEGENERATE);
        }
        verts.push(curr);
    }
    if verts.len() < 3 {
        return Err(ERR_DEGENERATE);
    }

    // Normalize orientation to CCW when viewed from +d_hat.
    let Some((u_axis, v_axis)) = plane_basis(d_hat) else {
        return Err(ERR_INVALID);
    };
    let mut signed_area2 = 0.0_f64;
    let m = verts.len();
    for i in 0..m {
        let a = sub3(verts[i], origin);
        let b = sub3(verts[(i + 1) % m], origin);
        let ax = dot3(a, u_axis);
        let ay = dot3(a, v_axis);
        let bx = dot3(b, u_axis);
        let by = dot3(b, v_axis);
        signed_area2 += ax * by - ay * bx;
    }
    if !signed_area2.is_finite() || signed_area2.abs() <= EPS_LEN {
        return Err(ERR_DEGENERATE);
    }
    if signed_area2 < 0.0 {
        verts.reverse();
    }
    if polygon_self_intersects_2d(&verts, origin, u_axis, v_axis) {
        return Err(ERR_DEGENERATE);
    }

    // Compute edge unit tangents, base lengths, and outward unit normals in the profile plane.
    let mut tangents: Vec<[f64; 3]> = Vec::with_capacity(m);
    let mut normals: Vec<[f64; 3]> = Vec::with_capacity(m);
    let mut base_lens: Vec<f64> = Vec::with_capacity(m);
    for i in 0..m {
        let edge = sub3(verts[(i + 1) % m], verts[i]);
        let len = norm3(edge);
        if !len.is_finite() || len <= EPS_EDGE {
            return Err(ERR_DEGENERATE);
        }
        let t = scale3(edge, 1.0 / len);
        // For CCW loop around +d_hat, t x d_hat points strictly outward.
        let Some(n) = unit3(cross3(t, d_hat)) else {
            return Err(ERR_DEGENERATE);
        };
        tangents.push(t);
        normals.push(n);
        base_lens.push(len);
    }

    // Compute exact top miter vertices by intersecting offset lines in the top plane.
    let delta = height * alpha.dtan();
    if !delta.is_finite() || delta <= 0.0 {
        return Err(ERR_INVALID);
    }
    let s_tap = if inward { -1.0 } else { 1.0 };
    let lift = scale3(d_hat, height);

    let mut top_verts: Vec<[f64; 3]> = Vec::with_capacity(m);
    for i in 0..m {
        let i_prev = (i + m - 1) % m;
        let t0 = tangents[i_prev];
        let n0 = normals[i_prev];
        let t1 = tangents[i];
        let n1 = normals[i];

        let p0 = add3(verts[i], scale3(n0, s_tap * delta));
        let p1 = add3(verts[i], scale3(n1, s_tap * delta));
        let rhs = sub3(p1, p0);

        let t0x = dot3(t0, u_axis);
        let t0y = dot3(t0, v_axis);
        let t1x = dot3(t1, u_axis);
        let t1y = dot3(t1, v_axis);
        let rx = dot3(rhs, u_axis);
        let ry = dot3(rhs, v_axis);

        // Solve u * t0 - w * t1 = rhs in 2D plane coordinates.
        let det = t0x * (-t1y) - t0y * (-t1x);
        if !det.is_finite() || det.abs() <= EPS_COLLINEAR {
            return Err(ERR_DEGENERATE);
        }
        let u_param = (rx * (-t1y) - ry * (-t1x)) / det;
        if !u_param.is_finite() {
            return Err(ERR_COLLAPSED);
        }
        let miter = add3(add3(p0, scale3(t0, u_param)), lift);
        if !is_finite3(miter) {
            return Err(ERR_COLLAPSED);
        }
        top_verts.push(miter);
    }

    // Validate top edge lengths and orientations (refuse collapsed or flipped top edges).
    let mut top_lens: Vec<f64> = Vec::with_capacity(m);
    for i in 0..m {
        let edge = sub3(top_verts[(i + 1) % m], top_verts[i]);
        let proj = dot3(edge, tangents[i]);
        if !proj.is_finite() || proj <= EPS_EDGE {
            return Err(ERR_COLLAPSED);
        }
        top_lens.push(proj);
    }
    if polygon_self_intersects_2d(&top_verts, add3(origin, lift), u_axis, v_axis) {
        return Err(ERR_COLLAPSED);
    }

    // Build degree-5 G2 corner blend pole pairs and exact adjacent plane normals.
    let cos_a = alpha.dcos();
    let sin_a = alpha.dsin();
    let mut corners: Vec<CornerBlend> = Vec::with_capacity(m);
    for i in 0..m {
        let i_prev = (i + m - 1) % m;
        let r0 = delta.min(0.25 * base_lens[i_prev].min(base_lens[i]));
        let r1 = delta.min(0.25 * top_lens[i_prev].min(top_lens[i]));
        if !r0.is_finite() || !r1.is_finite() || r0 <= EPS_EDGE || r1 <= EPS_EDGE {
            return Err(ERR_COLLAPSED);
        }
        let base_poles = corner_bezier_poles(verts[i], tangents[i_prev], tangents[i], r0);
        let top_poles = corner_bezier_poles(top_verts[i], tangents[i_prev], tangents[i], r1);

        let n_in = normals[i_prev];
        let n_out = normals[i];
        let incoming_plane_normal = sub3(scale3(n_in, cos_a), scale3(d_hat, s_tap * sin_a));
        let outgoing_plane_normal = sub3(scale3(n_out, cos_a), scale3(d_hat, s_tap * sin_a));
        corners.push(CornerBlend {
            base_poles,
            top_poles,
            incoming_plane_normal,
            outgoing_plane_normal,
        });
    }

    Ok(TaperedSmoothPlan { corners })
}

/// Evaluate a degree-5 Bezier curve and its first two derivatives at `u in [0, 1]`.
pub fn eval_bezier5(poles: &[[f64; 3]; 6], u: f64) -> ([f64; 3], [f64; 3], [f64; 3]) {
    let t = 1.0 - u;
    let b0 = t * t * t * t * t;
    let b1 = 5.0 * u * t * t * t * t;
    let b2 = 10.0 * u * u * t * t * t;
    let b3 = 10.0 * u * u * u * t * t;
    let b4 = 5.0 * u * u * u * u * t;
    let b5 = u * u * u * u * u;

    // First derivative: 5 * sum_{i=0..4} B_i^4(u) * (P_{i+1} - P_i)
    let d0 = t * t * t * t;
    let d1 = 4.0 * u * t * t * t;
    let d2 = 6.0 * u * u * t * t;
    let d3 = 4.0 * u * u * u * t;
    let d4 = u * u * u * u;

    // Second derivative: 20 * sum_{i=0..3} B_i^3(u) * (P_{i+2} - 2 P_{i+1} + P_i)
    let c0 = t * t * t;
    let c1 = 3.0 * u * t * t;
    let c2 = 3.0 * u * u * t;
    let c3 = u * u * u;

    let mut p = [0.0; 3];
    let mut du = [0.0; 3];
    let mut duu = [0.0; 3];
    for k in 0..3 {
        p[k] = b0 * poles[0][k]
            + b1 * poles[1][k]
            + b2 * poles[2][k]
            + b3 * poles[3][k]
            + b4 * poles[4][k]
            + b5 * poles[5][k];
        du[k] = 5.0
            * (d0 * (poles[1][k] - poles[0][k])
                + d1 * (poles[2][k] - poles[1][k])
                + d2 * (poles[3][k] - poles[2][k])
                + d3 * (poles[4][k] - poles[3][k])
                + d4 * (poles[5][k] - poles[4][k]));
        duu[k] = 20.0
            * (c0 * (poles[2][k] - 2.0 * poles[1][k] + poles[0][k])
                + c1 * (poles[3][k] - 2.0 * poles[2][k] + poles[1][k])
                + c2 * (poles[4][k] - 2.0 * poles[3][k] + poles[2][k])
                + c3 * (poles[5][k] - 2.0 * poles[4][k] + poles[3][k]));
    }
    (p, du, duu)
}

/// Evaluate the ruled degree-(5, 1) corner surface jet at `(u, v) in [0, 1]^2`.
pub fn eval_corner_surface(corner: &CornerBlend, u: f64, v: f64) -> SurfaceJet {
    let (p0, d0, dd0) = eval_bezier5(&corner.base_poles, u);
    let (p1, d1, dd1) = eval_bezier5(&corner.top_poles, u);
    let w0 = 1.0 - v;
    let point = add3(scale3(p0, w0), scale3(p1, v));
    let du = add3(scale3(d0, w0), scale3(d1, v));
    let dv = sub3(p1, p0);
    let duu = add3(scale3(dd0, w0), scale3(dd1, v));
    let duv = sub3(d1, d0);
    let dvv = [0.0, 0.0, 0.0];
    SurfaceJet {
        point,
        du,
        dv,
        duu,
        duv,
        dvv,
    }
}

/// Compute `(unit_normal, normal_curvature_across_u)` from a surface jet.
pub fn jet_normal_and_u_curvature(jet: &SurfaceJet) -> Option<([f64; 3], f64)> {
    let n = unit3(cross3(jet.du, jet.dv))?;
    let e_coeff = dot3(jet.du, jet.du);
    if !e_coeff.is_finite() || e_coeff <= EPS_LEN {
        return None;
    }
    let l_coeff = dot3(jet.duu, n);
    Some((n, l_coeff / e_coeff))
}

fn spans_overlap<A, B>(a: *const A, a_len: usize, b: *const B, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_start = a as usize;
    let b_start = b as usize;
    let Some(a_bytes) = a_len.checked_mul(size_of::<A>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<B>()) else {
        return true;
    };
    let Some(a_end) = a_start.checked_add(a_bytes) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_bytes) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

unsafe fn checked_uninit_slice_mut<'a, T>(
    ptr: *mut T,
    len: usize,
) -> Option<&'a mut [MaybeUninit<T>]> {
    if len == 0 {
        return Some(&mut []);
    }
    if !raw_span_is_valid(ptr.cast_const(), len) {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts_mut(ptr.cast::<MaybeUninit<T>>(), len) })
}

#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_tapered_smooth_abi() -> u32 {
    TAPERED_SMOOTH_ABI_VERSION
}

/// Two-pass C ABI planner for `ExtrudeCrvTapered Corners=Smooth`.
///
/// Writes `corner_count * 36` `f64` coordinates into `out_poles`: for each corner,
/// 6 base Bezier poles (18 floats) followed by 6 top Bezier poles (18 floats).
///
/// # Safety
/// - `points` must point to `vertex_count * 3` initialized `f64` values.
/// - `dir_vec` must point to 3 initialized `f64` values.
/// - `out_required` and `out_corner_count` must be valid, non-null, aligned, writable pointers.
/// - When `out_capacity > 0`, `out_poles` must point to `out_capacity` writable `f64` values
///   not overlapping any input or metadata output.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_tapered_smooth_plan_v1(
    points: *const f64,
    vertex_count: usize,
    dir_vec: *const f64,
    draft_deg: f64,
    inward: u32,
    out_poles: *mut f64,
    out_capacity: usize,
    out_required: *mut usize,
    out_corner_count: *mut usize,
) -> i32 {
    if out_required.is_null()
        || out_corner_count.is_null()
        || !raw_span_is_valid(out_required.cast_const(), 1)
        || !raw_span_is_valid(out_corner_count.cast_const(), 1)
        || inward > 1
    {
        return ERR_INVALID;
    }
    if out_required == out_corner_count {
        return ERR_INVALID;
    }
    if !(3..=MAX_PROFILE_VERTICES).contains(&vertex_count) {
        return ERR_DEGENERATE;
    }
    let Some(in_len) = vertex_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    if out_capacity > 0 && !raw_span_is_valid(out_poles.cast_const(), out_capacity) {
        return ERR_INVALID;
    }
    if spans_overlap(points, in_len, out_poles, out_capacity)
        || spans_overlap(dir_vec, 3, out_poles, out_capacity)
        || spans_overlap(points, in_len, out_required, 1)
        || spans_overlap(points, in_len, out_corner_count, 1)
        || spans_overlap(dir_vec, 3, out_required, 1)
        || spans_overlap(dir_vec, 3, out_corner_count, 1)
        || spans_overlap(out_poles, out_capacity, out_required, 1)
        || spans_overlap(out_poles, out_capacity, out_corner_count, 1)
    {
        return ERR_INVALID;
    }
    let Some(pts_flat) = (unsafe { checked_slice(points, in_len) }) else {
        return ERR_INVALID;
    };
    let Some(dir_slice) = (unsafe { checked_slice(dir_vec, 3) }) else {
        return ERR_INVALID;
    };

    let mut raw_points: Vec<[f64; 3]> = Vec::with_capacity(vertex_count);
    for chunk in pts_flat.chunks_exact(3) {
        raw_points.push([chunk[0], chunk[1], chunk[2]]);
    }
    let dir = [dir_slice[0], dir_slice[1], dir_slice[2]];

    let plan = match plan_tapered_smooth(&raw_points, dir, draft_deg, inward == 1) {
        Ok(p) => p,
        Err(code) => return code,
    };

    let corner_count = plan.corners.len();
    let Some(required) = corner_count.checked_mul(FLOATS_PER_CORNER) else {
        return ERR_INVALID;
    };
    unsafe {
        *out_required = required;
        *out_corner_count = corner_count;
    }
    if out_poles.is_null() || out_capacity < required {
        return ERR_SHORT;
    }
    let Some(dst) = (unsafe { checked_uninit_slice_mut(out_poles, required) }) else {
        return ERR_INVALID;
    };
    let mut idx = 0usize;
    for corner in &plan.corners {
        for p in &corner.base_poles {
            dst[idx].write(p[0]);
            dst[idx + 1].write(p[1]);
            dst[idx + 2].write(p[2]);
            idx += 3;
        }
        for p in &corner.top_poles {
            dst[idx].write(p[0]);
            dst[idx + 1].write(p[1]);
            dst[idx + 2].write(p[2]);
            idx += 3;
        }
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square_10() -> [[f64; 3]; 4] {
        [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
        ]
    }

    #[test]
    fn square_inward_and_outward_exact_g2_continuity() {
        for inward in [true, false] {
            let plan = plan_tapered_smooth(&square_10(), [0.0, 0.0, 5.0], 5.0, inward)
                .expect("10x10 square smooth plan must succeed");
            assert_eq!(plan.corners.len(), 4);
            for corner in &plan.corners {
                for (u_edge, plane_n) in [
                    (0.0, corner.incoming_plane_normal),
                    (1.0, corner.outgoing_plane_normal),
                ] {
                    for k in 0..5 {
                        let v = (k as f64 + 0.5) / 5.0;
                        let jet = eval_corner_surface(corner, u_edge, v);
                        let (n_surf, kn) =
                            jet_normal_and_u_curvature(&jet).expect("regular surface normal");
                        let ang =
                            norm3(cross3(n_surf, plane_n)).datan2(dot3(n_surf, plane_n).abs());
                        assert!(
                            ang < 1e-12,
                            "inward={inward} u={u_edge} v={v}: normal angle {ang}"
                        );
                        assert!(
                            kn.abs() < 1e-12,
                            "inward={inward} u={u_edge} v={v}: normal curvature {kn}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn reversed_cw_square_matches_inward_geometry() {
        let ccw =
            plan_tapered_smooth(&square_10(), [0.0, 0.0, 5.0], 5.0, true).expect("ccw square");
        let mut cw_pts = square_10();
        cw_pts.reverse();
        let cw = plan_tapered_smooth(&cw_pts, [0.0, 0.0, 5.0], 5.0, true).expect("cw square");
        assert_eq!(ccw.corners.len(), cw.corners.len());
        // Both taper inward: top poles have X and Y strictly inside (0, 10).
        for corner in &cw.corners {
            for p in &corner.top_poles {
                assert!(p[0] > 0.0 && p[0] < 10.0, "top x not inward: {}", p[0]);
                assert!(p[1] > 0.0 && p[1] < 10.0, "top y not inward: {}", p[1]);
                assert!((p[2] - 5.0).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn tilted_3d_plane_preserves_g2() {
        // Square in the XZ plane extruded along +Y.
        let pts = [
            [0.0, 2.0, 0.0],
            [10.0, 2.0, 0.0],
            [10.0, 2.0, 10.0],
            [0.0, 2.0, 10.0],
        ];
        let plan =
            plan_tapered_smooth(&pts, [0.0, 5.0, 0.0], 5.0, true).expect("XZ square along +Y");
        assert_eq!(plan.corners.len(), 4);
        for corner in &plan.corners {
            for (u_edge, plane_n) in [
                (0.0, corner.incoming_plane_normal),
                (1.0, corner.outgoing_plane_normal),
            ] {
                let jet = eval_corner_surface(corner, u_edge, 0.5);
                let (n_surf, kn) = jet_normal_and_u_curvature(&jet).expect("regular");
                let ang = norm3(cross3(n_surf, plane_n)).datan2(dot3(n_surf, plane_n).abs());
                assert!(ang < 1e-12);
                assert!(kn.abs() < 1e-12);
            }
        }
    }

    #[test]
    fn refuses_collapsed_non_planar_and_invalid_inputs() {
        // 80 deg inward draft over height 5 collapses a 10x10 square (2 * 5 * tan(80) ~ 56.7 > 10).
        assert_eq!(
            plan_tapered_smooth(&square_10(), [0.0, 0.0, 5.0], 80.0, true),
            Err(ERR_COLLAPSED)
        );
        // Non-planar profile.
        let mut tilted = square_10();
        tilted[2][2] = 0.5;
        assert_eq!(
            plan_tapered_smooth(&tilted, [0.0, 0.0, 5.0], 5.0, true),
            Err(ERR_NON_PLANAR)
        );
        // Zero draft or >= 90 deg draft.
        assert_eq!(
            plan_tapered_smooth(&square_10(), [0.0, 0.0, 5.0], 0.0, true),
            Err(ERR_INVALID)
        );
        assert_eq!(
            plan_tapered_smooth(&square_10(), [0.0, 0.0, 5.0], 90.0, true),
            Err(ERR_INVALID)
        );
        // Fewer than 3 vertices.
        assert_eq!(
            plan_tapered_smooth(
                &[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]],
                [0.0, 0.0, 5.0],
                5.0,
                true
            ),
            Err(ERR_DEGENERATE)
        );
        // Self-intersecting base bowtie polygon.
        let bowtie = [
            [0.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [10.0, 0.0, 0.0],
            [0.0, 10.0, 0.0],
        ];
        assert_eq!(
            plan_tapered_smooth(&bowtie, [0.0, 0.0, 5.0], 5.0, true),
            Err(ERR_DEGENERATE)
        );
        // Concave V-notch whose outward draft causes the top offset polygon to self-intersect.
        let v_notch = [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [5.5, 10.0, 0.0],
            [7.0, 2.0, 0.0],
            [3.0, 2.0, 0.0],
            [4.5, 10.0, 0.0],
            [0.0, 10.0, 0.0],
        ];
        assert_eq!(
            plan_tapered_smooth(&v_notch, [0.0, 0.0, 5.0], 10.0, false),
            Err(ERR_COLLAPSED)
        );
    }

    #[test]
    fn c_abi_fails_closed_on_misaligned_out_poles_and_oversized_vertex_count() {
        let pts: Vec<f64> = square_10().iter().flatten().copied().collect();
        let dir = [0.0, 0.0, 5.0];
        let mut req = 777usize;
        let mut corners = 888usize;
        // Misaligned non-null out_poles with nonzero capacity must fail closed without writes.
        let mut raw_bytes = [0u8; 4096];
        let misaligned = unsafe { raw_bytes.as_mut_ptr().add(1) as *mut f64 };
        let st_mis = unsafe {
            narwhal_pure_core_tapered_smooth_plan_v1(
                pts.as_ptr(),
                4,
                dir.as_ptr(),
                5.0,
                1,
                misaligned,
                4 * FLOATS_PER_CORNER,
                &mut req,
                &mut corners,
            )
        };
        assert_eq!(st_mis, ERR_INVALID);
        assert_eq!(req, 777);
        assert_eq!(corners, 888);

        // Oversized vertex_count rejected before slice/allocation.
        let st_big = unsafe {
            narwhal_pure_core_tapered_smooth_plan_v1(
                pts.as_ptr(),
                MAX_PROFILE_VERTICES + 1,
                dir.as_ptr(),
                5.0,
                1,
                std::ptr::null_mut(),
                0,
                &mut req,
                &mut corners,
            )
        };
        assert_eq!(st_big, ERR_DEGENERATE);
        assert_eq!(req, 777);
        assert_eq!(corners, 888);
    }

    #[test]
    fn c_abi_two_pass_and_overlap_checks() {
        assert_eq!(narwhal_pure_core_tapered_smooth_abi(), 1);
        let pts: Vec<f64> = square_10().iter().flatten().copied().collect();
        let dir = [0.0, 0.0, 5.0];
        let mut req = 0usize;
        let mut corners = 0usize;
        let st1 = unsafe {
            narwhal_pure_core_tapered_smooth_plan_v1(
                pts.as_ptr(),
                4,
                dir.as_ptr(),
                5.0,
                1,
                std::ptr::null_mut(),
                0,
                &mut req,
                &mut corners,
            )
        };
        assert_eq!(st1, ERR_SHORT);
        assert_eq!(corners, 4);
        assert_eq!(req, 4 * FLOATS_PER_CORNER);

        let mut buf = vec![0.0_f64; req];
        let st2 = unsafe {
            narwhal_pure_core_tapered_smooth_plan_v1(
                pts.as_ptr(),
                4,
                dir.as_ptr(),
                5.0,
                1,
                buf.as_mut_ptr(),
                buf.len(),
                &mut req,
                &mut corners,
            )
        };
        assert_eq!(st2, OK);
        assert!(buf.iter().all(|v| v.is_finite()));

        // Overlap rejection.
        let mut alias = pts.clone();
        alias.resize(req, 0.0);
        let st_overlap = unsafe {
            narwhal_pure_core_tapered_smooth_plan_v1(
                alias.as_ptr(),
                4,
                dir.as_ptr(),
                5.0,
                1,
                alias.as_mut_ptr(),
                req,
                &mut req,
                &mut corners,
            )
        };
        assert_eq!(st_overlap, ERR_INVALID);
    }
}
