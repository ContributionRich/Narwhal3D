//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact hydrostatic analysis of NURBS hull surfaces below a horizontal waterline
//! (`z = waterline_elevation`).
//!
//! Computes displacement (submerged volume), center of buoyancy, wetted surface area,
//! waterplane area, center of flotation, waterline length, and waterline beam directly
//! from exact rational NURBS surfaces — never from display-mesh clipping.
//!
//! Each smooth knot span is decomposed into an exact rational Bézier patch via Boehm
//! knot insertion. Patches strictly above the waterline are skipped by the convex-hull
//! property; patches strictly below are integrated directly via tensor-product
//! Gauss-Legendre quadrature (using the shifted divergence vector field
//! `q(p) = (x, y, z - z_wl)` so the waterplane cap `z = z_wl` contributes zero to the
//! divergence integral); and patches crossing `z = z_wl` are split at exact boundary
//! roots / implicitly parameterized via safeguarded Newton-bisection on `z(u, v) = z_wl`
//! to full floating-point precision, while simultaneously integrating the exact
//! waterplane boundary curve via Green's theorem.

use crate::nurbs_record::{read_surface, SurfaceRecord, MAX_SURFACE_CVS};
use crate::offset::knot_vector_is_valid;
use crate::planar_area::gauss_legendre;

const MAX_ORDER: usize = 32;
pub const MAX_HULL_SURFACES: usize = 65_536;

const BILINEAR_LOW_ORDER: usize = 2;
const BILINEAR_HIGH_ORDER: usize = 4;
const CURVED_LOW_ORDER: usize = 8;
const CURVED_HIGH_ORDER: usize = 16;
const MAX_SUBDIV_DEPTH: usize = 4;
const MAX_CLIP_DEPTH: usize = 12;
const SUBDIV_REL_TOL: f64 = 1e-11;
const ROOT_TOL: f64 = 1e-14;

type P3 = [f64; 3];
type H4 = [f64; 4];

/// Longitudinal axis convention for waterline length, waterline beam, and
/// centerline symmetry mirroring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LongitudeAxis {
    /// Longitudinal axis is world `+X/-X`; centerline symmetry plane is `y = 0`.
    X,
    /// Longitudinal axis is world `+Y/-Y`; centerline symmetry plane is `x = 0`.
    Y,
}

impl LongitudeAxis {
    /// Axis index (`0` for `X`, `1` for `Y`).
    #[must_use]
    pub const fn long_index(self) -> usize {
        match self {
            Self::X => 0,
            Self::Y => 1,
        }
    }

    /// Transverse axis index (`1` for `X`, `0` for `Y`).
    #[must_use]
    pub const fn trans_index(self) -> usize {
        match self {
            Self::X => 1,
            Self::Y => 0,
        }
    }

    /// Canonical label (`"X"` or `"Y"`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::X => "X",
            Self::Y => "Y",
        }
    }
}

/// Options controlling hydrostatic evaluation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HydrostaticOptions {
    pub waterline_elevation: f64,
    pub symmetric: bool,
    pub longitude: LongitudeAxis,
}

impl Default for HydrostaticOptions {
    fn default() -> Self {
        Self {
            waterline_elevation: 0.0,
            symmetric: false,
            longitude: LongitudeAxis::X,
        }
    }
}

/// Explicit 3-D NURBS surface input (untrimmed face) with orientation flag.
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsSurfaceInput {
    pub rational: bool,
    pub order: [usize; 2],
    pub count: [usize; 2],
    /// openNURBS knots in each direction: `count + order - 2`.
    pub knots: [Vec<f64>; 2],
    /// Control points `(i, j)` at `(i * count[1] + j) * size`, `size` 4 (homogeneous
    /// `[w*x, w*y, w*z, w]`) when `rational`, and 3 (`[x, y, z]`) otherwise.
    pub cvs: Vec<f64>,
    pub orientation_reversed: bool,
}

/// Exact hydrostatic properties computed below a horizontal waterline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HydrostaticResult {
    pub waterline_elevation: f64,
    pub symmetric: bool,
    pub longitude: LongitudeAxis,
    pub displacement: f64,
    pub center_of_buoyancy: Option<P3>,
    pub wetted_surface_area: f64,
    pub waterplane_area: f64,
    pub center_of_flotation: Option<P3>,
    pub waterline_length: f64,
    pub waterline_beam: f64,
    pub area_error_bound: f64,
    pub volume_error_bound: f64,
}

impl HydrostaticResult {
    /// True when every scalar and present coordinate in the result is finite.
    #[must_use]
    pub fn all_finite(&self) -> bool {
        self.waterline_elevation.is_finite()
            && self.displacement.is_finite()
            && self.wetted_surface_area.is_finite()
            && self.waterplane_area.is_finite()
            && self.waterline_length.is_finite()
            && self.waterline_beam.is_finite()
            && self.area_error_bound.is_finite()
            && self.volume_error_bound.is_finite()
            && self
                .center_of_buoyancy
                .is_none_or(|p| p.iter().all(|v| v.is_finite()))
            && self
                .center_of_flotation
                .is_none_or(|p| p.iter().all(|v| v.is_finite()))
    }

    /// Format a human-readable hydrostatic report.
    #[must_use]
    pub fn format_report(&self) -> String {
        let sym = if self.symmetric { "Yes" } else { "No" };
        let cob = match self.center_of_buoyancy {
            Some([x, y, z]) => format!("({x:.6}, {y:.6}, {z:.6})"),
            None => "None".to_owned(),
        };
        let cof = match self.center_of_flotation {
            Some([x, y, z]) => format!("({x:.6}, {y:.6}, {z:.6})"),
            None => "None".to_owned(),
        };
        format!(
            "Hydrostatics Report\n\
             Waterline Elevation: {:.6}\n\
             Symmetric: {sym}\n\
             Longitude: {}\n\
             Volume Displacement: {:.6}\n\
             Center of Buoyancy: {cob}\n\
             Wetted Surface Area: {:.6}\n\
             Waterplane Area: {:.6}\n\
             Center of Flotation: {cof}\n\
             Waterline Length: {:.6}\n\
             Waterline Beam: {:.6}",
            self.waterline_elevation,
            self.longitude.label(),
            self.displacement,
            self.wetted_surface_area,
            self.waterplane_area,
            self.waterline_length,
            self.waterline_beam,
        )
    }
}

/// Errors returned by hydrostatic evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HydrostaticsError {
    EmptyInput,
    NonFiniteOption,
    TooManySurfaces,
    InvalidSurface,
    NonPositiveWeight,
    EvaluationFailed,
}

#[derive(Clone, Copy, Debug, Default)]
struct Accumulator {
    wetted_area: f64,
    wetted_area_err: f64,
    signed_volume: f64,
    volume_err: f64,
    volume_moment_shifted: P3,
    wp_area_signed: f64,
    wp_mx: f64,
    wp_my: f64,
    has_waterline: bool,
    long_min: f64,
    long_max: f64,
    trans_min: f64,
    trans_max: f64,
}

impl Accumulator {
    fn new() -> Self {
        Self {
            long_min: f64::INFINITY,
            long_max: f64::NEG_INFINITY,
            trans_min: f64::INFINITY,
            trans_max: f64::NEG_INFINITY,
            ..Self::default()
        }
    }

    fn record_waterline_point(&mut self, p: P3, longitude: LongitudeAxis) {
        let l = p[longitude.long_index()];
        let t = p[longitude.trans_index()];
        if l.is_finite() && t.is_finite() {
            self.has_waterline = true;
            self.long_min = self.long_min.min(l);
            self.long_max = self.long_max.max(l);
            self.trans_min = self.trans_min.min(t);
            self.trans_max = self.trans_max.max(t);
        }
    }

    fn add_assign(&mut self, other: &Self) {
        self.wetted_area += other.wetted_area;
        self.wetted_area_err += other.wetted_area_err;
        self.signed_volume += other.signed_volume;
        self.volume_err += other.volume_err;
        for k in 0..3 {
            self.volume_moment_shifted[k] += other.volume_moment_shifted[k];
        }
        self.wp_area_signed += other.wp_area_signed;
        self.wp_mx += other.wp_mx;
        self.wp_my += other.wp_my;
        if other.has_waterline {
            self.has_waterline = true;
            self.long_min = self.long_min.min(other.long_min);
            self.long_max = self.long_max.max(other.long_max);
            self.trans_min = self.trans_min.min(other.trans_min);
            self.trans_max = self.trans_max.max(other.trans_max);
        }
    }

