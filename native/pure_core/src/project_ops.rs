//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure Rust projection helpers for the `Project` command:
//! - Direction resolution (`CPlaneZ` vs `View`) and plane-angle validation.
//! - `OutputLayer` target resolution (`Current`, `Input`, `TargetObject`, and
//!   case-insensitive named layer lookup).
//! - Exact rational NURBS surface evaluation and ray-surface projection of
//!   control points / single points for `Project` `Loose=Yes`.
//! - Exact Euclidean deviation measurement between a projected NURBS curve and
//!   a target NURBS surface.
//!
//! All FFI entry points validate pointer alignment, span bounds, finiteness,
//! and buffer disjointness before touching caller-owned output buffers.

use crate::{checked_slice, checked_slice_mut, raw_span_is_valid};
use std::mem::size_of;

/// Minimum `|d · n|` for unit direction `d` and unit plane normal `n`.
/// Dimensionless numerical-degeneracy guard matching `narwhal3d/project.py`.
pub const MIN_DIRECTION_COSINE: f64 = 1e-12;

/// Direction mode constants for the C ABI.
pub const DIR_MODE_CPLANE_Z: u8 = 0;
pub const DIR_MODE_VIEW: u8 = 1;

/// C ABI status codes.
pub const OK: i32 = 0;
pub const ERR_SHORT_BUFFER: i32 = 1;
pub const ERR_NEEDS_TARGET: i32 = 1;
pub const ERR_UNKNOWN_LAYER: i32 = 2;
pub const ERR_INVALID: i32 = -1;
pub const ERR_NO_VIEW_CAMERA: i32 = -2;
pub const ERR_PARALLEL_TO_PLANE: i32 = -3;
pub const ERR_MISS: i32 = -4;
pub const ERR_DEGENERATE: i32 = -5;

/// OURS: Conservative admission caps to bound pure-core allocations against
/// malformed or hostile inputs.
pub const MAX_LAYER_NAME_BYTES: usize = 1024 * 1024;
pub const MAX_POINTS: usize = 65_536;
pub const MAX_CVS_PER_DIR: usize = 4_096;
pub const MAX_TOTAL_SURFACE_CVS: usize = 262_144;
pub const MAX_DEGREE: usize = 16;
pub const MAX_SAMPLES: usize = 4_096;
pub const MAX_TRIM_LOOPS: usize = 256;
pub const MAX_TRIM_LOOP_PTS: usize = 65_536;

