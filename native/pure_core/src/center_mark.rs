//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact center-mark computation for circles, circular arcs, and circular
//! cylinder master edges.
//!
//! Every center, radius, and plane basis is computed strictly from exact
//! analytic parameters, exact rational NURBS curve evaluation
//! (`crate::nearest::Nurbs`), or exact master surface/edge parameters—never
//! from a bounding box or a faceted display mesh.

use crate::nearest::{Nurbs, MAX_ORDER};
use crate::nearest_record::read_arc;
use crate::nurbs_record;
use crate::unitformat::{format_length, UnitFormatError};

/// Maximum number of control points accepted in one NURBS curve input.
pub const MAX_CENTER_MARK_CVS: usize = 65_536;

/// Maximum UTF-8 byte length of an annotation style name.
pub const MAX_STYLE_NAME_BYTES: usize = 1_024;

/// Maximum number of styles in one annotation style table.
pub const MAX_ANNOTATION_STYLES: usize = 4_096;

const EPS_LEN: f64 = 1e-12;
const REL_TOL: f64 = 1e-9;
const TANGENT_ORTHO_TOL: f64 = 1e-8;
const BASIS_ORTHO_TOL: f64 = 1e-6;

/// Three-dimensional point or vector in model coordinates.
pub type Point3 = [f64; 3];

/// Exact 3D line segment between two endpoints.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineSegment3 {
    pub start: Point3,
    pub end: Point3,
}

/// Right-handed orthonormal plane basis of a circular curve or edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CirclePlaneBasis {
    pub origin: Point3,
    pub x_axis: Point3,
    pub y_axis: Point3,
    pub normal: Point3,
}

impl CirclePlaneBasis {
    /// Validate and orthonormalize an explicit basis `(origin, x_axis, y_axis, normal)`.
    pub fn from_axes(
        origin: Point3,
        x_axis: Point3,
        y_axis: Point3,
        normal: Point3,
    ) -> Result<Self, CenterMarkError> {
        if !all_finite(&origin)
            || !all_finite(&x_axis)
            || !all_finite(&y_axis)
            || !all_finite(&normal)
        {
            return Err(CenterMarkError::NonFinite);
        }
        let x_len = norm(x_axis);
        let y_len = norm(y_axis);
        let n_len = norm(normal);
        if (x_len - 1.0).abs() > BASIS_ORTHO_TOL
            || (y_len - 1.0).abs() > BASIS_ORTHO_TOL
            || (n_len - 1.0).abs() > BASIS_ORTHO_TOL
        {
            return Err(CenterMarkError::InvalidBasis);
        }
        let nx = normalize(x_axis).ok_or(CenterMarkError::InvalidBasis)?;
        let ny_raw = normalize(y_axis).ok_or(CenterMarkError::InvalidBasis)?;
        let nn = normalize(normal).ok_or(CenterMarkError::InvalidBasis)?;
        if dot(nx, ny_raw).abs() > BASIS_ORTHO_TOL
            || dot(nx, nn).abs() > BASIS_ORTHO_TOL
            || dot(ny_raw, nn).abs() > BASIS_ORTHO_TOL
        {
            return Err(CenterMarkError::InvalidBasis);
        }
        // Check right-handed orientation.
        if dot(cross(nx, ny_raw), nn) <= 0.99 {
            return Err(CenterMarkError::InvalidBasis);
        }
        // Orthonormalize via Gram-Schmidt so axes are machine-precision unit orthogonal.
        let x_perp = sub(nx, scale(nn, dot(nx, nn)));
        let ux = normalize(x_perp).ok_or(CenterMarkError::InvalidBasis)?;
        let uy = normalize(cross(nn, ux)).ok_or(CenterMarkError::InvalidBasis)?;
        Ok(Self {
            origin,
            x_axis: ux,
            y_axis: uy,
            normal: nn,
        })
    }