    fn all_finite(&self) -> bool {
        self.wetted_area.is_finite()
            && self.wetted_area_err.is_finite()
            && self.signed_volume.is_finite()
            && self.volume_err.is_finite()
            && self.volume_moment_shifted.iter().all(|v| v.is_finite())
            && self.wp_area_signed.is_finite()
            && self.wp_mx.is_finite()
            && self.wp_my.is_finite()
    }
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm(v: P3) -> f64 {
    dot(v, v).sqrt()
}

fn validate_surface(srf: &SurfaceRecord) -> Result<(), HydrostaticsError> {
    for d in 0..2 {
        if !(2..=MAX_ORDER).contains(&srf.order[d]) || srf.count[d] < srf.order[d] {
            return Err(HydrostaticsError::InvalidSurface);
        }
    }
    let total = srf.count[0]
        .checked_mul(srf.count[1])
        .ok_or(HydrostaticsError::InvalidSurface)?;
    if total == 0 || total > MAX_SURFACE_CVS {
        return Err(HydrostaticsError::InvalidSurface);
    }
    let cv_dim = if srf.rational { 4 } else { 3 };
    if srf.cvs.len()
        != total
            .checked_mul(cv_dim)
            .ok_or(HydrostaticsError::InvalidSurface)?
    {
        return Err(HydrostaticsError::InvalidSurface);
    }
    for d in 0..2 {
        if srf.knots[d].len() != srf.count[d] + srf.order[d] - 2
            || !srf.knots[d].iter().all(|v| v.is_finite())
            || !knot_vector_is_valid(srf.order[d], srf.count[d], &srf.knots[d])
        {
            return Err(HydrostaticsError::InvalidSurface);
        }
    }
    if !srf.cvs.iter().all(|v| v.is_finite()) {
        return Err(HydrostaticsError::InvalidSurface);
    }
    if srf.rational {
        for chunk in srf.cvs.chunks_exact(4) {
            if chunk[3] <= 0.0 {
                return Err(HydrostaticsError::NonPositiveWeight);
            }
        }
    }
    Ok(())
}

/// Insert a single knot `t` at span index `k` (`u[k] <= t <= u[k+1]`, `u[k] < u[k+1]`)
/// into a B-spline curve whose CVs are rows of `row_len` homogeneous `H4` values.
/// Used only for clamping the two ends (`O(order)` times total).
fn boehm_insert_knot(
    order: usize,
    row_len: usize,
    u: &mut Vec<f64>,
    rows: &mut Vec<H4>,
    t: f64,
    k: usize,
) -> Option<()> {
    let d = order - 1;
    let n = rows.len() / row_len;
    if k < d || k >= n {
        return None;
    }
    let mut new_rows = vec![[0.0; 4]; (n + 1) * row_len];
    for i in 0..=k - d {
        let src = rows.get(i * row_len..(i + 1) * row_len)?;
        let dst = new_rows.get_mut(i * row_len..(i + 1) * row_len)?;
        dst.copy_from_slice(src);
    }
    for i in (k - d + 1)..=k {
        let ui = *u.get(i)?;
        let uid = *u.get(i + d)?;
        let denom = uid - ui;
        if denom <= 0.0 || !denom.is_finite() {
            return None;
        }
        let alpha = (t - ui) / denom;
        let one_minus = 1.0 - alpha;
        let prev = rows.get((i - 1) * row_len..i * row_len)?;
        let curr = rows.get(i * row_len..(i + 1) * row_len)?;
        let dst = new_rows.get_mut(i * row_len..(i + 1) * row_len)?;
        for col in 0..row_len {
            for c in 0..4 {
                dst[col][c] = one_minus * prev[col][c] + alpha * curr[col][c];
            }
        }
    }
    for i in (k + 1)..=n {
        let src = rows.get((i - 1) * row_len..i * row_len)?;
        let dst = new_rows.get_mut(i * row_len..(i + 1) * row_len)?;
        dst.copy_from_slice(src);
    }
    u.insert(k + 1, t);
    *rows = new_rows;
    Some(())
}

/// Decompose a 1-D curve (of `row_len` homogeneous `H4` columns per CV) into piecewise
/// Bézier spans `(breaks, spans)` in a single `O(N * order)` pass (Piegl & Tiller A5.6),
/// using exact knot equality so every positive-width span is preserved.
/// `spans` contains `(breaks.len() - 1) * order * row_len` entries.
fn decompose_direction_to_bezier(
    order: usize,
    knots: &[f64],
    count: usize,
    row_len: usize,
    mut rows: Vec<H4>,
) -> Option<(Vec<f64>, Vec<H4>)> {
    let d = order - 1;
    let t0 = *knots.get(order - 2)?;
    let t1 = *knots.get(count - 1)?;
    if !t0.is_finite() || !t1.is_finite() || t1 <= t0 {
        return None;
    }

    // Padded standard B-spline knot vector U of length count + order.
    let mut u = Vec::with_capacity(knots.len() + 2);
    u.push(*knots.first()?);
    u.extend_from_slice(knots);
    u.push(*knots.last()?);

    // Clamp start t0: ensure at least `d` copies of t0 immediately preceding the first > t0 knot.
    loop {
        let n = rows.len() / row_len;
        let k = (d..n).find(|&idx| {
            u.get(idx)
                .zip(u.get(idx + 1))
                .is_some_and(|(&a, &b)| a <= t0 && b > t0)
        })?;
        let mult = u[..=k].iter().rev().take_while(|&&v| v == t0).count();
        if mult >= d {
            if k > d {
                let drop = k - d;
                rows.drain(..drop * row_len);
                u.drain(..drop);
            }
            u[0] = t0;
            break;
        }
        boehm_insert_knot(order, row_len, &mut u, &mut rows, t0, k)?;
    }

    // Clamp end t1: ensure at least `d` copies of t1 immediately following the last < t1 knot.
    loop {
        let n = rows.len() / row_len;
        let k = (d..n).rfind(|&idx| {
            u.get(idx)
                .zip(u.get(idx + 1))
                .is_some_and(|(&a, &b)| a < t1 && b >= t1)
        })?;
        let mult = u[k + 1..].iter().take_while(|&&v| v == t1).count();
        if mult >= d {
            let keep_n = k + 1;
            if keep_n < n {
                rows.truncate(keep_n * row_len);
                u.truncate(keep_n + order);
            }
            let last_idx = u.len() - 1;
            u[last_idx] = t1;
            break;
        }
        boehm_insert_knot(order, row_len, &mut u, &mut rows, t1, k)?;
    }

    let n = rows.len() / row_len;
    let m = n + d;
    if u.len() != m + 1 || n < order {
        return None;
    }

    let mut breaks = vec![t0];
    let mut out_spans = Vec::new();
    let mut curr = rows.get(..order * row_len)?.to_vec();
    let mut next = vec![[0.0; 4]; order * row_len];
    let mut alphas = vec![0.0; d];

    let mut a = d;
    let mut b = d + 1;
    while b < m {
        let i = b;
        while b < m && u[b + 1] == u[b] {
            b += 1;
        }
        let mult = b - i + 1;
        if mult < d {
            let numer = u[b] - u[a];
            if numer <= 0.0 || !numer.is_finite() {
                return None;
            }
            for j in (mult + 1)..=d {
                let denom = u[a + j] - u[a];
                if denom <= 0.0 || !denom.is_finite() {
                    return None;
                }
                alphas[j - mult - 1] = numer / denom;
            }
            for r in 1..=(d - mult) {
                let save = (d - mult) - r;
                let s = mult + r;
                for k in (s..=d).rev() {
                    let alpha = alphas[k - s];
                    let one_alpha = 1.0 - alpha;
                    let (left, right) = curr.split_at_mut(k * row_len);
                    let prev_row = left.get((k - 1) * row_len..k * row_len)?;
                    let curr_row = right.get_mut(..row_len)?;
                    for col in 0..row_len {
                        for c in 0..4 {
                            curr_row[col][c] =
                                alpha * curr_row[col][c] + one_alpha * prev_row[col][c];
                        }
                    }
                }
                if b < m {
                    let src = curr.get(d * row_len..(d + 1) * row_len)?;
                    let dst = next.get_mut(save * row_len..(save + 1) * row_len)?;
                    dst.copy_from_slice(src);
                }
            }
        }

        breaks.push(u[b]);
        out_spans.extend_from_slice(&curr);

        if b < m {
            if mult > d {
                return None;
            }
            for idx in (d - mult)..=d {
                let src_idx = b - d + idx;
                let src = rows.get(src_idx * row_len..(src_idx + 1) * row_len)?;
                let dst = next.get_mut(idx * row_len..(idx + 1) * row_len)?;
                dst.copy_from_slice(src);
            }
            std::mem::swap(&mut curr, &mut next);
            a = b;
            b += 1;
        }
    }

    Some((breaks, out_spans))
}

#[derive(Clone, Debug)]
struct BezierPatch {
    rational: bool,
    order_u: usize,
    order_v: usize,
    u0: f64,
    u1: f64,
    v0: f64,
    v1: f64,
    /// Homogeneous CVs `[w*x, w*y, w*z, w]` in row-major `(i * order_v + j)` order.
    cvs: Vec<H4>,
}

impl BezierPatch {
    fn cv(&self, i: usize, j: usize) -> H4 {
        self.cvs[i * self.order_v + j]
    }

    fn z_bounds(&self) -> (f64, f64) {
        let mut z_min = f64::INFINITY;
        let mut z_max = f64::NEG_INFINITY;
        for &c in &self.cvs {
            let z = if self.rational { c[2] / c[3] } else { c[2] };
            z_min = z_min.min(z);
            z_max = z_max.max(z);
        }
        (z_min, z_max)
    }

    fn trans_bounds(&self, trans_idx: usize) -> (f64, f64) {
        let mut t_min = f64::INFINITY;
        let mut t_max = f64::NEG_INFINITY;
        for &c in &self.cvs {
            let t = if self.rational {
                c[trans_idx] / c[3]
            } else {
                c[trans_idx]
            };
            t_min = t_min.min(t);
            t_max = t_max.max(t);
        }
        (t_min, t_max)
    }

    /// Evaluate `[S(u, v), S_u(u, v), S_v(u, v)]`.
    fn eval_derivs(&self, u: f64, v: f64) -> Option<[P3; 3]> {
        let du = self.u1 - self.u0;
        let dv = self.v1 - self.v0;
        if du <= 0.0 || dv <= 0.0 {
            return None;
        }
        let s = ((u - self.u0) / du).clamp(0.0, 1.0);
        let t = ((v - self.v0) / dv).clamp(0.0, 1.0);

        let (bu, dbu) = bernstein_val_and_deriv(self.order_u, s);
        let (bv, dbv) = bernstein_val_and_deriv(self.order_v, t);

        let mut p = [0.0; 4];
        let mut ps = [0.0; 4];
        let mut pt = [0.0; 4];

        for i in 0..self.order_u {
            let bi = bu[i];
            let dbi = dbu[i];
            for j in 0..self.order_v {
                let bj = bv[j];
                let dbj = dbv[j];
                let c = self.cv(i, j);
                let w00 = bi * bj;
                let w10 = dbi * bj;
                let w01 = bi * dbj;
                for k in 0..4 {
                    p[k] += w00 * c[k];
                    ps[k] += w10 * c[k];
                    pt[k] += w01 * c[k];
                }
            }
        }

        let inv_du = 1.0 / du;
        let inv_dv = 1.0 / dv;

        let (pos, su, sv) = if self.rational {
            let w = p[3];
            if !w.is_finite() || w <= 0.0 {
                return None;
            }
            let inv_w = 1.0 / w;
            let pos = [p[0] * inv_w, p[1] * inv_w, p[2] * inv_w];
            let ws = ps[3];
            let wt = pt[3];
            let su = [
                (ps[0] - ws * pos[0]) * inv_w * inv_du,
                (ps[1] - ws * pos[1]) * inv_w * inv_du,
                (ps[2] - ws * pos[2]) * inv_w * inv_du,
            ];
            let sv = [
                (pt[0] - wt * pos[0]) * inv_w * inv_dv,
                (pt[1] - wt * pos[1]) * inv_w * inv_dv,
                (pt[2] - wt * pos[2]) * inv_w * inv_dv,
            ];
            (pos, su, sv)
        } else {
            (
                [p[0], p[1], p[2]],
                [ps[0] * inv_du, ps[1] * inv_du, ps[2] * inv_du],
                [pt[0] * inv_dv, pt[1] * inv_dv, pt[2] * inv_dv],
            )
        };

        if !pos.iter().chain(&su).chain(&sv).all(|x| x.is_finite()) {
            return None;
        }
        Some([pos, su, sv])
    }

