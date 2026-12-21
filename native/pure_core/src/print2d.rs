//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure 2-D vector output computation for Print/PDF/SVG/AI/DXF/CDR:
//! piecewise-Bezier span extraction, exact degree elevation for non-rational
//! curves of degree <= 3, named Hermite approximation for rational/high-degree
//! curves split until within `PAGE_TOL_MM`, parallel view projection, object
//! visibility/width/colour resolution, and page layout (paper sizes, units,
//! extents, scale, margins).
//!
//! Accuracy contract:
//! - Non-rational curves of degree <= 3 (lines, polylines, quadratic/cubic
//!   NURBS) are converted EXACTLY: degree elevation is exact.
//! - Rational curves (circles, arcs, ellipses, conics) and curves of degree > 3
//!   cannot be represented as a single exact cubic Bezier. Each span is fitted
//!   with an explicit Hermite cubic approximation (`approx_fit_rational_span`)
//!   that matches end points and end tangents exactly, and is subdivided at
//!   midpoint until the worst sampled deviation is within tolerance
//!   (`PAGE_TOL_MM` = 0.001 mm on paper).
//! - Parallel projection is affine, so projecting Bezier control points adds
//!   zero geometric error.
#[cfg(test)]
use crate::detmath::DetMath;

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

/// Paper tolerance in millimetres (one micron on paper).
pub const PAGE_TOL_MM: f64 = 0.001;

/// Maximum recursive subdivision depth for `approx_fit_rational_span`.
const MAX_APPROX_DEPTH: u32 = 18;

/// Conservative safety caps for C ABI inputs/outputs.
const MAX_POINTS: usize = 4_000_000;
const MAX_CURVES: usize = 1_000_000;
const MAX_OBJECTS: usize = 1_000_000;
const MAX_CUBICS: usize = 4_000_000;
const MAX_NAME_BYTES: usize = 128;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_PERSPECTIVE: i32 = 2;
pub const ERR_UNKNOWN_PAPER_SIZE: i32 = 3;
pub const ERR_INVALID_CUSTOM_SIZE: i32 = 4;
pub const ERR_INVALID: i32 = -1;

pub const COLOR_MODE_PRINT: u32 = 0;
pub const COLOR_MODE_DISPLAY: u32 = 1;
pub const COLOR_MODE_BLACK_WHITE: u32 = 2;

pub const PAPER_UNIT_MM: u8 = 0;
pub const PAPER_UNIT_CM: u8 = 1;
pub const PAPER_UNIT_IN: u8 = 2;

/// A 3-D point `[x, y, z]`.
pub type Vec3 = [f64; 3];
/// A 4-D point `[x, y, z, w]` (either Euclidean+weight or homogeneous).
pub type Vec4 = [f64; 4];
/// A 3-D cubic Bezier `[p0, p1, p2, p3]`.
pub type Cubic3 = [Vec3; 4];
/// A 2-D cubic Bezier `[p0, p1, p2, p3]`.
pub type Cubic2 = [[f64; 2]; 4];

// ---------------------------------------------------------------------------
// Paper sizes, units, and object style resolution
// ---------------------------------------------------------------------------

/// Resolve a standard paper size name in millimetres `(short_or_w, long_or_h)`.
fn standard_paper_mm(name: &str) -> Option<(f64, f64)> {
    match name {
        "Letter" => Some((215.9, 279.4)),
        "Legal" => Some((215.9, 355.6)),
        "Tabloid" => Some((279.4, 431.8)),
        "A4" => Some((210.0, 297.0)),
        "A3" => Some((297.0, 420.0)),
        "A2" => Some((420.0, 594.0)),
        "A1" => Some((594.0, 841.0)),
        "A0" => Some((841.0, 1189.0)),
        _ => None,
    }
}

/// Resolve `(width_mm, height_mm)` for a paper size specification (excluding
/// `"Drawing"`). Matches `print2d.page_size`.
pub fn resolve_page_size(
    size_name: &str,
    landscape: bool,
    custom_w_mm: f64,
    custom_h_mm: f64,
) -> Result<(f64, f64), i32> {
    if size_name == "Custom" {
        if !(custom_w_mm.is_finite()
            && custom_h_mm.is_finite()
            && custom_w_mm > 0.0
            && custom_h_mm > 0.0)
        {
            return Err(ERR_INVALID_CUSTOM_SIZE);
        }
        return Ok((custom_w_mm, custom_h_mm));
    }
    let Some((w, h)) = standard_paper_mm(size_name) else {
        return Err(ERR_UNKNOWN_PAPER_SIZE);
    };
    if landscape {
        Ok((w.max(h), w.min(h)))
    } else {
        Ok((w.min(h), w.max(h)))
    }
}

/// Millimetres per model unit (matches `print2d.UNIT_MM`, defaulting to 1.0).
pub fn unit_mm(unit_name: &str) -> f64 {
    match unit_name {
        "Millimeters" => 1.0,
        "Centimeters" => 10.0,
        "Meters" => 1000.0,
        "Inches" => 25.4,
        "Feet" => 304.8,
        "Microns" => 0.001,
        "Kilometers" => 1.0e6,
        "Yards" => 914.4,
        _ => 1.0,
    }
}

/// Paper unit code (`PAPER_UNIT_MM`, `PAPER_UNIT_CM`, or `PAPER_UNIT_IN`) for a
/// document unit-system name. Matches `print2d.paper_unit`.
pub fn paper_unit_code(unit_name: &str) -> u8 {
    match unit_name {
        "Millimeters" => PAPER_UNIT_MM,
        "Centimeters" => PAPER_UNIT_CM,
        "Inches" | "Microinches" | "Mils" | "Feet" | "Yards" | "Miles" | "PrinterPoints"
        | "PrinterPicas" => PAPER_UNIT_IN,
        _ => PAPER_UNIT_MM,
    }
}

/// Resolve print colour RGB in `[0.0, 1.0]` for one object.
#[allow(clippy::too_many_arguments)]
pub fn resolve_rgb(
    color_mode: u32,
    color_source: i32,
    plot_color_source: i32,
    obj_rgb: [u8; 3],
    obj_plot_rgb: [u8; 3],
    layer_rgb: [u8; 3],
    layer_plot_rgb: [u8; 3],
) -> [f64; 3] {
    if color_mode == COLOR_MODE_BLACK_WHITE {
        return [0.0, 0.0, 0.0];
    }
    let col = if color_mode == COLOR_MODE_DISPLAY {
        if color_source == 1 {
            obj_rgb
        } else {
            layer_rgb
        }
    } else {
        // PlotColorSource: 0 layer, 1 object, 2 display
        if plot_color_source == 1 {
            obj_plot_rgb
        } else if plot_color_source == 2 {
            if color_source == 1 {
                obj_rgb
            } else {
                layer_rgb
            }
        } else {
            layer_plot_rgb
        }
    };
    [
        f64::from(col[0]) / 255.0,
        f64::from(col[1]) / 255.0,
        f64::from(col[2]) / 255.0,
    ]
}

/// Resolve print width in mm, or `None` for "No Print" (`w < 0`).
pub fn resolve_width(
    plot_weight_source: i32,
    obj_plot_weight: f64,
    layer_plot_weight: f64,
    default_width_mm: f64,
) -> Option<f64> {
    let w = if plot_weight_source == 1 {
        obj_plot_weight
    } else {
        layer_plot_weight
    };
    if w < 0.0 {
        None
    } else if w > 0.0 {
        Some(w)
    } else {
        Some(default_width_mm)
    }
}

// ---------------------------------------------------------------------------
// Curve-to-cubic conversion (exact for non-rational d <= 3, named approx else)
// ---------------------------------------------------------------------------