    /// Build a deterministic right-handed orthonormal basis from `origin`,
    /// `normal`, and an optional reference `x_axis` projected onto the plane.
    pub fn from_normal(
        origin: Point3,
        normal: Point3,
        ref_x_axis: Option<Point3>,
    ) -> Result<Self, CenterMarkError> {
        if !all_finite(&origin) || !all_finite(&normal) {
            return Err(CenterMarkError::NonFinite);
        }
        let nn = normalize(normal).ok_or(CenterMarkError::DegenerateGeometry)?;
        let x_proj = if let Some(rx) = ref_x_axis {
            if !all_finite(&rx) {
                return Err(CenterMarkError::NonFinite);
            }
            let proj = sub(rx, scale(nn, dot(rx, nn)));
            if norm(proj) <= EPS_LEN {
                return Err(CenterMarkError::InvalidBasis);
            }
            proj
        } else {
            let candidate = if nn[0].abs() < 0.99 {
                [1.0, 0.0, 0.0]
            } else {
                [0.0, 1.0, 0.0]
            };
            sub(candidate, scale(nn, dot(candidate, nn)))
        };
        let ux = normalize(x_proj).ok_or(CenterMarkError::InvalidBasis)?;
        let uy = normalize(cross(nn, ux)).ok_or(CenterMarkError::InvalidBasis)?;
        Ok(Self {
            origin,
            x_axis: ux,
            y_axis: uy,
            normal: nn,
        })
    }
}

/// Exact extracted circle/arc geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExactCircle {
    pub basis: CirclePlaneBasis,
    pub radius: f64,
}

/// Styling parameters driving center mark cross and extension lines.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationStyle {
    pub name: String,
    pub mark_size: f64,
    pub show_center_lines: bool,
    pub center_line_extension: f64,
    pub gap: f64,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            name: "Default".to_owned(),
            mark_size: 0.5,
            show_center_lines: true,
            center_line_extension: 0.25,
            gap: 0.125,
        }
    }
}

impl AnnotationStyle {
    /// Construct a new style with explicit parameters.
    pub fn new(
        name: impl Into<String>,
        mark_size: f64,
        show_center_lines: bool,
        center_line_extension: f64,
        gap: f64,
    ) -> Self {
        Self {
            name: name.into(),
            mark_size,
            show_center_lines,
            center_line_extension,
            gap,
        }
    }

    /// Validate that all numeric style parameters are finite and in range.
    pub fn validate(&self) -> Result<(), CenterMarkError> {
        let trimmed = self.name.trim();
        if trimmed.is_empty() || self.name.len() > MAX_STYLE_NAME_BYTES {
            return Err(CenterMarkError::InvalidStyle);
        }
        if !self.mark_size.is_finite()
            || !self.center_line_extension.is_finite()
            || !self.gap.is_finite()
        {
            return Err(CenterMarkError::NonFinite);
        }
        if self.mark_size <= 0.0 || self.center_line_extension < 0.0 || self.gap < 0.0 {
            return Err(CenterMarkError::InvalidStyle);
        }
        Ok(())
    }
}

/// Table of named annotation styles (case-insensitive trimmed lookup).
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationStyleTable {
    styles: Vec<AnnotationStyle>,
}

impl Default for AnnotationStyleTable {
    fn default() -> Self {
        Self {
            styles: vec![AnnotationStyle::default()],
        }
    }
}

impl AnnotationStyleTable {
    /// Create a table initialized with the given styles (at least one valid style).
    pub fn from_styles(styles: Vec<AnnotationStyle>) -> Result<Self, CenterMarkError> {
        if styles.is_empty() || styles.len() > MAX_ANNOTATION_STYLES {
            return Err(CenterMarkError::InvalidStyle);
        }
        let mut table = Self {
            styles: Vec::with_capacity(styles.len()),
        };
        for style in styles {
            table.upsert(style)?;
        }
        Ok(table)
    }

    /// Look up a style by name (case-insensitive ASCII match after trimming).
    pub fn get(&self, name: &str) -> Option<&AnnotationStyle> {
        let needle = name.trim();
        self.styles
            .iter()
            .find(|s| s.name.trim().eq_ignore_ascii_case(needle))
    }

    /// Insert or update a validated style in the table.
    pub fn upsert(&mut self, style: AnnotationStyle) -> Result<(), CenterMarkError> {
        style.validate()?;
        let needle = style.name.trim().to_owned();
        if let Some(slot) = self
            .styles
            .iter_mut()
            .find(|s| s.name.trim().eq_ignore_ascii_case(&needle))
        {
            *slot = style;
            return Ok(());
        }
        if self.styles.len() >= MAX_ANNOTATION_STYLES {
            return Err(CenterMarkError::InvalidStyle);
        }
        self.styles.push(style);
        Ok(())
    }