    /// Exact de Casteljau split in `u` at `u_split in (u0, u1)`.
    fn split_u(&self, u_split: f64) -> (Self, Self) {
        let s = ((u_split - self.u0) / (self.u1 - self.u0)).clamp(0.0, 1.0);
        let one_s = 1.0 - s;
        let n = self.order_u;
        let mut left_cvs = vec![[0.0; 4]; n * self.order_v];
        let mut right_cvs = vec![[0.0; 4]; n * self.order_v];
        let mut work = vec![[0.0; 4]; n];

        for j in 0..self.order_v {
            for (i, w) in work.iter_mut().enumerate() {
                *w = self.cv(i, j);
            }
            left_cvs[j] = work[0];
            right_cvs[(n - 1) * self.order_v + j] = work[n - 1];
            for r in 1..n {
                for i in 0..(n - r) {
                    let next = work[i + 1];
                    for (wc, &nc) in work[i].iter_mut().zip(&next) {
                        *wc = one_s * *wc + s * nc;
                    }
                }
                left_cvs[r * self.order_v + j] = work[0];
                right_cvs[(n - 1 - r) * self.order_v + j] = work[n - 1 - r];
            }
        }
        (
            Self {
                rational: self.rational,
                order_u: self.order_u,
                order_v: self.order_v,
                u0: self.u0,
                u1: u_split,
                v0: self.v0,
                v1: self.v1,
                cvs: left_cvs,
            },
            Self {
                rational: self.rational,
                order_u: self.order_u,
                order_v: self.order_v,
                u0: u_split,
                u1: self.u1,
                v0: self.v0,
                v1: self.v1,
                cvs: right_cvs,
            },
        )
    }

    /// Exact de Casteljau split in `v` at `v_split in (v0, v1)`.
    fn split_v(&self, v_split: f64) -> (Self, Self) {
        let t = ((v_split - self.v0) / (self.v1 - self.v0)).clamp(0.0, 1.0);
        let one_t = 1.0 - t;
        let m = self.order_v;
        let mut left_cvs = vec![[0.0; 4]; self.order_u * m];
        let mut right_cvs = vec![[0.0; 4]; self.order_u * m];
        let mut work = vec![[0.0; 4]; m];

        for i in 0..self.order_u {
            for (j, w) in work.iter_mut().enumerate() {
                *w = self.cv(i, j);
            }
            left_cvs[i * m] = work[0];
            right_cvs[i * m + (m - 1)] = work[m - 1];
            for r in 1..m {
                for j in 0..(m - r) {
                    let next = work[j + 1];
                    for (wc, &nc) in work[j].iter_mut().zip(&next) {
                        *wc = one_t * *wc + t * nc;
                    }
                }
                left_cvs[i * m + r] = work[0];
                right_cvs[i * m + (m - 1 - r)] = work[m - 1 - r];
            }
        }
        (
            Self {
                rational: self.rational,
                order_u: self.order_u,
                order_v: self.order_v,
                u0: self.u0,
                u1: self.u1,
                v0: self.v0,
                v1: v_split,
                cvs: left_cvs,
            },
            Self {
                rational: self.rational,
                order_u: self.order_u,
                order_v: self.order_v,
                u0: self.u0,
                u1: self.u1,
                v0: v_split,
                v1: self.v1,
                cvs: right_cvs,
            },
        )
    }

    fn z_edge_u_bounds(&self, j: usize) -> (f64, f64) {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for i in 0..self.order_u {
            let c = self.cv(i, j);
            let z = if self.rational { c[2] / c[3] } else { c[2] };
            lo = lo.min(z);
            hi = hi.max(z);
        }
        (lo, hi)
    }