#[inline]
fn lerp3(a: Vec3, b: Vec3, t: f64) -> Vec3 {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

#[inline]
fn lerp4(a: Vec4, b: Vec4, t: f64) -> Vec4 {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

/// Exact degree elevation of a non-rational degree 1, 2, or 3 Bezier span to a
/// cubic Bezier. Returns `None` if `degree` is outside `1..=3` or `pts.len() != degree + 1`.
pub fn elevate_nonrational_to_cubic(degree: usize, pts: &[Vec3]) -> Option<Cubic3> {
    if pts.len() != degree + 1 {
        return None;
    }
    match degree {
        3 => Some([pts[0], pts[1], pts[2], pts[3]]),
        2 => {
            let p0 = pts[0];
            let p1 = pts[1];
            let p2 = pts[2];
            Some([p0, lerp3(p0, p1, 2.0 / 3.0), lerp3(p2, p1, 2.0 / 3.0), p2])
        }
        1 => {
            let p0 = pts[0];
            let p1 = pts[1];
            Some([p0, lerp3(p0, p1, 1.0 / 3.0), lerp3(p0, p1, 2.0 / 3.0), p1])
        }
        _ => None,
    }
}

/// Convert Euclidean `(x, y, z, w)` points into homogeneous `(x*w, y*w, z*w, w)`.
fn to_homogeneous(span: &[Vec4]) -> Vec<Vec4> {
    span.iter()
        .map(|&[x, y, z, w]| [x * w, y * w, z * w, w])
        .collect()
}

/// Project homogeneous point `[wx, wy, wz, w]` to Euclidean `[x, y, z]`.
#[inline]
fn to_euclid(q: Vec4) -> Vec3 {
    [q[0] / q[3], q[1] / q[3], q[2] / q[3]]
}

/// De Casteljau split of homogeneous control points `h` at parameter `t`.
/// Returns `(left, right, point)`.
fn casteljau(h: &[Vec4], t: f64) -> (Vec<Vec4>, Vec<Vec4>, Vec4) {
    let n = h.len();
    let mut left = Vec::with_capacity(n);
    let mut right = Vec::with_capacity(n);
    left.push(h[0]);
    right.push(h[n - 1]);
    let mut pts = h.to_vec();
    while pts.len() > 1 {
        let next_len = pts.len() - 1;
        for i in 0..next_len {
            pts[i] = lerp4(pts[i], pts[i + 1], t);
        }
        pts.truncate(next_len);
        left.push(pts[0]);
        right.push(pts[next_len - 1]);
    }
    right.reverse();
    (left, right, pts[0])
}

#[inline]
fn eval_rational(h: &[Vec4], t: f64) -> Vec3 {
    let (_, _, p) = casteljau(h, t);
    to_euclid(p)
}

/// Named approximation: cubic Bezier matching a rational Bezier's end points
/// and end tangents (Hermite interpolation).
fn approx_hermite_cubic(h: &[Vec4]) -> Cubic3 {
    let last = h.len() - 1;
    let n = last as f64;
    let p0 = to_euclid(h[0]);
    let p1 = to_euclid(h[1]);
    let pn = to_euclid(h[last]);
    let pm = to_euclid(h[last - 1]);
    let k0 = n * h[1][3] / h[0][3];
    let k1 = n * h[last - 1][3] / h[last][3];
    let d0 = [
        k0 * (p1[0] - p0[0]),
        k0 * (p1[1] - p0[1]),
        k0 * (p1[2] - p0[2]),
    ];
    let d1 = [
        k1 * (pn[0] - pm[0]),
        k1 * (pn[1] - pm[1]),
        k1 * (pn[2] - pm[2]),
    ];
    [
        p0,
        [
            p0[0] + d0[0] / 3.0,
            p0[1] + d0[1] / 3.0,
            p0[2] + d0[2] / 3.0,
        ],
        [
            pn[0] - d1[0] / 3.0,
            pn[1] - d1[1] / 3.0,
            pn[2] - d1[2] / 3.0,
        ],
        pn,
    ]
}

#[inline]
pub fn cubic3_at(c: &Cubic3, t: f64) -> Vec3 {
    let s = 1.0 - t;
    let s2 = s * s;
    let t2 = t * t;
    let b0 = s2 * s;
    let b1 = 3.0 * s2 * t;
    let b2 = 3.0 * s * t2;
    let b3 = t2 * t;
    [
        b0 * c[0][0] + b1 * c[1][0] + b2 * c[2][0] + b3 * c[3][0],
        b0 * c[0][1] + b1 * c[1][1] + b2 * c[2][1] + b3 * c[3][1],
        b0 * c[0][2] + b1 * c[1][2] + b2 * c[2][2] + b3 * c[3][2],
    ]
}

#[inline]
fn dist3(a: Vec3, b: Vec3) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// Named approximation: recursively split a homogeneous rational (or high-degree)
/// Bezier span at `t = 0.5` until its Hermite cubic approximation stays within
/// `tol` at all 15 interior sample points (`k / 16`, `k = 1..16`), capped at
/// `MAX_APPROX_DEPTH`.
fn approx_fit_rational_span(h: &[Vec4], tol: f64, depth: u32, out: &mut Vec<Cubic3>) -> bool {
    let c = approx_hermite_cubic(h);
    let mut worst = 0.0_f64;
    for k in 1..16 {
        let t = f64::from(k) / 16.0;
        let d = dist3(cubic3_at(&c, t), eval_rational(h, t));
        if d > worst {
            worst = d;
        }
    }
    if worst <= tol || depth >= MAX_APPROX_DEPTH {
        if out.len() >= MAX_CUBICS {
            return false;
        }
        out.push(c);
        return true;
    }
    let (left, right, _) = casteljau(h, 0.5);
    approx_fit_rational_span(&left, tol, depth + 1, out)
        && approx_fit_rational_span(&right, tol, depth + 1, out)
}

/// Extract piecewise-Bezier spans from flat premultiplied homogeneous 4-D points
/// `[x, y, z, w, ...]` (as produced by `NurbsCurve.MakePiecewiseBezier(True)`),
/// normalize by weight, and convert each span to 3-D cubic Beziers:
/// - exact degree elevation for non-rational spans of degree <= 3
/// - `approx_fit_rational_span` for rational or degree > 3 spans.
pub fn piecewise_bezier_to_cubics(
    degree: usize,
    raw_xyzw: &[f64],
    tol: f64,
    out: &mut Vec<Cubic3>,
) -> Result<(), i32> {
    if !tol.is_finite() || tol < 0.0 {
        return Err(ERR_INVALID);
    }
    if !raw_xyzw.len().is_multiple_of(4) {
        return Err(ERR_INVALID);
    }
    let n_pts = raw_xyzw.len() / 4;
    if n_pts == 0 {
        return Ok(());
    }
    if degree == 0 {
        return Err(ERR_INVALID);
    }
    let mut pts = Vec::with_capacity(n_pts);
    for chunk in raw_xyzw.chunks_exact(4) {
        let rx = chunk[0];
        let ry = chunk[1];
        let rz = chunk[2];
        let rw = chunk[3];
        if !rx.is_finite() || !ry.is_finite() || !rz.is_finite() || !rw.is_finite() {
            return Err(ERR_INVALID);
        }
        let w = if rw != 0.0 { rw } else { 1.0 };
        pts.push([rx / w, ry / w, rz / w, w]);
    }
    let mut s = 0usize;
    while s + degree < n_pts {
        let span = &pts[s..=s + degree];
        let mut min_w = span[0][3];
        let mut max_w = span[0][3];
        for p in &span[1..] {
            if p[3] < min_w {
                min_w = p[3];
            }
            if p[3] > max_w {
                max_w = p[3];
            }
        }
        let rational = (max_w - min_w) > 1e-12 * max_w.max(1.0);
        if !rational && degree <= 3 {
            let euc: Vec<Vec3> = span.iter().map(|p| [p[0], p[1], p[2]]).collect();
            let Some(cubic) = elevate_nonrational_to_cubic(degree, &euc) else {
                return Err(ERR_INVALID);
            };
            if out.len() >= MAX_CUBICS {
                return Err(ERR_INVALID);
            }
            out.push(cubic);
        } else {
            let h = to_homogeneous(span);
            if !approx_fit_rational_span(&h, tol, 0, out) {
                return Err(ERR_INVALID);
            }
        }
        s += degree;
    }
    Ok(())
}

/// `NurbsCurve.MakePiecewiseBezier(True)` + its homogeneous `Points`: an openNURBS curve
/// (`order`, `knots` without the two superfluous end knots, homogeneous `cvs` `[x*w, y*w,
/// z*w, w]`) as consecutive Bezier spans sharing end points -- `degree * spans + 1`
/// homogeneous points over its domain, the input [`piecewise_bezier_to_cubics`] takes.
/// Exact (Boehm knot insertion of every knot to full multiplicity). None for a curve
/// that is not a valid NURBS.
pub fn nurbs_bezier_points(order: usize, knots: &[f64], cvs: &[f64]) -> Option<Vec<f64>> {
    let n = cvs.len() / 4;
    if order < 2 || !cvs.len().is_multiple_of(4) || n < order || knots.len() != n + order - 2 {
        return None;
    }
    let p = order - 1;
    // The full knot vector (n + order values).
    let mut u: Vec<f64> = Vec::with_capacity(n + order + 4 * p);
    u.push(knots[0]);
    u.extend_from_slice(knots);
    u.push(knots[knots.len() - 1]);
    if u.iter().any(|k| !k.is_finite()) || u.windows(2).any(|w| w[1] < w[0]) {
        return None;
    }
    let mut pts: Vec<[f64; 4]> = cvs
        .chunks_exact(4)
        .map(|c| [c[0], c[1], c[2], c[3]])
        .collect();
    let (a, b) = (u[p], u[n]);
    if b <= a {
        return None;
    }
    // Every distinct knot value in [a, b], in order.
    let mut values: Vec<f64> = u.iter().copied().filter(|&k| k >= a && k <= b).collect();
    values.dedup();
    for &v in &values {
        loop {
            let mult = u.iter().filter(|&&k| k == v).count();
            if mult >= p {
                break;
            }
            // The span to insert in: U[k] <= v < U[k+1] at the start, U[k] < v <= U[k+1]
            // elsewhere (both keep every alpha's denominator positive).
            let k = if v == a {
                (0..u.len() - 1)
                    .rev()
                    .find(|&k| u[k] <= v && v < u[k + 1])?
            } else {
                (0..u.len() - 1).find(|&k| u[k] < v && v <= u[k + 1])?
            };
            if k < p {
                return None;
            }
            let mut q = Vec::with_capacity(pts.len() + 1);
            q.extend_from_slice(&pts[..=k - p]);
            for i in k - p + 1..=k {
                let alpha = (v - u[i]) / (u[i + p] - u[i]);
                let (lo, hi) = (pts[i - 1], pts[i]);
                q.push(std::array::from_fn(|c| {
                    alpha * hi[c] + (1.0 - alpha) * lo[c]
                }));
            }
            q.extend_from_slice(&pts[k..]);
            pts = q;
            u.insert(k + 1, v);
        }
    }
    // P_i is the curve point at a knot when U[i+1..=i+p] all equal it.
    let at = |v: f64| (0..pts.len()).find(|&i| i + p < u.len() && (1..=p).all(|j| u[i + j] == v));
    let (first, last) = (at(a)?, at(b)?);
    if last <= first || (last - first) % p != 0 {
        return None;
    }
    Some(pts[first..=last].iter().flatten().copied().collect())
}

// ---------------------------------------------------------------------------
// View projection and full page layout
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct ParallelView {
    pub xaxis: Vec3,
    pub yaxis: Vec3,
    pub center: Vec3,
    pub width: f64,
    pub height: f64,
    pub perspective: bool,
}

impl ParallelView {
    #[inline]
    pub fn to_view(&self, p: Vec3) -> [f64; 2] {
        let dx = p[0] - self.center[0];
        let dy = p[1] - self.center[1];
        let dz = p[2] - self.center[2];
        [
            dx * self.xaxis[0] + dy * self.xaxis[1] + dz * self.xaxis[2],
            dx * self.yaxis[0] + dy * self.yaxis[1] + dz * self.yaxis[2],
        ]
    }
}

#[derive(Debug, Clone)]
pub struct LayoutOutput {
    pub width_mm: f64,
    pub height_mm: f64,
    pub scale: f64,
    pub paper_unit: u8,
    pub seg_counts: Vec<usize>,
    pub beziers_2d: Vec<Cubic2>,
    /// The view-plane point at the page centre: a view point `(u, v)` lies on the
    /// page at `(width_mm / 2 + (u - origin_uv[0]) * scale, height_mm / 2 +
    /// (v - origin_uv[1]) * scale)`, the map every curve above went through.
    pub origin_uv: [f64; 2],
}

/// Lay packed piecewise-Bezier curves out onto a 2-D page:
/// validates view/paper setup, computes view-plane extents when requested,
/// computes paper dimensions and scale (mm/cm/in), converts curves to cubics
/// at `PAGE_TOL_MM / scale`, and projects control points to page coordinates.
#[allow(clippy::too_many_arguments)]
pub fn layout_page(
    view: &ParallelView,
    size_name: &str,
    landscape: bool,
    custom_w_mm: f64,
    custom_h_mm: f64,
    area_extents: bool,
    scale_is_fit: bool,
    scale_value: f64,
    margin_mm: f64,
    unit_name: &str,
    curve_degrees: &[u32],
    curve_pt_counts: &[usize],
    points_xyzw: &[f64],
) -> Result<LayoutOutput, i32> {
    if view.perspective {
        return Err(ERR_PERSPECTIVE);
    }
    for v in view
        .xaxis
        .iter()
        .chain(view.yaxis.iter())
        .chain(view.center.iter())
    {
        if !v.is_finite() {
            return Err(ERR_INVALID);
        }
    }
    if !view.width.is_finite()
        || !view.height.is_finite()
        || !margin_mm.is_finite()
        || (!scale_is_fit && !scale_value.is_finite())
    {
        return Err(ERR_INVALID);
    }
    let drawing = size_name == "Drawing";
    let (mut pw, mut ph) = if drawing {
        (0.0, 0.0)
    } else {
        resolve_page_size(size_name, landscape, custom_w_mm, custom_h_mm)?
    };
    let u_mm = unit_mm(unit_name);
    let p_unit = paper_unit_code(unit_name);

    // Precompute byte-safe slice ranges per curve.
    let curve_count = curve_degrees.len();
    if curve_pt_counts.len() != curve_count {
        return Err(ERR_INVALID);
    }
    let mut curve_ranges: Vec<(usize, usize)> = Vec::with_capacity(curve_count);
    let mut offset = 0usize;
    for &cnt in curve_pt_counts {
        let scalars = cnt.checked_mul(4).ok_or(ERR_INVALID)?;
        let end = offset.checked_add(scalars).ok_or(ERR_INVALID)?;
        if end > points_xyzw.len() {
            return Err(ERR_INVALID);
        }
        curve_ranges.push((offset, end));
        offset = end;
    }
    if offset != points_xyzw.len() {
        return Err(ERR_INVALID);
    }

    let avail_w = pw - 2.0 * margin_mm;
    let avail_h = ph - 2.0 * margin_mm;

    let (cu, cv, ext_w, ext_h) = if area_extents || drawing {
        let coarse = 1e-4 * view.width.max(view.height).max(1e-9);
        let mut min_u = f64::INFINITY;
        let mut max_u = f64::NEG_INFINITY;
        let mut min_v = f64::INFINITY;
        let mut max_v = f64::NEG_INFINITY;
        let mut any_pts = false;
        let mut scratch = Vec::new();
        for i in 0..curve_count {
            let (start, end) = curve_ranges[i];
            if start == end {
                continue;
            }
            scratch.clear();
            piecewise_bezier_to_cubics(
                curve_degrees[i] as usize,
                &points_xyzw[start..end],
                coarse,
                &mut scratch,
            )?;
            for c in &scratch {
                for k in 0..=16 {
                    let [u, v] = view.to_view(cubic3_at(c, f64::from(k) / 16.0));
                    if u < min_u {
                        min_u = u;
                    }
                    if u > max_u {
                        max_u = u;
                    }
                    if v < min_v {
                        min_v = v;
                    }
                    if v > max_v {
                        max_v = v;
                    }
                    any_pts = true;
                }
            }
        }
        if any_pts {
            (
                (min_u + max_u) / 2.0,
                (min_v + max_v) / 2.0,
                max_u - min_u,
                max_v - min_v,
            )
        } else {
            (0.0, 0.0, view.width, view.height)
        }
    } else {
        (0.0, 0.0, view.width, view.height)
    };

    let scale = if drawing {
        let k = if scale_is_fit { 1.0 } else { scale_value };
        let s = k * u_mm;
        pw = (ext_w * s + 2.0 * margin_mm).max(1.0);
        ph = (ext_h * s + 2.0 * margin_mm).max(1.0);
        s
    } else if scale_is_fit {
        let sx = if ext_w > 0.0 {
            avail_w / ext_w
        } else {
            f64::INFINITY
        };
        let sy = if ext_h > 0.0 {
            avail_h / ext_h
        } else {
            f64::INFINITY
        };
        let s = sx.min(sy);
        if s.is_finite() {
            s
        } else {
            1.0
        }
    } else {
        scale_value * u_mm
    };

    let ox = pw / 2.0;
    let oy = ph / 2.0;
    let world_tol = if scale > 0.0 {
        PAGE_TOL_MM / scale
    } else {
        PAGE_TOL_MM
    };

    let mut seg_counts = Vec::with_capacity(curve_count);
    let mut beziers_2d = Vec::new();
    let mut scratch = Vec::new();
    for i in 0..curve_count {
        let (start, end) = curve_ranges[i];
        if start == end {
            seg_counts.push(0);
            continue;
        }
        scratch.clear();
        piecewise_bezier_to_cubics(
            curve_degrees[i] as usize,
            &points_xyzw[start..end],
            world_tol,
            &mut scratch,
        )?;
        if beziers_2d.len().saturating_add(scratch.len()) > MAX_CUBICS {
            return Err(ERR_INVALID);
        }
        seg_counts.push(scratch.len());
        for c in &scratch {
            let mut c2 = [[0.0_f64; 2]; 4];
            for (slot, &p3) in c2.iter_mut().zip(c.iter()) {
                let [u, v] = view.to_view(p3);
                *slot = [ox + (u - cu) * scale, oy + (v - cv) * scale];
            }
            beziers_2d.push(c2);
        }
    }

    Ok(LayoutOutput {
        width_mm: pw,
        height_mm: ph,
        scale,
        paper_unit: p_unit,
        seg_counts,
        beziers_2d,
        origin_uv: [cu, cv],
    })
}

// ---------------------------------------------------------------------------
// FFI pointer/overlap validation helpers (strictly BEFORE any reads or writes)
// ---------------------------------------------------------------------------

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

fn has_any_overlap(inputs: &[(usize, usize)], outputs: &[(usize, usize)]) -> bool {
    for &out_a in outputs {
        for &inp in inputs {
            if ranges_overlap(inp, out_a) {
                return true;
            }
        }
    }
    for (i, &out_a) in outputs.iter().enumerate() {
        for &out_b in &outputs[i + 1..] {
            if ranges_overlap(out_a, out_b) {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// C ABI exports (_v1)
// ---------------------------------------------------------------------------

/// Convert one piecewise-Bezier curve (`degree`, `point_count` premultiplied
/// 4-D points `[x, y, z, w, ...]`) to 3-D cubic Beziers (12 `f64` per cubic).
///
/// Two-pass buffer protocol:
/// - `OK (0)`: writes `*out_len` cubics to `out_cubics` and publishes `*out_len`.
/// - `ERR_SHORT (1)`: `out_capacity < required`; writes ONLY `*out_len = required`.
/// - `ERR_INVALID (-1)`: invalid pointers, alignment, overlap, or malformed data;
///   touches no outputs.
///
/// # Safety
/// All non-empty input spans must be readable and initialized, output spans must
/// be writable and aligned for their capacities, and output spans must not
/// overlap any input span or each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_print2d_curve_cubics_v1(
    degree: u32,
    points_xyzw: *const f64,
    point_count: usize,
    tol: f64,
    out_cubics: *mut f64,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if point_count > MAX_POINTS || out_capacity > MAX_CUBICS {
        return ERR_INVALID;
    }
    let Some(in_scalars) = point_count.checked_mul(4) else {
        return ERR_INVALID;
    };
    let Some(out_scalars) = out_capacity.checked_mul(12) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(points_xyzw, in_scalars)
        || !raw_span_is_valid(out_cubics.cast_const(), out_scalars)
        || out_len.is_null()
        || !raw_span_is_valid(out_len.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(in_range) = byte_range(points_xyzw, in_scalars) else {
        return ERR_INVALID;
    };
    let Some(out_range) = byte_range(out_cubics.cast_const(), out_scalars) else {
        return ERR_INVALID;
    };
    let Some(len_range) = byte_range(out_len.cast_const(), 1) else {
        return ERR_INVALID;
    };
    if has_any_overlap(&[in_range], &[out_range, len_range]) {
        return ERR_INVALID;
    }

    let Some(raw) = (unsafe { checked_slice(points_xyzw, in_scalars) }) else {
        return ERR_INVALID;
    };
    let mut cubics = Vec::new();
    if let Err(code) = piecewise_bezier_to_cubics(degree as usize, raw, tol, &mut cubics) {
        return code;
    }
    if cubics.len() > out_capacity {
        unsafe { ptr::write(out_len, cubics.len()) };
        return ERR_SHORT;
    }
    for (idx, c) in cubics.iter().enumerate() {
        let flat: [f64; 12] = [
            c[0][0], c[0][1], c[0][2], c[1][0], c[1][1], c[1][2], c[2][0], c[2][1], c[2][2],
            c[3][0], c[3][1], c[3][2],
        ];
        unsafe {
            ptr::copy_nonoverlapping(flat.as_ptr(), out_cubics.add(idx * 12), 12);
        }
    }
    unsafe { ptr::write(out_len, cubics.len()) };
    OK
}

/// Resolve paper size `(width_mm, height_mm)` for standard or `"Custom"` paper.
///
/// Returns `OK (0)`, `ERR_UNKNOWN_PAPER_SIZE (3)`, `ERR_INVALID_CUSTOM_SIZE (4)`,
/// or `ERR_INVALID (-1)`. On error, `out_size_mm` is not written.
///
/// # Safety
/// `size_name` must be readable for `size_name_len` bytes, `out_size_mm` must be
/// writable for 2 `f64`s, and the two spans must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_print2d_page_size_v1(
    size_name: *const u8,
    size_name_len: usize,
    landscape: u8,
    custom_w_mm: f64,
    custom_h_mm: f64,
    out_size_mm: *mut f64,
) -> i32 {
    if size_name_len > MAX_NAME_BYTES
        || !raw_span_is_valid(size_name, size_name_len)
        || out_size_mm.is_null()
        || !raw_span_is_valid(out_size_mm.cast_const(), 2)
    {
        return ERR_INVALID;
    }
    let Some(name_range) = byte_range(size_name, size_name_len) else {
        return ERR_INVALID;
    };
    let Some(out_range) = byte_range(out_size_mm.cast_const(), 2) else {
        return ERR_INVALID;
    };
    if has_any_overlap(&[name_range], &[out_range]) {
        return ERR_INVALID;
    }

    let Some(name_bytes) = (unsafe { checked_slice(size_name, size_name_len) }) else {
        return ERR_INVALID;
    };
    let Ok(name_str) = std::str::from_utf8(name_bytes) else {
        return ERR_INVALID;
    };
    let (w, h) = match resolve_page_size(name_str, landscape != 0, custom_w_mm, custom_h_mm) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    unsafe {
        ptr::write(out_size_mm, w);
        ptr::write(out_size_mm.add(1), h);
    }
    OK
}

/// Resolve visibility, print width, and RGB colour for `obj_count` document objects.
///
/// Input layouts per object `i`:
/// - `flags[2*i..2*i+2]` = `[obj_visible, layer_visible]`
/// - `sources[3*i..3*i+3]` = `[color_source, plot_color_source, plot_weight_source]`
/// - `weights[2*i..2*i+2]` = `[obj_plot_weight, layer_plot_weight]`
/// - `colors_u8[12*i..12*i+12]` = `[obj_rgb(3), obj_plot_rgb(3), layer_rgb(3), layer_plot_rgb(3)]`
///
/// Outputs:
/// - `out_printable[i]`: `1` if visible and print width >= 0, else `0`
/// - `out_widths[i]`: resolved print width in mm (`0.0` if not printable)
/// - `out_rgb[3*i..3*i+3]`: resolved RGB in `[0.0, 1.0]`
///
/// # Safety
/// All non-empty input spans must be readable and initialized, output spans must
/// be writable and aligned for `obj_count` objects, and no output span may
/// overlap any input span or another output span.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_print2d_resolve_objects_v1(
    color_mode: u32,
    default_width_mm: f64,
    obj_count: usize,
    flags: *const u8,
    sources: *const i32,
    weights: *const f64,
    colors_u8: *const u8,
    out_printable: *mut u8,
    out_widths: *mut f64,
    out_rgb: *mut f64,
) -> i32 {
    if obj_count > MAX_OBJECTS || !default_width_mm.is_finite() {
        return ERR_INVALID;
    }
    let Some(flags_len) = obj_count.checked_mul(2) else {
        return ERR_INVALID;
    };
    let Some(sources_len) = obj_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    let Some(weights_len) = obj_count.checked_mul(2) else {
        return ERR_INVALID;
    };
    let Some(colors_len) = obj_count.checked_mul(12) else {
        return ERR_INVALID;
    };
    let Some(out_rgb_len) = obj_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(flags, flags_len)
        || !raw_span_is_valid(sources, sources_len)
        || !raw_span_is_valid(weights, weights_len)
        || !raw_span_is_valid(colors_u8, colors_len)
        || !raw_span_is_valid(out_printable.cast_const(), obj_count)
        || !raw_span_is_valid(out_widths.cast_const(), obj_count)
        || !raw_span_is_valid(out_rgb.cast_const(), out_rgb_len)
    {
        return ERR_INVALID;
    }

    let (Some(r_f), Some(r_s), Some(r_w), Some(r_c)) = (
        byte_range(flags, flags_len),
        byte_range(sources, sources_len),
        byte_range(weights, weights_len),
        byte_range(colors_u8, colors_len),
    ) else {
        return ERR_INVALID;
    };
    let (Some(ro_p), Some(ro_w), Some(ro_rgb)) = (
        byte_range(out_printable.cast_const(), obj_count),
        byte_range(out_widths.cast_const(), obj_count),
        byte_range(out_rgb.cast_const(), out_rgb_len),
    ) else {
        return ERR_INVALID;
    };
    if has_any_overlap(&[r_f, r_s, r_w, r_c], &[ro_p, ro_w, ro_rgb]) {
        return ERR_INVALID;
    }

    let (Some(s_flags), Some(s_sources), Some(s_weights), Some(s_colors)) = (unsafe {
        (
            checked_slice(flags, flags_len),
            checked_slice(sources, sources_len),
            checked_slice(weights, weights_len),
            checked_slice(colors_u8, colors_len),
        )
    }) else {
        return ERR_INVALID;
    };

    // Validate finiteness of all weights before writing any output.
    for &w in s_weights {
        if !w.is_finite() {
            return ERR_INVALID;
        }
    }

    for i in 0..obj_count {
        let visible = s_flags[2 * i] != 0 && s_flags[2 * i + 1] != 0;
        let color_source = s_sources[3 * i];
        let plot_color_source = s_sources[3 * i + 1];
        let plot_weight_source = s_sources[3 * i + 2];
        let obj_w = s_weights[2 * i];
        let layer_w = s_weights[2 * i + 1];
        let c = &s_colors[12 * i..12 * i + 12];
        let rgb = resolve_rgb(
            color_mode,
            color_source,
            plot_color_source,
            [c[0], c[1], c[2]],
            [c[3], c[4], c[5]],
            [c[6], c[7], c[8]],
            [c[9], c[10], c[11]],
        );
        let width_opt = resolve_width(plot_weight_source, obj_w, layer_w, default_width_mm);
        let (printable, resolved_w) = match (visible, width_opt) {
            (true, Some(w)) => (1u8, w),
            _ => (0u8, 0.0),
        };
        unsafe {
            ptr::write(out_printable.add(i), printable);
            ptr::write(out_widths.add(i), resolved_w);
            ptr::copy_nonoverlapping(rgb.as_ptr(), out_rgb.add(3 * i), 3);
        }
    }
    OK
}

/// Lay out packed piecewise-Bezier curves onto a 2-D page.
///
/// Two-pass buffer protocol:
/// - `OK (0)`: writes `out_page_meta` (`[width_mm, height_mm, scale]`),
///   `*out_paper_unit`, `out_seg_counts[..curve_count]`,
///   `out_beziers[..8 * total_beziers]`, and `*out_total_beziers`.
/// - `ERR_SHORT (1)`: `out_beziers_capacity < total_beziers`; writes ONLY
///   `*out_total_beziers = total_beziers`.
/// - `ERR_PERSPECTIVE (2)`, `ERR_UNKNOWN_PAPER_SIZE (3)`,
///   `ERR_INVALID_CUSTOM_SIZE (4)`, `ERR_INVALID (-1)`: touches no outputs.
///
/// # Safety
/// All non-empty input spans must be readable and initialized, output spans must
/// be writable and aligned for their capacities, and no output span may overlap
/// any input span or another output span.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_print2d_layout_v1(
    view_xaxis: *const f64,
    view_yaxis: *const f64,
    view_center: *const f64,
    view_width: f64,
    view_height: f64,
    view_perspective: u8,
    size_name: *const u8,
    size_name_len: usize,
    orientation_landscape: u8,
    custom_w_mm: f64,
    custom_h_mm: f64,
    area_extents: u8,
    scale_is_fit: u8,
    scale_value: f64,
    margin_mm: f64,
    unit_name: *const u8,
    unit_name_len: usize,
    curve_count: usize,
    curve_degrees: *const u32,
    curve_pt_counts: *const usize,
    points_xyzw: *const f64,
    total_points: usize,
    out_page_meta: *mut f64,
    out_paper_unit: *mut u8,
    out_seg_counts: *mut usize,
    out_beziers: *mut f64,
    out_beziers_capacity: usize,
    out_total_beziers: *mut usize,
) -> i32 {
    if size_name_len > MAX_NAME_BYTES
        || unit_name_len > MAX_NAME_BYTES
        || curve_count > MAX_CURVES
        || total_points > MAX_POINTS
        || out_beziers_capacity > MAX_CUBICS
    {
        return ERR_INVALID;
    }
    let Some(in_pt_scalars) = total_points.checked_mul(4) else {
        return ERR_INVALID;
    };
    let Some(out_bez_scalars) = out_beziers_capacity.checked_mul(8) else {
        return ERR_INVALID;
    };
    if view_xaxis.is_null()
        || !raw_span_is_valid(view_xaxis, 3)
        || view_yaxis.is_null()
        || !raw_span_is_valid(view_yaxis, 3)
        || view_center.is_null()
        || !raw_span_is_valid(view_center, 3)
        || !raw_span_is_valid(size_name, size_name_len)
        || !raw_span_is_valid(unit_name, unit_name_len)
        || !raw_span_is_valid(curve_degrees, curve_count)
        || !raw_span_is_valid(curve_pt_counts, curve_count)
        || !raw_span_is_valid(points_xyzw, in_pt_scalars)
        || out_page_meta.is_null()
        || !raw_span_is_valid(out_page_meta.cast_const(), 3)
        || out_paper_unit.is_null()
        || !raw_span_is_valid(out_paper_unit.cast_const(), 1)
        || !raw_span_is_valid(out_seg_counts.cast_const(), curve_count)
        || !raw_span_is_valid(out_beziers.cast_const(), out_bez_scalars)
        || out_total_beziers.is_null()
        || !raw_span_is_valid(out_total_beziers.cast_const(), 1)
    {
        return ERR_INVALID;
    }

    let (
        Some(r_vx),
        Some(r_vy),
        Some(r_vc),
        Some(r_sn),
        Some(r_un),
        Some(r_cd),
        Some(r_cp),
        Some(r_pts),
    ) = (
        byte_range(view_xaxis, 3),
        byte_range(view_yaxis, 3),
        byte_range(view_center, 3),
        byte_range(size_name, size_name_len),
        byte_range(unit_name, unit_name_len),
        byte_range(curve_degrees, curve_count),
        byte_range(curve_pt_counts, curve_count),
        byte_range(points_xyzw, in_pt_scalars),
    )
    else {
        return ERR_INVALID;
    };
    let (Some(ro_meta), Some(ro_unit), Some(ro_segs), Some(ro_bez), Some(ro_tot)) = (
        byte_range(out_page_meta.cast_const(), 3),
        byte_range(out_paper_unit.cast_const(), 1),
        byte_range(out_seg_counts.cast_const(), curve_count),
        byte_range(out_beziers.cast_const(), out_bez_scalars),
        byte_range(out_total_beziers.cast_const(), 1),
    ) else {
        return ERR_INVALID;
    };
    if has_any_overlap(
        &[r_vx, r_vy, r_vc, r_sn, r_un, r_cd, r_cp, r_pts],
        &[ro_meta, ro_unit, ro_segs, ro_bez, ro_tot],
    ) {
        return ERR_INVALID;
    }

    let (
        Some(vx),
        Some(vy),
        Some(vc),
        Some(sn_bytes),
        Some(un_bytes),
        Some(degs),
        Some(pt_cnts),
        Some(pts),
    ) = (unsafe {
        (
            checked_slice(view_xaxis, 3),
            checked_slice(view_yaxis, 3),
            checked_slice(view_center, 3),
            checked_slice(size_name, size_name_len),
            checked_slice(unit_name, unit_name_len),
            checked_slice(curve_degrees, curve_count),
            checked_slice(curve_pt_counts, curve_count),
            checked_slice(points_xyzw, in_pt_scalars),
        )
    })
    else {
        return ERR_INVALID;
    };
    let (Ok(sn_str), Ok(un_str)) = (std::str::from_utf8(sn_bytes), std::str::from_utf8(un_bytes))
    else {
        return ERR_INVALID;
    };

    let view = ParallelView {
        xaxis: [vx[0], vx[1], vx[2]],
        yaxis: [vy[0], vy[1], vy[2]],
        center: [vc[0], vc[1], vc[2]],
        width: view_width,
        height: view_height,
        perspective: view_perspective != 0,
    };
    let layout = match layout_page(
        &view,
        sn_str,
        orientation_landscape != 0,
        custom_w_mm,
        custom_h_mm,
        area_extents != 0,
        scale_is_fit != 0,
        scale_value,
        margin_mm,
        un_str,
        degs,
        pt_cnts,
        pts,
    ) {
        Ok(res) => res,
        Err(code) => return code,
    };

    let total_bez = layout.beziers_2d.len();
    if total_bez > out_beziers_capacity {
        unsafe { ptr::write(out_total_beziers, total_bez) };
        return ERR_SHORT;
    }
    let meta = [layout.width_mm, layout.height_mm, layout.scale];
    unsafe {
        ptr::copy_nonoverlapping(meta.as_ptr(), out_page_meta, 3);
        ptr::write(out_paper_unit, layout.paper_unit);
        if curve_count > 0 {
            ptr::copy_nonoverlapping(layout.seg_counts.as_ptr(), out_seg_counts, curve_count);
        }
        for (idx, c2) in layout.beziers_2d.iter().enumerate() {
            let flat: [f64; 8] = [
                c2[0][0], c2[0][1], c2[1][0], c2[1][1], c2[2][0], c2[2][1], c2[3][0], c2[3][1],
            ];
            ptr::copy_nonoverlapping(flat.as_ptr(), out_beziers.add(idx * 8), 8);
        }
        ptr::write(out_total_beziers, total_bez);
    }
    OK
}

// ---------------------------------------------------------------------------
// Hand-derived unit tests & MaybeUninit FFI soundness tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn pack_4d(pts: &[Vec4]) -> Vec<f64> {
        let mut out = Vec::with_capacity(pts.len() * 4);
        for &[x, y, z, w] in pts {
            out.extend_from_slice(&[x, y, z, w]);
        }
        out
    }

    /// Hand-derived exact 4-span rational quadratic Bezier representation of a
    /// full circle of radius `r` in the XY plane centred at `(0, 0, 0)`.
    /// Each quadrant has weights `[1, sqrt(2)/2, 1]` and premultiplied middle
    /// control point `w * corner`.
    fn exact_circle_piecewise_xyzw(r: f64) -> Vec<f64> {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let rw = r * w;
        // 4 quadratic spans sharing endpoints: 2*4 + 1 = 9 points.
        let pts: [Vec4; 9] = [
            [r, 0.0, 0.0, 1.0],
            [rw, rw, 0.0, w],
            [0.0, r, 0.0, 1.0],
            [-rw, rw, 0.0, w],
            [-r, 0.0, 0.0, 1.0],
            [-rw, -rw, 0.0, w],
            [0.0, -r, 0.0, 1.0],
            [rw, -rw, 0.0, w],
            [r, 0.0, 0.0, 1.0],
        ];
        pack_4d(&pts)
    }

    #[test]
    fn cubic_nurbs_converts_to_identical_bezier_control_points() {
        // Non-rational single-span cubic NURBS with arbitrary 3D control points.
        let p0 = [1.25, -2.5, 0.75];
        let p1 = [3.5, 4.0, -1.0];
        let p2 = [7.0, -1.5, 2.25];
        let p3 = [10.0, 3.0, 0.5];
        let raw = pack_4d(&[
            [p0[0], p0[1], p0[2], 1.0],
            [p1[0], p1[1], p1[2], 1.0],
            [p2[0], p2[1], p2[2], 1.0],
            [p3[0], p3[1], p3[2], 1.0],
        ]);
        let mut cubics = Vec::new();
        piecewise_bezier_to_cubics(3, &raw, PAGE_TOL_MM, &mut cubics).unwrap();
        assert_eq!(cubics.len(), 1);
        assert_eq!(cubics[0], [p0, p1, p2, p3]);
    }

    #[test]
    fn quadratic_nonrational_is_degree_elevated_exactly() {
        // Quadratic Bezier P0=(0,0,0), P1=(3,9,6), P2=(12,0,3).
        // Exact degree elevation formula:
        //   Q0 = P0 = (0, 0, 0)
        //   Q1 = P0 + (2/3)*(P1 - P0) = (2, 6, 4)
        //   Q2 = P2 + (2/3)*(P1 - P2) = (6, 6, 5)
        //   Q3 = P2 = (12, 0, 3)
        let raw = pack_4d(&[
            [0.0, 0.0, 0.0, 1.0],
            [3.0, 9.0, 6.0, 1.0],
            [12.0, 0.0, 3.0, 1.0],
        ]);
        let mut cubics = Vec::new();
        piecewise_bezier_to_cubics(2, &raw, PAGE_TOL_MM, &mut cubics).unwrap();
        assert_eq!(cubics.len(), 1);
        let c = cubics[0];
        let expected = [
            [0.0, 0.0, 0.0],
            [2.0, 6.0, 4.0],
            [6.0, 6.0, 5.0],
            [12.0, 0.0, 3.0],
        ];
        for i in 0..4 {
            for j in 0..3 {
                assert!(
                    (c[i][j] - expected[i][j]).abs() < 1e-14,
                    "control point [{i}][{j}]: got {}, want {}",
                    c[i][j],
                    expected[i][j]
                );
            }
        }
        // Independent Bernstein evaluation check at t = 0.25 and t = 0.7:
        for &t in &[0.25_f64, 0.7] {
            let s = 1.0 - t;
            let q = [
                s * s * 0.0 + 2.0 * s * t * 3.0 + t * t * 12.0,
                s * s * 0.0 + 2.0 * s * t * 9.0 + t * t * 0.0,
                s * s * 0.0 + 2.0 * s * t * 6.0 + t * t * 3.0,
            ];
            assert!(dist3(cubic3_at(&c, t), q) < 1e-13);
        }
    }

    #[test]
    fn full_circle_cubics_within_page_tol_with_exact_endpoints_and_tangents() {
        let r = 20.0_f64;
        let raw = exact_circle_piecewise_xyzw(r);
        let mut cubics = Vec::new();
        piecewise_bezier_to_cubics(2, &raw, PAGE_TOL_MM, &mut cubics).unwrap();
        // A single 90-degree Hermite cubic on r=20 has radial error ~0.0054 mm > 0.001 mm,
        // so each quadrant MUST subdivide at least once (>= 8 cubics total).
        assert!(
            cubics.len() >= 8,
            "expected subdivision for r=20 circle, got {} cubics",
            cubics.len()
        );

        let mut worst_radial_err = 0.0_f64;
        for c in &cubics {
            // 1. Endpoints lie on the exact circle (radius r).
            let r0 = c[0][0].dhypot(c[0][1]);
            let r3 = c[3][0].dhypot(c[3][1]);
            assert!((r0 - r).abs() < 1e-12, "start point off circle: {r0}");
            assert!((r3 - r).abs() < 1e-12, "end point off circle: {r3}");

            // 2. End tangents are strictly orthogonal to the radius vectors.
            let t0 = [c[1][0] - c[0][0], c[1][1] - c[0][1]];
            let t1 = [c[3][0] - c[2][0], c[3][1] - c[2][1]];
            let dot0 = (c[0][0] * t0[0] + c[0][1] * t0[1]).abs();
            let dot1 = (c[3][0] * t1[0] + c[3][1] * t1[1]).abs();
            assert!(dot0 < 1e-11, "start tangent not orthogonal: {dot0}");
            assert!(dot1 < 1e-11, "end tangent not orthogonal: {dot1}");

            // 3. Dense independent check across 100 samples per cubic.
            for k in 0..=100 {
                let p = cubic3_at(c, f64::from(k) / 100.0);
                let err = (p[0].dhypot(p[1]) - r).abs();
                if err > worst_radial_err {
                    worst_radial_err = err;
                }
            }
        }
        assert!(
            worst_radial_err <= PAGE_TOL_MM,
            "worst radial error {worst_radial_err} exceeded PAGE_TOL_MM ({PAGE_TOL_MM})"
        );
    }

    #[test]
    fn page_scale_and_units_for_mm_and_inch_paper() {
        let top = ParallelView {
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
            center: [0.0, 0.0, 0.0],
            width: 200.0,
            height: 150.0,
            perspective: false,
        };
        // A 2-unit line from (0, 0, 0) to (2, 0, 0).
        let line_pts = pack_4d(&[[0.0, 0.0, 0.0, 1.0], [2.0, 0.0, 0.0, 1.0]]);

        // 1. Millimeters on A4 Portrait at 1:1 -> width 210, height 297, scale 1.0.
        let mm_out = layout_page(
            &top,
            "A4",
            false,
            0.0,
            0.0,
            false,
            false,
            1.0,
            0.0,
            "Millimeters",
            &[1],
            &[2],
            &line_pts,
        )
        .unwrap();
        assert_eq!((mm_out.width_mm, mm_out.height_mm), (210.0, 297.0));
        assert_eq!(mm_out.scale, 1.0);
        assert_eq!(mm_out.paper_unit, PAPER_UNIT_MM);
        assert_eq!(mm_out.beziers_2d.len(), 1);
        assert!((mm_out.beziers_2d[0][0][0] - 105.0).abs() < 1e-12);
        assert!((mm_out.beziers_2d[0][3][0] - 107.0).abs() < 1e-12);

        // 2. Inches on Letter Landscape at 1:1 -> width 279.4, height 215.9, scale 25.4.
        // 2 inches = 50.8 mm on paper.
        let in_out = layout_page(
            &top,
            "Letter",
            true,
            0.0,
            0.0,
            false,
            false,
            1.0,
            0.0,
            "Inches",
            &[1],
            &[2],
            &line_pts,
        )
        .unwrap();
        assert_eq!((in_out.width_mm, in_out.height_mm), (279.4, 215.9));
        assert!((in_out.scale - 25.4).abs() < 1e-12);
        assert_eq!(in_out.paper_unit, PAPER_UNIT_IN);
        let dx = in_out.beziers_2d[0][3][0] - in_out.beziers_2d[0][0][0];
        assert!(
            (dx - 50.8).abs() < 1e-12,
            "2 in at 1:1 should be 50.8 mm, got {dx}"
        );

        // 3. Asymmetric scale 1:2 in Inches -> scale 12.7 mm/in, 2 in = 25.4 mm.
        let half_in = layout_page(
            &top,
            "Letter",
            true,
            0.0,
            0.0,
            false,
            false,
            0.5,
            0.0,
            "Inches",
            &[1],
            &[2],
            &line_pts,
        )
        .unwrap();
        assert!((half_in.scale - 12.7).abs() < 1e-12);
        let dx_half = half_in.beziers_2d[0][3][0] - half_in.beziers_2d[0][0][0];
        assert!((dx_half - 25.4).abs() < 1e-12);

        // 4. Feet model uses Inches paper unit and 304.8 mm/ft at 1:1.
        let ft_out = layout_page(
            &top,
            "Drawing",
            true,
            0.0,
            0.0,
            true,
            false,
            1.0,
            5.0,
            "Feet",
            &[1],
            &[2],
            &line_pts,
        )
        .unwrap();
        assert_eq!(ft_out.paper_unit, PAPER_UNIT_IN);
        assert!((ft_out.scale - 304.8).abs() < 1e-12);
        // Width = 2 ft * 304.8 + 2*5 mm margin = 619.6 mm; height clamped to max(1.0, 0 + 10) = 10.0.
        assert!((ft_out.width_mm - 619.6).abs() < 1e-9);
        assert!((ft_out.height_mm - 10.0).abs() < 1e-9);
    }

    #[test]
    fn perspective_unknown_and_invalid_custom_sizes_are_refused() {
        let persp = ParallelView {
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
            center: [0.0, 0.0, 0.0],
            width: 100.0,
            height: 100.0,
            perspective: true,
        };
        assert_eq!(
            layout_page(
                &persp,
                "Letter",
                true,
                0.0,
                0.0,
                false,
                true,
                1.0,
                0.0,
                "Millimeters",
                &[],
                &[],
                &[],
            )
            .unwrap_err(),
            ERR_PERSPECTIVE
        );
        let top = ParallelView {
            perspective: false,
            ..persp
        };
        assert_eq!(
            layout_page(
                &top,
                "Foolscap",
                true,
                0.0,
                0.0,
                false,
                true,
                1.0,
                0.0,
                "Millimeters",
                &[],
                &[],
                &[],
            )
            .unwrap_err(),
            ERR_UNKNOWN_PAPER_SIZE
        );
        assert_eq!(
            layout_page(
                &top,
                "Custom",
                true,
                0.0,
                100.0,
                false,
                true,
                1.0,
                0.0,
                "Millimeters",
                &[],
                &[],
                &[],
            )
            .unwrap_err(),
            ERR_INVALID_CUSTOM_SIZE
        );
    }

    #[test]
    fn ffi_curve_cubics_maybeuninit_err_short_ok_and_overlap() {
        let raw = exact_circle_piecewise_xyzw(20.0);
        let mut out_len = MaybeUninit::<usize>::uninit();
        let mut small = [MaybeUninit::<f64>::uninit(); 12]; // capacity 1 cubic

        // 1. ERR_SHORT on uninitialized buffer -> writes only out_len.
        let rc = unsafe {
            narwhal_pure_core_print2d_curve_cubics_v1(
                2,
                raw.as_ptr(),
                raw.len() / 4,
                PAGE_TOL_MM,
                small.as_mut_ptr().cast::<f64>(),
                1,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_SHORT);
        let needed = unsafe { out_len.assume_init() };
        assert!(needed >= 8);

        // 2. OK on uninitialized buffer of exact size.
        let mut full = vec![MaybeUninit::<f64>::uninit(); needed * 12];
        let mut out_len2 = MaybeUninit::<usize>::uninit();
        let rc2 = unsafe {
            narwhal_pure_core_print2d_curve_cubics_v1(
                2,
                raw.as_ptr(),
                raw.len() / 4,
                PAGE_TOL_MM,
                full.as_mut_ptr().cast::<f64>(),
                needed,
                out_len2.as_mut_ptr(),
            )
        };
        assert_eq!(rc2, OK);
        assert_eq!(unsafe { out_len2.assume_init() }, needed);
        let x0 = unsafe { full[0].assume_init() };
        let y0 = unsafe { full[1].assume_init() };
        assert!((x0 - 20.0).abs() < 1e-12 && y0.abs() < 1e-12);

        // 3. Overlap rejection (input overlaps output) BEFORE any read/write.
        let mut aliased = raw.clone();
        let mut len_guard = 0xDEADusize;
        let rc_ov = unsafe {
            narwhal_pure_core_print2d_curve_cubics_v1(
                2,
                aliased.as_ptr(),
                aliased.len() / 4,
                PAGE_TOL_MM,
                aliased.as_mut_ptr(),
                1,
                &mut len_guard,
            )
        };
        assert_eq!(rc_ov, ERR_INVALID);
        assert_eq!(len_guard, 0xDEADusize);
    }

    #[test]
    fn ffi_layout_maybeuninit_err_short_ok_and_overlap() {
        let vx = [1.0, 0.0, 0.0];
        let vy = [0.0, 1.0, 0.0];
        let vc = [0.0, 0.0, 0.0];
        let size = b"Letter";
        let unit = b"Millimeters";
        let degs = [2u32];
        let raw = exact_circle_piecewise_xyzw(20.0);
        let pt_cnts = [raw.len() / 4];

        let mut meta = [MaybeUninit::<f64>::uninit(); 3];
        let mut punit = MaybeUninit::<u8>::uninit();
        let mut segs = [MaybeUninit::<usize>::uninit(); 1];
        let mut small_bez = [MaybeUninit::<f64>::uninit(); 8];
        let mut total_bez = MaybeUninit::<usize>::uninit();

        // 1. ERR_SHORT with uninitialized buffers.
        let rc = unsafe {
            narwhal_pure_core_print2d_layout_v1(
                vx.as_ptr(),
                vy.as_ptr(),
                vc.as_ptr(),
                200.0,
                150.0,
                0,
                size.as_ptr(),
                size.len(),
                1,
                0.0,
                0.0,
                0,
                0,
                1.0,
                0.0,
                unit.as_ptr(),
                unit.len(),
                1,
                degs.as_ptr(),
                pt_cnts.as_ptr(),
                raw.as_ptr(),
                raw.len() / 4,
                meta.as_mut_ptr().cast::<f64>(),
                punit.as_mut_ptr(),
                segs.as_mut_ptr().cast::<usize>(),
                small_bez.as_mut_ptr().cast::<f64>(),
                1,
                total_bez.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_SHORT);
        let needed = unsafe { total_bez.assume_init() };
        assert!(needed >= 8);

        // 2. OK with exact-sized uninitialized output buffer.
        let mut bez = vec![MaybeUninit::<f64>::uninit(); needed * 8];
        let mut total_bez2 = MaybeUninit::<usize>::uninit();
        let rc2 = unsafe {
            narwhal_pure_core_print2d_layout_v1(
                vx.as_ptr(),
                vy.as_ptr(),
                vc.as_ptr(),
                200.0,
                150.0,
                0,
                size.as_ptr(),
                size.len(),
                1,
                0.0,
                0.0,
                0,
                0,
                1.0,
                0.0,
                unit.as_ptr(),
                unit.len(),
                1,
                degs.as_ptr(),
                pt_cnts.as_ptr(),
                raw.as_ptr(),
                raw.len() / 4,
                meta.as_mut_ptr().cast::<f64>(),
                punit.as_mut_ptr(),
                segs.as_mut_ptr().cast::<usize>(),
                bez.as_mut_ptr().cast::<f64>(),
                needed,
                total_bez2.as_mut_ptr(),
            )
        };
        assert_eq!(rc2, OK);
        assert_eq!(unsafe { total_bez2.assume_init() }, needed);
        assert_eq!(unsafe { punit.assume_init() }, PAPER_UNIT_MM);
        assert_eq!(unsafe { segs[0].assume_init() }, needed);
        let w = unsafe { meta[0].assume_init() };
        let h = unsafe { meta[1].assume_init() };
        assert!((w - 279.4).abs() < 1e-12 && (h - 215.9).abs() < 1e-12);
        // Circle starts at (w/2 + 20, h/2).
        let x0 = unsafe { bez[0].assume_init() };
        let y0 = unsafe { bez[1].assume_init() };
        assert!((x0 - (279.4 / 2.0 + 20.0)).abs() < 1e-12);
        assert!((y0 - (215.9 / 2.0)).abs() < 1e-12);

        // 3. Output-vs-output overlap rejection (out_seg_counts == out_total_beziers).
        let mut shared_slot = 0xCAFEusize;
        let rc_ov = unsafe {
            narwhal_pure_core_print2d_layout_v1(
                vx.as_ptr(),
                vy.as_ptr(),
                vc.as_ptr(),
                200.0,
                150.0,
                0,
                size.as_ptr(),
                size.len(),
                1,
                0.0,
                0.0,
                0,
                0,
                1.0,
                0.0,
                unit.as_ptr(),
                unit.len(),
                1,
                degs.as_ptr(),
                pt_cnts.as_ptr(),
                raw.as_ptr(),
                raw.len() / 4,
                meta.as_mut_ptr().cast::<f64>(),
                punit.as_mut_ptr(),
                &mut shared_slot,
                bez.as_mut_ptr().cast::<f64>(),
                needed,
                &mut shared_slot,
            )
        };
        assert_eq!(rc_ov, ERR_INVALID);
        assert_eq!(shared_slot, 0xCAFEusize);
    }

    #[test]
    fn ffi_resolve_objects_and_page_size_maybeuninit_and_overlap() {
        // Page size OK + overlap.
        let mut sz = [MaybeUninit::<f64>::uninit(); 2];
        let name = b"A4";
        let rc = unsafe {
            narwhal_pure_core_print2d_page_size_v1(
                name.as_ptr(),
                name.len(),
                0,
                0.0,
                0.0,
                sz.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(unsafe { sz[0].assume_init() }, 210.0);
        assert_eq!(unsafe { sz[1].assume_init() }, 297.0);

        let mut alias_buf = [0.0_f64; 2];
        let rc_ov = unsafe {
            narwhal_pure_core_print2d_page_size_v1(
                alias_buf.as_ptr().cast::<u8>(),
                2,
                0,
                0.0,
                0.0,
                alias_buf.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ov, ERR_INVALID);

        // Resolve objects: 3 objects (visible normal, hidden layer, No Print weight < 0).
        let flags: [u8; 6] = [1, 1, 1, 0, 1, 1];
        let sources: [i32; 9] = [1, 1, 1, 0, 0, 0, 0, 2, 0];
        let weights: [f64; 6] = [0.35, 0.0, 0.0, 0.0, 0.0, -1.0];
        let colors: [u8; 36] = [
            // obj 0: obj_rgb=(10,20,30), obj_plot=(255,0,0), layer=(1,2,3), layer_plot=(4,5,6)
            10, 20, 30, 255, 0, 0, 1, 2, 3, 4, 5, 6, // obj 1
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // obj 2
            0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 0, 0,
        ];
        let mut out_p = [MaybeUninit::<u8>::uninit(); 3];
        let mut out_w = [MaybeUninit::<f64>::uninit(); 3];
        let mut out_rgb = [MaybeUninit::<f64>::uninit(); 9];
        let rc_res = unsafe {
            narwhal_pure_core_print2d_resolve_objects_v1(
                COLOR_MODE_PRINT,
                0.13,
                3,
                flags.as_ptr(),
                sources.as_ptr(),
                weights.as_ptr(),
                colors.as_ptr(),
                out_p.as_mut_ptr().cast::<u8>(),
                out_w.as_mut_ptr().cast::<f64>(),
                out_rgb.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc_res, OK);
        assert_eq!(unsafe { out_p[0].assume_init() }, 1);
        assert_eq!(unsafe { out_p[1].assume_init() }, 0);
        assert_eq!(unsafe { out_p[2].assume_init() }, 0);
        assert!((unsafe { out_w[0].assume_init() } - 0.35).abs() < 1e-12);
        assert!((unsafe { out_rgb[0].assume_init() } - 1.0).abs() < 1e-12);
        assert!((unsafe { out_rgb[1].assume_init() }).abs() < 1e-12);
    }

    // -----------------------------------------------------------------------
    // Issue #776 (`test_14_*`): Retired spike/test_native_print2d.py curve
    // fixtures with independent Bernstein evaluation and fixture calibration.
    // -----------------------------------------------------------------------

    struct Test14CurveFixture {
        id: &'static str,
        degree: usize,
        raw_xyzw: Vec<f64>,
        min_cubics: usize,
        expected_literal: Option<Cubic3>,
    }

    const TEST_14_PINNED_CASE_COUNT: usize = 3;
    const TEST_14_PINNED_FIXTURE_HASH: u64 = 0x0542_80b3_dea1_26f4;

    /// Independent cubic Bernstein evaluator in test code (does NOT call `cubic3_at`).
    fn test_14_bernstein_cubic3(c: &Cubic3, t: f64) -> Vec3 {
        let s = 1.0 - t;
        let b0 = s * s * s;
        let b1 = 3.0 * s * s * t;
        let b2 = 3.0 * s * t * t;
        let b3 = t * t * t;
        [
            b0 * c[0][0] + b1 * c[1][0] + b2 * c[2][0] + b3 * c[3][0],
            b0 * c[0][1] + b1 * c[1][1] + b2 * c[2][1] + b3 * c[3][1],
            b0 * c[0][2] + b1 * c[1][2] + b2 * c[2][2] + b3 * c[3][2],
        ]
    }

    fn test_14_pinned_fixtures() -> Vec<Test14CurveFixture> {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let r = 20.0_f64;
        let rw = r * w;
        vec![
            Test14CurveFixture {
                id: "cubic_unchanged",
                degree: 3,
                raw_xyzw: vec![
                    1.25, -2.5, 0.75, 1.0, //
                    3.5, 4.0, -1.0, 1.0, //
                    7.0, -1.5, 2.25, 1.0, //
                    10.0, 3.0, 0.5, 1.0,
                ],
                min_cubics: 1,
                expected_literal: Some([
                    [1.25, -2.5, 0.75],
                    [3.5, 4.0, -1.0],
                    [7.0, -1.5, 2.25],
                    [10.0, 3.0, 0.5],
                ]),
            },
            Test14CurveFixture {
                id: "quadratic_elevated",
                degree: 2,
                raw_xyzw: vec![
                    0.0, 0.0, 0.0, 1.0, //
                    3.0, 9.0, 6.0, 1.0, //
                    12.0, 0.0, 3.0, 1.0,
                ],
                min_cubics: 1,
                expected_literal: Some([
                    [0.0, 0.0, 0.0],
                    [2.0, 6.0, 4.0],
                    [6.0, 6.0, 5.0],
                    [12.0, 0.0, 3.0],
                ]),
            },
            Test14CurveFixture {
                id: "rational_circle_r20",
                degree: 2,
                raw_xyzw: vec![
                    r, 0.0, 0.0, 1.0, //
                    rw, rw, 0.0, w, //
                    0.0, r, 0.0, 1.0, //
                    -rw, rw, 0.0, w, //
                    -r, 0.0, 0.0, 1.0, //
                    -rw, -rw, 0.0, w, //
                    0.0, -r, 0.0, 1.0, //
                    rw, -rw, 0.0, w, //
                    r, 0.0, 0.0, 1.0,
                ],
                min_cubics: 8,
                expected_literal: None,
            },
        ]
    }

    fn test_14_fnv1a_bytes(mut h: u64, bytes: &[u8]) -> u64 {
        const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(FNV_PRIME);
        }
        h
    }

    fn test_14_hash_fixtures(cases: &[Test14CurveFixture]) -> u64 {
        const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        let mut h = FNV_OFFSET;
        h = test_14_fnv1a_bytes(h, &(cases.len() as u64).to_le_bytes());
        for case in cases {
            let id_bytes = case.id.as_bytes();
            h = test_14_fnv1a_bytes(h, &(id_bytes.len() as u64).to_le_bytes());
            h = test_14_fnv1a_bytes(h, id_bytes);
            h = test_14_fnv1a_bytes(h, &(case.degree as u64).to_le_bytes());
            h = test_14_fnv1a_bytes(h, &(case.raw_xyzw.len() as u64).to_le_bytes());
            for &x in &case.raw_xyzw {
                h = test_14_fnv1a_bytes(h, &x.to_bits().to_le_bytes());
            }
            h = test_14_fnv1a_bytes(h, &(case.min_cubics as u64).to_le_bytes());
            match case.expected_literal {
                None => {
                    h = test_14_fnv1a_bytes(h, &0_u64.to_le_bytes());
                }
                Some(cubic) => {
                    h = test_14_fnv1a_bytes(h, &1_u64.to_le_bytes());
                    for pt in &cubic {
                        for &coord in pt {
                            h = test_14_fnv1a_bytes(h, &coord.to_bits().to_le_bytes());
                        }
                    }
                }
            }
        }
        h
    }

    fn test_14_verify_fixture_calibration(cases: &[Test14CurveFixture]) -> Result<(), String> {
        if cases.len() != TEST_14_PINNED_CASE_COUNT {
            return Err(format!(
                "fixture count mismatch: got {}, pinned {}",
                cases.len(),
                TEST_14_PINNED_CASE_COUNT
            ));
        }
        for case in cases {
            if case.id.is_empty() || case.degree == 0 || case.min_cubics == 0 {
                return Err(format!("invalid schema metadata on case `{}`", case.id));
            }
            if !case.raw_xyzw.len().is_multiple_of(4) || case.raw_xyzw.len() < 4 * (case.degree + 1)
            {
                return Err(format!(
                    "invalid raw_xyzw length {} for degree {} on case `{}`",
                    case.raw_xyzw.len(),
                    case.degree,
                    case.id
                ));
            }
            let n_pts = case.raw_xyzw.len() / 4;
            if !(n_pts - 1).is_multiple_of(case.degree) {
                return Err(format!(
                    "point count {n_pts} does not partition into degree-{} spans on case `{}`",
                    case.degree, case.id
                ));
            }
            if case.raw_xyzw.iter().any(|v| !v.is_finite()) {
                return Err(format!("non-finite input coordinate on case `{}`", case.id));
            }
        }
        let actual_hash = test_14_hash_fixtures(cases);
        if actual_hash != TEST_14_PINNED_FIXTURE_HASH {
            return Err(format!(
                "fixture hash mismatch: got 0x{actual_hash:016x}, pinned 0x{TEST_14_PINNED_FIXTURE_HASH:016x}"
            ));
        }
        Ok(())
    }

    #[test]
    fn test_14_fixture_calibration_rejects_truncated_or_edited_copy() {
        let fixtures = test_14_pinned_fixtures();
        assert_eq!(test_14_verify_fixture_calibration(&fixtures), Ok(()));

        // Truncated copy (drop last fixture row) must fail calibration.
        let truncated = &fixtures[..fixtures.len() - 1];
        let trunc_err = test_14_verify_fixture_calibration(truncated)
            .expect_err("truncated fixture table must fail calibration");
        assert!(trunc_err.contains("count mismatch"), "got: {trunc_err}");

        // Edited copy (perturb one input coordinate) must fail calibration.
        let mut edited_input = test_14_pinned_fixtures();
        edited_input[1].raw_xyzw[4] += 1e-9;
        let edit_err = test_14_verify_fixture_calibration(&edited_input)
            .expect_err("edited input fixture must fail calibration");
        assert!(edit_err.contains("hash mismatch"), "got: {edit_err}");

        // Edited copy (perturb one pinned literal expected control point) must fail calibration.
        let mut edited_expected = test_14_pinned_fixtures();
        if let Some(ref mut cubic) = edited_expected[1].expected_literal {
            cubic[1][0] += 1e-9;
        }
        let exp_err = test_14_verify_fixture_calibration(&edited_expected)
            .expect_err("edited expected literal must fail calibration");
        assert!(exp_err.contains("hash mismatch"), "got: {exp_err}");
    }

    #[test]
    fn test_14_cubic_unchanged_and_quadratic_elevation_literals() {
        let fixtures = test_14_pinned_fixtures();
        test_14_verify_fixture_calibration(&fixtures).expect("pinned fixture calibration");

        // Row 0: non-rational cubic NURBS converts to identical Bezier control points.
        let cubic_case = &fixtures[0];
        let expected_cubic = cubic_case
            .expected_literal
            .expect("cubic case pins literal controls");
        let mut cubics = Vec::new();
        piecewise_bezier_to_cubics(
            cubic_case.degree,
            &cubic_case.raw_xyzw,
            PAGE_TOL_MM,
            &mut cubics,
        )
        .unwrap();
        assert_eq!(cubics.len(), cubic_case.min_cubics);
        assert_eq!(cubics[0], expected_cubic);

        // Row 1: non-rational quadratic Bezier is degree-elevated to exact literal controls
        // [(0,0,0), (2,6,4), (6,6,5), (12,0,3)].
        let quad_case = &fixtures[1];
        let expected_quad = quad_case
            .expected_literal
            .expect("quadratic case pins literal controls");
        let mut q_cubics = Vec::new();
        piecewise_bezier_to_cubics(
            quad_case.degree,
            &quad_case.raw_xyzw,
            PAGE_TOL_MM,
            &mut q_cubics,
        )
        .unwrap();
        assert_eq!(q_cubics.len(), quad_case.min_cubics);
        let c = q_cubics[0];
        let mut max_err = 0.0_f64;
        for i in 0..4 {
            for j in 0..3 {
                let err = (c[i][j] - expected_quad[i][j]).abs();
                if err > max_err {
                    max_err = err;
                }
            }
        }
        assert!(
            max_err < 1e-14,
            "quadratic elevation literal mismatch: max_err={max_err:.3e}, got={c:?}, want={expected_quad:?}"
        );

        // Independent Bernstein evaluation (not `cubic3_at`) matches the exact quadratic curve.
        for k in 0..=10 {
            let t = f64::from(k) / 10.0;
            let s = 1.0 - t;
            let exact_q = [
                s * s * 0.0 + 2.0 * s * t * 3.0 + t * t * 12.0,
                s * s * 0.0 + 2.0 * s * t * 9.0 + t * t * 0.0,
                s * s * 0.0 + 2.0 * s * t * 6.0 + t * t * 3.0,
            ];
            let eval_c = test_14_bernstein_cubic3(&c, t);
            let d = ((eval_c[0] - exact_q[0]).dpowi(2)
                + (eval_c[1] - exact_q[1]).dpowi(2)
                + (eval_c[2] - exact_q[2]).dpowi(2))
            .sqrt();
            assert!(
                d < 1e-13,
                "independent Bernstein evaluation mismatch at t={t}: d={d:.3e}"
            );
        }
    }

    #[test]
    fn test_14_rational_circle_radius20_independent_bernstein() {
        let fixtures = test_14_pinned_fixtures();
        test_14_verify_fixture_calibration(&fixtures).expect("pinned fixture calibration");

        let circle_case = &fixtures[2];
        let r = 20.0_f64;
        let mut cubics = Vec::new();
        piecewise_bezier_to_cubics(
            circle_case.degree,
            &circle_case.raw_xyzw,
            PAGE_TOL_MM,
            &mut cubics,
        )
        .unwrap();

        assert!(
            cubics.len() >= circle_case.min_cubics,
            "expected >= {} cubics for r=20 circle, got {}",
            circle_case.min_cubics,
            cubics.len()
        );

        let mut worst_radial_err = 0.0_f64;
        for (idx, c) in cubics.iter().enumerate() {
            // Exact-radius endpoints on z=0 plane.
            let r0 = c[0][0].dhypot(c[0][1]);
            let r3 = c[3][0].dhypot(c[3][1]);
            assert!(
                (r0 - r).abs() <= 1e-12 && c[0][2].abs() <= 1e-12,
                "piece {idx} start endpoint off circle: r0={r0}, z={}",
                c[0][2]
            );
            assert!(
                (r3 - r).abs() <= 1e-12 && c[3][2].abs() <= 1e-12,
                "piece {idx} end endpoint off circle: r3={r3}, z={}",
                c[3][2]
            );

            // Orthogonal tangent control vectors at both endpoints.
            let t0 = [c[1][0] - c[0][0], c[1][1] - c[0][1]];
            let t1 = [c[3][0] - c[2][0], c[3][1] - c[2][1]];
            let dot0 = (c[0][0] * t0[0] + c[0][1] * t0[1]).abs();
            let dot1 = (c[3][0] * t1[0] + c[3][1] * t1[1]).abs();
            assert!(
                dot0 <= 1e-11,
                "piece {idx} start tangent not orthogonal: dot={dot0:.3e}"
            );
            assert!(
                dot1 <= 1e-11,
                "piece {idx} end tangent not orthogonal: dot={dot1:.3e}"
            );

            // 101 independent Bernstein samples per piece (k = 0..=100), NOT calling `cubic3_at`.
            for k in 0..=100 {
                let p = test_14_bernstein_cubic3(c, f64::from(k) / 100.0);
                let err = (p[0].dhypot(p[1]) - r).abs();
                if err > worst_radial_err {
                    worst_radial_err = err;
                }
            }
        }
        assert!(
            worst_radial_err <= PAGE_TOL_MM,
            "worst radial error {worst_radial_err:.6e} exceeded PAGE_TOL_MM ({PAGE_TOL_MM})"
        );
    }

    const TEST_15_FIXTURE_HEADER: &str = "kind\tname\targs\texpected";
    const TEST_15_FIXTURE_CASE_COUNT: usize = 7;
    const TEST_15_FIXTURE_BYTES: usize = 539;
    const TEST_15_FIXTURE_FNV1A_64: u64 = 0x2d48_878d_13f1_32e5;
    const TEST_15_LAYOUT_FIXTURE: &str = "\
kind\tname\targs\texpected
page_size\tletter_landscape\tLetter,1,210.0,297.0\tok:279.4,215.9
page_size\ta4_portrait\tA4,0,210.0,297.0\tok:210.0,297.0
page_size\tcustom_exact\tCustom,1,300.0,123.5\tok:300.0,123.5
page_size\tunknown_paper\tFoolscap,1,210.0,297.0\terr:3
layout_page\tinch_letter_1_to_1\tLetter,1,1.0,Inches,0,2.0\tok:279.4,215.9,25.4,2,1,50.8
layout_page\tperspective_refused\tLetter,1,1.0,Millimeters,1,0.0\terr:2
resolve_objects\tprint_color_3obj\tPrintColor,0.13,1;1;1;0;1;1,1;1;1;0;0;0;0;2;0,0.50;0.0;0.0;0.0;0.0;-1.0\tok:1;0;0,0.50,1.0;0.0;0.0
";

    fn test_15_fnv1a_64(bytes: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h
    }

    fn test_15_validate_fixture_pin(text: &str) -> Result<Vec<[&str; 4]>, String> {
        let mut lines = text.lines();
        let header = lines
            .next()
            .ok_or_else(|| "missing fixture schema header".to_string())?;
        if header != TEST_15_FIXTURE_HEADER {
            return Err(format!("schema header mismatch: got {header:?}"));
        }
        let mut rows = Vec::new();
        for (idx, line) in lines.enumerate() {
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() != 4 {
                return Err(format!("row {idx} expected 4 columns, got {}", cols.len()));
            }
            rows.push([cols[0], cols[1], cols[2], cols[3]]);
        }
        if rows.len() != TEST_15_FIXTURE_CASE_COUNT {
            return Err(format!(
                "case count mismatch: got {}, expected {TEST_15_FIXTURE_CASE_COUNT}",
                rows.len()
            ));
        }
        if text.len() != TEST_15_FIXTURE_BYTES {
            return Err(format!(
                "byte length mismatch: got {}, expected {TEST_15_FIXTURE_BYTES}",
                text.len()
            ));
        }
        let hash = test_15_fnv1a_64(text.as_bytes());
        if hash != TEST_15_FIXTURE_FNV1A_64 {
            return Err(format!(
                "hash mismatch: got 0x{hash:016x}, expected 0x{TEST_15_FIXTURE_FNV1A_64:016x}"
            ));
        }
        Ok(rows)
    }

    #[test]
    fn test_15_fixture_pin_rejects_truncated_and_edited_copies() {
        let rows = test_15_validate_fixture_pin(TEST_15_LAYOUT_FIXTURE)
            .expect("canonical pinned fixture must pass calibration");
        assert_eq!(rows.len(), TEST_15_FIXTURE_CASE_COUNT);

        // Truncated copy (dropping the final row) must fail calibration.
        let truncated: String = TEST_15_LAYOUT_FIXTURE
            .lines()
            .take(TEST_15_FIXTURE_CASE_COUNT)
            .map(|l| format!("{l}\n"))
            .collect();
        assert!(
            test_15_validate_fixture_pin(&truncated).is_err(),
            "truncated fixture copy must fail pin validation"
        );

        // Single-byte edited copy (50.8 -> 50.9) must fail calibration.
        let edited = TEST_15_LAYOUT_FIXTURE.replacen("50.8", "50.9", 1);
        assert_ne!(edited, TEST_15_LAYOUT_FIXTURE);
        assert!(
            test_15_validate_fixture_pin(&edited).is_err(),
            "edited fixture copy must fail pin validation"
        );

        // Corrupted schema header must fail calibration.
        let bad_schema = TEST_15_LAYOUT_FIXTURE.replacen("kind\tname", "type\tname", 1);
        assert!(
            test_15_validate_fixture_pin(&bad_schema).is_err(),
            "corrupted schema header must fail pin validation"
        );
    }

    #[test]
    fn test_15_page_sizes_and_unknown_paper_refusal() {
        let rows = test_15_validate_fixture_pin(TEST_15_LAYOUT_FIXTURE).unwrap();
        let page_rows: Vec<_> = rows.into_iter().filter(|r| r[0] == "page_size").collect();
        assert_eq!(page_rows.len(), 4);

        for [_, name, args, expected] in page_rows {
            let parts: Vec<&str> = args.split(',').collect();
            let size_name = parts[0];
            let landscape = parts[1] == "1";
            let custom_w: f64 = parts[2].parse().unwrap();
            let custom_h: f64 = parts[3].parse().unwrap();

            let rust_res = resolve_page_size(size_name, landscape, custom_w, custom_h);
            let mut ffi_out = [MaybeUninit::<f64>::uninit(); 2];
            let ffi_rc = unsafe {
                narwhal_pure_core_print2d_page_size_v1(
                    size_name.as_ptr(),
                    size_name.len(),
                    u8::from(landscape),
                    custom_w,
                    custom_h,
                    ffi_out.as_mut_ptr().cast::<f64>(),
                )
            };

            if let Some(rest) = expected.strip_prefix("ok:") {
                let dims: Vec<f64> = rest.split(',').map(|s| s.parse().unwrap()).collect();
                assert_eq!(rust_res, Ok((dims[0], dims[1])), "case {name}");
                assert_eq!(ffi_rc, OK, "ffi case {name}");
                assert_eq!(unsafe { ffi_out[0].assume_init() }, dims[0], "ffi w {name}");
                assert_eq!(unsafe { ffi_out[1].assume_init() }, dims[1], "ffi h {name}");
            } else if let Some(rest) = expected.strip_prefix("err:") {
                let want_err: i32 = rest.parse().unwrap();
                assert_eq!(want_err, ERR_UNKNOWN_PAPER_SIZE, "case {name}");
                assert_eq!(rust_res, Err(ERR_UNKNOWN_PAPER_SIZE), "case {name}");
                assert_eq!(ffi_rc, ERR_UNKNOWN_PAPER_SIZE, "ffi case {name}");
            } else {
                panic!("unexpected fixture expected value {expected:?}");
            }
        }
    }

    #[test]
    fn test_15_inch_layout_and_perspective_refusal() {
        let rows = test_15_validate_fixture_pin(TEST_15_LAYOUT_FIXTURE).unwrap();
        let layout_rows: Vec<_> = rows.into_iter().filter(|r| r[0] == "layout_page").collect();
        assert_eq!(layout_rows.len(), 2);

        // Literal independent controls (never derived from unit_mm):
        // 2-inch source line at scale=1.0 on Letter Landscape -> (279.4, 215.9),
        // scale=25.4, PAPER_UNIT_IN, seg_counts=[1], delta_x=50.8 mm.
        let top = ParallelView {
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
            center: [0.0, 0.0, 0.0],
            width: 200.0,
            height: 150.0,
            perspective: false,
        };
        let line_pts = pack_4d(&[[0.0, 0.0, 0.0, 1.0], [2.0, 0.0, 0.0, 1.0]]);
        let out = layout_page(
            &top,
            "Letter",
            true,
            210.0,
            297.0,
            false,
            false,
            1.0,
            0.0,
            "Inches",
            &[1],
            &[2],
            &line_pts,
        )
        .unwrap();
        assert_eq!((out.width_mm, out.height_mm), (279.4, 215.9));
        assert_eq!(out.paper_unit, PAPER_UNIT_IN);
        assert_eq!(out.seg_counts, vec![1]);
        assert_eq!(out.beziers_2d.len(), 1);
        let dx = out.beziers_2d[0][3][0] - out.beziers_2d[0][0][0];
        let scale_ok = (out.scale - 25.4).abs() < 1e-12;
        let dx_ok = (dx - 50.8).abs() < 1e-12;
        assert!(
            scale_ok && dx_ok,
            "expected literal scale=25.4 and 50.8 mm segment for 2-inch line at scale=1, got scale={} and dx={dx}",
            out.scale
        );

        // Perspective view refusal on both layout_page and FFI export.
        let persp = ParallelView {
            perspective: true,
            ..top
        };
        assert_eq!(
            layout_page(
                &persp,
                "Letter",
                true,
                210.0,
                297.0,
                false,
                true,
                1.0,
                0.0,
                "Millimeters",
                &[],
                &[],
                &[],
            )
            .unwrap_err(),
            ERR_PERSPECTIVE
        );
        let size = b"Letter";
        let unit = b"Millimeters";
        let mut meta = [MaybeUninit::<f64>::uninit(); 3];
        let mut punit = MaybeUninit::<u8>::uninit();
        let mut total_bez = MaybeUninit::<usize>::uninit();
        let ffi_rc = unsafe {
            narwhal_pure_core_print2d_layout_v1(
                persp.xaxis.as_ptr(),
                persp.yaxis.as_ptr(),
                persp.center.as_ptr(),
                persp.width,
                persp.height,
                1,
                size.as_ptr(),
                size.len(),
                1,
                210.0,
                297.0,
                0,
                1,
                1.0,
                0.0,
                unit.as_ptr(),
                unit.len(),
                0,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                0,
                meta.as_mut_ptr().cast::<f64>(),
                punit.as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                total_bez.as_mut_ptr(),
            )
        };
        assert_eq!(ffi_rc, ERR_PERSPECTIVE);
    }

    #[test]
    fn test_15_resolve_objects_visibility_width_and_print_color() {
        let rows = test_15_validate_fixture_pin(TEST_15_LAYOUT_FIXTURE).unwrap();
        let style_rows: Vec<_> = rows
            .into_iter()
            .filter(|r| r[0] == "resolve_objects")
            .collect();
        assert_eq!(style_rows.len(), 1);

        let flags: [u8; 6] = [1, 1, 1, 0, 1, 1];
        let sources: [i32; 9] = [1, 1, 1, 0, 0, 0, 0, 2, 0];
        let weights: [f64; 6] = [0.50, 0.0, 0.0, 0.0, 0.0, -1.0];
        let colors: [u8; 36] = [
            10, 20, 30, 255, 0, 0, 1, 2, 3, 4, 5, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 255, 0, 0, 0, 0,
        ];
        let mut out_p = [MaybeUninit::<u8>::uninit(); 3];
        let mut out_w = [MaybeUninit::<f64>::uninit(); 3];
        let mut out_rgb = [MaybeUninit::<f64>::uninit(); 9];
        let rc = unsafe {
            narwhal_pure_core_print2d_resolve_objects_v1(
                COLOR_MODE_PRINT,
                0.13,
                3,
                flags.as_ptr(),
                sources.as_ptr(),
                weights.as_ptr(),
                colors.as_ptr(),
                out_p.as_mut_ptr().cast::<u8>(),
                out_w.as_mut_ptr().cast::<f64>(),
                out_rgb.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc, OK);

        let printable = [
            unsafe { out_p[0].assume_init() } != 0,
            unsafe { out_p[1].assume_init() } != 0,
            unsafe { out_p[2].assume_init() } != 0,
        ];
        assert_eq!(printable, [true, false, false]);

        let width0 = unsafe { out_w[0].assume_init() };
        assert!(
            (width0 - 0.50).abs() < 1e-12,
            "expected literal width0=0.50, got {width0}"
        );

        let rgb0 = [
            unsafe { out_rgb[0].assume_init() },
            unsafe { out_rgb[1].assume_init() },
            unsafe { out_rgb[2].assume_init() },
        ];
        assert_eq!(rgb0, [1.0, 0.0, 0.0]);

        // Direct Rust helpers agree with the FFI resolution.
        assert_eq!(resolve_width(1, 0.50, 0.0, 0.13), Some(0.50));
        assert_eq!(resolve_width(0, 0.0, -1.0, 0.13), None);
        assert_eq!(
            resolve_rgb(
                COLOR_MODE_PRINT,
                1,
                1,
                [10, 20, 30],
                [255, 0, 0],
                [1, 2, 3],
                [4, 5, 6],
            ),
            [1.0, 0.0, 0.0]
        );
    }
}

#[cfg(test)]
mod bezier_points_tests {
    use super::*;

    fn at(pts: &[f64], degree: usize, t: f64) -> Vec3 {
        // The first span's rational point at t.
        let h: Vec<Vec4> = pts[..4 * (degree + 1)]
            .chunks_exact(4)
            .map(|c| [c[0], c[1], c[2], c[3]])
            .collect();
        eval_rational(&h, t)
    }

    /// The openNURBS unit circle (degree 2, 9 CVs, interior knots doubled) is 4 exact
    /// quarter arcs; an unclamped/uniform cubic is split at every knot; the result
    /// sits on the curve (the circle's span midpoints at radius 1).
    #[test]
    fn piecewise_bezier_points_are_exact() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let xy = [
            (1., 0., 1.),
            (1., 1., w),
            (0., 1., 1.),
            (-1., 1., w),
            (-1., 0., 1.),
            (-1., -1., w),
            (0., -1., 1.),
            (1., -1., w),
            (1., 0., 1.),
        ];
        let cvs: Vec<f64> = xy
            .iter()
            .flat_map(|&(x, y, w)| [x * w, y * w, 0.0, w])
            .collect();
        let knots = [0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];
        let pts = nurbs_bezier_points(3, &knots, &cvs).unwrap();
        assert_eq!(pts.len() / 4, 9, "4 spans of degree 2");
        for s in 0..4 {
            let p = at(&pts[8 * s..], 2, 0.5);
            assert!(
                ((p[0] * p[0] + p[1] * p[1]).sqrt() - 1.0).abs() < 1e-12,
                "{p:?}"
            );
        }
        // A uniform cubic with 6 CVs: knots 0..7 (domain [2, 5], 3 spans).
        let cvs: Vec<f64> = (0..6)
            .flat_map(|i| [i as f64, (i * i) as f64, 0.0, 1.0])
            .collect();
        let knots: Vec<f64> = (0..8).map(f64::from).collect();
        let pts = nurbs_bezier_points(4, &knots, &cvs).unwrap();
        assert_eq!(pts.len() / 4, 10, "3 cubic spans");
        // The curve start (t = 2): (P0 + 4 P1 + P2) / 6.
        let s = at(&pts, 3, 0.0);
        assert!(
            (s[0] - 1.0).abs() < 1e-12 && (s[1] - 4.0 / 3.0).abs() < 1e-12,
            "{s:?}"
        );
        assert!(nurbs_bezier_points(4, &knots[..7], &cvs).is_none());
    }
}