    /// All styles currently registered in the table.
    pub fn styles(&self) -> &[AnnotationStyle] {
        &self.styles
    }
}

/// Generated exact 3D center mark geometry.
#[derive(Clone, Debug, PartialEq)]
pub struct CenterMarkGeometry {
    pub center: Point3,
    pub radius: f64,
    pub basis: CirclePlaneBasis,
    pub cross_segments: [LineSegment3; 2],
    pub extension_segments: Vec<LineSegment3>,
}

/// Exact geometric input describing a candidate circle, circular arc, or
/// circular cylinder master edge.
#[derive(Clone, Copy, Debug)]
pub enum CircularInput<'a> {
    /// Exact analytic circle or arc in a 3D plane.
    AnalyticCircle {
        center: Point3,
        x_axis: Point3,
        y_axis: Point3,
        normal: Point3,
        radius: f64,
    },
    /// Exact NURBS curve in openNURBS homogeneous form (`[x*w, y*w, z*w, w]`).
    /// Accepts either openNURBS knot count `cv_count + order - 2` or full
    /// clamped knot count `cv_count + order`.
    NurbsCurve {
        order: usize,
        knots: &'a [f64],
        cvs: &'a [f64],
        rational: bool,
    },
    /// Exact NURBS curve given as Euclidean poles `[x, y, z, ...]` and
    /// optional positive weights, with either openNURBS or full clamped knots.
    NurbsEuclidean {
        degree: usize,
        poles: &'a [f64],
        weights: Option<&'a [f64]>,
        knots: &'a [f64],
    },
    /// Encoded openNURBS binary object record (`ON_ArcCurve` or `ON_NurbsCurve`).
    OpenNurbsRecord(&'a [u8]),
    /// Exact circular edge of a cylinder or analytic master solid.
    CylinderEdgeMaster {
        axis_point: Point3,
        axis_dir: Point3,
        radius: f64,
        ref_x_axis: Option<Point3>,
    },
}

/// Errors produced when validating or extracting a center mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CenterMarkError {
    NonFinite,
    DegenerateGeometry,
    InvalidBasis,
    InvalidNurbs,
    NonCircular,
    InvalidStyle,
}

#[inline]
fn all_finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