    fn z_edge_v_bounds(&self, i: usize) -> (f64, f64) {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for j in 0..self.order_v {
            let c = self.cv(i, j);
            let z = if self.rational { c[2] / c[3] } else { c[2] };
            lo = lo.min(z);
            hi = hi.max(z);
        }
        (lo, hi)
    }
}

/// Evaluate Bernstein basis `B^d(s)` and its derivative `dB^d/ds(s)` for `order = d + 1`.
fn bernstein_val_and_deriv(order: usize, s: f64) -> (Vec<f64>, Vec<f64>) {
    let d = order - 1;
    let one_s = 1.0 - s;
    let mut prev = vec![0.0; order];
    let mut curr = vec![0.0; order];
    curr[0] = 1.0;
    for r in 1..=d {
        if r == d {
            prev[..d].copy_from_slice(&curr[..d]);
        }
        let mut saved = 0.0;
        for c in curr.iter_mut().take(r) {
            let temp = *c;
            *c = saved + one_s * temp;
            saved = s * temp;
        }
        curr[r] = saved;
    }
    let df = d as f64;
    let mut deriv = vec![0.0; order];
    for i in 0..=d {
        let left = if i > 0 { prev[i - 1] } else { 0.0 };
        let right = if i < d { prev[i] } else { 0.0 };
        deriv[i] = df * (left - right);
    }
    (curr, deriv)
}

fn srf_to_bezier_patches(srf: &SurfaceRecord, z_wl: f64) -> Option<Vec<BezierPatch>> {
    let [o0, o1] = srf.order;
    let [c0, c1] = srf.count;
    let cv_dim = if srf.rational { 4 } else { 3 };

    let mut u_rows = Vec::with_capacity(c0 * c1);
    for i in 0..c0 {
        for j in 0..c1 {
            let at = (i * c1 + j) * cv_dim;
            let cv = srf.cvs.get(at..at + cv_dim)?;
            let h = if srf.rational {
                let w = cv[3];
                [cv[0], cv[1], cv[2] - w * z_wl, w]
            } else {
                [cv[0], cv[1], cv[2] - z_wl, 1.0]
            };
            u_rows.push(h);
        }
    }

    let (u_breaks, u_decomposed) =
        decompose_direction_to_bezier(o0, &srf.knots[0], c0, c1, u_rows)?;
    let n_u_spans = u_breaks.len().checked_sub(1)?;
    let mut patches = Vec::new();

    for su in 0..n_u_spans {
        let u0 = u_breaks[su];
        let u1 = u_breaks[su + 1];
        let start_i = su * o0;
        // Transpose `o0 x c1` into `c1` rows of length `o0` along `v`.
        let mut v_rows = Vec::with_capacity(c1 * o0);
        for j in 0..c1 {
            for i in 0..o0 {
                v_rows.push(*u_decomposed.get((start_i + i) * c1 + j)?);
            }
        }
        let (v_breaks, v_decomposed) =
            decompose_direction_to_bezier(o1, &srf.knots[1], c1, o0, v_rows)?;
        let n_v_spans = v_breaks.len().checked_sub(1)?;
        for sv in 0..n_v_spans {
            let v0 = v_breaks[sv];
            let v1 = v_breaks[sv + 1];
            let start_j = sv * o1;
            let mut cvs = Vec::with_capacity(o0 * o1);
            for i in 0..o0 {
                for j in 0..o1 {
                    cvs.push(*v_decomposed.get((start_j + j) * o0 + i)?);
                }
            }
            patches.push(BezierPatch {
                rational: srf.rational,
                order_u: o0,
                order_v: o1,
                u0,
                u1,
                v0,
                v1,
                cvs,
            });
        }
    }
    Some(patches)
}

fn quad_full_rect(
    patch: &BezierPatch,
    u_span: (f64, f64),
    v_span: (f64, f64),
    sign: f64,
    z_wl: f64,
    nodes: &[f64],
    weights: &[f64],
) -> Option<(f64, f64, P3)> {
    let (u0, u1) = u_span;
    let (v0, v1) = v_span;
    let hu = 0.5 * (u1 - u0);
    let mu = 0.5 * (u0 + u1);
    let hv = 0.5 * (v1 - v0);
    let mv = 0.5 * (v0 + v1);
    let jac = hu * hv;
    let mut area = 0.0;
    let mut signed_vol = 0.0;
    let mut vol_mom = [0.0; 3];

    for (&xu, &wu) in nodes.iter().zip(weights) {
        let u = mu + hu * xu;
        for (&xv, &wv) in nodes.iter().zip(weights) {
            let v = mv + hv * xv;
            let [p, su, sv] = patch.eval_derivs(u, v)?;
            let n = cross(su, sv);
            let w = wu * wv;
            let q = [p[0], p[1], p[2] - z_wl];
            let q_dot_n = sign * dot(q, n);
            area += w * norm(n);
            signed_vol += w * q_dot_n;
            vol_mom[0] += w * q_dot_n * p[0];
            vol_mom[1] += w * q_dot_n * p[1];
            vol_mom[2] += w * q_dot_n * q[2];
        }
    }
    area *= jac;
    signed_vol *= jac / 3.0;
    for item in &mut vol_mom {
        *item *= jac / 4.0;
    }
    Some((area, signed_vol, vol_mom))
}

#[allow(clippy::too_many_arguments)]
fn integrate_full_subpatch(
    patch: &BezierPatch,
    u0: f64,
    u1: f64,
    v0: f64,
    v1: f64,
    sign: f64,
    z_wl: f64,
    lo_rule: (&[f64], &[f64]),
    hi_rule: (&[f64], &[f64]),
    depth: usize,
    allow_subdiv: bool,
) -> Option<Accumulator> {
    let (lo_a, lo_v, _) =
        quad_full_rect(patch, (u0, u1), (v0, v1), sign, z_wl, lo_rule.0, lo_rule.1)?;
    let (hi_a, hi_v, hi_m) =
        quad_full_rect(patch, (u0, u1), (v0, v1), sign, z_wl, hi_rule.0, hi_rule.1)?;
    let area_diff = (hi_a - lo_a).abs();
    let vol_diff = (hi_v - lo_v).abs();

    if allow_subdiv && depth < MAX_SUBDIV_DEPTH {
        let area_bad = area_diff > SUBDIV_REL_TOL * hi_a.abs().max(1.0);
        let vol_bad = vol_diff > SUBDIV_REL_TOL * hi_v.abs().max(1.0);
        if area_bad || vol_bad {
            let um = 0.5 * (u0 + u1);
            let vm = 0.5 * (v0 + v1);
            let mut total = Accumulator::new();
            for &(ua, ub) in &[(u0, um), (um, u1)] {
                for &(va, vb) in &[(v0, vm), (vm, v1)] {
                    let sub = integrate_full_subpatch(
                        patch,
                        ua,
                        ub,
                        va,
                        vb,
                        sign,
                        z_wl,
                        lo_rule,
                        hi_rule,
                        depth + 1,
                        true,
                    )?;
                    total.add_assign(&sub);
                }
            }
            return Some(total);
        }
    }

    let mut acc = Accumulator::new();
    acc.wetted_area = hi_a;
    acc.wetted_area_err = area_diff.max(hi_a.abs() * 1e-14);
    acc.signed_volume = hi_v;
    acc.volume_err = vol_diff.max(hi_v.abs() * 1e-14);
    acc.volume_moment_shifted = hi_m;
    Some(acc)
}

/// Integrate Green's theorem waterplane quantities and find exact extrema along a
/// constant-parameter boundary edge lying on `z = z_wl`.
fn integrate_boundary_waterline_u(
    patch: &BezierPatch,
    v_const: f64,
    sign: f64,
    longitude: LongitudeAxis,
    acc: &mut Accumulator,
) -> Option<()> {
    let u0 = patch.u0;
    let u1 = patch.u1;
    let (nodes, weights) = gauss_legendre(CURVED_HIGH_ORDER);
    let hu = 0.5 * (u1 - u0);
    let mu = 0.5 * (u0 + u1);

    let eval_edge = |u: f64| -> Option<(P3, P3, f64)> {
        let [p, su, sv] = patch.eval_derivs(u, v_const)?;
        let n = cross(su, sv);
        let dir = sign * (n[0] * su[1] - n[1] * su[0]);
        Some((p, su, dir))
    };

    for (&xi, &w) in nodes.iter().zip(&weights) {
        let u = mu + hu * xi;
        let (p, su, dir) = eval_edge(u)?;
        let ori = if dir > 0.0 {
            1.0
        } else if dir < 0.0 {
            -1.0
        } else {
            0.0
        };
        let ww = w * hu * ori;
        acc.wp_area_signed += ww * 0.5 * (p[0] * su[1] - p[1] * su[0]);
        acc.wp_mx += ww * 0.5 * p[0] * p[0] * su[1];
        acc.wp_my -= ww * 0.5 * p[1] * p[1] * su[0];
        acc.record_waterline_point(p, longitude);
    }

    for u_end in [u0, u1] {
        let [p, _, _] = patch.eval_derivs(u_end, v_const)?;
        acc.record_waterline_point(p, longitude);
    }
    record_1d_extrema(
        u0,
        u1,
        &|u| {
            let [p, su, _] = patch.eval_derivs(u, v_const)?;
            Some((p, su))
        },
        longitude,
        acc,
    );

    Some(())
}

fn integrate_boundary_waterline_v(
    patch: &BezierPatch,
    u_const: f64,
    sign: f64,
    longitude: LongitudeAxis,
    acc: &mut Accumulator,
) -> Option<()> {
    let v0 = patch.v0;
    let v1 = patch.v1;
    let (nodes, weights) = gauss_legendre(CURVED_HIGH_ORDER);
    let hv = 0.5 * (v1 - v0);
    let mv = 0.5 * (v0 + v1);

    for (&xi, &w) in nodes.iter().zip(&weights) {
        let v = mv + hv * xi;
        let [p, su, sv] = patch.eval_derivs(u_const, v)?;
        let n = cross(su, sv);
        let dir = sign * (n[0] * sv[1] - n[1] * sv[0]);
        let ori = if dir > 0.0 {
            1.0
        } else if dir < 0.0 {
            -1.0
        } else {
            0.0
        };
        let ww = w * hv * ori;
        acc.wp_area_signed += ww * 0.5 * (p[0] * sv[1] - p[1] * sv[0]);
        acc.wp_mx += ww * 0.5 * p[0] * p[0] * sv[1];
        acc.wp_my -= ww * 0.5 * p[1] * p[1] * sv[0];
        acc.record_waterline_point(p, longitude);
    }

    for v_end in [v0, v1] {
        let [p, _, _] = patch.eval_derivs(u_const, v_end)?;
        acc.record_waterline_point(p, longitude);
    }
    record_1d_extrema(
        v0,
        v1,
        &|v| {
            let [p, _, sv] = patch.eval_derivs(u_const, v)?;
            Some((p, sv))
        },
        longitude,
        acc,
    );

    Some(())
}

/// Find critical points on `[a, b]` where `d/dt p[0] == 0` or `d/dt p[1] == 0`
/// so waterline length and beam are exact even on rotated curved hulls.
fn record_1d_extrema(
    a: f64,
    b: f64,
    eval: &dyn Fn(f64) -> Option<(P3, P3)>,
    longitude: LongitudeAxis,
    acc: &mut Accumulator,
) {
    const SAMPLES: usize = 16;
    for coord in [0usize, 1usize] {
        let mut prev_t = a;
        let Some((prev_p, prev_d)) = eval(prev_t) else {
            continue;
        };
        let mut prev_val = prev_d[coord];
        if prev_val == 0.0 {
            acc.record_waterline_point(prev_p, longitude);
        }
        for step in 1..=SAMPLES {
            let curr_t = a + (b - a) * (step as f64) / (SAMPLES as f64);
            let Some((curr_p, curr_d)) = eval(curr_t) else {
                continue;
            };
            let curr_val = curr_d[coord];
            if curr_val == 0.0 {
                acc.record_waterline_point(curr_p, longitude);
            } else if (prev_val > 0.0 && curr_val < 0.0) || (prev_val < 0.0 && curr_val > 0.0) {
                let mut lo = prev_t;
                let mut hi = curr_t;
                let mut f_lo = prev_val;
                for _ in 0..54 {
                    let mid = 0.5 * (lo + hi);
                    if (hi - lo) <= 1e-14 * (b - a) {
                        break;
                    }
                    let Some((_, d_mid)) = eval(mid) else {
                        break;
                    };
                    let f_mid = d_mid[coord];
                    if f_mid == 0.0 {
                        lo = mid;
                        hi = mid;
                        break;
                    }
                    if (f_lo > 0.0 && f_mid > 0.0) || (f_lo < 0.0 && f_mid < 0.0) {
                        lo = mid;
                        f_lo = f_mid;
                    } else {
                        hi = mid;
                    }
                }
                if let Some((p_star, _)) = eval(0.5 * (lo + hi)) {
                    acc.record_waterline_point(p_star, longitude);
                }
            }
            prev_t = curr_t;
            prev_val = curr_val;
        }
    }
}

/// Safeguarded Newton-bisection solver for `g(t) = 0` on `[lo_init, hi_init]`
/// given `eval(t) -> Option<(f_val, df_dt)>` where `f(lo_init)` and `f(hi_init)`
/// have opposite signs, or an endpoint lies within `clamp_tol` of zero.
fn solve_root_1d(
    lo_init: f64,
    hi_init: f64,
    clamp_tol: f64,
    eval: &dyn Fn(f64) -> Option<(f64, f64)>,
) -> Option<f64> {
    let (f_lo0, _) = eval(lo_init)?;
    let (f_hi0, _) = eval(hi_init)?;
    if f_lo0 == 0.0 {
        return Some(lo_init);
    }
    if f_hi0 == 0.0 {
        return Some(hi_init);
    }
    if (f_lo0 > 0.0) == (f_hi0 > 0.0) {
        if f_lo0.abs() <= clamp_tol && f_lo0.abs() <= f_hi0.abs() {
            return Some(lo_init);
        }
        if f_hi0.abs() <= clamp_tol {
            return Some(hi_init);
        }
        return None;
    }

    let (mut lo, mut hi, mut f_lo) = (lo_init, hi_init, f_lo0);
    let span = (hi_init - lo_init).abs();
    let tol = (ROOT_TOL * span).max(4.0 * f64::EPSILON * (lo_init.abs() + hi_init.abs()));
    let mut t = 0.5 * (lo + hi);

    for _ in 0..80 {
        let (f, df) = eval(t)?;
        if f.abs() <= 1e-15 || (hi - lo).abs() <= tol {
            return Some(t);
        }
        if (f > 0.0) == (f_lo > 0.0) {
            lo = t;
            f_lo = f;
        } else {
            hi = t;
        }
        let next = if df.abs() > 1e-30 {
            let cand = t - f / df;
            if cand > lo && cand < hi {
                cand
            } else {
                0.5 * (lo + hi)
            }
        } else {
            0.5 * (lo + hi)
        };
        if (next - t).abs() <= tol * 0.1 && (hi - lo).abs() <= tol {
            return Some(next);
        }
        t = next;
    }
    Some(0.5 * (lo + hi))
}

fn binom_f64(n: usize, k: usize) -> f64 {
    if k > n {
        return 0.0;
    }
    let k = k.min(n - k);
    let mut res = 1.0;
    for i in 0..k {
        res = res * ((n - i) as f64) / ((i + 1) as f64);
    }
    res
}

fn bernstein_sign(coeffs: &[f64], rows: usize, cols: usize, axis_is_v: bool) -> Option<f64> {
    let mut all_ge_zero = true;
    let mut all_le_zero = true;
    let mut interior_pos = true;
    let mut interior_neg = true;
    let (primary_len, secondary_len) = if axis_is_v {
        (cols, rows)
    } else {
        (rows, cols)
    };
    let has_interior = primary_len > 2;

    for r in 0..rows {
        for c in 0..cols {
            let val = coeffs[r * cols + c];
            if !val.is_finite() {
                return None;
            }
            if val < 0.0 {
                all_ge_zero = false;
            }
            if val > 0.0 {
                all_le_zero = false;
            }
            let p_idx = if axis_is_v { c } else { r };
            let is_interior = !has_interior || (p_idx > 0 && p_idx + 1 < primary_len);
            if is_interior {
                if val <= 0.0 {
                    interior_pos = false;
                }
                if val >= 0.0 {
                    interior_neg = false;
                }
            }
        }
    }
    let _ = secondary_len;
    if all_ge_zero && interior_pos {
        Some(1.0)
    } else if all_le_zero && interior_neg {
        Some(-1.0)
    } else {
        None
    }
}

/// Rigorous Bernstein convex-hull check for strict monotonicity of `z(u, v)` along `v`.
/// Guarantees `dz/dv` cannot change sign anywhere on `[u0, u1] x [v0, v1]`.
fn check_v_monotonic_exact(patch: &BezierPatch) -> Option<f64> {
    let du = patch.order_u - 1;
    let dv = patch.order_v - 1;
    if dv == 0 {
        return None;
    }
    if !patch.rational {
        let mut diffs = Vec::with_capacity(patch.order_u * dv);
        for i in 0..patch.order_u {
            for j in 0..dv {
                diffs.push(patch.cv(i, j + 1)[2] - patch.cv(i, j)[2]);
            }
        }
        return bernstein_sign(&diffs, patch.order_u, dv, true);
    }
    if patch.order_u > 16 || patch.order_v > 16 {
        return None;
    }
    let prod_u = 2 * du + 1;
    let prod_v = 2 * dv; // degree (dv - 1) + dv = 2*dv - 1 -> 2*dv coeffs
    let mut num = vec![0.0; prod_u * prod_v];

    for i in 0..=du {
        let ci = binom_f64(du, i);
        for a in 0..=du {
            let ca = binom_f64(du, a);
            let big_i = i + a;
            let wu = (ci * ca) / binom_f64(2 * du, big_i);
            for j in 0..dv {
                let cj = binom_f64(dv - 1, j);
                let c0 = patch.cv(i, j);
                let c1 = patch.cv(i, j + 1);
                let dz = c1[2] - c0[2];
                let dw = c1[3] - c0[3];
                for b in 0..=dv {
                    let cb = binom_f64(dv, b);
                    let big_j = j + b;
                    let wv = (cj * cb) / binom_f64(2 * dv - 1, big_j);
                    let cab = patch.cv(a, b);
                    num[big_i * prod_v + big_j] += wu * wv * (dz * cab[3] - cab[2] * dw);
                }
            }
        }
    }
    bernstein_sign(&num, prod_u, prod_v, true)
}

/// Rigorous Bernstein convex-hull check for strict monotonicity of `z(u, v)` along `u`.
/// Guarantees `dz/du` cannot change sign anywhere on `[u0, u1] x [v0, v1]`.
fn check_u_monotonic_exact(patch: &BezierPatch) -> Option<f64> {
    let du = patch.order_u - 1;
    let dv = patch.order_v - 1;
    if du == 0 {
        return None;
    }
    if !patch.rational {
        let mut diffs = Vec::with_capacity(du * patch.order_v);
        for i in 0..du {
            for j in 0..patch.order_v {
                diffs.push(patch.cv(i + 1, j)[2] - patch.cv(i, j)[2]);
            }
        }
        return bernstein_sign(&diffs, du, patch.order_v, false);
    }
    if patch.order_u > 16 || patch.order_v > 16 {
        return None;
    }
    let prod_u = 2 * du; // degree (du - 1) + du = 2*du - 1 -> 2*du coeffs
    let prod_v = 2 * dv + 1;
    let mut num = vec![0.0; prod_u * prod_v];

    for i in 0..du {
        let ci = binom_f64(du - 1, i);
        for a in 0..=du {
            let ca = binom_f64(du, a);
            let big_i = i + a;
            let wu = (ci * ca) / binom_f64(2 * du - 1, big_i);
            for j in 0..=dv {
                let cj = binom_f64(dv, j);
                let c0 = patch.cv(i, j);
                let c1 = patch.cv(i + 1, j);
                let dz = c1[2] - c0[2];
                let dw = c1[3] - c0[3];
                for b in 0..=dv {
                    let cb = binom_f64(dv, b);
                    let big_j = j + b;
                    let wv = (cj * cb) / binom_f64(2 * dv, big_j);
                    let cab = patch.cv(a, b);
                    num[big_i * prod_v + big_j] += wu * wv * (dz * cab[3] - cab[2] * dw);
                }
            }
        }
    }
    bernstein_sign(&num, prod_u, prod_v, false)
}

fn edge_strictly_side(lo: f64, hi: f64, z_wl: f64, tol: f64) -> Option<bool> {
    // Returns Some(false) if edge is <= z_wl everywhere and < z_wl somewhere;
    // Some(true) if edge is >= z_wl everywhere and > z_wl somewhere;
    // None if the edge crosses z_wl or is identically z_wl.
    if hi <= z_wl + tol && lo < z_wl - tol {
        Some(false)
    } else if lo >= z_wl - tol && hi > z_wl + tol {
        Some(true)
    } else {
        None
    }
}

#[derive(Clone, Copy)]
struct ClipCtx<'a> {
    sign: f64,
    z_wl: f64,
    round_eps: f64,
    longitude: LongitudeAxis,
    lo_rule: (&'a [f64], &'a [f64]),
    hi_rule: (&'a [f64], &'a [f64]),
    bilinear: bool,
}