/// Per-point status codes returned by `narwhal_pure_core_project_points_trimmed_surface_v1`.
pub const TRIM_STATUS_MISS: u8 = 0;
pub const TRIM_STATUS_HIT: u8 = 1;
pub const TRIM_STATUS_OUTSIDE_TRIM: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionMode {
    CPlaneZ,
    View,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionError {
    InvalidInput,
    NoViewCamera,
    ParallelToPlane,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputLayerError {
    NeedsTargetObject,
    UnknownLayer,
    InvalidInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceProjectError {
    InvalidInput,
    Miss { point_index: usize },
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
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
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

fn unit3(v: [f64; 3]) -> Option<[f64; 3]> {
    if !v.iter().all(|c| c.is_finite()) {
        return None;
    }
    let len = norm3(v);
    if !len.is_finite() || len <= 1e-15 {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}

/// Build an orthonormal basis `(e1, e2)` perpendicular to unit vector `d`.
fn ortho_basis(d: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let ref_axis = if d[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let e1 = unit3(cross3(d, ref_axis)).unwrap_or([0.0, 1.0, 0.0]);
    let e2 = cross3(d, e1);
    (e1, e2)
}

/// Resolve and validate the projection direction for `Project`.
///
/// - `DirectionMode::CPlaneZ` returns the unit `cplane_normal`.
/// - `DirectionMode::View` requires `view_dir = Some(...)`, normalizes it, and
///   when `check_plane_angle` is true verifies `|d · n| >= MIN_DIRECTION_COSINE`.
pub fn resolve_project_direction(
    mode: DirectionMode,
    cplane_normal: [f64; 3],
    view_dir: Option<[f64; 3]>,
    check_plane_angle: bool,
) -> Result<[f64; 3], DirectionError> {
    let n = unit3(cplane_normal).ok_or(DirectionError::InvalidInput)?;
    match mode {
        DirectionMode::CPlaneZ => Ok(n),
        DirectionMode::View => {
            let raw = view_dir.ok_or(DirectionError::NoViewCamera)?;
            let d = unit3(raw).ok_or(DirectionError::InvalidInput)?;
            if check_plane_angle && dot3(d, n).abs() < MIN_DIRECTION_COSINE {
                return Err(DirectionError::ParallelToPlane);
            }
            Ok(d)
        }
    }
}

/// Resolve `Project` `OutputLayer` across `Current`, `Input`, `TargetObject`,
/// and optional named document layers.
///
/// - `"Current"` -> `Ok(None)` (caller uses document's active current layer).
/// - `"Input"` -> `Ok(input_layer)` (non-negative index required when present).
/// - `"TargetObject"` -> `Ok(Some(target_layer))` when a target surface is
///   present, else `Err(OutputLayerError::NeedsTargetObject)`.
/// - Any other non-empty string is matched case-insensitively against
///   `layer_names` (document layer table order); returns `Ok(Some(index))` or
///   `Err(OutputLayerError::UnknownLayer)`.
///
/// `OURS:` Named layer routing is resolved case-insensitively against the
/// document layer table in ascending index order, matching Narwhal 3D's
/// case-insensitive object/layer name lookup policy.
pub fn resolve_project_output_layer_v2(
    mode: &str,
    input_layer: Option<i32>,
    target_layer: Option<i32>,
    layer_names: &[&str],
) -> Result<Option<i32>, OutputLayerError> {
    if mode.is_empty() {
        return Err(OutputLayerError::UnknownLayer);
    }
    match mode {
        "Current" => Ok(None),
        "Input" => match input_layer {
            None => Ok(None),
            Some(idx) if idx >= 0 => Ok(Some(idx)),
            Some(_) => Err(OutputLayerError::InvalidInput),
        },
        "TargetObject" => match target_layer {
            None => Err(OutputLayerError::NeedsTargetObject),
            Some(idx) if idx >= 0 => Ok(Some(idx)),
            Some(_) => Err(OutputLayerError::InvalidInput),
        },
        other => {
            let needle = other.to_lowercase();
            for (idx, &name) in layer_names.iter().enumerate() {
                if name.to_lowercase() == needle {
                    let narrowed =
                        i32::try_from(idx).map_err(|_| OutputLayerError::InvalidInput)?;
                    return Ok(Some(narrowed));
                }
            }
            Err(OutputLayerError::UnknownLayer)
        }
    }
}

// ---------------------------------------------------------------------------
// Exact rational NURBS curve and surface evaluation (openNURBS knot convention)
// ---------------------------------------------------------------------------

/// Validate an openNURBS knot vector of length `n + degree - 1` and expand it
/// to the standard Cox-de Boor knot vector of length `n + degree + 1`.
fn expand_opennurbs_knots(knots: &[f64], n: usize, degree: usize) -> Option<Vec<f64>> {
    if degree == 0 || degree > MAX_DEGREE || n <= degree || n > MAX_CVS_PER_DIR {
        return None;
    }
    let expected = n.checked_add(degree)?.checked_sub(1)?;
    if knots.len() != expected {
        return None;
    }
    if !knots.iter().all(|k| k.is_finite()) {
        return None;
    }
    if !knots.windows(2).all(|w| w[0] <= w[1]) {
        return None;
    }
    let t0 = knots[degree - 1];
    let t1 = knots[n - 1];
    if t1 <= t0 {
        return None;
    }
    let mut full = Vec::with_capacity(expected + 2);
    full.push(knots[0]);
    full.extend_from_slice(knots);
    full.push(*knots.last()?);
    Some(full)
}

/// Find span index `span` in `[degree, n - 1]` for parameter `u` in `[full[degree], full[n]]`.
fn find_span(n: usize, degree: usize, u: f64, full_knots: &[f64]) -> usize {
    if u >= full_knots[n] {
        return n - 1;
    }
    let mut low = degree;
    let mut high = n;
    let mut mid = (low + high) / 2;
    while u < full_knots[mid] || u >= full_knots[mid + 1] {
        if u < full_knots[mid] {
            high = mid;
        } else {
            low = mid;
        }
        mid = (low + high) / 2;
    }
    mid
}

/// Compute non-vanishing B-spline basis values `N[0..=p]` and first derivatives
/// `dN[0..=p]` at parameter `u` in span `span` (Algorithm A2.3, Piegl & Tiller).
fn basis_and_first_deriv(
    span: usize,
    u: f64,
    p: usize,
    full_knots: &[f64],
) -> ([f64; MAX_DEGREE + 1], [f64; MAX_DEGREE + 1]) {
    let mut ndu = [[0.0_f64; MAX_DEGREE + 1]; MAX_DEGREE + 1];
    let mut left = [0.0_f64; MAX_DEGREE + 1];
    let mut right = [0.0_f64; MAX_DEGREE + 1];
    ndu[0][0] = 1.0;

    for j in 1..=p {
        left[j] = u - full_knots[span + 1 - j];
        right[j] = full_knots[span + j] - u;
        let mut saved = 0.0;
        for r in 0..j {
            ndu[j][r] = right[r + 1] + left[j - r];
            let temp = if ndu[j][r] != 0.0 {
                ndu[r][j - 1] / ndu[j][r]
            } else {
                0.0
            };
            ndu[r][j] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        ndu[j][j] = saved;
    }

    let mut n0 = [0.0_f64; MAX_DEGREE + 1];
    let mut n1 = [0.0_f64; MAX_DEGREE + 1];
    for j in 0..=p {
        n0[j] = ndu[j][p];
    }

    if p == 0 {
        return (n0, n1);
    }

    // First derivative: dN_{i,p}/du = p * (N_{i,p-1}/(u_{i+p}-u_i) - N_{i+1,p-1}/(u_{i+p+1}-u_{i+1}))
    let pf = p as f64;
    for r in 0..=p {
        let mut d = 0.0;
        if r >= 1 {
            let denom = ndu[p][r - 1];
            if denom != 0.0 {
                d += ndu[r - 1][p - 1] / denom;
            }
        }
        if r < p {
            let denom = ndu[p][r];
            if denom != 0.0 {
                d -= ndu[r][p - 1] / denom;
            }
        }
        n1[r] = pf * d;
    }
    (n0, n1)
}

/// Validated rational NURBS surface (unweighted `[x, y, z, w]` control points in
/// row-major `(i * cv_v + j)` order).
pub struct NurbsSurfaceData<'a> {
    pub degree_u: usize,
    pub degree_v: usize,
    pub cv_u: usize,
    pub cv_v: usize,
    pub full_knots_u: Vec<f64>,
    pub full_knots_v: Vec<f64>,
    pub cvs: &'a [f64],
}

impl<'a> NurbsSurfaceData<'a> {
    pub fn new(
        degree_u: usize,
        degree_v: usize,
        cv_u: usize,
        cv_v: usize,
        knots_u: &[f64],
        knots_v: &[f64],
        cvs: &'a [f64],
    ) -> Option<Self> {
        let total_cvs = cv_u.checked_mul(cv_v)?;
        if total_cvs == 0 || total_cvs > MAX_TOTAL_SURFACE_CVS {
            return None;
        }
        if cvs.len() != total_cvs.checked_mul(4)? {
            return None;
        }
        if !cvs.iter().all(|v| v.is_finite()) {
            return None;
        }
        if !cvs.chunks_exact(4).all(|p| p[3] > 0.0) {
            return None;
        }
        let full_knots_u = expand_opennurbs_knots(knots_u, cv_u, degree_u)?;
        let full_knots_v = expand_opennurbs_knots(knots_v, cv_v, degree_v)?;
        Some(Self {
            degree_u,
            degree_v,
            cv_u,
            cv_v,
            full_knots_u,
            full_knots_v,
            cvs,
        })
    }

    #[inline]
    pub fn domain_u(&self) -> (f64, f64) {
        (
            self.full_knots_u[self.degree_u],
            self.full_knots_u[self.cv_u],
        )
    }

    #[inline]
    pub fn domain_v(&self) -> (f64, f64) {
        (
            self.full_knots_v[self.degree_v],
            self.full_knots_v[self.cv_v],
        )
    }

    /// Evaluate `(S(u, v), Su(u, v), Sv(u, v))` using exact rational quotient rule.
    pub fn eval_with_derivs(&self, u: f64, v: f64) -> ([f64; 3], [f64; 3], [f64; 3]) {
        let (u0, u1) = self.domain_u();
        let (v0, v1) = self.domain_v();
        let uc = u.clamp(u0, u1);
        let vc = v.clamp(v0, v1);

        let su = find_span(self.cv_u, self.degree_u, uc, &self.full_knots_u);
        let sv = find_span(self.cv_v, self.degree_v, vc, &self.full_knots_v);
        let (nu, dnu) = basis_and_first_deriv(su, uc, self.degree_u, &self.full_knots_u);
        let (nv, dnv) = basis_and_first_deriv(sv, vc, self.degree_v, &self.full_knots_v);

        let mut a = [0.0_f64; 3];
        let mut au = [0.0_f64; 3];
        let mut av = [0.0_f64; 3];
        let mut w = 0.0_f64;
        let mut wu = 0.0_f64;
        let mut wv = 0.0_f64;

        for ku in 0..=self.degree_u {
            let ci = su - self.degree_u + ku;
            let bu = nu[ku];
            let dbu = dnu[ku];
            for kv in 0..=self.degree_v {
                let cj = sv - self.degree_v + kv;
                let bv = nv[kv];
                let dbv = dnv[kv];

                let base = (ci * self.cv_v + cj) * 4;
                let px = self.cvs[base];
                let py = self.cvs[base + 1];
                let pz = self.cvs[base + 2];
                let pw = self.cvs[base + 3];

                let b00 = bu * bv * pw;
                let b10 = dbu * bv * pw;
                let b01 = bu * dbv * pw;

                a[0] += b00 * px;
                a[1] += b00 * py;
                a[2] += b00 * pz;
                w += b00;

                au[0] += b10 * px;
                au[1] += b10 * py;
                au[2] += b10 * pz;
                wu += b10;

                av[0] += b01 * px;
                av[1] += b01 * py;
                av[2] += b01 * pz;
                wv += b01;
            }
        }

        let inv_w = if w > 0.0 { 1.0 / w } else { 1.0 };
        let s = [a[0] * inv_w, a[1] * inv_w, a[2] * inv_w];
        let du = [
            (au[0] - s[0] * wu) * inv_w,
            (au[1] - s[1] * wu) * inv_w,
            (au[2] - s[2] * wu) * inv_w,
        ];
        let dv = [
            (av[0] - s[0] * wv) * inv_w,
            (av[1] - s[1] * wv) * inv_w,
            (av[2] - s[2] * wv) * inv_w,
        ];
        (s, du, dv)
    }

    #[inline]
    pub fn eval_point(&self, u: f64, v: f64) -> [f64; 3] {
        self.eval_with_derivs(u, v).0
    }
}

/// Evaluate a rational NURBS curve (openNURBS knots, unweighted `[x, y, z, w]` CVs).
pub fn eval_nurbs_curve(degree: usize, full_knots: &[f64], cvs: &[f64], u: f64) -> [f64; 3] {
    let n = cvs.len() / 4;
    let uc = u.clamp(full_knots[degree], full_knots[n]);
    let span = find_span(n, degree, uc, full_knots);
    let (nu, _) = basis_and_first_deriv(span, uc, degree, full_knots);
    let mut a = [0.0_f64; 3];
    let mut w = 0.0_f64;
    for (k, &nk) in nu.iter().enumerate().take(degree + 1) {
        let base = (span - degree + k) * 4;
        let bw = nk * cvs[base + 3];
        a[0] += bw * cvs[base];
        a[1] += bw * cvs[base + 1];
        a[2] += bw * cvs[base + 2];
        w += bw;
    }
    let inv_w = if w > 0.0 { 1.0 / w } else { 1.0 };
    [a[0] * inv_w, a[1] * inv_w, a[2] * inv_w]
}

/// Intersect the infinite line `L(s) = origin + s * dir` with `surface`.
///
/// Uses a deterministic coarse grid over `(u, v)` followed by damped 2D
/// Newton-Raphson on the two perpendicular coordinates `((S - P)·e1, (S - P)·e2)`.
/// Among all converged hits within `hit_tol`, returns the one with smallest `|s|`
/// (nearest to `origin` along the projection line).
pub fn ray_project_point_onto_surface(
    surface: &NurbsSurfaceData<'_>,
    origin: [f64; 3],
    unit_dir: [f64; 3],
    hit_tol: f64,
) -> Option<([f64; 3], f64, f64, f64)> {
    let (e1, e2) = ortho_basis(unit_dir);
    let (u0, u1) = surface.domain_u();
    let (v0, v1) = surface.domain_v();
    let nu = (surface.cv_u * 4).clamp(16, 48);
    let nv = (surface.cv_v * 4).clamp(16, 48);

    // Collect top seeds with smallest perpendicular distance to the ray.
    let mut seeds: Vec<(f64, f64, f64)> = Vec::with_capacity(12);
    for iu in 0..=nu {
        let u = u0 + (u1 - u0) * (iu as f64) / (nu as f64);
        for iv in 0..=nv {
            let v = v0 + (v1 - v0) * (iv as f64) / (nv as f64);
            let s = surface.eval_point(u, v);
            let rel = sub3(s, origin);
            let r = dot3(rel, e1).hypot(dot3(rel, e2));
            if seeds.len() < 12 {
                seeds.push((r, u, v));
                if seeds.len() == 12 {
                    seeds.sort_by(|a, b| a.0.total_cmp(&b.0));
                }
            } else if r < seeds[11].0 {
                seeds[11] = (r, u, v);
                seeds.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
        }
    }
    seeds.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut best: Option<([f64; 3], f64, f64, f64)> = None;
    for &(_r0, mut u, mut v) in &seeds {
        for _ in 0..24 {
            let (s, su, sv) = surface.eval_with_derivs(u, v);
            let rel = sub3(s, origin);
            let g1 = dot3(rel, e1);
            let g2 = dot3(rel, e2);
            let err = g1.hypot(g2);
            if err <= hit_tol * 1e-3 {
                break;
            }
            let j11 = dot3(su, e1);
            let j12 = dot3(sv, e1);
            let j21 = dot3(su, e2);
            let j22 = dot3(sv, e2);
            let det = j11 * j22 - j12 * j21;
            if !det.is_finite() || det.abs() < 1e-18 {
                break;
            }
            let du = -(j22 * g1 - j12 * g2) / det;
            let dv = -(-j21 * g1 + j11 * g2) / det;
            if !du.is_finite() || !dv.is_finite() {
                break;
            }
            // Backtracking line search to guarantee monotone residual reduction.
            let mut step = 1.0;
            let mut accepted = false;
            for _ in 0..8 {
                let nu_ = (u + step * du).clamp(u0, u1);
                let nv_ = (v + step * dv).clamp(v0, v1);
                let ns = surface.eval_point(nu_, nv_);
                let nrel = sub3(ns, origin);
                let nerr = dot3(nrel, e1).hypot(dot3(nrel, e2));
                if nerr < err || (nu_ - u).abs() + (nv_ - v).abs() < 1e-15 {
                    u = nu_;
                    v = nv_;
                    accepted = true;
                    break;
                }
                step *= 0.5;
            }
            if !accepted {
                break;
            }
        }
        let s = surface.eval_point(u, v);
        let rel = sub3(s, origin);
        let perp = dot3(rel, e1).hypot(dot3(rel, e2));
        if perp <= hit_tol {
            let dist_along = dot3(rel, unit_dir);
            let replace = match best {
                None => true,
                Some((_, _, _, best_s)) => dist_along.abs() < best_s.abs(),
            };
            if replace {
                best = Some((s, u, v, dist_along));
            }
        }
    }
    best
}

/// Outcome of projecting one point along a ray onto a (possibly trimmed) NURBS face.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrimmedHit {
    /// Converged hit inside the face trim boundary: `(hit_3d, u, v, signed_dist)`.
    Hit([f64; 3], f64, f64, f64),
    /// The ray intersected the underlying untrimmed surface, but every hit lay
    /// outside the trimmed face domain.
    OutsideTrim,
    /// The ray missed the underlying surface altogether.
    Miss,
}

struct TrimLoopUv {
    is_outer: bool,
    pts_3d: Vec<[f64; 3]>,
    pts_uv: Vec<[f64; 2]>,
}

fn refine_closest_point_uv(
    surface: &NurbsSurfaceData<'_>,
    point: [f64; 3],
    mut u: f64,
    mut v: f64,
) -> (f64, f64, f64) {
    let (u0, u1) = surface.domain_u();
    let (v0, v1) = surface.domain_v();
    u = u.clamp(u0, u1);
    v = v.clamp(v0, v1);
    for _ in 0..16 {
        let (s, su, sv) = surface.eval_with_derivs(u, v);
        let r = sub3(s, point);
        let aa = dot3(su, su);
        let bb = dot3(su, sv);
        let cc = dot3(sv, sv);
        let g1 = dot3(su, r);
        let g2 = dot3(sv, r);
        let det = aa * cc - bb * bb;
        if !det.is_finite() || det.abs() < 1e-18 {
            break;
        }
        let du = -(cc * g1 - bb * g2) / det;
        let dv = -(aa * g2 - bb * g1) / det;
        if !du.is_finite() || !dv.is_finite() {
            break;
        }
        let nu = (u + du).clamp(u0, u1);
        let nv = (v + dv).clamp(v0, v1);
        let moved = (nu - u).abs() + (nv - v).abs();
        u = nu;
        v = nv;
        if moved < 1e-13 {
            break;
        }
    }
    let dist = norm3(sub3(surface.eval_point(u, v), point));
    (u, v, dist)
}

fn closest_point_uv(
    surface: &NurbsSurfaceData<'_>,
    point: [f64; 3],
    hint: Option<(f64, f64)>,
    tol: f64,
) -> (f64, f64, f64) {
    if let Some((hu, hv)) = hint {
        let (u, v, d) = refine_closest_point_uv(surface, point, hu, hv);
        if d <= tol {
            return (u, v, d);
        }
    }
    let (u0, u1) = surface.domain_u();
    let (v0, v1) = surface.domain_v();
    let nu = (surface.cv_u * 4).clamp(12, 32);
    let nv = (surface.cv_v * 4).clamp(12, 32);
    let mut best_u = u0;
    let mut best_v = v0;
    let mut best_d = f64::INFINITY;
    for iu in 0..=nu {
        let u = u0 + (u1 - u0) * (iu as f64) / (nu as f64);
        for iv in 0..=nv {
            let v = v0 + (v1 - v0) * (iv as f64) / (nv as f64);
            let d = norm3(sub3(surface.eval_point(u, v), point));
            if d < best_d {
                best_d = d;
                best_u = u;
                best_v = v;
            }
        }
    }
    refine_closest_point_uv(surface, point, best_u, best_v)
}

fn dist_point_to_segment_3d(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
    let ab = sub3(b, a);
    let ap = sub3(p, a);
    let len2 = dot3(ab, ab);
    if len2 <= 1e-30 {
        return norm3(ap);
    }
    let t = (dot3(ap, ab) / len2).clamp(0.0, 1.0);
    let q = [a[0] + t * ab[0], a[1] + t * ab[1], a[2] + t * ab[2]];
    norm3(sub3(p, q))
}

fn point_in_uv_polygon(u: f64, v: f64, poly: &[[f64; 2]]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (ui, vi) = (poly[i][0], poly[i][1]);
        let (uj, vj) = (poly[j][0], poly[j][1]);
        if ((vi > v) != (vj > v)) && (u < (uj - ui) * (v - vi) / (vj - vi) + ui) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn point_inside_trim_loops(
    hit_3d: [f64; 3],
    u: f64,
    v: f64,
    loops: &[TrimLoopUv],
    tol: f64,
) -> bool {
    if loops.is_empty() {
        return true;
    }
    // Boundary tolerance: a hit lying on any trim edge within `tol` is accepted.
    for lp in loops {
        let n = lp.pts_3d.len();
        for i in 0..n {
            let a = lp.pts_3d[i];
            let b = lp.pts_3d[(i + 1) % n];
            if dist_point_to_segment_3d(hit_3d, a, b) <= tol {
                return true;
            }
        }
    }
    let has_outer = loops.iter().any(|l| l.is_outer);
    if has_outer
        && !loops
            .iter()
            .filter(|l| l.is_outer)
            .any(|l| point_in_uv_polygon(u, v, &l.pts_uv))
    {
        return false;
    }
    for lp in loops.iter().filter(|l| !l.is_outer) {
        if point_in_uv_polygon(u, v, &lp.pts_uv) {
            return false;
        }
    }
    true
}

fn build_trim_loops_uv(
    surface: &NurbsSurfaceData<'_>,
    trim_loops_3d: &[(bool, &[[f64; 3]])],
    tol: f64,
) -> Vec<TrimLoopUv> {
    let mut out = Vec::with_capacity(trim_loops_3d.len());
    for &(is_outer, pts) in trim_loops_3d {
        let mut pts_uv = Vec::with_capacity(pts.len());
        let mut hint: Option<(f64, f64)> = None;
        for &p in pts {
            let (u, v, _d) = closest_point_uv(surface, p, hint, tol);
            pts_uv.push([u, v]);
            hint = Some((u, v));
        }
        out.push(TrimLoopUv {
            is_outer,
            pts_3d: pts.to_vec(),
            pts_uv,
        });
    }
    out
}

/// Intersect the line `L(s) = origin + s * unit_dir` with `surface`, accepting
/// only hits that lie inside `loops` (if non-empty).
fn ray_project_point_onto_trimmed_surface(
    surface: &NurbsSurfaceData<'_>,
    loops: &[TrimLoopUv],
    origin: [f64; 3],
    unit_dir: [f64; 3],
    hit_tol: f64,
    trim_tol: f64,
) -> TrimmedHit {
    let (e1, e2) = ortho_basis(unit_dir);
    let (u0, u1) = surface.domain_u();
    let (v0, v1) = surface.domain_v();
    let nu = (surface.cv_u * 4).clamp(16, 48);
    let nv = (surface.cv_v * 4).clamp(16, 48);

    let mut seeds: Vec<(f64, f64, f64)> = Vec::with_capacity(12);
    for iu in 0..=nu {
        let u = u0 + (u1 - u0) * (iu as f64) / (nu as f64);
        for iv in 0..=nv {
            let v = v0 + (v1 - v0) * (iv as f64) / (nv as f64);
            let s = surface.eval_point(u, v);
            let rel = sub3(s, origin);
            let r = dot3(rel, e1).hypot(dot3(rel, e2));
            if seeds.len() < 12 {
                seeds.push((r, u, v));
                if seeds.len() == 12 {
                    seeds.sort_by(|a, b| a.0.total_cmp(&b.0));
                }
            } else if r < seeds[11].0 {
                seeds[11] = (r, u, v);
                seeds.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
        }
    }
    seeds.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut best: Option<([f64; 3], f64, f64, f64)> = None;
    let mut saw_outside_trim = false;
    for &(_r0, mut u, mut v) in &seeds {
        for _ in 0..24 {
            let (s, su, sv) = surface.eval_with_derivs(u, v);
            let rel = sub3(s, origin);
            let g1 = dot3(rel, e1);
            let g2 = dot3(rel, e2);
            let err = g1.hypot(g2);
            if err <= hit_tol * 1e-3 {
                break;
            }
            let j11 = dot3(su, e1);
            let j12 = dot3(sv, e1);
            let j21 = dot3(su, e2);
            let j22 = dot3(sv, e2);
            let det = j11 * j22 - j12 * j21;
            if !det.is_finite() || det.abs() < 1e-18 {
                break;
            }
            let du = -(j22 * g1 - j12 * g2) / det;
            let dv = -(-j21 * g1 + j11 * g2) / det;
            if !du.is_finite() || !dv.is_finite() {
                break;
            }
            let mut step = 1.0;
            let mut accepted = false;
            for _ in 0..8 {
                let nu_ = (u + step * du).clamp(u0, u1);
                let nv_ = (v + step * dv).clamp(v0, v1);
                let ns = surface.eval_point(nu_, nv_);
                let nrel = sub3(ns, origin);
                let nerr = dot3(nrel, e1).hypot(dot3(nrel, e2));
                if nerr < err || (nu_ - u).abs() + (nv_ - v).abs() < 1e-15 {
                    u = nu_;
                    v = nv_;
                    accepted = true;
                    break;
                }
                step *= 0.5;
            }
            if !accepted {
                break;
            }
        }
        let s = surface.eval_point(u, v);
        let rel = sub3(s, origin);
        let perp = dot3(rel, e1).hypot(dot3(rel, e2));
        if perp <= hit_tol {
            if !point_inside_trim_loops(s, u, v, loops, trim_tol) {
                saw_outside_trim = true;
                continue;
            }
            let dist_along = dot3(rel, unit_dir);
            let replace = match best {
                None => true,
                Some((_, _, _, best_s)) => {
                    let da = dist_along.abs();
                    let ba = best_s.abs();
                    da < ba - 1e-9 || ((da - ba).abs() <= 1e-9 && dist_along >= 0.0 && best_s < 0.0)
                }
            };
            if replace {
                best = Some((s, u, v, dist_along));
            }
        }
    }
    match best {
        Some((s, u, v, dist_along)) => TrimmedHit::Hit(s, u, v, dist_along),
        None if saw_outside_trim => TrimmedHit::OutsideTrim,
        None => TrimmedHit::Miss,
    }
}

/// Project a batch of 3D points along `direction` onto a (possibly trimmed) NURBS face.
///
/// Returns one `TrimmedHit` per input point without short-circuiting so callers
/// can combine nearest hits across all faces of a multi-face Brep.
pub fn project_points_onto_trimmed_nurbs_surface(
    surface: &NurbsSurfaceData<'_>,
    trim_loops_3d: &[(bool, &[[f64; 3]])],
    points: &[[f64; 3]],
    direction: [f64; 3],
    tolerance: f64,
) -> Result<Vec<TrimmedHit>, SurfaceProjectError> {
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(SurfaceProjectError::InvalidInput);
    }
    let unit_dir = unit3(direction).ok_or(SurfaceProjectError::InvalidInput)?;
    let hit_tol = (tolerance * 1e-2).clamp(1e-9, 1e-3);
    let trim_tol = tolerance.max(hit_tol);
    let uv_loops = build_trim_loops_uv(surface, trim_loops_3d, trim_tol);
    let mut out = Vec::with_capacity(points.len());
    for &p in points {
        if !p.iter().all(|c| c.is_finite()) {
            return Err(SurfaceProjectError::InvalidInput);
        }
        out.push(ray_project_point_onto_trimmed_surface(
            surface, &uv_loops, p, unit_dir, hit_tol, trim_tol,
        ));
    }
    Ok(out)
}

/// Project a batch of 3D points along `direction` onto `surface`.
///
/// Fails with `SurfaceProjectError::Miss { point_index }` if any point misses
/// the surface along `direction` (no closest-point fallback).
pub fn project_points_onto_nurbs_surface(
    surface: &NurbsSurfaceData<'_>,
    points: &[[f64; 3]],
    direction: [f64; 3],
    tolerance: f64,
) -> Result<Vec<[f64; 3]>, SurfaceProjectError> {
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(SurfaceProjectError::InvalidInput);
    }
    let unit_dir = unit3(direction).ok_or(SurfaceProjectError::InvalidInput)?;
    let hit_tol = (tolerance * 1e-2).clamp(1e-9, 1e-3);
    let mut out = Vec::with_capacity(points.len());
    for (idx, &p) in points.iter().enumerate() {
        if !p.iter().all(|c| c.is_finite()) {
            return Err(SurfaceProjectError::InvalidInput);
        }
        let Some((hit, _, _, _)) = ray_project_point_onto_surface(surface, p, unit_dir, hit_tol)
        else {
            return Err(SurfaceProjectError::Miss { point_index: idx });
        };
        out.push(hit);
    }
    Ok(out)
}

/// Local Gauss-Newton closest-point distance from `point` to `surface` starting
/// from `(u, v)`.
fn refine_closest_point_dist(
    surface: &NurbsSurfaceData<'_>,
    point: [f64; 3],
    mut u: f64,
    mut v: f64,
) -> f64 {
    let (u0, u1) = surface.domain_u();
    let (v0, v1) = surface.domain_v();
    for _ in 0..16 {
        let (s, su, sv) = surface.eval_with_derivs(u, v);
        let r = sub3(s, point);
        let aa = dot3(su, su);
        let bb = dot3(su, sv);
        let cc = dot3(sv, sv);
        let g1 = dot3(su, r);
        let g2 = dot3(sv, r);
        let det = aa * cc - bb * bb;
        if !det.is_finite() || det.abs() < 1e-18 {
            break;
        }
        let du = -(cc * g1 - bb * g2) / det;
        let dv = -(aa * g2 - bb * g1) / det;
        if !du.is_finite() || !dv.is_finite() {
            break;
        }
        let nu = (u + du).clamp(u0, u1);
        let nv = (v + dv).clamp(v0, v1);
        let moved = (nu - u).abs() + (nv - v).abs();
        u = nu;
        v = nv;
        if moved < 1e-13 {
            break;
        }
    }
    norm3(sub3(surface.eval_point(u, v), point))
}

/// Measure maximum Euclidean deviation from a NURBS curve to a NURBS surface
/// across `sample_count` uniformly spaced curve parameters (inclusive of ends).
pub fn measure_nurbs_curve_surface_deviation(
    curve_degree: usize,
    curve_knots: &[f64],
    curve_cvs: &[f64],
    surface: &NurbsSurfaceData<'_>,
    direction: [f64; 3],
    sample_count: usize,
) -> Option<f64> {
    if !(2..=MAX_SAMPLES).contains(&sample_count) {
        return None;
    }
    if !curve_cvs.len().is_multiple_of(4) || curve_cvs.is_empty() {
        return None;
    }
    if !curve_cvs.iter().all(|v| v.is_finite()) || !curve_cvs.chunks_exact(4).all(|p| p[3] > 0.0) {
        return None;
    }
    let n = curve_cvs.len() / 4;
    let full_curve_knots = expand_opennurbs_knots(curve_knots, n, curve_degree)?;
    let unit_dir = unit3(direction)?;

    let (u0, u1) = surface.domain_u();
    let (v0, v1) = surface.domain_v();
    let grid_u = (surface.cv_u * 3).clamp(12, 32);
    let grid_v = (surface.cv_v * 3).clamp(12, 32);
    let mut grid = Vec::with_capacity((grid_u + 1) * (grid_v + 1));
    for iu in 0..=grid_u {
        let u = u0 + (u1 - u0) * (iu as f64) / (grid_u as f64);
        for iv in 0..=grid_v {
            let v = v0 + (v1 - v0) * (iv as f64) / (grid_v as f64);
            grid.push((u, v, surface.eval_point(u, v)));
        }
    }

    let t0 = full_curve_knots[curve_degree];
    let t1 = full_curve_knots[n];
    let mut max_dev = 0.0_f64;

    for k in 0..sample_count {
        let t = t0 + (t1 - t0) * (k as f64) / ((sample_count - 1) as f64);
        let p = eval_nurbs_curve(curve_degree, &full_curve_knots, curve_cvs, t);

        // Closest coarse grid seed.
        let mut best_u = u0;
        let mut best_v = v0;
        let mut best_d2 = f64::INFINITY;
        for &(gu, gv, gp) in &grid {
            let d = sub3(gp, p);
            let d2 = dot3(d, d);
            if d2 < best_d2 {
                best_d2 = d2;
                best_u = gu;
                best_v = gv;
            }
        }
        let mut dev = refine_closest_point_dist(surface, p, best_u, best_v);
        if let Some((_, ru, rv, _)) = ray_project_point_onto_surface(surface, p, unit_dir, 1e-4) {
            let ray_refined = refine_closest_point_dist(surface, p, ru, rv);
            if ray_refined < dev {
                dev = ray_refined;
            }
        }
        if dev > max_dev {
            max_dev = dev;
        }
    }
    Some(max_dev)
}

// ---------------------------------------------------------------------------
// C ABI exports
// ---------------------------------------------------------------------------

/// Resolve `Project` direction (`CPlaneZ` or `View`) across the C ABI.
///
/// Returns `0` on success, `-1` on invalid input, `-2` when `View` has no
/// camera direction, `-3` when `View` direction is parallel to the CPlane.
///
/// # Safety
/// `cplane_normal` must reference 3 `f64` values; `view_dir` must reference 3
/// `f64` values when `has_view_dir != 0`; `out_dir` must reference 3 writable
/// `f64` values disjoint from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_project_direction_v1(
    mode: u8,
    cplane_normal: *const f64,
    has_view_dir: u8,
    view_dir: *const f64,
    check_plane_angle: u8,
    out_dir: *mut f64,
) -> i32 {
    if has_view_dir > 1 || check_plane_angle > 1 {
        return ERR_INVALID;
    }
    let dir_mode = match mode {
        DIR_MODE_CPLANE_Z => DirectionMode::CPlaneZ,
        DIR_MODE_VIEW => DirectionMode::View,
        _ => return ERR_INVALID,
    };
    let Some(normal_slice) = (unsafe { checked_slice(cplane_normal, 3) }) else {
        return ERR_INVALID;
    };
    if out_dir.is_null()
        || !raw_span_is_valid(out_dir.cast_const(), 3)
        || ranges_overlap(cplane_normal, 3, out_dir.cast_const(), 3)
    {
        return ERR_INVALID;
    }
    let view_opt = if has_view_dir == 1 {
        if ranges_overlap(view_dir, 3, out_dir.cast_const(), 3) {
            return ERR_INVALID;
        }
        let Some(vs) = (unsafe { checked_slice(view_dir, 3) }) else {
            return ERR_INVALID;
        };
        Some([vs[0], vs[1], vs[2]])
    } else {
        None
    };

    let n = [normal_slice[0], normal_slice[1], normal_slice[2]];
    match resolve_project_direction(dir_mode, n, view_opt, check_plane_angle == 1) {
        Ok(d) => {
            if let Some(out) = unsafe { checked_slice_mut(out_dir, 3) } {
                out.copy_from_slice(&d);
                OK
            } else {
                ERR_INVALID
            }
        }
        Err(DirectionError::InvalidInput) => ERR_INVALID,
        Err(DirectionError::NoViewCamera) => ERR_NO_VIEW_CAMERA,
        Err(DirectionError::ParallelToPlane) => ERR_PARALLEL_TO_PLANE,
    }
}

/// Resolve `Project` `OutputLayer` (`Current`, `Input`, `TargetObject`, or
/// named layer from NUL-separated `layer_names`) across the C ABI.
///
/// Returns `0` on success (`*out_layer` = `-1` for Current or `>= 0` for
/// explicit layer index), `1` if `TargetObject` lacks a target surface, `2` if
/// the mode/layer name is unrecognized, `-1` on invalid input/buffers.
///
/// # Safety
/// `mode_ptr` must reference `mode_len` UTF-8 bytes; `layer_names_ptr` must
/// reference `layer_names_len` UTF-8 bytes; `out_layer` must reference one
/// writable `i32` disjoint from inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_project_output_layer_v2(
    mode_ptr: *const u8,
    mode_len: usize,
    has_input_layer: u8,
    input_layer: i32,
    has_target_layer: u8,
    target_layer: i32,
    layer_names_ptr: *const u8,
    layer_names_len: usize,
    out_layer: *mut i32,
) -> i32 {
    if has_input_layer > 1
        || has_target_layer > 1
        || mode_len > MAX_LAYER_NAME_BYTES
        || layer_names_len > MAX_LAYER_NAME_BYTES
    {
        return ERR_INVALID;
    }
    if out_layer.is_null() || !raw_span_is_valid(out_layer.cast_const(), 1) {
        return ERR_INVALID;
    }
    if ranges_overlap(mode_ptr, mode_len, out_layer.cast_const(), 1)
        || ranges_overlap(layer_names_ptr, layer_names_len, out_layer.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(mode_bytes) = (unsafe { checked_slice(mode_ptr, mode_len) }) else {
        return ERR_INVALID;
    };
    let Ok(mode_str) = std::str::from_utf8(mode_bytes) else {
        return ERR_INVALID;
    };
    let Some(names_bytes) = (unsafe { checked_slice(layer_names_ptr, layer_names_len) }) else {
        return ERR_INVALID;
    };
    let Ok(names_str) = std::str::from_utf8(names_bytes) else {
        return ERR_INVALID;
    };
    let names: Vec<&str> = if names_str.is_empty() {
        Vec::new()
    } else {
        names_str.split('\0').collect()
    };

    let inp = if has_input_layer == 1 {
        Some(input_layer)
    } else {
        None
    };
    let tgt = if has_target_layer == 1 {
        Some(target_layer)
    } else {
        None
    };

    match resolve_project_output_layer_v2(mode_str, inp, tgt, &names) {
        Ok(resolved) => {
            if let Some(out) = unsafe { checked_slice_mut(out_layer, 1) } {
                out[0] = resolved.unwrap_or(-1);
                OK
            } else {
                ERR_INVALID
            }
        }
        Err(OutputLayerError::NeedsTargetObject) => ERR_NEEDS_TARGET,
        Err(OutputLayerError::UnknownLayer) => ERR_UNKNOWN_LAYER,
        Err(OutputLayerError::InvalidInput) => ERR_INVALID,
    }
}

/// Project `point_count` 3D points along `direction` onto a rational NURBS
/// surface across the C ABI.
///
/// Returns:
/// - `0`: success; `out_points[..point_count * 3]` holds projected `[x, y, z]`.
/// - `1` (`ERR_SHORT_BUFFER`): `out_capacity < point_count * 3`; `out_points` untouched.
/// - `-4` (`ERR_MISS`): at least one point missed the surface; `*out_miss_index`
///   receives the 0-based index of the first missed point.
/// - `-1` (`ERR_INVALID`): invalid surface, direction, tolerance, or pointers.
///
/// # Safety
/// All input slices must be valid and readable for their stated lengths;
/// `out_points` and `out_miss_index` must be writable and disjoint from inputs
/// and each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_project_points_nurbs_surface_v1(
    degree_u: usize,
    degree_v: usize,
    cv_u: usize,
    cv_v: usize,
    knots_u: *const f64,
    knots_u_len: usize,
    knots_v: *const f64,
    knots_v_len: usize,
    srf_cvs: *const f64,
    srf_cvs_len: usize,
    points: *const f64,
    point_count: usize,
    direction: *const f64,
    tolerance: f64,
    out_points: *mut f64,
    out_capacity: usize,
    out_miss_index: *mut usize,
) -> i32 {
    if point_count == 0 || point_count > MAX_POINTS || out_capacity > MAX_POINTS * 3 {
        return ERR_INVALID;
    }
    if out_miss_index.is_null() || !raw_span_is_valid(out_miss_index.cast_const(), 1) {
        return ERR_INVALID;
    }
    let Some(points_len) = point_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    let Some(ku) = (unsafe { checked_slice(knots_u, knots_u_len) }) else {
        return ERR_INVALID;
    };
    let Some(kv) = (unsafe { checked_slice(knots_v, knots_v_len) }) else {
        return ERR_INVALID;
    };
    let Some(scvs) = (unsafe { checked_slice(srf_cvs, srf_cvs_len) }) else {
        return ERR_INVALID;
    };
    let Some(pts_flat) = (unsafe { checked_slice(points, points_len) }) else {
        return ERR_INVALID;
    };
    let Some(dir_slice) = (unsafe { checked_slice(direction, 3) }) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_points.cast_const(), out_capacity) {
        return ERR_INVALID;
    }
    if ranges_overlap(
        out_points.cast_const(),
        out_capacity,
        out_miss_index.cast_const(),
        1,
    ) || ranges_overlap(out_points.cast_const(), out_capacity, knots_u, knots_u_len)
        || ranges_overlap(out_points.cast_const(), out_capacity, knots_v, knots_v_len)
        || ranges_overlap(out_points.cast_const(), out_capacity, srf_cvs, srf_cvs_len)
        || ranges_overlap(out_points.cast_const(), out_capacity, points, points_len)
        || ranges_overlap(out_points.cast_const(), out_capacity, direction, 3)
        || ranges_overlap(out_miss_index.cast_const(), 1, points, points_len)
        || ranges_overlap(out_miss_index.cast_const(), 1, direction, 3)
    {
        return ERR_INVALID;
    }

    let Some(surface) = NurbsSurfaceData::new(degree_u, degree_v, cv_u, cv_v, ku, kv, scvs) else {
        return ERR_INVALID;
    };
    if out_capacity < points_len {
        return ERR_SHORT_BUFFER;
    }

    let pts: Vec<[f64; 3]> = pts_flat
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    let dir = [dir_slice[0], dir_slice[1], dir_slice[2]];

    match project_points_onto_nurbs_surface(&surface, &pts, dir, tolerance) {
        Ok(projected) => {
            let Some(out) = (unsafe { checked_slice_mut(out_points, points_len) }) else {
                return ERR_INVALID;
            };
            for (i, p) in projected.iter().enumerate() {
                out[3 * i] = p[0];
                out[3 * i + 1] = p[1];
                out[3 * i + 2] = p[2];
            }
            OK
        }
        Err(SurfaceProjectError::Miss { point_index }) => {
            if let Some(miss_slot) = unsafe { checked_slice_mut(out_miss_index, 1) } {
                miss_slot[0] = point_index;
            }
            ERR_MISS
        }
        Err(SurfaceProjectError::InvalidInput) => ERR_INVALID,
    }
}

/// Project 3D points along `direction` onto a (possibly trimmed) NURBS face.
///
/// Unlike `narwhal_pure_core_project_points_nurbs_surface_v1`, this entry point
/// honours 3D face trim loops (outer + inner holes) and returns a per-point
/// status array so callers can select the nearest valid hit across all faces
/// of a multi-face Brep.
///
/// `out_status[i]` receives:
/// - `TRIM_STATUS_MISS` (`0`): ray missed the underlying surface.
/// - `TRIM_STATUS_HIT` (`1`): hit inside trim; `out_points[3*i..3*i+3]` holds `[x, y, z]`.
/// - `TRIM_STATUS_OUTSIDE_TRIM` (`2`): ray hit the untrimmed surface outside the face trim.
///
/// # Safety
/// All input slices must be valid and readable for their stated lengths;
/// `out_points` and `out_status` must be writable and disjoint from all inputs
/// and each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_project_points_trimmed_surface_v1(
    degree_u: usize,
    degree_v: usize,
    cv_u: usize,
    cv_v: usize,
    knots_u: *const f64,
    knots_u_len: usize,
    knots_v: *const f64,
    knots_v_len: usize,
    srf_cvs: *const f64,
    srf_cvs_len: usize,
    loop_pts: *const f64,
    loop_pts_len: usize,
    loop_counts: *const usize,
    loop_count_len: usize,
    loop_is_outer: *const u8,
    loop_is_outer_len: usize,
    points: *const f64,
    point_count: usize,
    direction: *const f64,
    tolerance: f64,
    out_points: *mut f64,
    out_capacity: usize,
    out_status: *mut u8,
    out_status_capacity: usize,
) -> i32 {
    if point_count == 0
        || point_count > MAX_POINTS
        || out_capacity > MAX_POINTS * 3
        || out_status_capacity > MAX_POINTS
        || loop_count_len != loop_is_outer_len
        || loop_count_len > MAX_TRIM_LOOPS
        || loop_pts_len > MAX_TRIM_LOOP_PTS * 3
    {
        return ERR_INVALID;
    }
    let Some(points_len) = point_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    let Some(ku) = (unsafe { checked_slice(knots_u, knots_u_len) }) else {
        return ERR_INVALID;
    };
    let Some(kv) = (unsafe { checked_slice(knots_v, knots_v_len) }) else {
        return ERR_INVALID;
    };
    let Some(scvs) = (unsafe { checked_slice(srf_cvs, srf_cvs_len) }) else {
        return ERR_INVALID;
    };
    let Some(lp_flat) = (unsafe { checked_slice(loop_pts, loop_pts_len) }) else {
        return ERR_INVALID;
    };
    let Some(lp_counts) = (unsafe { checked_slice(loop_counts, loop_count_len) }) else {
        return ERR_INVALID;
    };
    let Some(lp_outer) = (unsafe { checked_slice(loop_is_outer, loop_is_outer_len) }) else {
        return ERR_INVALID;
    };
    let Some(pts_flat) = (unsafe { checked_slice(points, points_len) }) else {
        return ERR_INVALID;
    };
    let Some(dir_slice) = (unsafe { checked_slice(direction, 3) }) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_points.cast_const(), out_capacity)
        || !raw_span_is_valid(out_status.cast_const(), out_status_capacity)
    {
        return ERR_INVALID;
    }
    if ranges_overlap(
        out_points.cast_const(),
        out_capacity,
        out_status.cast_const(),
        out_status_capacity,
    ) || ranges_overlap(out_points.cast_const(), out_capacity, knots_u, knots_u_len)
        || ranges_overlap(out_points.cast_const(), out_capacity, knots_v, knots_v_len)
        || ranges_overlap(out_points.cast_const(), out_capacity, srf_cvs, srf_cvs_len)
        || ranges_overlap(
            out_points.cast_const(),
            out_capacity,
            loop_pts,
            loop_pts_len,
        )
        || ranges_overlap(
            out_points.cast_const(),
            out_capacity,
            loop_counts,
            loop_count_len,
        )
        || ranges_overlap(
            out_points.cast_const(),
            out_capacity,
            loop_is_outer,
            loop_is_outer_len,
        )
        || ranges_overlap(out_points.cast_const(), out_capacity, points, points_len)
        || ranges_overlap(out_points.cast_const(), out_capacity, direction, 3)
        || ranges_overlap(
            out_status.cast_const(),
            out_status_capacity,
            knots_u,
            knots_u_len,
        )
        || ranges_overlap(
            out_status.cast_const(),
            out_status_capacity,
            knots_v,
            knots_v_len,
        )
        || ranges_overlap(
            out_status.cast_const(),
            out_status_capacity,
            srf_cvs,
            srf_cvs_len,
        )
        || ranges_overlap(
            out_status.cast_const(),
            out_status_capacity,
            loop_pts,
            loop_pts_len,
        )
        || ranges_overlap(
            out_status.cast_const(),
            out_status_capacity,
            loop_counts,
            loop_count_len,
        )
        || ranges_overlap(
            out_status.cast_const(),
            out_status_capacity,
            loop_is_outer,
            loop_is_outer_len,
        )
        || ranges_overlap(
            out_status.cast_const(),
            out_status_capacity,
            points,
            points_len,
        )
        || ranges_overlap(out_status.cast_const(), out_status_capacity, direction, 3)
    {
        return ERR_INVALID;
    }

    let Some(surface) = NurbsSurfaceData::new(degree_u, degree_v, cv_u, cv_v, ku, kv, scvs) else {
        return ERR_INVALID;
    };
    if out_capacity < points_len || out_status_capacity < point_count {
        return ERR_SHORT_BUFFER;
    }
    if !lp_flat.iter().all(|v| v.is_finite()) {
        return ERR_INVALID;
    }

    let mut total_loop_pts: usize = 0;
    for (&cnt, &outer_flag) in lp_counts.iter().zip(lp_outer.iter()) {
        if cnt < 3 || outer_flag > 1 {
            return ERR_INVALID;
        }
        let Some(next) = total_loop_pts.checked_add(cnt) else {
            return ERR_INVALID;
        };
        total_loop_pts = next;
    }
    if total_loop_pts.checked_mul(3) != Some(loop_pts_len) {
        return ERR_INVALID;
    }

    let lp_points: Vec<[f64; 3]> = lp_flat
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    let mut trim_loops: Vec<(bool, &[[f64; 3]])> = Vec::with_capacity(loop_count_len);
    let mut cursor = 0usize;
    for (&cnt, &outer_flag) in lp_counts.iter().zip(lp_outer.iter()) {
        trim_loops.push((outer_flag != 0, &lp_points[cursor..cursor + cnt]));
        cursor += cnt;
    }

    let pts: Vec<[f64; 3]> = pts_flat
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    let dir = [dir_slice[0], dir_slice[1], dir_slice[2]];

    match project_points_onto_trimmed_nurbs_surface(&surface, &trim_loops, &pts, dir, tolerance) {
        Ok(hits) => {
            let Some(out_p) = (unsafe { checked_slice_mut(out_points, points_len) }) else {
                return ERR_INVALID;
            };
            let Some(out_s) = (unsafe { checked_slice_mut(out_status, point_count) }) else {
                return ERR_INVALID;
            };
            for (i, h) in hits.iter().enumerate() {
                match *h {
                    TrimmedHit::Hit(p, _, _, _) => {
                        out_p[3 * i] = p[0];
                        out_p[3 * i + 1] = p[1];
                        out_p[3 * i + 2] = p[2];
                        out_s[i] = TRIM_STATUS_HIT;
                    }
                    TrimmedHit::OutsideTrim => {
                        out_p[3 * i] = 0.0;
                        out_p[3 * i + 1] = 0.0;
                        out_p[3 * i + 2] = 0.0;
                        out_s[i] = TRIM_STATUS_OUTSIDE_TRIM;
                    }
                    TrimmedHit::Miss => {
                        out_p[3 * i] = 0.0;
                        out_p[3 * i + 1] = 0.0;
                        out_p[3 * i + 2] = 0.0;
                        out_s[i] = TRIM_STATUS_MISS;
                    }
                }
            }
            OK
        }
        Err(_) => ERR_INVALID,
    }
}

/// Measure maximum Euclidean deviation between a projected NURBS curve and a
/// target NURBS surface across `sample_count` parameters.
///
/// Returns `0` on success (`*out_max_dev` written), `-1` on invalid inputs.
///
/// # Safety
/// All input slices must be valid and readable; `out_max_dev` must be writable
/// and disjoint from all input slices.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_project_loose_deviation_v1(
    curve_degree: usize,
    curve_knots: *const f64,
    curve_knots_len: usize,
    curve_cvs: *const f64,
    curve_cvs_len: usize,
    degree_u: usize,
    degree_v: usize,
    cv_u: usize,
    cv_v: usize,
    knots_u: *const f64,
    knots_u_len: usize,
    knots_v: *const f64,
    knots_v_len: usize,
    srf_cvs: *const f64,
    srf_cvs_len: usize,
    direction: *const f64,
    sample_count: usize,
    out_max_dev: *mut f64,
) -> i32 {
    if out_max_dev.is_null() || !raw_span_is_valid(out_max_dev.cast_const(), 1) {
        return ERR_INVALID;
    }
    if ranges_overlap(out_max_dev.cast_const(), 1, curve_knots, curve_knots_len)
        || ranges_overlap(out_max_dev.cast_const(), 1, curve_cvs, curve_cvs_len)
        || ranges_overlap(out_max_dev.cast_const(), 1, knots_u, knots_u_len)
        || ranges_overlap(out_max_dev.cast_const(), 1, knots_v, knots_v_len)
        || ranges_overlap(out_max_dev.cast_const(), 1, srf_cvs, srf_cvs_len)
        || ranges_overlap(out_max_dev.cast_const(), 1, direction, 3)
    {
        return ERR_INVALID;
    }
    let Some(ck) = (unsafe { checked_slice(curve_knots, curve_knots_len) }) else {
        return ERR_INVALID;
    };
    let Some(ccvs) = (unsafe { checked_slice(curve_cvs, curve_cvs_len) }) else {
        return ERR_INVALID;
    };
    let Some(ku) = (unsafe { checked_slice(knots_u, knots_u_len) }) else {
        return ERR_INVALID;
    };
    let Some(kv) = (unsafe { checked_slice(knots_v, knots_v_len) }) else {
        return ERR_INVALID;
    };
    let Some(scvs) = (unsafe { checked_slice(srf_cvs, srf_cvs_len) }) else {
        return ERR_INVALID;
    };
    let Some(dir_slice) = (unsafe { checked_slice(direction, 3) }) else {
        return ERR_INVALID;
    };
    let Some(surface) = NurbsSurfaceData::new(degree_u, degree_v, cv_u, cv_v, ku, kv, scvs) else {
        return ERR_INVALID;
    };
    let dir = [dir_slice[0], dir_slice[1], dir_slice[2]];
    let Some(dev) =
        measure_nurbs_curve_surface_deviation(curve_degree, ck, ccvs, &surface, dir, sample_count)
    else {
        return ERR_INVALID;
    };
    if let Some(out) = unsafe { checked_slice_mut(out_max_dev, 1) } {
        out[0] = dev;
        OK
    } else {
        ERR_INVALID
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planar_patch_z(z: f64) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
        // Bilinear NURBS surface on [-10, 10] x [-10, 10] at height z.
        let ku = vec![0.0, 1.0];
        let kv = vec![0.0, 1.0];
        let cvs = vec![
            -10.0, -10.0, z, 1.0, // (0, 0)
            -10.0, 10.0, z, 1.0, // (0, 1)
            10.0, -10.0, z, 1.0, // (1, 0)
            10.0, 10.0, z, 1.0, // (1, 1)
        ];
        (ku, kv, cvs)
    }

    fn parabolic_dome() -> (Vec<f64>, Vec<f64>, Vec<f64>) {
        // Degree 2 x 2 NURBS surface: z(u, v) = 4 - (x^2 + y^2) / 25 on [-5, 5]^2.
        // Bezier control points for x in [-5, 0, 5], y in [-5, 0, 5]:
        // For f(t) = 1 - (2t-1)^2 = 4t(1-t), Bezier ordinates are [0, 2, 0] -> midpoint value 1.
        // Here z(x,y) = 4 - x^2/25 - y^2/25 = 2 + (1 - x^2/25) + (1 - y^2/25)
        // Bezier values for (1 - (2t-1)^2) are [0, 2, 0].
        let ku = vec![0.0, 0.0, 1.0, 1.0];
        let kv = vec![0.0, 0.0, 1.0, 1.0];
        let xs = [-5.0, 0.0, 5.0];
        let ys = [-5.0, 0.0, 5.0];
        let bx = [0.0, 2.0, 0.0];
        let by = [0.0, 2.0, 0.0];
        let mut cvs = Vec::new();
        for (i, &x) in xs.iter().enumerate() {
            for (j, &y) in ys.iter().enumerate() {
                let z = 2.0 + bx[i] + by[j];
                cvs.extend_from_slice(&[x, y, z, 1.0]);
            }
        }
        (ku, kv, cvs)
    }

    #[test]
    fn direction_cplane_z_normalizes_and_view_validates() {
        let d = resolve_project_direction(DirectionMode::CPlaneZ, [0.0, 0.0, 5.0], None, true)
            .expect("CPlaneZ should normalize");
        assert!((d[2] - 1.0).abs() < 1e-12);

        assert_eq!(
            resolve_project_direction(DirectionMode::View, [0.0, 0.0, 1.0], None, true),
            Err(DirectionError::NoViewCamera)
        );
        assert_eq!(
            resolve_project_direction(
                DirectionMode::View,
                [0.0, 0.0, 1.0],
                Some([1.0, 0.0, 0.0]),
                true
            ),
            Err(DirectionError::ParallelToPlane)
        );
        // On a general surface (`check_plane_angle = false`), horizontal view is valid.
        let horiz = resolve_project_direction(
            DirectionMode::View,
            [0.0, 0.0, 1.0],
            Some([3.0, 4.0, 0.0]),
            false,
        )
        .expect("horizontal view allowed for surface target");
        assert!((horiz[0] - 0.6).abs() < 1e-12 && (horiz[1] - 0.8).abs() < 1e-12);
    }

    #[test]
    fn output_layer_v2_routes_current_input_target_and_named() {
        let layers = ["Default", "Curves", "Surfaces"];
        assert_eq!(
            resolve_project_output_layer_v2("Current", Some(1), Some(2), &layers),
            Ok(None)
        );
        assert_eq!(
            resolve_project_output_layer_v2("Input", Some(1), Some(2), &layers),
            Ok(Some(1))
        );
        assert_eq!(
            resolve_project_output_layer_v2("TargetObject", Some(1), Some(2), &layers),
            Ok(Some(2))
        );
        assert_eq!(
            resolve_project_output_layer_v2("TargetObject", Some(1), None, &layers),
            Err(OutputLayerError::NeedsTargetObject)
        );
        assert_eq!(
            resolve_project_output_layer_v2("surfaces", Some(1), None, &layers),
            Ok(Some(2))
        );
        assert_eq!(
            resolve_project_output_layer_v2("NonExistent", Some(1), Some(2), &layers),
            Err(OutputLayerError::UnknownLayer)
        );
    }

    #[test]
    fn ray_project_onto_planar_patch_orthogonal_and_oblique() {
        let (ku, kv, cvs) = planar_patch_z(3.0);
        let srf = NurbsSurfaceData::new(1, 1, 2, 2, &ku, &kv, &cvs).unwrap();

        let pts = [[1.0, 2.0, 10.0], [-4.0, 5.0, -2.0]];
        let got = project_points_onto_nurbs_surface(&srf, &pts, [0.0, 0.0, -1.0], 1e-2).unwrap();
        assert!((got[0][0] - 1.0).abs() < 1e-9);
        assert!((got[0][1] - 2.0).abs() < 1e-9);
        assert!((got[0][2] - 3.0).abs() < 1e-9);
        assert!((got[1][0] - (-4.0)).abs() < 1e-9);
        assert!((got[1][1] - 5.0).abs() < 1e-9);
        assert!((got[1][2] - 3.0).abs() < 1e-9);

        // Oblique direction (1, 0, -1): from (0, 2, 8) to z=3 travels s=5 -> (5, 2, 3).
        let ob =
            project_points_onto_nurbs_surface(&srf, &[[0.0, 2.0, 8.0]], [1.0, 0.0, -1.0], 1e-2)
                .unwrap();
        assert!((ob[0][0] - 5.0).abs() < 1e-9);
        assert!((ob[0][1] - 2.0).abs() < 1e-9);
        assert!((ob[0][2] - 3.0).abs() < 1e-9);

        // Ray outside the patch misses cleanly.
        let miss =
            project_points_onto_nurbs_surface(&srf, &[[25.0, 0.0, 10.0]], [0.0, 0.0, -1.0], 1e-2);
        assert_eq!(miss, Err(SurfaceProjectError::Miss { point_index: 0 }));
    }

    #[test]
    fn loose_projection_onto_curved_dome_measures_exact_hits_and_nonzero_deviation() {
        let (ku, kv, cvs) = parabolic_dome();
        let srf = NurbsSurfaceData::new(2, 2, 3, 3, &ku, &kv, &cvs).unwrap();

        // A degree-1 straight line from (-4, 0, 10) to (4, 0, 10):
        // At x = +-4, y = 0: z_surface = 4 - 16/25 = 3.36.
        // Loose moves the 2 endpoints to (-4, 0, 3.36) and (4, 0, 3.36).
        // The resulting straight chord sits at z = 3.36, while the dome center (0, 0) is at z = 4.0!
        // So deviation is strictly > 0 (~0.64 at the center).
        let pts = [[-4.0, 0.0, 10.0], [4.0, 0.0, 10.0]];
        let projected =
            project_points_onto_nurbs_surface(&srf, &pts, [0.0, 0.0, -1.0], 1e-2).unwrap();
        assert!((projected[0][2] - 3.36).abs() < 1e-6);
        assert!((projected[1][2] - 3.36).abs() < 1e-6);

        let curve_knots = [0.0, 1.0];
        let curve_cvs = [
            projected[0][0],
            projected[0][1],
            projected[0][2],
            1.0,
            projected[1][0],
            projected[1][1],
            projected[1][2],
            1.0,
        ];
        let dev = measure_nurbs_curve_surface_deviation(
            1,
            &curve_knots,
            &curve_cvs,
            &srf,
            [0.0, 0.0, -1.0],
            65,
        )
        .unwrap();
        // At x=0, y=0, dome is z=4.0, chord is z=3.36 -> true Euclidean distance <= 0.64, > 0.5.
        assert!(
            dev > 0.5 && dev <= 0.641,
            "expected ~0.64 deviation, got {dev}"
        );
    }

    #[test]
    fn ffi_guards_reject_null_short_buffer_and_overlap() {
        let n = [0.0, 0.0, 1.0];
        let mut out = [0.0; 3];
        unsafe {
            assert_eq!(
                narwhal_pure_core_project_direction_v1(
                    DIR_MODE_VIEW,
                    n.as_ptr(),
                    0,
                    std::ptr::null(),
                    1,
                    out.as_mut_ptr()
                ),
                ERR_NO_VIEW_CAMERA
            );
            // Overlap between cplane_normal and out_dir
            assert_eq!(
                narwhal_pure_core_project_direction_v1(
                    DIR_MODE_CPLANE_Z,
                    out.as_ptr(),
                    0,
                    std::ptr::null(),
                    1,
                    out.as_mut_ptr()
                ),
                ERR_INVALID
            );
        }

        let (ku, kv, cvs) = planar_patch_z(0.0);
        let pts = [1.0, 2.0, 5.0];
        let dir = [0.0, 0.0, -1.0];
        let mut short = [0.0; 2];
        let mut miss_idx = 99usize;
        unsafe {
            assert_eq!(
                narwhal_pure_core_project_points_nurbs_surface_v1(
                    1,
                    1,
                    2,
                    2,
                    ku.as_ptr(),
                    ku.len(),
                    kv.as_ptr(),
                    kv.len(),
                    cvs.as_ptr(),
                    cvs.len(),
                    pts.as_ptr(),
                    1,
                    dir.as_ptr(),
                    1e-2,
                    short.as_mut_ptr(),
                    2,
                    &mut miss_idx
                ),
                ERR_SHORT_BUFFER
            );
        }
    }

    #[test]
    fn trimmed_disc_refuses_outside_trim_and_accepts_inside_and_boundary() {
        // Underlying planar surface [-3, 3] x [-3, 3] at z = 0, trimmed to a
        // circular disc of radius 3.
        let ku = vec![0.0, 1.0];
        let kv = vec![0.0, 1.0];
        let cvs = vec![
            -3.0, -3.0, 0.0, 1.0, -3.0, 3.0, 0.0, 1.0, 3.0, -3.0, 0.0, 1.0, 3.0, 3.0, 0.0, 1.0,
        ];
        let srf = NurbsSurfaceData::new(1, 1, 2, 2, &ku, &kv, &cvs).unwrap();

        let n_seg = 64usize;
        let disc_loop: Vec<[f64; 3]> = (0..n_seg)
            .map(|k| {
                let a = std::f64::consts::TAU * (k as f64) / (n_seg as f64);
                [3.0 * a.cos(), 3.0 * a.sin(), 0.0]
            })
            .collect();
        let loops: Vec<(bool, &[[f64; 3]])> = vec![(true, &disc_loop)];

        // (1.0, 1.0) is inside (r=1.414 < 3); (2.7, 2.7) is outside (r=3.818 > 3)
        // even though it lies inside the untrimmed [-3, 3]^2 square; (3.0, 0.0)
        // lies on the trim boundary; (10.0, 0.0) misses the underlying surface.
        let pts = [
            [1.0, 1.0, 10.0],
            [2.7, 2.7, 10.0],
            [3.0, 0.0, 10.0],
            [10.0, 0.0, 10.0],
        ];
        let hits =
            project_points_onto_trimmed_nurbs_surface(&srf, &loops, &pts, [0.0, 0.0, -1.0], 1e-2)
                .unwrap();
        match hits[0] {
            TrimmedHit::Hit(p, _, _, _) => {
                assert!((p[0] - 1.0).abs() < 1e-6);
                assert!((p[1] - 1.0).abs() < 1e-6);
                assert!(p[2].abs() < 1e-6);
            }
            other => panic!("expected Hit for (1,1), got {other:?}"),
        }
        assert_eq!(hits[1], TrimmedHit::OutsideTrim);
        assert!(matches!(hits[2], TrimmedHit::Hit(_, _, _, _)));
        assert_eq!(hits[3], TrimmedHit::Miss);
    }

    #[test]
    fn trimmed_face_with_inner_hole_refuses_hole_interior() {
        let (ku, kv, cvs) = planar_patch_z(0.0); // [-10, 10]^2
        let srf = NurbsSurfaceData::new(1, 1, 2, 2, &ku, &kv, &cvs).unwrap();
        let outer = [
            [-5.0, -5.0, 0.0],
            [5.0, -5.0, 0.0],
            [5.0, 5.0, 0.0],
            [-5.0, 5.0, 0.0],
        ];
        let hole: Vec<[f64; 3]> = (0..32)
            .map(|k| {
                let a = std::f64::consts::TAU * (k as f64) / 32.0;
                [1.5 * a.cos(), 1.5 * a.sin(), 0.0]
            })
            .collect();
        let loops: Vec<(bool, &[[f64; 3]])> = vec![(true, &outer), (false, &hole)];
        let pts = [[0.2, 0.3, 10.0], [3.0, 0.0, 10.0]];
        let hits =
            project_points_onto_trimmed_nurbs_surface(&srf, &loops, &pts, [0.0, 0.0, -1.0], 1e-2)
                .unwrap();
        assert_eq!(hits[0], TrimmedHit::OutsideTrim);
        assert!(matches!(hits[1], TrimmedHit::Hit(_, _, _, _)));
    }

    #[test]
    fn trimmed_surface_ffi_reports_statuses_and_rejects_overlap() {
        let ku = [0.0, 1.0];
        let kv = [0.0, 1.0];
        let cvs = [
            -3.0, -3.0, 0.0, 1.0, -3.0, 3.0, 0.0, 1.0, 3.0, -3.0, 0.0, 1.0, 3.0, 3.0, 0.0, 1.0,
        ];
        let mut loop_pts = Vec::new();
        for k in 0..32 {
            let a = std::f64::consts::TAU * (k as f64) / 32.0;
            loop_pts.extend_from_slice(&[3.0 * a.cos(), 3.0 * a.sin(), 0.0]);
        }
        let loop_counts = [32usize];
        let loop_is_outer = [1u8];
        let pts = [1.0, 1.0, 10.0, 2.7, 2.7, 10.0];
        let dir = [0.0, 0.0, -1.0];
        let mut out_pts = [0.0_f64; 6];
        let mut out_status = [99u8; 2];

        unsafe {
            assert_eq!(
                narwhal_pure_core_project_points_trimmed_surface_v1(
                    1,
                    1,
                    2,
                    2,
                    ku.as_ptr(),
                    ku.len(),
                    kv.as_ptr(),
                    kv.len(),
                    cvs.as_ptr(),
                    cvs.len(),
                    loop_pts.as_ptr(),
                    loop_pts.len(),
                    loop_counts.as_ptr(),
                    loop_counts.len(),
                    loop_is_outer.as_ptr(),
                    loop_is_outer.len(),
                    pts.as_ptr(),
                    2,
                    dir.as_ptr(),
                    1e-2,
                    out_pts.as_mut_ptr(),
                    out_pts.len(),
                    out_status.as_mut_ptr(),
                    out_status.len(),
                ),
                OK
            );
            assert_eq!(out_status, [TRIM_STATUS_HIT, TRIM_STATUS_OUTSIDE_TRIM]);
            assert!((out_pts[0] - 1.0).abs() < 1e-6);
            assert!((out_pts[1] - 1.0).abs() < 1e-6);
            assert!(out_pts[2].abs() < 1e-6);

            // Reject overlapping out_points and points.
            assert_eq!(
                narwhal_pure_core_project_points_trimmed_surface_v1(
                    1,
                    1,
                    2,
                    2,
                    ku.as_ptr(),
                    ku.len(),
                    kv.as_ptr(),
                    kv.len(),
                    cvs.as_ptr(),
                    cvs.len(),
                    loop_pts.as_ptr(),
                    loop_pts.len(),
                    loop_counts.as_ptr(),
                    loop_counts.len(),
                    loop_is_outer.as_ptr(),
                    loop_is_outer.len(),
                    out_pts.as_ptr(),
                    2,
                    dir.as_ptr(),
                    1e-2,
                    out_pts.as_mut_ptr(),
                    out_pts.len(),
                    out_status.as_mut_ptr(),
                    out_status.len(),
                ),
                ERR_INVALID
            );
        }
    }
}