#[inline]
fn sub(a: Point3, b: Point3) -> Point3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn add(a: Point3, b: Point3) -> Point3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn scale(a: Point3, s: f64) -> Point3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn dot(a: Point3, b: Point3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross(a: Point3, b: Point3) -> Point3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn norm(a: Point3) -> f64 {
    dot(a, a).sqrt()
}

fn normalize(a: Point3) -> Option<Point3> {
    let len = norm(a);
    if !len.is_finite() || len <= EPS_LEN {
        return None;
    }
    let out = [a[0] / len, a[1] / len, a[2] / len];
    all_finite(&out).then_some(out)
}

fn normalize_unit(a: Point3) -> Option<Point3> {
    if !all_finite(&a) {
        return None;
    }
    let m = a[0].abs().max(a[1].abs()).max(a[2].abs());
    if m <= 0.0 {
        return None;
    }
    let s = [a[0] / m, a[1] / m, a[2] / m];
    let len = norm(s);
    if !len.is_finite() || len <= 0.0 {
        return None;
    }
    let out = [s[0] / len, s[1] / len, s[2] / len];
    all_finite(&out).then_some(out)
}

#[inline]
fn dist(a: Point3, b: Point3) -> f64 {
    norm(sub(a, b))
}

/// Extract the exact circle center, radius, and plane basis from a circular
/// curve or cylinder master edge. Rejects non-circular curves cleanly.
pub fn extract_exact_circle(input: CircularInput<'_>) -> Result<ExactCircle, CenterMarkError> {
    match input {
        CircularInput::AnalyticCircle {
            center,
            x_axis,
            y_axis,
            normal,
            radius,
        } => {
            if !radius.is_finite() {
                return Err(CenterMarkError::NonFinite);
            }
            if radius <= EPS_LEN {
                return Err(CenterMarkError::DegenerateGeometry);
            }
            let basis = CirclePlaneBasis::from_axes(center, x_axis, y_axis, normal)?;
            Ok(ExactCircle { basis, radius })
        }
        CircularInput::CylinderEdgeMaster {
            axis_point,
            axis_dir,
            radius,
            ref_x_axis,
        } => {
            if !radius.is_finite() {
                return Err(CenterMarkError::NonFinite);
            }
            if radius <= EPS_LEN {
                return Err(CenterMarkError::DegenerateGeometry);
            }
            let basis = CirclePlaneBasis::from_normal(axis_point, axis_dir, ref_x_axis)?;
            Ok(ExactCircle { basis, radius })
        }
        CircularInput::NurbsCurve {
            order,
            knots,
            cvs,
            rational,
        } => extract_from_nurbs_slices(order, knots, cvs, rational),
        CircularInput::NurbsEuclidean {
            degree,
            poles,
            weights,
            knots,
        } => extract_from_euclidean_nurbs(degree, poles, weights, knots),
        CircularInput::OpenNurbsRecord(bytes) => extract_from_record(bytes),
    }
}

/// Build center-mark cross and optional extension-line geometry from an exact
/// circle and an [`AnnotationStyle`].
pub fn build_center_mark(
    circle: &ExactCircle,
    style: &AnnotationStyle,
) -> Result<CenterMarkGeometry, CenterMarkError> {
    style.validate()?;
    if !circle.radius.is_finite() {
        return Err(CenterMarkError::NonFinite);
    }
    if circle.radius <= EPS_LEN {
        return Err(CenterMarkError::DegenerateGeometry);
    }
    let basis = CirclePlaneBasis::from_axes(
        circle.basis.origin,
        circle.basis.x_axis,
        circle.basis.y_axis,
        circle.basis.normal,
    )?;

    let center = basis.origin;
    let half = 0.5 * style.mark_size;
    let cross_x = LineSegment3 {
        start: sub(center, scale(basis.x_axis, half)),
        end: add(center, scale(basis.x_axis, half)),
    };
    let cross_y = LineSegment3 {
        start: sub(center, scale(basis.y_axis, half)),
        end: add(center, scale(basis.y_axis, half)),
    };

    let mut extension_segments = Vec::new();
    if style.show_center_lines {
        let inner = half + style.gap;
        let outer = circle.radius + style.center_line_extension;
        if outer - inner > EPS_LEN {
            let dirs = [
                basis.x_axis,
                scale(basis.x_axis, -1.0),
                basis.y_axis,
                scale(basis.y_axis, -1.0),
            ];
            extension_segments.reserve(4);
            for dir in dirs {
                extension_segments.push(LineSegment3 {
                    start: add(center, scale(dir, inner)),
                    end: add(center, scale(dir, outer)),
                });
            }
        }
    }

    if !all_finite(&cross_x.start)
        || !all_finite(&cross_x.end)
        || !all_finite(&cross_y.start)
        || !all_finite(&cross_y.end)
        || extension_segments
            .iter()
            .any(|seg| !all_finite(&seg.start) || !all_finite(&seg.end))
    {
        return Err(CenterMarkError::NonFinite);
    }

    Ok(CenterMarkGeometry {
        center,
        radius: circle.radius,
        basis,
        cross_segments: [cross_x, cross_y],
        extension_segments,
    })
}

/// Extract the exact circle/arc/edge center and immediately build its center mark.
pub fn compute_center_mark(
    input: CircularInput<'_>,
    style: &AnnotationStyle,
) -> Result<CenterMarkGeometry, CenterMarkError> {
    style.validate()?;
    let circle = extract_exact_circle(input)?;
    build_center_mark(&circle, style)
}

/// Format an annotation measurement length for display using `pure_core::unitformat`.
pub fn format_annotation_length(
    value: f64,
    mode: &str,
    precision: i64,
) -> Result<String, UnitFormatError> {
    format_length(value, mode, precision)
}

fn extract_from_record(bytes: &[u8]) -> Result<ExactCircle, CenterMarkError> {
    let stripped = nurbs_record::without_user_data(bytes);
    let data = stripped.as_deref().unwrap_or(bytes);
    if let Some(arc) = read_arc(data) {
        if !arc.radius.is_finite() || !arc.angle.0.is_finite() || !arc.angle.1.is_finite() {
            return Err(CenterMarkError::NonFinite);
        }
        if arc.radius <= EPS_LEN || (arc.angle.1 - arc.angle.0).abs() <= EPS_LEN {
            return Err(CenterMarkError::DegenerateGeometry);
        }
        let basis = CirclePlaneBasis::from_axes(arc.origin, arc.xaxis, arc.yaxis, arc.zaxis)?;
        return Ok(ExactCircle {
            basis,
            radius: arc.radius,
        });
    }
    if let Some(rec) = nurbs_record::read(data) {
        if rec.cv_count > MAX_CENTER_MARK_CVS || rec.order < 2 || rec.order > MAX_ORDER {
            return Err(CenterMarkError::InvalidNurbs);
        }
        let mut knots = vec![0.0_f64; rec.knot_count];
        let mut cvs = vec![0.0_f64; rec.cv_doubles()];
        rec.write(&mut knots, &mut cvs);
        return extract_from_nurbs_slices(rec.order, &knots, &cvs, rec.rational);
    }
    Err(CenterMarkError::NonCircular)
}

fn extract_from_euclidean_nurbs(
    degree: usize,
    poles: &[f64],
    weights: Option<&[f64]>,
    knots: &[f64],
) -> Result<ExactCircle, CenterMarkError> {
    let order = degree.checked_add(1).ok_or(CenterMarkError::InvalidNurbs)?;
    if degree < 1 || order > MAX_ORDER || !poles.len().is_multiple_of(3) {
        return Err(CenterMarkError::InvalidNurbs);
    }
    let cv_count = poles.len() / 3;
    if cv_count < order || cv_count > MAX_CENTER_MARK_CVS {
        return Err(CenterMarkError::InvalidNurbs);
    }
    if !all_finite(poles) || !all_finite(knots) {
        return Err(CenterMarkError::NonFinite);
    }
    let mut cvs = Vec::with_capacity(cv_count * 4);
    let mut rational = false;
    match weights {
        Some(ws) => {
            if ws.len() != cv_count {
                return Err(CenterMarkError::InvalidNurbs);
            }
            if !all_finite(ws) {
                return Err(CenterMarkError::NonFinite);
            }
            for (pole, &w) in poles.chunks_exact(3).zip(ws.iter()) {
                if w <= 0.0 {
                    return Err(CenterMarkError::InvalidNurbs);
                }
                if (w - 1.0).abs() > 0.0 {
                    rational = true;
                }
                cvs.push(pole[0] * w);
                cvs.push(pole[1] * w);
                cvs.push(pole[2] * w);
                cvs.push(w);
            }
        }
        None => {
            for pole in poles.chunks_exact(3) {
                cvs.push(pole[0]);
                cvs.push(pole[1]);
                cvs.push(pole[2]);
                cvs.push(1.0);
            }
        }
    }
    extract_from_nurbs_slices(order, knots, &cvs, rational)
}

fn resolve_open_knots(
    order: usize,
    cv_count: usize,
    knots: &[f64],
) -> Result<&[f64], CenterMarkError> {
    if !all_finite(knots) {
        return Err(CenterMarkError::NonFinite);
    }
    let expected_open = cv_count
        .checked_add(order)
        .and_then(|v| v.checked_sub(2))
        .ok_or(CenterMarkError::InvalidNurbs)?;
    let expected_full = cv_count
        .checked_add(order)
        .ok_or(CenterMarkError::InvalidNurbs)?;
    if knots.len() == expected_open {
        Ok(knots)
    } else if knots.len() == expected_full && knots.len() >= 2 {
        if knots.windows(2).any(|w| w[1] < w[0]) {
            return Err(CenterMarkError::InvalidNurbs);
        }
        let first_eq = knots.first() == knots.get(1);
        let last_eq = knots.last() == knots.get(knots.len() - 2);
        if !first_eq || !last_eq {
            return Err(CenterMarkError::InvalidNurbs);
        }
        Ok(&knots[1..knots.len() - 1])
    } else {
        Err(CenterMarkError::InvalidNurbs)
    }
}

fn extract_from_nurbs_slices(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
) -> Result<ExactCircle, CenterMarkError> {
    if !(2..=MAX_ORDER).contains(&order) || !cvs.len().is_multiple_of(4) {
        return Err(CenterMarkError::InvalidNurbs);
    }
    let cv_count = cvs.len() / 4;
    if cv_count < order || cv_count > MAX_CENTER_MARK_CVS {
        return Err(CenterMarkError::InvalidNurbs);
    }
    if !all_finite(cvs) {
        return Err(CenterMarkError::NonFinite);
    }
    let open_knots = resolve_open_knots(order, cv_count, knots)?;
    let nurbs =
        Nurbs::new(order, open_knots, cvs, rational).ok_or(CenterMarkError::InvalidNurbs)?;
    // A straight line (order 2, non-rational) can never form a circular arc.
    if order == 2 && !rational {
        return Err(CenterMarkError::NonCircular);
    }
    let (t0, t1) = nurbs.domain();
    if !t0.is_finite() || !t1.is_finite() || t1 <= t0 {
        return Err(CenterMarkError::InvalidNurbs);
    }

    // Evaluate candidate parameters across the domain to pick the best
    // well-separated 3-point triangle for the exact circumcenter.
    const FRACS: [f64; 7] = [0.0, 0.25, 1.0 / 3.0, 0.5, 2.0 / 3.0, 0.75, 1.0];
    let mut pts = [[0.0_f64; 3]; 7];
    for (slot, &f) in pts.iter_mut().zip(FRACS.iter()) {
        let t = t0 + f * (t1 - t0);
        let p = nurbs.point(t);
        if !all_finite(&p) {
            return Err(CenterMarkError::NonCircular);
        }
        *slot = p;
    }

    let mut best_triple: Option<(Point3, Point3, Point3)> = None;
    let mut best_score = 0.0_f64;
    for i in 0..pts.len() {
        for j in (i + 1)..pts.len() {
            for k in (j + 1)..pts.len() {
                let a = sub(pts[j], pts[i]);
                let b = sub(pts[k], pts[i]);
                let c = sub(pts[k], pts[j]);
                let min_edge_sq = dot(a, a).min(dot(b, b)).min(dot(c, c));
                if min_edge_sq <= 0.0 {
                    continue;
                }
                let area_vec = cross(a, b);
                let area_sq = dot(area_vec, area_vec);
                let score = area_sq * min_edge_sq;
                if score.is_finite() && score > best_score {
                    best_score = score;
                    best_triple = Some((pts[i], pts[j], pts[k]));
                }
            }
        }
    }

    let (p_a, p_b, p_c) = best_triple.ok_or(CenterMarkError::NonCircular)?;
    let (center, radius, normal) = circumcenter_3d(p_a, p_b, p_c)?;

    // Verify exact circularity across every knot span in [t0, t1].
    verify_nurbs_circularity(&nurbs, open_knots, order, cv_count, center, radius, normal)?;

    let basis = CirclePlaneBasis::from_normal(center, normal, None)?;
    Ok(ExactCircle { basis, radius })
}

/// Exact 3D circumcenter, radius, and unit plane normal of three non-collinear
/// points `a`, `b`, `c`:
///
/// `C = A + ((|B - A|^2 (C - A) - |C - A|^2 (B - A)) x ((B - A) x (C - A))) / (2 |n|^2)`
fn circumcenter_3d(
    a_pt: Point3,
    b_pt: Point3,
    c_pt: Point3,
) -> Result<(Point3, f64, Point3), CenterMarkError> {
    let u = sub(b_pt, a_pt);
    let v = sub(c_pt, a_pt);
    let w = sub(c_pt, b_pt);
    let u2 = dot(u, u);
    let v2 = dot(v, v);
    let w2 = dot(w, w);
    let scale_sq = u2.max(v2).max(w2);
    if !scale_sq.is_finite() || scale_sq <= 0.0 {
        return Err(CenterMarkError::NonCircular);
    }
    let scale_len = scale_sq.sqrt();
    if !scale_len.is_finite() || scale_len <= 0.0 {
        return Err(CenterMarkError::NonCircular);
    }

    // Scale edges by 1 / scale_len before computing cross product and normal
    // so small circular arcs (e.g. radius 1e-7) are never clipped by EPS_LEN.
    let us = scale(u, 1.0 / scale_len);
    let vs = scale(v, 1.0 / scale_len);
    let ns = cross(us, vs);
    let ns2 = dot(ns, ns);
    if !ns2.is_finite() || ns2 <= 1e-24 {
        return Err(CenterMarkError::NonCircular);
    }
    let normal = normalize_unit(ns).ok_or(CenterMarkError::NonCircular)?;

    let us2 = dot(us, us);
    let vs2 = dot(vs, vs);
    let num_scaled = sub(scale(vs, us2), scale(us, vs2));
    let offset = scale(cross(num_scaled, ns), scale_len / (2.0 * ns2));
    let center = add(a_pt, offset);
    if !all_finite(&center) {
        return Err(CenterMarkError::NonFinite);
    }
    let radius = dist(center, a_pt);
    if !radius.is_finite() || radius <= EPS_LEN {
        return Err(CenterMarkError::DegenerateGeometry);
    }
    Ok((center, radius, normal))
}

fn verify_nurbs_circularity(
    nurbs: &Nurbs<'_>,
    open_knots: &[f64],
    order: usize,
    cv_count: usize,
    center: Point3,
    radius: f64,
    normal: Point3,
) -> Result<(), CenterMarkError> {
    let total_spans = cv_count
        .checked_sub(order)
        .and_then(|v| v.checked_add(1))
        .ok_or(CenterMarkError::InvalidNurbs)?;

    let mut nonempty_spans = Vec::with_capacity(total_spans);
    for span in 0..total_spans {
        let sa = open_knots
            .get(span + order - 2)
            .copied()
            .ok_or(CenterMarkError::InvalidNurbs)?;
        let sb = open_knots
            .get(span + order - 1)
            .copied()
            .ok_or(CenterMarkError::InvalidNurbs)?;
        if sb > sa {
            nonempty_spans.push((span, sa, sb));
        }
    }
    if nonempty_spans.is_empty() {
        return Err(CenterMarkError::InvalidNurbs);
    }

    let span_count = nonempty_spans.len();
    let samples_per_span = if span_count <= 64 {
        (24 / span_count).max(8)
    } else if span_count <= 512 {
        4
    } else {
        2
    };

    let radial_tol = REL_TOL * radius + EPS_LEN;
    let plane_tol = REL_TOL * radius + EPS_LEN;
    let ortho_tol = TANGENT_ORTHO_TOL * radius + EPS_LEN;
    let mut winding_sign: Option<f64> = None;

    for &(span, sa, sb) in &nonempty_spans {
        let span_width = sb - sa;
        for step in 0..=samples_per_span {
            let t = if step == samples_per_span {
                sb
            } else {
                sa + span_width * (step as f64 / samples_per_span as f64)
            };
            let [p, d1] = nurbs.point_and_tangent_in_span(span, t);
            if !all_finite(&p) || !all_finite(&d1) {
                return Err(CenterMarkError::NonCircular);
            }
            let radial = sub(p, center);
            let r_actual = norm(radial);
            if (r_actual - radius).abs() > radial_tol {
                return Err(CenterMarkError::NonCircular);
            }
            if dot(radial, normal).abs() > plane_tol {
                return Err(CenterMarkError::NonCircular);
            }
            // Scale derivative by span width so tangent validation is independent
            // of global knot scaling (e.g. [0, 0, 1e14, 1e14]).
            let d1_span = scale(d1, span_width);
            let tangent = normalize_unit(d1_span).ok_or(CenterMarkError::NonCircular)?;
            if dot(radial, tangent).abs() > ortho_tol {
                return Err(CenterMarkError::NonCircular);
            }
            let w = dot(cross(radial, tangent), normal);
            if w.abs() <= 0.5 * radius {
                return Err(CenterMarkError::NonCircular);
            }
            match winding_sign {
                None => winding_sign = Some(w.signum()),
                Some(sign) => {
                    if w * sign <= 0.0 {
                        return Err(CenterMarkError::NonCircular);
                    }
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rational_quarter_arc_xy(cx: f64, cy: f64, cz: f64, r: f64) -> (Vec<f64>, Vec<f64>) {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let knots = vec![0.0, 0.0, 1.0, 1.0];
        let cvs = vec![
            cx + r,
            cy,
            cz,
            1.0,
            (cx + r) * w,
            (cy + r) * w,
            cz * w,
            w,
            cx,
            cy + r,
            cz,
            1.0,
        ];
        (knots, cvs)
    }

    fn rational_full_circle_xy(cx: f64, cy: f64, cz: f64, r: f64) -> (Vec<f64>, Vec<f64>) {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let q = std::f64::consts::FRAC_PI_2;
        let knots = vec![
            0.0,
            0.0,
            q,
            q,
            2.0 * q,
            2.0 * q,
            3.0 * q,
            3.0 * q,
            4.0 * q,
            4.0 * q,
        ];
        let pts = [
            (cx + r, cy, 1.0),
            ((cx + r) * w, (cy + r) * w, w),
            (cx, cy + r, 1.0),
            ((cx - r) * w, (cy + r) * w, w),
            (cx - r, cy, 1.0),
            ((cx - r) * w, (cy - r) * w, w),
            (cx, cy - r, 1.0),
            ((cx + r) * w, (cy - r) * w, w),
            (cx + r, cy, 1.0),
        ];
        let cvs = pts
            .iter()
            .flat_map(|&(wx, wy, wt)| [wx, wy, cz * wt, wt])
            .collect();
        (knots, cvs)
    }

    #[test]
    fn unit_circle_at_5_5_r3_and_style_extensions() {
        let (knots, cvs) = rational_full_circle_xy(5.0, 5.0, 0.0, 3.0);
        let style = AnnotationStyle::new("Shop", 0.6, true, 0.5, 0.1);
        let mark = compute_center_mark(
            CircularInput::NurbsCurve {
                order: 3,
                knots: &knots,
                cvs: &cvs,
                rational: true,
            },
            &style,
        )
        .expect("exact circle");
        assert!(dist(mark.center, [5.0, 5.0, 0.0]) <= 1e-12);
        assert!((mark.radius - 3.0).abs() <= 1e-12);
        assert_eq!(mark.extension_segments.len(), 4);
        assert!(
            (dist(mark.cross_segments[0].start, mark.cross_segments[0].end) - 0.6).abs() <= 1e-12
        );
        assert!((dist(mark.extension_segments[0].start, mark.center) - 0.4).abs() <= 1e-12);
        assert!((dist(mark.extension_segments[0].end, mark.center) - 3.5).abs() <= 1e-12);
    }

    #[test]
    fn unit_90_degree_arc_center_is_exact_not_bbox_center() {
        let (knots, cvs) = rational_quarter_arc_xy(5.0, 5.0, 0.0, 3.0);
        let mark = compute_center_mark(
            CircularInput::NurbsCurve {
                order: 3,
                knots: &knots,
                cvs: &cvs,
                rational: true,
            },
            &AnnotationStyle::default(),
        )
        .expect("90-degree arc");
        // Bbox center would be (6.5, 6.5, 0.0); exact arc center is (5.0, 5.0, 0.0).
        assert!(dist(mark.center, [5.0, 5.0, 0.0]) <= 1e-12);
        assert!((mark.radius - 3.0).abs() <= 1e-12);
    }

    #[test]
    fn unit_rejects_line_ellipse_and_spline() {
        let line_knots = [0.0, 1.0];
        let line_cvs = [0.0, 0.0, 0.0, 1.0, 4.0, 0.0, 0.0, 1.0];
        assert_eq!(
            extract_exact_circle(CircularInput::NurbsCurve {
                order: 2,
                knots: &line_knots,
                cvs: &line_cvs,
                rational: false,
            }),
            Err(CenterMarkError::NonCircular)
        );

        // Ellipse with rx = 4, ry = 2
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let ell_knots = [0.0, 0.0, 1.0, 1.0];
        let ell_cvs = [
            4.0,
            0.0,
            0.0,
            1.0,
            4.0 * w,
            2.0 * w,
            0.0,
            w,
            0.0,
            2.0,
            0.0,
            1.0,
        ];
        assert_eq!(
            extract_exact_circle(CircularInput::NurbsCurve {
                order: 3,
                knots: &ell_knots,
                cvs: &ell_cvs,
                rational: true,
            }),
            Err(CenterMarkError::NonCircular)
        );

        // Non-rational cubic spline
        let sp_knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let sp_cvs = [
            0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 0.0, 1.0, 2.0, -1.0, 0.0, 1.0, 3.0, 0.0, 0.0, 1.0,
        ];
        assert_eq!(
            extract_exact_circle(CircularInput::NurbsCurve {
                order: 4,
                knots: &sp_knots,
                cvs: &sp_cvs,
                rational: false,
            }),
            Err(CenterMarkError::NonCircular)
        );
    }

    #[test]
    fn unit_formats_length_via_unitformat() {
        let txt = format_annotation_length(3.0, "Decimal", 3).expect("valid format");
        assert_eq!(txt, "3.000");
    }
}