/// Integrate a clipped patch where `v*(u) in [v0, v1]` solves `z(u, v*(u)) = z_wl`
/// across all `u in (u0, u1)`.
fn integrate_v_clipped(
    patch: &BezierPatch,
    ctx: ClipCtx<'_>,
    zv_sign: f64,
    below_at_v0: bool,
) -> Option<(Accumulator, Accumulator)> {
    let u0 = patch.u0;
    let u1 = patch.u1;
    let v0 = patch.v0;
    let v1 = patch.v1;
    let hu = 0.5 * (u1 - u0);
    let mu = 0.5 * (u0 + u1);

    let eval_rule = |nodes: &[f64], weights: &[f64], compute_wp: bool| -> Option<Accumulator> {
        let mut acc = Accumulator::new();
        for (&xu, &wu) in nodes.iter().zip(weights) {
            let u = mu + hu * xu;
            let v_star = solve_root_1d(v0, v1, ctx.round_eps, &|v| {
                let [p, _, sv] = patch.eval_derivs(u, v)?;
                Some((p[2] - ctx.z_wl, sv[2]))
            })?;
            let (va, vb) = if below_at_v0 {
                (v0, v_star)
            } else {
                (v_star, v1)
            };
            let hv = 0.5 * (vb - va);
            let mv = 0.5 * (va + vb);
            if hv > 0.0 {
                let jac = hu * hv;
                let mut inner_area = 0.0;
                let mut inner_vol = 0.0;
                let mut inner_mom = [0.0; 3];
                for (&xv, &wv) in nodes.iter().zip(weights) {
                    let v = mv + hv * xv;
                    let [p, su, sv] = patch.eval_derivs(u, v)?;
                    let n = cross(su, sv);
                    let q = [p[0], p[1], p[2] - ctx.z_wl];
                    let q_dot_n = ctx.sign * dot(q, n);
                    inner_area += wv * norm(n);
                    inner_vol += wv * q_dot_n;
                    inner_mom[0] += wv * q_dot_n * p[0];
                    inner_mom[1] += wv * q_dot_n * p[1];
                    inner_mom[2] += wv * q_dot_n * q[2];
                }
                acc.wetted_area += wu * jac * inner_area;
                acc.signed_volume += wu * (jac / 3.0) * inner_vol;
                for (dst, &val) in acc.volume_moment_shifted.iter_mut().zip(&inner_mom) {
                    *dst += wu * (jac / 4.0) * val;
                }
            }

            if compute_wp {
                let [p, su, sv] = patch.eval_derivs(u, v_star)?;
                if sv[2].abs() <= 1e-15 {
                    return None;
                }
                let dv_du = -su[2] / sv[2];
                let dp_du = [su[0] + sv[0] * dv_du, su[1] + sv[1] * dv_du, 0.0];
                let ori = if (ctx.sign * zv_sign) > 0.0 {
                    1.0
                } else {
                    -1.0
                };
                let ww = wu * hu * ori;
                acc.wp_area_signed += ww * 0.5 * (p[0] * dp_du[1] - p[1] * dp_du[0]);
                acc.wp_mx += ww * 0.5 * p[0] * p[0] * dp_du[1];
                acc.wp_my -= ww * 0.5 * p[1] * p[1] * dp_du[0];
                acc.record_waterline_point(p, ctx.longitude);
            }
        }
        Some(acc)
    };

    let lo_acc = eval_rule(ctx.lo_rule.0, ctx.lo_rule.1, false)?;
    let mut hi_acc = eval_rule(ctx.hi_rule.0, ctx.hi_rule.1, true)?;

    // Endpoints + critical points of the waterline curve u -> S(u, v*(u))
    for u_end in [u0, u1] {
        if let Some(v_star) = solve_root_1d(v0, v1, ctx.round_eps, &|v| {
            let [p, _, sv] = patch.eval_derivs(u_end, v)?;
            Some((p[2] - ctx.z_wl, sv[2]))
        }) {
            if let Some([p, _, _]) = patch.eval_derivs(u_end, v_star) {
                hi_acc.record_waterline_point(p, ctx.longitude);
            }
        }
    }
    record_1d_extrema(
        u0,
        u1,
        &|u| {
            let v_star = solve_root_1d(v0, v1, ctx.round_eps, &|v| {
                let [p, _, sv] = patch.eval_derivs(u, v)?;
                Some((p[2] - ctx.z_wl, sv[2]))
            })?;
            let [p, su, sv] = patch.eval_derivs(u, v_star)?;
            if sv[2].abs() <= 1e-15 {
                return None;
            }
            let dv_du = -su[2] / sv[2];
            let dp_du = [su[0] + sv[0] * dv_du, su[1] + sv[1] * dv_du, 0.0];
            Some((p, dp_du))
        },
        ctx.longitude,
        &mut hi_acc,
    );

    Some((lo_acc, hi_acc))
}

/// Integrate a clipped patch where `u*(v) in [u0, u1]` solves `z(u*(v), v) = z_wl`
/// across all `v in (v0, v1)`.
fn integrate_u_clipped(
    patch: &BezierPatch,
    ctx: ClipCtx<'_>,
    zu_sign: f64,
    below_at_u0: bool,
) -> Option<(Accumulator, Accumulator)> {
    let u0 = patch.u0;
    let u1 = patch.u1;
    let v0 = patch.v0;
    let v1 = patch.v1;
    let hv = 0.5 * (v1 - v0);
    let mv = 0.5 * (v0 + v1);

    let eval_rule = |nodes: &[f64], weights: &[f64], compute_wp: bool| -> Option<Accumulator> {
        let mut acc = Accumulator::new();
        for (&xv, &wv) in nodes.iter().zip(weights) {
            let v = mv + hv * xv;
            let u_star = solve_root_1d(u0, u1, ctx.round_eps, &|u| {
                let [p, su, _] = patch.eval_derivs(u, v)?;
                Some((p[2] - ctx.z_wl, su[2]))
            })?;
            let (ua, ub) = if below_at_u0 {
                (u0, u_star)
            } else {
                (u_star, u1)
            };
            let hu = 0.5 * (ub - ua);
            let mu = 0.5 * (ua + ub);
            if hu > 0.0 {
                let jac = hu * hv;
                let mut inner_area = 0.0;
                let mut inner_vol = 0.0;
                let mut inner_mom = [0.0; 3];
                for (&xu, &wu) in nodes.iter().zip(weights) {
                    let u = mu + hu * xu;
                    let [p, su, sv] = patch.eval_derivs(u, v)?;
                    let n = cross(su, sv);
                    let q = [p[0], p[1], p[2] - ctx.z_wl];
                    let q_dot_n = ctx.sign * dot(q, n);
                    inner_area += wu * norm(n);
                    inner_vol += wu * q_dot_n;
                    inner_mom[0] += wu * q_dot_n * p[0];
                    inner_mom[1] += wu * q_dot_n * p[1];
                    inner_mom[2] += wu * q_dot_n * q[2];
                }
                acc.wetted_area += wv * jac * inner_area;
                acc.signed_volume += wv * (jac / 3.0) * inner_vol;
                for (dst, &val) in acc.volume_moment_shifted.iter_mut().zip(&inner_mom) {
                    *dst += wv * (jac / 4.0) * val;
                }
            }

            if compute_wp {
                let [p, su, sv] = patch.eval_derivs(u_star, v)?;
                if su[2].abs() <= 1e-15 {
                    return None;
                }
                let du_dv = -sv[2] / su[2];
                let dp_dv = [sv[0] + su[0] * du_dv, sv[1] + su[1] * du_dv, 0.0];
                let ori = if (-ctx.sign * zu_sign) > 0.0 {
                    1.0
                } else {
                    -1.0
                };
                let ww = wv * hv * ori;
                acc.wp_area_signed += ww * 0.5 * (p[0] * dp_dv[1] - p[1] * dp_dv[0]);
                acc.wp_mx += ww * 0.5 * p[0] * p[0] * dp_dv[1];
                acc.wp_my -= ww * 0.5 * p[1] * p[1] * dp_dv[0];
                acc.record_waterline_point(p, ctx.longitude);
            }
        }
        Some(acc)
    };

    let lo_acc = eval_rule(ctx.lo_rule.0, ctx.lo_rule.1, false)?;
    let mut hi_acc = eval_rule(ctx.hi_rule.0, ctx.hi_rule.1, true)?;

    for v_end in [v0, v1] {
        if let Some(u_star) = solve_root_1d(u0, u1, ctx.round_eps, &|u| {
            let [p, su, _] = patch.eval_derivs(u, v_end)?;
            Some((p[2] - ctx.z_wl, su[2]))
        }) {
            if let Some([p, _, _]) = patch.eval_derivs(u_star, v_end) {
                hi_acc.record_waterline_point(p, ctx.longitude);
            }
        }
    }
    record_1d_extrema(
        v0,
        v1,
        &|v| {
            let u_star = solve_root_1d(u0, u1, ctx.round_eps, &|u| {
                let [p, su, _] = patch.eval_derivs(u, v)?;
                Some((p[2] - ctx.z_wl, su[2]))
            })?;
            let [p, su, sv] = patch.eval_derivs(u_star, v)?;
            if su[2].abs() <= 1e-15 {
                return None;
            }
            let du_dv = -sv[2] / su[2];
            let dp_dv = [sv[0] + su[0] * du_dv, sv[1] + su[1] * du_dv, 0.0];
            Some((p, dp_dv))
        },
        ctx.longitude,
        &mut hi_acc,
    );

    Some((lo_acc, hi_acc))
}

fn integrate_clipped_patch(
    patch: &BezierPatch,
    ctx: ClipCtx<'_>,
    depth: usize,
) -> Option<Accumulator> {
    // `patch` CVs are already shifted so `z' = z - z_wl` and `ctx.z_wl == 0.0`.
    let (z_min, z_max) = patch.z_bounds();
    let round_eps = ctx.round_eps;
    let edge_tol = round_eps.max(1e-12 * (z_max - z_min));

    if z_min >= -round_eps {
        return Some(Accumulator::new());
    }

    if z_max <= round_eps {
        let mut acc = integrate_full_subpatch(
            patch,
            patch.u0,
            patch.u1,
            patch.v0,
            patch.v1,
            ctx.sign,
            0.0,
            ctx.lo_rule,
            ctx.hi_rule,
            0,
            !ctx.bilinear,
        )?;
        // Check if any boundary curve of this submerged patch lies identically on z' = 0.
        let (j0_lo, j0_hi) = patch.z_edge_u_bounds(0);
        if j0_lo.abs() <= edge_tol && j0_hi.abs() <= edge_tol {
            integrate_boundary_waterline_u(patch, patch.v0, ctx.sign, ctx.longitude, &mut acc)?;
        }
        let (j1_lo, j1_hi) = patch.z_edge_u_bounds(patch.order_v - 1);
        if j1_lo.abs() <= edge_tol && j1_hi.abs() <= edge_tol {
            integrate_boundary_waterline_u(patch, patch.v1, ctx.sign, ctx.longitude, &mut acc)?;
        }
        let (i0_lo, i0_hi) = patch.z_edge_v_bounds(0);
        if i0_lo.abs() <= edge_tol && i0_hi.abs() <= edge_tol {
            integrate_boundary_waterline_v(patch, patch.u0, ctx.sign, ctx.longitude, &mut acc)?;
        }
        let (i1_lo, i1_hi) = patch.z_edge_v_bounds(patch.order_u - 1);
        if i1_lo.abs() <= edge_tol && i1_hi.abs() <= edge_tol {
            integrate_boundary_waterline_v(patch, patch.u1, ctx.sign, ctx.longitude, &mut acc)?;
        }
        return Some(acc);
    }

    let zv_mono = check_v_monotonic_exact(patch);
    let zu_mono = check_u_monotonic_exact(patch);

    // Check Case A: v*(u) spans [u0, u1] monotonically.
    let (v0_lo, v0_hi) = patch.z_edge_u_bounds(0);
    let (v1_lo, v1_hi) = patch.z_edge_u_bounds(patch.order_v - 1);
    if let (Some(s0), Some(s1), Some(zv_sign)) = (
        edge_strictly_side(v0_lo, v0_hi, ctx.z_wl, round_eps),
        edge_strictly_side(v1_lo, v1_hi, ctx.z_wl, round_eps),
        zv_mono,
    ) {
        if s0 != s1 {
            if let Some((lo_acc, mut hi_acc)) = integrate_v_clipped(patch, ctx, zv_sign, !s0) {
                let area_diff = (hi_acc.wetted_area - lo_acc.wetted_area).abs();
                let vol_diff = (hi_acc.signed_volume - lo_acc.signed_volume).abs();
                if depth < MAX_CLIP_DEPTH
                    && (area_diff > SUBDIV_REL_TOL * hi_acc.wetted_area.abs().max(1.0)
                        || vol_diff > SUBDIV_REL_TOL * hi_acc.signed_volume.abs().max(1.0))
                {
                    return subdivide_2x2(patch, ctx, depth);
                }
                hi_acc.wetted_area_err = area_diff.max(hi_acc.wetted_area.abs() * 1e-14);
                hi_acc.volume_err = vol_diff.max(hi_acc.signed_volume.abs() * 1e-14);
                return Some(hi_acc);
            }
        }
    }

    // Check Case B: u*(v) spans [v0, v1] monotonically.
    let (u0_lo, u0_hi) = patch.z_edge_v_bounds(0);
    let (u1_lo, u1_hi) = patch.z_edge_v_bounds(patch.order_u - 1);
    if let (Some(s0), Some(s1), Some(zu_sign)) = (
        edge_strictly_side(u0_lo, u0_hi, ctx.z_wl, round_eps),
        edge_strictly_side(u1_lo, u1_hi, ctx.z_wl, round_eps),
        zu_mono,
    ) {
        if s0 != s1 {
            if let Some((lo_acc, mut hi_acc)) = integrate_u_clipped(patch, ctx, zu_sign, !s0) {
                let area_diff = (hi_acc.wetted_area - lo_acc.wetted_area).abs();
                let vol_diff = (hi_acc.signed_volume - lo_acc.signed_volume).abs();
                if depth < MAX_CLIP_DEPTH
                    && (area_diff > SUBDIV_REL_TOL * hi_acc.wetted_area.abs().max(1.0)
                        || vol_diff > SUBDIV_REL_TOL * hi_acc.signed_volume.abs().max(1.0))
                {
                    return subdivide_2x2(patch, ctx, depth);
                }
                hi_acc.wetted_area_err = area_diff.max(hi_acc.wetted_area.abs() * 1e-14);
                hi_acc.volume_err = vol_diff.max(hi_acc.signed_volume.abs() * 1e-14);
                return Some(hi_acc);
            }
        }
    }

    // Check Case C: monotonic corner crossing -> exact split along u at boundary root.
    if depth < MAX_CLIP_DEPTH && zu_mono.is_some() && zv_mono.is_some() {
        for v_edge in [patch.v0, patch.v1] {
            let [p_a, _, _] = patch.eval_derivs(patch.u0, v_edge)?;
            let [p_b, _, _] = patch.eval_derivs(patch.u1, v_edge)?;
            let fa = p_a[2] - ctx.z_wl;
            let fb = p_b[2] - ctx.z_wl;
            if (fa < -round_eps && fb > round_eps) || (fa > round_eps && fb < -round_eps) {
                if let Some(u_split) = solve_root_1d(patch.u0, patch.u1, round_eps, &|u| {
                    let [p, su, _] = patch.eval_derivs(u, v_edge)?;
                    Some((p[2] - ctx.z_wl, su[2]))
                }) {
                    let u_eps = 1e-7 * (patch.u1 - patch.u0);
                    if u_split > patch.u0 + u_eps && u_split < patch.u1 - u_eps {
                        let (left, right) = patch.split_u(u_split);
                        let mut total = integrate_clipped_patch(&left, ctx, depth + 1)?;
                        let r_acc = integrate_clipped_patch(&right, ctx, depth + 1)?;
                        total.add_assign(&r_acc);
                        return Some(total);
                    }
                }
            }
        }
    }

    if depth >= MAX_CLIP_DEPTH {
        // Fail closed when a patch cannot be resolved cleanly within MAX_CLIP_DEPTH
        // rather than substituting a midpoint classification as an exact result.
        return None;
    }

    subdivide_2x2(patch, ctx, depth)
}

fn subdivide_2x2(patch: &BezierPatch, ctx: ClipCtx<'_>, depth: usize) -> Option<Accumulator> {
    let u_mid = 0.5 * (patch.u0 + patch.u1);
    let v_mid = 0.5 * (patch.v0 + patch.v1);
    let (u_left, u_right) = patch.split_u(u_mid);
    let (ll, lh) = u_left.split_v(v_mid);
    let (rl, rh) = u_right.split_v(v_mid);
    let mut total = Accumulator::new();
    for sub in [&ll, &lh, &rl, &rh] {
        let acc = integrate_clipped_patch(sub, ctx, depth + 1)?;
        total.add_assign(&acc);
    }
    Some(total)
}

fn integrate_hull_surface(
    srf: &SurfaceRecord,
    orientation_reversed: bool,
    options: HydrostaticOptions,
) -> Result<Accumulator, HydrostaticsError> {
    validate_surface(srf)?;
    let cv_dim = if srf.rational { 4 } else { 3 };
    let mut max_abs_z = options.waterline_elevation.abs();
    for c in srf.cvs.chunks_exact(cv_dim) {
        let z = if srf.rational { c[2] / c[3] } else { c[2] };
        max_abs_z = max_abs_z.max(z.abs());
    }
    let round_eps = (16.0 * f64::EPSILON * max_abs_z.max(1.0)).max(1e-14);
    let patches = srf_to_bezier_patches(srf, options.waterline_elevation)
        .ok_or(HydrostaticsError::EvaluationFailed)?;
    let sign = if orientation_reversed { -1.0 } else { 1.0 };
    let bilinear = srf.order[0] <= 2 && srf.order[1] <= 2 && !srf.rational;
    let (lo_n, hi_n) = if bilinear {
        (BILINEAR_LOW_ORDER, BILINEAR_HIGH_ORDER)
    } else {
        (CURVED_LOW_ORDER, CURVED_HIGH_ORDER)
    };
    let (lo_nodes, lo_weights) = gauss_legendre(lo_n);
    let (hi_nodes, hi_weights) = gauss_legendre(hi_n);

    let ctx = ClipCtx {
        sign,
        z_wl: 0.0,
        round_eps,
        longitude: options.longitude,
        lo_rule: (&lo_nodes, &lo_weights),
        hi_rule: (&hi_nodes, &hi_weights),
        bilinear,
    };
    let trans_idx = options.longitude.trans_index();
    let mut total = Accumulator::new();
    for patch in &patches {
        if options.symmetric {
            let (t_min, t_max) = patch.trans_bounds(trans_idx);
            // Skip centerline faces lying identically on the symmetry plane (`t = 0`).
            if t_min.abs() <= 1e-12 && t_max.abs() <= 1e-12 {
                continue;
            }
        }
        let acc =
            integrate_clipped_patch(patch, ctx, 0).ok_or(HydrostaticsError::EvaluationFailed)?;
        total.add_assign(&acc);
    }
    if !total.all_finite() {
        return Err(HydrostaticsError::EvaluationFailed);
    }
    Ok(total)
}

/// Compute exact hydrostatic properties of a hull defined by oriented NURBS surfaces
/// below the horizontal plane `z = options.waterline_elevation`.
pub fn compute_hydrostatics(
    surfaces: &[NurbsSurfaceInput],
    options: HydrostaticOptions,
) -> Result<HydrostaticResult, HydrostaticsError> {
    if surfaces.is_empty() {
        return Err(HydrostaticsError::EmptyInput);
    }
    if surfaces.len() > MAX_HULL_SURFACES {
        return Err(HydrostaticsError::TooManySurfaces);
    }
    if !options.waterline_elevation.is_finite() {
        return Err(HydrostaticsError::NonFiniteOption);
    }

    let mut total = Accumulator::new();
    for s in surfaces {
        let rec = SurfaceRecord {
            rational: s.rational,
            order: s.order,
            count: s.count,
            knots: s.knots.clone(),
            cvs: s.cvs.clone(),
        };
        let acc = integrate_hull_surface(&rec, s.orientation_reversed, options)?;
        total.add_assign(&acc);
    }

    finalize_result(total, options)
}

/// Compute exact hydrostatic properties from encoded openNURBS `ON_NurbsSurface` records.
///
/// Returns `Ok(None)` if any record is not recognised by `nurbs_record::read_surface`.
pub fn compute_hydrostatics_from_records(
    records: &[(&[u8], bool)],
    options: HydrostaticOptions,
) -> Result<Option<HydrostaticResult>, HydrostaticsError> {
    if records.is_empty() {
        return Err(HydrostaticsError::EmptyInput);
    }
    if records.len() > MAX_HULL_SURFACES {
        return Err(HydrostaticsError::TooManySurfaces);
    }
    if !options.waterline_elevation.is_finite() {
        return Err(HydrostaticsError::NonFiniteOption);
    }

    let mut total = Accumulator::new();
    for &(bytes, reversed) in records {
        let Some(rec) = read_surface(bytes) else {
            return Ok(None);
        };
        let acc = integrate_hull_surface(&rec, reversed, options)?;
        total.add_assign(&acc);
    }

    finalize_result(total, options).map(Some)
}

fn finalize_result(
    total: Accumulator,
    options: HydrostaticOptions,
) -> Result<HydrostaticResult, HydrostaticsError> {
    let z_wl = options.waterline_elevation;
    let sym_factor = if options.symmetric { 2.0 } else { 1.0 };

    let raw_disp = total.signed_volume.abs();
    let displacement = raw_disp * sym_factor;
    let center_of_buoyancy = if raw_disp > 1e-15 {
        let mut bx = total.volume_moment_shifted[0] / total.signed_volume;
        let mut by = total.volume_moment_shifted[1] / total.signed_volume;
        let bz = z_wl + total.volume_moment_shifted[2] / total.signed_volume;
        if options.symmetric {
            match options.longitude {
                LongitudeAxis::X => by = 0.0,
                LongitudeAxis::Y => bx = 0.0,
            }
        }
        Some([bx, by, bz])
    } else {
        None
    };

    let wetted_surface_area = total.wetted_area * sym_factor;

    let raw_wp = total.wp_area_signed.abs();
    let waterplane_area = raw_wp * sym_factor;
    let center_of_flotation = if raw_wp > 1e-15 {
        let mut fx = total.wp_mx / total.wp_area_signed;
        let mut fy = total.wp_my / total.wp_area_signed;
        if options.symmetric {
            match options.longitude {
                LongitudeAxis::X => fy = 0.0,
                LongitudeAxis::Y => fx = 0.0,
            }
        }
        Some([fx, fy, z_wl])
    } else {
        None
    };

    let (waterline_length, waterline_beam) = if total.has_waterline {
        let len = (total.long_max - total.long_min).max(0.0);
        let beam = if options.symmetric {
            let t_lo = total.trans_min.min(-total.trans_max);
            let t_hi = total.trans_max.max(-total.trans_min);
            (t_hi - t_lo).max(0.0)
        } else {
            (total.trans_max - total.trans_min).max(0.0)
        };
        (len, beam)
    } else {
        (0.0, 0.0)
    };

    let res = HydrostaticResult {
        waterline_elevation: z_wl,
        symmetric: options.symmetric,
        longitude: options.longitude,
        displacement,
        center_of_buoyancy,
        wetted_surface_area,
        waterplane_area,
        center_of_flotation,
        waterline_length,
        waterline_beam,
        area_error_bound: total.wetted_area_err * sym_factor,
        volume_error_bound: total.volume_err * sym_factor,
    };

    if !res.all_finite() {
        return Err(HydrostaticsError::EvaluationFailed);
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;
    use crate::surface_mass::integrate_surface;
    use std::f64::consts::{FRAC_1_SQRT_2, PI};

    fn bilinear_quad(p00: P3, p10: P3, p01: P3, p11: P3) -> NurbsSurfaceInput {
        let mut cvs = Vec::with_capacity(12);
        cvs.extend_from_slice(&p00);
        cvs.extend_from_slice(&p01);
        cvs.extend_from_slice(&p10);
        cvs.extend_from_slice(&p11);
        NurbsSurfaceInput {
            rational: false,
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
            cvs,
            orientation_reversed: false,
        }
    }

    fn box_hull(
        x0: f64,
        x1: f64,
        y0: f64,
        y1: f64,
        z0: f64,
        z1: f64,
        include_y0: bool,
    ) -> Vec<NurbsSurfaceInput> {
        let mut faces = vec![
            // bottom z = z0 (outward -Z)
            bilinear_quad([x0, y0, z0], [x0, y1, z0], [x1, y0, z0], [x1, y1, z0]),
            // top z = z1 (outward +Z)
            bilinear_quad([x0, y0, z1], [x1, y0, z1], [x0, y1, z1], [x1, y1, z1]),
            // y = y1 (outward +Y)
            bilinear_quad([x0, y1, z0], [x0, y1, z1], [x1, y1, z0], [x1, y1, z1]),
            // x = x0 (outward -X)
            bilinear_quad([x0, y0, z0], [x0, y0, z1], [x0, y1, z0], [x0, y1, z1]),
            // x = x1 (outward +X)
            bilinear_quad([x1, y0, z0], [x1, y1, z0], [x1, y0, z1], [x1, y1, z1]),
        ];
        if include_y0 {
            // y = y0 (outward -Y)
            faces.push(bilinear_quad(
                [x0, y0, z0],
                [x1, y0, z0],
                [x0, y0, z1],
                [x1, y0, z1],
            ));
        }
        faces
    }

    fn rational_sphere(origin: P3, r: f64) -> NurbsSurfaceInput {
        let s = FRAC_1_SQRT_2;
        let circle: [(f64, f64, f64); 9] = [
            (1.0, 0.0, 1.0),
            (1.0, 1.0, s),
            (0.0, 1.0, 1.0),
            (-1.0, 1.0, s),
            (-1.0, 0.0, 1.0),
            (-1.0, -1.0, s),
            (0.0, -1.0, 1.0),
            (1.0, -1.0, s),
            (1.0, 0.0, 1.0),
        ];
        let meridian: [(f64, f64, f64); 5] = [
            (0.0, -1.0, 1.0),
            (1.0, -1.0, s),
            (1.0, 0.0, 1.0),
            (1.0, 1.0, s),
            (0.0, 1.0, 1.0),
        ];
        let mut cvs = Vec::with_capacity(9 * 5 * 4);
        for &(cx, cy, wu) in &circle {
            for &(mr, mz, wv) in &meridian {
                let w = wu * wv;
                let x = origin[0] + r * mr * cx;
                let y = origin[1] + r * mr * cy;
                let z = origin[2] + r * mz;
                cvs.extend_from_slice(&[x * w, y * w, z * w, w]);
            }
        }
        NurbsSurfaceInput {
            rational: true,
            order: [3, 3],
            count: [9, 5],
            knots: [
                vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
                vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
            ],
            cvs,
            orientation_reversed: false,
        }
    }

    #[test]
    fn bezier_decomposition_matches_surface_mass_and_direct_eval() {
        // Multi-span cubic B-spline with non-uniform interior knots
        let mut cvs = Vec::new();
        for i in 0..5 {
            for j in 0..4 {
                cvs.extend_from_slice(&[
                    i as f64 * 1.5,
                    j as f64 * 2.0,
                    ((i as f64) * 0.7).dsin() + ((j as f64) * 0.9).dcos(),
                ]);
            }
        }
        let srf = SurfaceRecord {
            rational: false,
            order: [4, 3],
            count: [5, 4],
            knots: [
                vec![0.0, 0.0, 0.0, 0.35, 1.0, 1.0, 1.0],
                vec![0.0, 0.0, 0.4, 1.0, 1.0],
            ],
            cvs: cvs.clone(),
        };
        let patches = srf_to_bezier_patches(&srf, 0.0).unwrap();
        assert_eq!(patches.len(), 4);
        let mass = integrate_surface(&srf, false).unwrap();
        let hydro = compute_hydrostatics(
            &[NurbsSurfaceInput {
                rational: false,
                order: srf.order,
                count: srf.count,
                knots: srf.knots,
                cvs,
                orientation_reversed: false,
            }],
            HydrostaticOptions {
                waterline_elevation: 100.0,
                symmetric: false,
                longitude: LongitudeAxis::X,
            },
        )
        .unwrap();
        assert!((hydro.wetted_surface_area - mass.area).abs() < 1e-11);
    }

    #[test]
    fn box_10x4x2_at_waterline_z1_matches_exact_values() {
        let faces = box_hull(0.0, 10.0, 0.0, 4.0, 0.0, 2.0, true);
        let res = compute_hydrostatics(
            &faces,
            HydrostaticOptions {
                waterline_elevation: 1.0,
                symmetric: false,
                longitude: LongitudeAxis::X,
            },
        )
        .unwrap();

        assert!((res.displacement - 40.0).abs() < 1e-12);
        assert!((res.wetted_surface_area - 68.0).abs() < 1e-12);
        assert!((res.waterplane_area - 40.0).abs() < 1e-12);
        assert!((res.waterline_length - 10.0).abs() < 1e-12);
        assert!((res.waterline_beam - 4.0).abs() < 1e-12);

        let cob = res.center_of_buoyancy.unwrap();
        assert!((cob[0] - 5.0).abs() < 1e-12);
        assert!((cob[1] - 2.0).abs() < 1e-12);
        assert!((cob[2] - 0.5).abs() < 1e-12);

        let cof = res.center_of_flotation.unwrap();
        assert!((cof[0] - 5.0).abs() < 1e-12);
        assert!((cof[1] - 2.0).abs() < 1e-12);
        assert!((cof[2] - 1.0).abs() < 1e-12);
    }

    #[test]
    fn half_box_symmetric_doubles_displacement_areas_and_beam() {
        let half_open = box_hull(0.0, 10.0, 0.0, 2.0, 0.0, 2.0, false);
        let res = compute_hydrostatics(
            &half_open,
            HydrostaticOptions {
                waterline_elevation: 1.0,
                symmetric: true,
                longitude: LongitudeAxis::X,
            },
        )
        .unwrap();

        assert!((res.displacement - 40.0).abs() < 1e-12);
        assert!((res.wetted_surface_area - 68.0).abs() < 1e-12);
        assert!((res.waterplane_area - 40.0).abs() < 1e-12);
        assert!((res.waterline_length - 10.0).abs() < 1e-12);
        assert!((res.waterline_beam - 4.0).abs() < 1e-12);

        let cob = res.center_of_buoyancy.unwrap();
        assert!((cob[0] - 5.0).abs() < 1e-12);
        assert!(cob[1].abs() < 1e-12);
        assert!((cob[2] - 0.5).abs() < 1e-12);

        let cof = res.center_of_flotation.unwrap();
        assert!((cof[0] - 5.0).abs() < 1e-12);
        assert!(cof[1].abs() < 1e-12);
        assert!((cof[2] - 1.0).abs() < 1e-12);

        // Also verify closed half-box (with y=0 wall) skips centerline face cleanly
        let half_closed = box_hull(0.0, 10.0, 0.0, 2.0, 0.0, 2.0, true);
        let res_closed = compute_hydrostatics(
            &half_closed,
            HydrostaticOptions {
                waterline_elevation: 1.0,
                symmetric: true,
                longitude: LongitudeAxis::X,
            },
        )
        .unwrap();
        assert!((res_closed.wetted_surface_area - 68.0).abs() < 1e-12);
        assert!((res_closed.displacement - 40.0).abs() < 1e-12);
    }

    #[test]
    fn rational_sphere_half_submerged_within_1e_9() {
        let sphere = rational_sphere([0.0, 0.0, 0.0], 1.0);
        let res = compute_hydrostatics(
            &[sphere],
            HydrostaticOptions {
                waterline_elevation: 0.0,
                symmetric: false,
                longitude: LongitudeAxis::X,
            },
        )
        .unwrap();

        let exact_disp = 2.0 * PI / 3.0;
        let exact_wetted = 2.0 * PI;
        let exact_wp = PI;
        assert!((res.displacement - exact_disp).abs() <= 1e-9);
        assert!((res.wetted_surface_area - exact_wetted).abs() <= 1e-9);
        assert!((res.waterplane_area - exact_wp).abs() <= 1e-9);
        assert!((res.waterline_length - 2.0).abs() <= 1e-9);
        assert!((res.waterline_beam - 2.0).abs() <= 1e-9);

        let cob = res.center_of_buoyancy.unwrap();
        assert!(cob[0].abs() <= 1e-9);
        assert!(cob[1].abs() <= 1e-9);
        assert!((cob[2] - (-3.0 / 8.0)).abs() <= 1e-9);

        let cof = res.center_of_flotation.unwrap();
        assert!(cof[0].abs() <= 1e-9);
        assert!(cof[1].abs() <= 1e-9);
        assert!(cof[2].abs() <= 1e-9);
    }

    #[test]
    fn rational_sphere_arbitrary_waterlines_match_spherical_cap_formulas() {
        let sphere = rational_sphere([0.0, 0.0, 0.0], 1.0);
        for z_wl in [-0.35, 0.5] {
            let h = 1.0 + z_wl;
            let exact_disp = PI * h * h * (3.0 - h) / 3.0;
            let exact_wetted = 2.0 * PI * h;
            let exact_wp = PI * (1.0 - z_wl * z_wl);
            let exact_diam = 2.0 * (1.0 - z_wl * z_wl).sqrt();

            let res = compute_hydrostatics(
                std::slice::from_ref(&sphere),
                HydrostaticOptions {
                    waterline_elevation: z_wl,
                    symmetric: false,
                    longitude: LongitudeAxis::Y,
                },
            )
            .unwrap();

            assert!(
                (res.displacement - exact_disp).abs() <= 1e-9,
                "z_wl={z_wl}: got {} want {exact_disp}",
                res.displacement
            );
            assert!(
                (res.wetted_surface_area - exact_wetted).abs() <= 1e-9,
                "z_wl={z_wl}: got {} want {exact_wetted}",
                res.wetted_surface_area
            );
            assert!(
                (res.waterplane_area - exact_wp).abs() <= 1e-9,
                "z_wl={z_wl}: got {} want {exact_wp}",
                res.waterplane_area
            );
            assert!((res.waterline_length - exact_diam).abs() <= 1e-9);
            assert!((res.waterline_beam - exact_diam).abs() <= 1e-9);
        }
    }

    #[test]
    fn tilted_planar_face_diagonal_crossing_splits_accurately() {
        // Right triangular prism / tilted box slice: z(u, v) = u + v on [0, 1] x [0, 1]
        let face = bilinear_quad(
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 1.0],
            [1.0, 0.0, 1.0],
            [1.0, 1.0, 2.0],
        );
        // Below z = 0.5 is triangle (0,0)-(0.5,0)-(0,0.5) in (u,v):
        // Parametric area = 0.5 * 0.5 * 0.5 = 0.125; Jacobian |Su x Sv| = |(1,0,1) x (0,1,1)| = |(-1,-1,1)| = sqrt(3).
        let res = compute_hydrostatics(
            &[face],
            HydrostaticOptions {
                waterline_elevation: 0.5,
                symmetric: false,
                longitude: LongitudeAxis::X,
            },
        )
        .unwrap();
        let expected_area = 0.125 * 3.0_f64.sqrt();
        assert!(
            (res.wetted_surface_area - expected_area).abs() < 1e-11,
            "got {}, expected {expected_area}",
            res.wetted_surface_area
        );
    }

    #[test]
    fn rejects_empty_nonfinite_and_invalid_inputs() {
        assert_eq!(
            compute_hydrostatics(&[], HydrostaticOptions::default()),
            Err(HydrostaticsError::EmptyInput)
        );
        let sphere = rational_sphere([0.0, 0.0, 0.0], 1.0);
        assert_eq!(
            compute_hydrostatics(
                std::slice::from_ref(&sphere),
                HydrostaticOptions {
                    waterline_elevation: f64::NAN,
                    ..HydrostaticOptions::default()
                },
            ),
            Err(HydrostaticsError::NonFiniteOption)
        );
        let mut bad_weight = sphere;
        bad_weight.cvs[3] = 0.0;
        assert_eq!(
            compute_hydrostatics(&[bad_weight], HydrostaticOptions::default()),
            Err(HydrostaticsError::NonPositiveWeight)
        );
    }
}
