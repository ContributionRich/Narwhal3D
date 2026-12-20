//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact diameter dimension computation, circularity recognition, and
//! `unitformat`-backed `"Ø<value>"` formatting for `DimDiameter` (#957).
//!
//! # Exact-geometry contract
//!
//! - Recognizes exact analytic circles, exact analytic circular arcs, exact
//!   rational NURBS circles/arcs (via 3D circumcenter + per-span circularity
//!   and planarity verification), and exact circular hole/boss edges of
//!   analytic masters (such as a drilled cylinder face on a solid).
//! - Any attached faceted display proxy mesh is completely ignored; display-proxy-only
//!   geometry without an exact master is refused by name.
//! - Non-circular curves (lines, polylines, ellipses, freeform/non-rational
//!   curves, polycurves, degenerate arcs) are refused cleanly by name and are
//!   never silently approximated.
//! - Stores the exact unrounded `f64` diameter (`2.0 * radius`) and formats
//!   `"Ø<value>"` (U+00D8) via [`crate::unitformat`] only at format time.
//! - Computes diametric dimension-line endpoints spanning both sides of the
//!   circle through the exact center to the dimension text location.

use crate::detmath::DetMath;
use std::f64::consts::PI;
use std::fmt;

use crate::nearest::Nurbs;
use crate::nearest_record::read_arc;
use crate::nurbs_record::{read as read_nurbs, read_line, read_polyline, without_user_data};
use crate::unitformat::{format_checked, DisplayMode, UnitFormatError};

/// Unicode diameter symbol U+00D8 (`Ø`).
pub const DIAMETER_SYMBOL: char = '\u{00D8}';

/// Maximum knot spans checked in a single NURBS curve by the exact recognizer.
pub const MAX_RECOGNIZER_SPANS: usize = 4096;

/// Maximum UTF-8 bytes allowed in an annotation style name.
pub const MAX_STYLE_NAME_BYTES: usize = 16_384;

/// Number of evaluation subdivisions per non-empty NURBS knot span (`SAMPLES_PER_SPAN + 1` points).
const SPAN_SUBDIVISIONS: usize = 8;

/// Relative tolerance for exact circularity, planarity, and axis alignment checks.
const CIRCULAR_REL_TOL: f64 = 1e-9;

/// Minimum non-zero geometric length/area threshold.
const GEOM_EPS: f64 = 1e-12;

/// 3D world point in model units.
pub type Point3 = [f64; 3];

/// 3D vector in model units.
pub type Vec3 = [f64; 3];

/// Typed annotation style controlling how the exact diameter is formatted at display time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnnotationStyleSpec {
    pub name: String,
    pub display_mode: DisplayMode,
    pub precision: i64,
    /// OURS: when `true` in `DisplayMode::Decimal`, trims trailing decimal zeros
    /// after `unitformat` rounds to `precision` (e.g. `"25.00"` -> `"25"` -> `"Ø25"`).
    pub suppress_trailing_zeros: bool,
}

impl Default for AnnotationStyleSpec {
    fn default() -> Self {
        Self {
            name: "Default".to_string(),
            display_mode: DisplayMode::Decimal,
            precision: 2,
            suppress_trailing_zeros: true,
        }
    }
}

/// Faceted display-only tessellation attached to a master object.
///
/// Exact measurement MUST ignore this proxy completely.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayProxyMesh {
    pub vertices: Vec<Point3>,
    pub triangles: Vec<[usize; 3]>,
}

/// Named categories of non-circular geometry refused by `DimDiameter`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NonCircularKind {
    Line,
    Polyline,
    Ellipse,
    FreeformCurve,
    PolyCurve,
    MeshEdge,
    Point,
    Surface,
}

impl NonCircularKind {
    /// Human-readable geometry kind label for named refusals.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Line => "Line",
            Self::Polyline => "Polyline",
            Self::Ellipse => "Ellipse",
            Self::FreeformCurve => "Freeform curve",
            Self::PolyCurve => "PolyCurve",
            Self::MeshEdge => "Mesh edge",
            Self::Point => "Point",
            Self::Surface => "Surface",
        }
    }
}

/// Exact master edge geometry on a solid/B-Rep (never a display proxy).
#[derive(Clone, Debug, PartialEq)]
pub enum MasterEdgeGeometry {
    /// Exact analytic circle edge.
    AnalyticCircle {
        center: Point3,
        normal: Vec3,
        radius: f64,
    },
    /// Exact analytic circular arc edge.
    AnalyticArc {
        center: Point3,
        x_axis: Vec3,
        y_axis: Vec3,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
    },
    /// Exact circular edge on an analytic cylindrical face (e.g. a drilled box hole),
    /// defined by the cylinder axis, exact cylinder radius, and the edge plane.
    CylinderFaceEdge {
        cylinder_origin: Point3,
        cylinder_axis: Vec3,
        cylinder_radius: f64,
        edge_plane_origin: Point3,
        edge_plane_normal: Vec3,
    },
    /// Exact NURBS edge curve (recognized iff circular on every knot span).
    NurbsCurve {
        order: usize,
        knots: Vec<f64>,
        cvs: Vec<f64>,
        rational: bool,
    },
}

/// Geometry input accepted by [`recognize_circular_target`] and [`compute_diameter_dimension`].
#[derive(Clone, Debug, PartialEq)]
pub enum DiameterTarget {
    /// Exact analytic circle.
    AnalyticCircle {
        center: Point3,
        normal: Vec3,
        radius: f64,
    },
    /// Exact analytic circular arc.
    AnalyticArc {
        center: Point3,
        x_axis: Vec3,
        y_axis: Vec3,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
    },
    /// Exact NURBS curve in openNURBS homogeneous form (`[x*w, y*w, z*w, w]`).
    NurbsCurve {
        order: usize,
        knots: Vec<f64>,
        cvs: Vec<f64>,
        rational: bool,
    },
    /// Exact solid/B-Rep master edge, optionally carrying a coarse display proxy
    /// mesh that MUST be ignored during measurement.
    SolidMasterEdge {
        master: MasterEdgeGeometry,
        display_proxy: Option<DisplayProxyMesh>,
    },
    /// Display-proxy-only geometry without an exact master (always refused).
    ProxyOnlyMesh { display_proxy: DisplayProxyMesh },
    /// Explicitly non-circular curve or object kind (always refused by name).
    NonCircular { kind: NonCircularKind },
    /// Encoded openNURBS object record bytes (`ON_ArcCurve`, `ON_NurbsCurve`,
    /// `ON_LineCurve`, `ON_PolylineCurve`).
    EncodedRecord(Vec<u8>),
}

/// Exact recognized circle or circular arc in 3D.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RecognizedCircle {
    pub center: Point3,
    pub normal: Vec3,
    pub x_axis: Vec3,
    pub y_axis: Vec3,
    pub radius: f64,
    pub diameter: f64,
    pub is_full_circle: bool,
    pub arc_span_radians: f64,
}

/// Complete exact diameter dimension packet (exact value, diametric line geometry,
/// and formatted `"Ø<value>"` annotation text).
#[derive(Clone, Debug, PartialEq)]
pub struct DiameterDimension {
    pub circle: RecognizedCircle,
    /// Exact unrounded diameter (`2.0 * circle.radius`).
    pub diameter: f64,
    /// Point on the circle opposite `text_location` (start of the diametric line).
    pub line_start: Point3,
    /// Point on the circle on the side toward `text_location`.
    pub circle_point: Point3,
    /// End of the diametric dimension line (equals `text_location` if outside the
    /// circle, or `circle_point` if `text_location` lies inside/on the circle).
    pub line_end: Point3,
    /// Projected text location in the circle plane.
    pub text_location: Point3,
    /// Formatted annotation string `"Ø<value>"` via [`crate::unitformat`].
    pub formatted_text: String,
}

/// Named errors returned by `DimDiameter` recognition and formatting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DimDiameterError {
    /// Input contains non-finite coordinates, parameters, or scalar values.
    NonFiniteInput(String),
    /// Radius, arc sweep, or frame is degenerate.
    DegenerateGeometry(String),
    /// Selected curve or edge is not circular (refused by kind name).
    NonCircularCurve {
        kind: NonCircularKind,
        detail: String,
    },
    /// Selected geometry only has a faceted display proxy without an exact master.
    ProxyOnlyGeometry(String),
    /// NURBS data is malformed or exceeds recognizer bounds.
    InvalidNurbs(String),
    /// Encoded openNURBS record could not be recognized as an exact circular curve.
    UnrecognizedRecord(String),
    /// Annotation style name or formatting parameters are invalid.
    InvalidStyle(String),
    /// `unitformat` failed to format the computed diameter.
    FormatFailed(String),
}

impl fmt::Display for DimDiameterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFiniteInput(msg)
            | Self::DegenerateGeometry(msg)
            | Self::ProxyOnlyGeometry(msg)
            | Self::InvalidNurbs(msg)
            | Self::UnrecognizedRecord(msg)
            | Self::InvalidStyle(msg)
            | Self::FormatFailed(msg) => write!(f, "{msg}"),
            Self::NonCircularCurve { kind, detail } => {
                write!(
                    f,
                    "DimDiameter: non-circular geometry ({}) cannot be dimensioned: {detail}",
                    kind.label()
                )
            }
        }
    }
}

impl std::error::Error for DimDiameterError {}

#[inline]
fn all_finite(vals: &[f64]) -> bool {
    vals.iter().all(|v| v.is_finite())
}

#[inline]
fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn scale(a: Vec3, s: f64) -> Vec3 {
    [a[0] * s, a[1] * s, a[2] * s]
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
    let mx = a[0].abs().max(a[1].abs()).max(a[2].abs());
    if mx == 0.0 || !mx.is_finite() {
        return mx;
    }
    let x = a[0] / mx;
    let y = a[1] / mx;
    let z = a[2] / mx;
    mx * (x * x + y * y + z * z).sqrt()
}

fn normalize_nonzero(a: Vec3) -> Option<Vec3> {
    if !all_finite(&a) {
        return None;
    }
    let mx = a[0].abs().max(a[1].abs()).max(a[2].abs());
    if !mx.is_finite() || mx <= f64::MIN_POSITIVE {
        return None;
    }
    let sx = a[0] / mx;
    let sy = a[1] / mx;
    let sz = a[2] / mx;
    let slen = (sx * sx + sy * sy + sz * sz).sqrt();
    if !slen.is_finite() || slen == 0.0 {
        return None;
    }
    let out = [sx / slen, sy / slen, sz / slen];
    if all_finite(&out) {
        Some(out)
    } else {
        None
    }
}

fn normalize(a: Vec3) -> Option<Vec3> {
    if !all_finite(&a) {
        return None;
    }
    let len = norm(a);
    if !len.is_finite() || len <= GEOM_EPS {
        return None;
    }
    let out = [a[0] / len, a[1] / len, a[2] / len];
    if all_finite(&out) {
        Some(out)
    } else {
        None
    }
}

fn orthonormal_axes_from_normal(normal: Vec3) -> Option<(Vec3, Vec3, Vec3)> {
    let z = normalize(normal)?;
    let ref_up = if z[2].abs() < 0.99 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let x = normalize(cross(ref_up, z))?;
    let y = normalize(cross(z, x))?;
    Some((x, y, z))
}

/// Validate an [`AnnotationStyleSpec`] against bounded style rules and `unitformat` limits.
pub fn validate_style(style: &AnnotationStyleSpec) -> Result<(), DimDiameterError> {
    if style.name.trim().is_empty() {
        return Err(DimDiameterError::InvalidStyle(
            "DimDiameter: annotation style name cannot be empty".to_string(),
        ));
    }
    if style.name.len() > MAX_STYLE_NAME_BYTES {
        return Err(DimDiameterError::InvalidStyle(
            "DimDiameter: annotation style name exceeds byte limit".to_string(),
        ));
    }
    format_checked(0.0, style.display_mode, style.precision).map_err(|err| {
        DimDiameterError::InvalidStyle(format!(
            "DimDiameter: invalid annotation style precision/mode: {err:?}"
        ))
    })?;
    Ok(())
}

/// Format an exact diameter value as `"Ø<value>"` (U+00D8) using [`crate::unitformat`].
pub fn format_diameter_value(
    diameter: f64,
    style: &AnnotationStyleSpec,
) -> Result<String, DimDiameterError> {
    if !diameter.is_finite() || diameter <= 0.0 {
        return Err(DimDiameterError::DegenerateGeometry(
            "DimDiameter: diameter must be finite and strictly positive".to_string(),
        ));
    }
    validate_style(style)?;
    let formatted =
        format_checked(diameter, style.display_mode, style.precision).map_err(|err| match err {
            UnitFormatError::PrecisionOutOfRange { mode, value } => DimDiameterError::InvalidStyle(
                format!("DimDiameter: precision {value} out of range for {mode:?}"),
            ),
            other => DimDiameterError::FormatFailed(format!(
                "DimDiameter: unitformat failed for diameter {diameter}: {other:?}"
            )),
        })?;
    let body = if style.display_mode == DisplayMode::Decimal && style.suppress_trailing_zeros {
        trim_trailing_decimal_zeros(&formatted)
    } else {
        formatted
    };
    Ok(format!("{DIAMETER_SYMBOL}{body}"))
}

fn trim_trailing_decimal_zeros(text: &str) -> String {
    if !text.contains('.') {
        return text.to_string();
    }
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

fn checked_diameter(radius: f64) -> Result<f64, DimDiameterError> {
    let diameter = 2.0 * radius;
    if !diameter.is_finite() {
        return Err(DimDiameterError::NonFiniteInput(
            "DimDiameter: computed diameter overflows f64".to_string(),
        ));
    }
    Ok(diameter)
}

fn build_circle_from_frame(
    center: Point3,
    normal: Vec3,
    radius: f64,
    is_full_circle: bool,
    arc_span_radians: f64,
) -> Result<RecognizedCircle, DimDiameterError> {
    if !all_finite(&center) || !all_finite(&normal) || !radius.is_finite() {
        return Err(DimDiameterError::NonFiniteInput(
            "DimDiameter: circle parameters contain non-finite values".to_string(),
        ));
    }
    if radius <= 0.0 {
        return Err(DimDiameterError::DegenerateGeometry(
            "DimDiameter: circle radius must be positive".to_string(),
        ));
    }
    if !arc_span_radians.is_finite() || arc_span_radians <= 1e-9 {
        return Err(DimDiameterError::DegenerateGeometry(
            "DimDiameter: circular arc has zero angular span".to_string(),
        ));
    }
    let (x_axis, y_axis, unit_normal) = orthonormal_axes_from_normal(normal).ok_or_else(|| {
        DimDiameterError::DegenerateGeometry(
            "DimDiameter: circle plane normal is degenerate".to_string(),
        )
    })?;
    let diameter = checked_diameter(radius)?;
    Ok(RecognizedCircle {
        center,
        normal: unit_normal,
        x_axis,
        y_axis,
        radius,
        diameter,
        is_full_circle,
        arc_span_radians,
    })
}

fn recognize_analytic_arc(
    center: Point3,
    x_axis: Vec3,
    y_axis: Vec3,
    radius: f64,
    start_angle: f64,
    end_angle: f64,
) -> Result<RecognizedCircle, DimDiameterError> {
    if !all_finite(&center)
        || !all_finite(&x_axis)
        || !all_finite(&y_axis)
        || !radius.is_finite()
        || !start_angle.is_finite()
        || !end_angle.is_finite()
    {
        return Err(DimDiameterError::NonFiniteInput(
            "DimDiameter: analytic arc contains non-finite values".to_string(),
        ));
    }
    if radius <= 0.0 {
        return Err(DimDiameterError::DegenerateGeometry(
            "DimDiameter: arc radius must be positive".to_string(),
        ));
    }
    let ux = normalize(x_axis).ok_or_else(|| {
        DimDiameterError::DegenerateGeometry("DimDiameter: arc x_axis is degenerate".to_string())
    })?;
    let uy = normalize(y_axis).ok_or_else(|| {
        DimDiameterError::DegenerateGeometry("DimDiameter: arc y_axis is degenerate".to_string())
    })?;
    if dot(ux, uy).abs() > CIRCULAR_REL_TOL {
        return Err(DimDiameterError::NonCircularCurve {
            kind: NonCircularKind::Ellipse,
            detail: "arc plane axes are not orthogonal".to_string(),
        });
    }
    let uz = normalize(cross(ux, uy)).ok_or_else(|| {
        DimDiameterError::DegenerateGeometry("DimDiameter: arc normal is degenerate".to_string())
    })?;
    let span = (end_angle - start_angle).abs();
    if !span.is_finite() {
        return Err(DimDiameterError::NonFiniteInput(
            "DimDiameter: arc angular span overflows f64".to_string(),
        ));
    }
    if span <= 1e-9 {
        return Err(DimDiameterError::DegenerateGeometry(
            "DimDiameter: arc angular span is zero".to_string(),
        ));
    }
    let is_full_circle = (span - 2.0 * PI).abs() <= 1e-6 || span > 2.0 * PI - 1e-6;
    let clamped_span = if is_full_circle { 2.0 * PI } else { span };
    let diameter = checked_diameter(radius)?;
    Ok(RecognizedCircle {
        center,
        normal: uz,
        x_axis: ux,
        y_axis: uy,
        radius,
        diameter,
        is_full_circle,
        arc_span_radians: clamped_span,
    })
}

fn recognize_cylinder_face_edge(
    cylinder_origin: Point3,
    cylinder_axis: Vec3,
    cylinder_radius: f64,
    edge_plane_origin: Point3,
    edge_plane_normal: Vec3,
) -> Result<RecognizedCircle, DimDiameterError> {
    if !all_finite(&cylinder_origin)
        || !all_finite(&cylinder_axis)
        || !cylinder_radius.is_finite()
        || !all_finite(&edge_plane_origin)
        || !all_finite(&edge_plane_normal)
    {
        return Err(DimDiameterError::NonFiniteInput(
            "DimDiameter: cylinder face edge contains non-finite values".to_string(),
        ));
    }
    if cylinder_radius <= 0.0 {
        return Err(DimDiameterError::DegenerateGeometry(
            "DimDiameter: cylinder radius must be positive".to_string(),
        ));
    }
    let axis = normalize(cylinder_axis).ok_or_else(|| {
        DimDiameterError::DegenerateGeometry("DimDiameter: cylinder axis is degenerate".to_string())
    })?;
    let plane_n = normalize(edge_plane_normal).ok_or_else(|| {
        DimDiameterError::DegenerateGeometry(
            "DimDiameter: edge plane normal is degenerate".to_string(),
        )
    })?;
    let sin_angle = norm(cross(axis, plane_n));
    if !sin_angle.is_finite() || sin_angle > CIRCULAR_REL_TOL {
        return Err(DimDiameterError::NonCircularCurve {
            kind: NonCircularKind::Ellipse,
            detail: "cylinder cut plane is oblique to cylinder axis".to_string(),
        });
    }
    let cos_angle = dot(axis, plane_n);
    // Exact intersection of cylinder axis line with the edge plane.
    let t = dot(sub(edge_plane_origin, cylinder_origin), plane_n) / cos_angle;
    if !t.is_finite() {
        return Err(DimDiameterError::NonFiniteInput(
            "DimDiameter: cylinder edge center projection is not finite".to_string(),
        ));
    }
    let center = add(cylinder_origin, scale(axis, t));
    build_circle_from_frame(center, plane_n, cylinder_radius, true, 2.0 * PI)
}

/// Compute exact 3D circumcenter, unit plane normal, and circumradius of three
/// non-collinear 3D points `(a, b, c)`, scaled independently of model size.
fn circumcircle_3d(a: Point3, b: Point3, c: Point3) -> Option<(Point3, Vec3, f64)> {
    let u = sub(b, a);
    let v = sub(c, a);
    let u_len = norm(u);
    let v_len = norm(v);
    let c_len = norm(sub(c, b));
    let scale_len = u_len.max(v_len).max(c_len);
    if !scale_len.is_finite() || scale_len <= f64::MIN_POSITIVE {
        return None;
    }
    let us = scale(u, 1.0 / scale_len);
    let vs = scale(v, 1.0 / scale_len);
    let ws = cross(us, vs);
    let ws_len = norm(ws);
    if !ws_len.is_finite() || ws_len <= 1e-12 {
        return None;
    }
    let w2 = ws_len * ws_len;
    let u2 = dot(us, us);
    let v2 = dot(vs, vs);
    let vxw = cross(vs, ws);
    let wxu = cross(ws, us);
    let denom = 2.0 * w2;
    let rel_s = [
        (u2 * vxw[0] + v2 * wxu[0]) / denom,
        (u2 * vxw[1] + v2 * wxu[1]) / denom,
        (u2 * vxw[2] + v2 * wxu[2]) / denom,
    ];
    let rel = scale(rel_s, scale_len);
    let center = add(a, rel);
    let radius = norm(rel);
    let normal = normalize_nonzero(ws)?;
    if !all_finite(&center) || !radius.is_finite() || radius <= 0.0 {
        return None;
    }
    Some((center, normal, radius))
}

/// Extract homogeneous Bézier control points `[X, Y, Z, W]` for a single NURBS span
/// via Boehm knot insertion so planarity and circularity hold on the entire continuous span.
fn span_bezier_cvs(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    span_idx: usize,
) -> Option<Vec<[f64; 4]>> {
    let degree = order.checked_sub(1)?;
    if degree == 0 {
        return None;
    }
    let sa = *knots.get(span_idx + degree - 1)?;
    let sb = *knots.get(span_idx + degree)?;
    if sb <= sa {
        return None;
    }
    let knot_window = knots.get(span_idx..span_idx + 2 * degree)?;
    let cv_slice = cvs.get(span_idx * 4..(span_idx + degree + 1) * 4)?;

    let mut u_vec = Vec::with_capacity(2 * degree + 2);
    u_vec.push(sa);
    u_vec.extend_from_slice(knot_window);
    u_vec.push(sb);

    let mut q: Vec<[f64; 4]> = cv_slice
        .chunks_exact(4)
        .map(|c| [c[0], c[1], c[2], c[3]])
        .collect();

    // Insert `sa` until left multiplicity is `degree`.
    let mut m_a = u_vec
        .get(1..=degree)
        .map(|s| s.iter().filter(|&&k| k == sa).count())?;
    while m_a < degree {
        let mut q_next = Vec::with_capacity(degree);
        for i in 1..=degree {
            let ui = *u_vec.get(i)?;
            let uid = *u_vec.get(i + degree)?;
            let denom = uid - ui;
            if !denom.is_finite() || denom <= 0.0 {
                return None;
            }
            let alpha = (sa - ui) / denom;
            let a = *q.get(i - 1)?;
            let b = *q.get(i)?;
            q_next.push([
                (1.0 - alpha) * a[0] + alpha * b[0],
                (1.0 - alpha) * a[1] + alpha * b[1],
                (1.0 - alpha) * a[2] + alpha * b[2],
                (1.0 - alpha) * a[3] + alpha * b[3],
            ]);
        }
        q.get_mut(..degree)?.copy_from_slice(&q_next);
        for idx in 1..degree {
            let next_u = *u_vec.get(idx + 1)?;
            *u_vec.get_mut(idx)? = next_u;
        }
        *u_vec.get_mut(degree)? = sa;
        m_a += 1;
    }

    // Insert `sb` until right multiplicity is `degree`.
    let mut m_b = u_vec
        .get(degree + 1..=2 * degree)
        .map(|s| s.iter().filter(|&&k| k == sb).count())?;
    while m_b < degree {
        let mut q_next = Vec::with_capacity(degree + 1);
        q_next.push(*q.first()?);
        for i in 1..=degree {
            let ui = *u_vec.get(i)?;
            let uid = *u_vec.get(i + degree)?;
            let denom = uid - ui;
            if !denom.is_finite() || denom <= 0.0 {
                return None;
            }
            let alpha = (sb - ui) / denom;
            let a = *q.get(i - 1)?;
            let b = *q.get(i)?;
            q_next.push([
                (1.0 - alpha) * a[0] + alpha * b[0],
                (1.0 - alpha) * a[1] + alpha * b[1],
                (1.0 - alpha) * a[2] + alpha * b[2],
                (1.0 - alpha) * a[3] + alpha * b[3],
            ]);
        }
        q = q_next;
        for idx in (degree + 2..=2 * degree).rev() {
            let prev_u = *u_vec.get(idx - 1)?;
            *u_vec.get_mut(idx)? = prev_u;
        }
        *u_vec.get_mut(degree + 1)? = sb;
        m_b += 1;
    }

    Some(q)
}

fn binomial_u128(n: usize, k: usize) -> Option<u128> {
    if k > n {
        return None;
    }
    let k = k.min(n - k);
    let mut res = 1u128;
    for i in 0..k {
        res = res.checked_mul((n - i) as u128)?;
        res /= (i + 1) as u128;
    }
    Some(res)
}

/// Subdivide a Bernstein polynomial at `u = 0.5` into `(left, right)` via de Casteljau.
fn split_bernstein_half(coeffs: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let n = coeffs.len();
    let mut work = coeffs.to_vec();
    let mut left = Vec::with_capacity(n);
    let mut right = Vec::with_capacity(n);
    if let Some(&first) = work.first() {
        left.push(first);
    }
    if let Some(&last) = work.last() {
        right.push(last);
    }
    for len in (1..n).rev() {
        for i in 0..len {
            if let (Some(&a), Some(&b)) = (work.get(i), work.get(i + 1)) {
                if let Some(slot) = work.get_mut(i) {
                    *slot = 0.5 * (a + b);
                }
            }
        }
        if let Some(&first) = work.first() {
            left.push(first);
        }
        if let Some(&last) = work.get(len - 1) {
            right.push(last);
        }
    }
    right.reverse();
    (left, right)
}

/// Verify via de Casteljau subdivision that a scalar Bernstein polynomial keeps a consistent
/// sign (`expected_sign >= 0` for non-negative, `< 0` for non-positive) across `[0, 1]`.
fn verify_bernstein_monotone_sign(
    coeffs: &[f64],
    expected_sign: i32,
    tol: f64,
    depth: usize,
) -> bool {
    let (all_ok, all_opposite) = if expected_sign >= 0 {
        (
            coeffs.iter().all(|&c| c >= -tol),
            coeffs.iter().all(|&c| c < -tol),
        )
    } else {
        (
            coeffs.iter().all(|&c| c <= tol),
            coeffs.iter().all(|&c| c > tol),
        )
    };
    if all_ok {
        return true;
    }
    if all_opposite {
        return false;
    }
    if depth == 0 {
        return false;
    }
    let (left, right) = split_bernstein_half(coeffs);
    verify_bernstein_monotone_sign(&left, expected_sign, tol, depth - 1)
        && verify_bernstein_monotone_sign(&right, expected_sign, tol, depth - 1)
}

/// Verify planarity, circularity, and continuous angular monotonicity across an entire
/// rational Bézier span via exact normalized homogeneous Bernstein polynomial residuals.
/// Returns the span's angular direction sign (`+1` or `-1`, or `0` if negligible).
fn verify_bezier_span_circle(
    bez: &[[f64; 4]],
    center: Point3,
    normal: Vec3,
    radius: f64,
    plane_tol: f64,
    radial_tol: f64,
) -> Result<i32, DimDiameterError> {
    let degree = bez.len().saturating_sub(1);
    let mut w_max = 0.0_f64;
    for &[x, y, z, w] in bez {
        if !x.is_finite() || !y.is_finite() || !z.is_finite() || !w.is_finite() || w <= 0.0 {
            return Err(DimDiameterError::NonCircularCurve {
                kind: NonCircularKind::FreeformCurve,
                detail: "span control weight is non-positive or non-finite".to_string(),
            });
        }
        w_max = w_max.max(w);
    }
    let inv_w_max = 1.0 / w_max;

    let mut d_vecs = Vec::with_capacity(bez.len());
    let mut weights = Vec::with_capacity(bez.len());
    for &[x, y, z, w] in bez {
        let xs = x * inv_w_max;
        let ys = y * inv_w_max;
        let zs = z * inv_w_max;
        let ws = w * inv_w_max;
        if ws <= 0.0 {
            return Err(DimDiameterError::NonCircularCurve {
                kind: NonCircularKind::FreeformCurve,
                detail: "normalized span weight underflowed".to_string(),
            });
        }
        let d = [
            xs - ws * center[0],
            ys - ws * center[1],
            zs - ws * center[2],
        ];
        if !all_finite(&d) {
            return Err(DimDiameterError::NonFiniteInput(
                "DimDiameter: homogeneous span residual overflows f64".to_string(),
            ));
        }
        let plane_err = dot(d, normal).abs() / ws;
        if !plane_err.is_finite() || plane_err > plane_tol {
            return Err(DimDiameterError::NonCircularCurve {
                kind: NonCircularKind::FreeformCurve,
                detail: format!(
                    "curve deviates from circle plane by {plane_err:.3e} (tol {plane_tol:.3e})"
                ),
            });
        }
        d_vecs.push(d);
        weights.push(ws);
    }

    // Exact degree-(2*degree) Bernstein coefficients of ||Q(u) - W(u)*C||^2 - r^2 * W(u)^2.
    let deg2 = 2 * degree;
    let mut psi = vec![0.0_f64; deg2 + 1];
    let inv_r = 1.0 / radius;
    for i in 0..=degree {
        let ci = binomial_u128(degree, i).ok_or_else(|| {
            DimDiameterError::InvalidNurbs("DimDiameter: degree overflows binomial".to_string())
        })?;
        for j in 0..=degree {
            let cj = binomial_u128(degree, j).ok_or_else(|| {
                DimDiameterError::InvalidNurbs("DimDiameter: degree overflows binomial".to_string())
            })?;
            let k = i + j;
            let c2k = binomial_u128(deg2, k).ok_or_else(|| {
                DimDiameterError::InvalidNurbs("DimDiameter: degree overflows binomial".to_string())
            })?;
            let ratio = ((ci as f64) * (cj as f64)) / (c2k as f64);
            let (Some(&di), Some(&dj), Some(&wi), Some(&wj)) =
                (d_vecs.get(i), d_vecs.get(j), weights.get(i), weights.get(j))
            else {
                return Err(DimDiameterError::InvalidNurbs(
                    "DimDiameter: span vector index out of bounds".to_string(),
                ));
            };
            let di_s = scale(di, inv_r);
            let dj_s = scale(dj, inv_r);
            let term = dot(di_s, dj_s) - wi * wj;
            if !term.is_finite() {
                return Err(DimDiameterError::NonFiniteInput(
                    "DimDiameter: circularity residual overflows f64".to_string(),
                ));
            }
            if let Some(slot) = psi.get_mut(k) {
                *slot += ratio * term;
            }
        }
    }

    let psi_tol = 4.0 * (radial_tol * inv_r);
    for coeff in psi {
        if !coeff.is_finite() || coeff.abs() > psi_tol {
            return Err(DimDiameterError::NonCircularCurve {
                kind: NonCircularKind::Ellipse,
                detail: format!(
                    "curve violates exact circularity across span (residual {:.3e}, tol {psi_tol:.3e})",
                    coeff.abs()
                ),
            });
        }
    }

    // Exact degree-(2*degree - 1) Bernstein coefficients of normal . ((D(u)/r) x (D'(u)/r)).
    if degree >= 1 {
        let deg_om = 2 * degree - 1;
        let mut omega = vec![0.0_f64; deg_om + 1];
        for i in 0..=degree {
            let ci = binomial_u128(degree, i).ok_or_else(|| {
                DimDiameterError::InvalidNurbs("DimDiameter: degree overflows binomial".to_string())
            })?;
            for j in 0..degree {
                let cj = binomial_u128(degree - 1, j).ok_or_else(|| {
                    DimDiameterError::InvalidNurbs(
                        "DimDiameter: degree overflows binomial".to_string(),
                    )
                })?;
                let k = i + j;
                let ck = binomial_u128(deg_om, k).ok_or_else(|| {
                    DimDiameterError::InvalidNurbs(
                        "DimDiameter: degree overflows binomial".to_string(),
                    )
                })?;
                let ratio = (degree as f64) * ((ci as f64) * (cj as f64)) / (ck as f64);
                let (Some(&di), Some(&dj0), Some(&dj1)) =
                    (d_vecs.get(i), d_vecs.get(j), d_vecs.get(j + 1))
                else {
                    return Err(DimDiameterError::InvalidNurbs(
                        "DimDiameter: span vector index out of bounds".to_string(),
                    ));
                };
                let di_s = scale(di, inv_r);
                let dd_s = scale(sub(dj1, dj0), inv_r);
                let term = dot(normal, cross(di_s, dd_s));
                if !term.is_finite() {
                    return Err(DimDiameterError::NonFiniteInput(
                        "DimDiameter: angular derivative overflows f64".to_string(),
                    ));
                }
                if let Some(slot) = omega.get_mut(k) {
                    *slot += ratio * term;
                }
            }
        }
        let net_omega: f64 = omega.iter().sum::<f64>() / ((deg_om + 1) as f64);
        if net_omega.abs() > 1e-12 {
            let span_sign = if net_omega > 0.0 { 1 } else { -1 };
            if !verify_bernstein_monotone_sign(&omega, span_sign, 1e-11, 10) {
                return Err(DimDiameterError::NonCircularCurve {
                    kind: NonCircularKind::FreeformCurve,
                    detail: "curve reverses angular direction within span".to_string(),
                });
            }
            return Ok(span_sign);
        }
    }

    Ok(0)
}

/// Recognize an exact circle or circular arc from openNURBS curve data.
///
/// Refuses linear curves (`order < 3`), non-rational splines, malformed NURBS,
/// and any curve whose per-span samples deviate from a single 3D circle beyond
/// `CIRCULAR_REL_TOL`.
pub fn recognize_nurbs_circle(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
) -> Result<RecognizedCircle, DimDiameterError> {
    if !all_finite(knots) || !all_finite(cvs) {
        return Err(DimDiameterError::NonFiniteInput(
            "DimDiameter: NURBS knots or control points are non-finite".to_string(),
        ));
    }
    if order == 2 {
        let cv_count = cvs.len() / 4;
        let kind = if cv_count <= 2 {
            NonCircularKind::Line
        } else {
            NonCircularKind::Polyline
        };
        return Err(DimDiameterError::NonCircularCurve {
            kind,
            detail: "linear curve is not circular".to_string(),
        });
    }
    let nurbs = Nurbs::new(order, knots, cvs, rational).ok_or_else(|| {
        DimDiameterError::InvalidNurbs(
            "DimDiameter: invalid NURBS order, knots, or control point weights".to_string(),
        )
    })?;
    if !rational {
        return Err(DimDiameterError::NonCircularCurve {
            kind: NonCircularKind::FreeformCurve,
            detail: "non-rational NURBS curve cannot be an exact circle or circular arc"
                .to_string(),
        });
    }
    let cv_count = cvs.len() / 4;
    let (t0, t1) = nurbs.domain();
    if !t0.is_finite() || !t1.is_finite() || t1 <= t0 {
        return Err(DimDiameterError::DegenerateGeometry(
            "DimDiameter: NURBS curve domain is degenerate".to_string(),
        ));
    }

    // Collect non-empty knot spans.
    let mut spans = Vec::new();
    for i in (order - 2)..(cv_count - 1) {
        let a = match knots.get(i) {
            Some(&v) => v,
            None => {
                return Err(DimDiameterError::InvalidNurbs(
                    "DimDiameter: knot index out of bounds".to_string(),
                ));
            }
        };
        let b = match knots.get(i + 1) {
            Some(&v) => v,
            None => {
                return Err(DimDiameterError::InvalidNurbs(
                    "DimDiameter: knot index out of bounds".to_string(),
                ));
            }
        };
        if b > a {
            spans.push((i - (order - 2), a, b));
            if spans.len() > MAX_RECOGNIZER_SPANS {
                return Err(DimDiameterError::InvalidNurbs(
                    "DimDiameter: NURBS curve exceeds maximum span count".to_string(),
                ));
            }
        }
    }
    if spans.is_empty() {
        return Err(DimDiameterError::DegenerateGeometry(
            "DimDiameter: NURBS curve has no non-empty knot spans".to_string(),
        ));
    }

    // Sample points across every nonempty knot span (plus global domain samples) to choose
    // a well-conditioned triple (A, B, C), handling tiny or heavily weighted spans cleanly.
    let mut raw_seeds = Vec::new();
    for &(span_idx, sa, sb) in spans.iter().take(32) {
        for frac in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let t = sa + frac * (sb - sa);
            let p = nurbs.point_in_span(span_idx, t);
            if !all_finite(&p) {
                return Err(DimDiameterError::NonFiniteInput(
                    "DimDiameter: NURBS evaluation produced non-finite point".to_string(),
                ));
            }
            raw_seeds.push(p);
        }
    }
    for idx in 0..=8 {
        let frac = idx as f64 / 8.0;
        let t = t0 + frac * (t1 - t0);
        let p = nurbs.point(t);
        if !all_finite(&p) {
            return Err(DimDiameterError::NonFiniteInput(
                "DimDiameter: NURBS evaluation produced non-finite point".to_string(),
            ));
        }
        raw_seeds.push(p);
    }

    // Downsample deterministically to at most 16 well-distributed seeds for O(1) triple search.
    let mut seeds = Vec::with_capacity(16);
    if raw_seeds.len() <= 16 {
        seeds = raw_seeds;
    } else {
        for i in 0..16 {
            let idx = (i * (raw_seeds.len() - 1)) / 15;
            if let Some(&p) = raw_seeds.get(idx) {
                seeds.push(p);
            }
        }
    }

    let seed0 = *seeds.first().ok_or_else(|| {
        DimDiameterError::DegenerateGeometry("DimDiameter: no seed points".to_string())
    })?;
    let seed_scale = seeds
        .iter()
        .skip(1)
        .map(|&p| norm(sub(p, seed0)))
        .fold(0.0_f64, f64::max);
    let inv_seed_scale = if seed_scale.is_finite() && seed_scale > f64::MIN_POSITIVE {
        1.0 / seed_scale
    } else {
        1.0
    };
    let mut best_area = -1.0_f64;
    let mut best_triple = None;
    for i in 0..seeds.len().saturating_sub(2) {
        for j in (i + 1)..seeds.len().saturating_sub(1) {
            for k in (j + 1)..seeds.len() {
                if let (Some(&a), Some(&b), Some(&c)) = (seeds.get(i), seeds.get(j), seeds.get(k)) {
                    let u = scale(sub(b, a), inv_seed_scale);
                    let v = scale(sub(c, a), inv_seed_scale);
                    let area = norm(cross(u, v));
                    if area.is_finite() && area > best_area {
                        best_area = area;
                        best_triple = Some((a, b, c));
                    }
                }
            }
        }
    }

    let (a, b, c) = best_triple.ok_or_else(|| DimDiameterError::NonCircularCurve {
        kind: NonCircularKind::FreeformCurve,
        detail: "could not select three distinct points on curve".to_string(),
    })?;
    let (center, normal, radius) =
        circumcircle_3d(a, b, c).ok_or_else(|| DimDiameterError::NonCircularCurve {
            kind: NonCircularKind::FreeformCurve,
            detail: "curve points are collinear or degenerate".to_string(),
        })?;

    // Tie tolerances strictly to the curve's own radius (never widen by distance from origin).
    let radial_tol = CIRCULAR_REL_TOL * radius;
    let plane_tol = radial_tol;

    // Verify every non-empty span lies on this circle, is continuous across joins, and
    // advances monotonically in angle.
    let mut signed_angle_sum = 0.0_f64;
    let mut step_sign: i32 = 0;
    let mut first_pt = Point3::default();
    let mut prev_span_end: Option<Point3> = None;
    let mut have_first = false;

    for &(span_idx, sa, sb) in &spans {
        let bez = span_bezier_cvs(order, knots, cvs, span_idx).ok_or_else(|| {
            DimDiameterError::InvalidNurbs(
                "DimDiameter: failed to extract span Bezier control points".to_string(),
            )
        })?;
        let bez_sign =
            verify_bezier_span_circle(&bez, center, normal, radius, plane_tol, radial_tol)?;
        if bez_sign != 0 {
            if step_sign == 0 {
                step_sign = bez_sign;
            } else if step_sign != bez_sign {
                return Err(DimDiameterError::NonCircularCurve {
                    kind: NonCircularKind::FreeformCurve,
                    detail: "curve reverses angular direction across spans".to_string(),
                });
            }
        }

        let mut span_prev_unit: Option<Vec3> = None;
        for step in 0..=SPAN_SUBDIVISIONS {
            let frac = step as f64 / SPAN_SUBDIVISIONS as f64;
            let t = sa + frac * (sb - sa);
            let p = nurbs.point_in_span(span_idx, t);
            if !all_finite(&p) {
                return Err(DimDiameterError::NonFiniteInput(
                    "DimDiameter: NURBS span evaluation produced non-finite point".to_string(),
                ));
            }
            if !have_first {
                first_pt = p;
                have_first = true;
            }
            if step == 0 {
                if let Some(prev_end) = prev_span_end {
                    let gap = norm(sub(p, prev_end));
                    if !gap.is_finite() || gap > radial_tol {
                        return Err(DimDiameterError::NonCircularCurve {
                            kind: NonCircularKind::FreeformCurve,
                            detail: format!(
                                "curve is discontinuous at knot boundary (gap {gap:.3e})"
                            ),
                        });
                    }
                }
            }
            if step == SPAN_SUBDIVISIONS {
                prev_span_end = Some(p);
            }

            let rel = sub(p, center);
            let out_of_plane = dot(rel, normal).abs();
            if !out_of_plane.is_finite() || out_of_plane > plane_tol {
                return Err(DimDiameterError::NonCircularCurve {
                    kind: NonCircularKind::FreeformCurve,
                    detail: format!(
                        "curve deviates from circle plane by {out_of_plane:.3e} (tol {plane_tol:.3e})"
                    ),
                });
            }
            let r_sample = norm(rel);
            let radial_err = (r_sample - radius).abs();
            if !radial_err.is_finite() || radial_err > radial_tol {
                return Err(DimDiameterError::NonCircularCurve {
                    kind: NonCircularKind::Ellipse,
                    detail: format!(
                        "curve radius varies from {radius:.6} by {radial_err:.3e} (tol {radial_tol:.3e})"
                    ),
                });
            }
            let unit_r = scale(rel, 1.0 / r_sample);
            if let Some(prev_u) = span_prev_unit {
                let sin_d = dot(normal, cross(prev_u, unit_r));
                let cos_d = dot(prev_u, unit_r);
                let dtheta = sin_d.datan2(cos_d);
                if dtheta.abs() > 1e-11 {
                    let s = if dtheta > 0.0 { 1 } else { -1 };
                    if step_sign == 0 {
                        step_sign = s;
                    } else if step_sign != s {
                        return Err(DimDiameterError::NonCircularCurve {
                            kind: NonCircularKind::FreeformCurve,
                            detail: "curve reverses angular direction along arc".to_string(),
                        });
                    }
                    signed_angle_sum += dtheta;
                }
            }
            span_prev_unit = Some(unit_r);
        }
    }

    let last_pt = prev_span_end.unwrap_or(first_pt);

    let arc_span_radians = signed_angle_sum.abs();
    if arc_span_radians <= 1e-9 {
        return Err(DimDiameterError::DegenerateGeometry(
            "DimDiameter: NURBS circular arc has zero angular span".to_string(),
        ));
    }
    let is_full_circle =
        norm(sub(last_pt, first_pt)) <= radial_tol && (arc_span_radians - 2.0 * PI).abs() <= 1e-5;
    let oriented_normal = if signed_angle_sum < 0.0 {
        scale(normal, -1.0)
    } else {
        normal
    };
    build_circle_from_frame(
        center,
        oriented_normal,
        radius,
        is_full_circle,
        if is_full_circle {
            2.0 * PI
        } else {
            arc_span_radians
        },
    )
}

fn recognize_master_edge(edge: &MasterEdgeGeometry) -> Result<RecognizedCircle, DimDiameterError> {
    match edge {
        MasterEdgeGeometry::AnalyticCircle {
            center,
            normal,
            radius,
        } => build_circle_from_frame(*center, *normal, *radius, true, 2.0 * PI),
        MasterEdgeGeometry::AnalyticArc {
            center,
            x_axis,
            y_axis,
            radius,
            start_angle,
            end_angle,
        } => recognize_analytic_arc(*center, *x_axis, *y_axis, *radius, *start_angle, *end_angle),
        MasterEdgeGeometry::CylinderFaceEdge {
            cylinder_origin,
            cylinder_axis,
            cylinder_radius,
            edge_plane_origin,
            edge_plane_normal,
        } => recognize_cylinder_face_edge(
            *cylinder_origin,
            *cylinder_axis,
            *cylinder_radius,
            *edge_plane_origin,
            *edge_plane_normal,
        ),
        MasterEdgeGeometry::NurbsCurve {
            order,
            knots,
            cvs,
            rational,
        } => recognize_nurbs_circle(*order, knots, cvs, *rational),
    }
}

fn recognize_encoded_record(bytes: &[u8]) -> Result<RecognizedCircle, DimDiameterError> {
    let stripped = without_user_data(bytes);
    let data = stripped.as_deref().unwrap_or(bytes);
    if let Some(arc) = read_arc(data) {
        return recognize_analytic_arc(
            arc.origin,
            arc.xaxis,
            arc.yaxis,
            arc.radius,
            arc.angle.0,
            arc.angle.1,
        );
    }
    if let Some(rec) = read_nurbs(data) {
        let mut knots = vec![0.0_f64; rec.knot_count];
        let mut cvs = vec![0.0_f64; rec.cv_doubles()];
        rec.write(&mut knots, &mut cvs);
        return recognize_nurbs_circle(rec.order, &knots, &cvs, rec.rational);
    }
    if read_line(data).is_some() {
        return Err(DimDiameterError::NonCircularCurve {
            kind: NonCircularKind::Line,
            detail: "encoded ON_LineCurve is linear, not circular".to_string(),
        });
    }
    if read_polyline(data).is_some() {
        return Err(DimDiameterError::NonCircularCurve {
            kind: NonCircularKind::Polyline,
            detail: "encoded ON_PolylineCurve is piecewise linear, not circular".to_string(),
        });
    }
    Err(DimDiameterError::UnrecognizedRecord(
        "DimDiameter: encoded record is not a recognized circular curve".to_string(),
    ))
}

/// Recognize an exact circle or circular arc from `target`.
///
/// Any attached faceted display proxy mesh on `SolidMasterEdge` is ignored;
/// `ProxyOnlyMesh` and non-circular curves are refused cleanly by name.
pub fn recognize_circular_target(
    target: &DiameterTarget,
) -> Result<RecognizedCircle, DimDiameterError> {
    match target {
        DiameterTarget::AnalyticCircle {
            center,
            normal,
            radius,
        } => build_circle_from_frame(*center, *normal, *radius, true, 2.0 * PI),
        DiameterTarget::AnalyticArc {
            center,
            x_axis,
            y_axis,
            radius,
            start_angle,
            end_angle,
        } => recognize_analytic_arc(*center, *x_axis, *y_axis, *radius, *start_angle, *end_angle),
        DiameterTarget::NurbsCurve {
            order,
            knots,
            cvs,
            rational,
        } => recognize_nurbs_circle(*order, knots, cvs, *rational),
        DiameterTarget::SolidMasterEdge {
            master,
            display_proxy: _,
        } => recognize_master_edge(master),
        DiameterTarget::ProxyOnlyMesh { .. } => Err(DimDiameterError::ProxyOnlyGeometry(
            "DimDiameter: cannot dimension faceted display proxy mesh; exact circular curve or edge required"
                .to_string(),
        )),
        DiameterTarget::NonCircular { kind } => Err(DimDiameterError::NonCircularCurve {
            kind: *kind,
            detail: format!("{} is not a circle or circular arc", kind.label()),
        }),
        DiameterTarget::EncodedRecord(bytes) => recognize_encoded_record(bytes),
    }
}

/// Compute the exact diameter dimension, diametric dimension-line endpoints, and
/// formatted `"Ø<value>"` annotation text for `target` at `pick_location`.
pub fn compute_diameter_dimension(
    target: &DiameterTarget,
    pick_location: Point3,
    style: &AnnotationStyleSpec,
) -> Result<DiameterDimension, DimDiameterError> {
    if !all_finite(&pick_location) {
        return Err(DimDiameterError::NonFiniteInput(
            "DimDiameter: dimension location contains non-finite coordinates".to_string(),
        ));
    }
    validate_style(style)?;
    let circle = recognize_circular_target(target)?;

    let delta = sub(pick_location, circle.center);
    let out_of_plane = dot(delta, circle.normal);
    let in_plane = sub(delta, scale(circle.normal, out_of_plane));
    let text_location = add(circle.center, in_plane);
    let radial_dist = norm(in_plane);
    let fallback_thresh = (GEOM_EPS * circle.radius).max(f64::MIN_POSITIVE);
    let dir = if radial_dist > fallback_thresh {
        normalize_nonzero(in_plane).unwrap_or(circle.x_axis)
    } else {
        circle.x_axis
    };

    let line_start = sub(circle.center, scale(dir, circle.radius));
    let circle_point = add(circle.center, scale(dir, circle.radius));
    let line_end = if radial_dist > circle.radius {
        text_location
    } else {
        circle_point
    };

    let derived = [line_start, circle_point, line_end, text_location];
    if !radial_dist.is_finite() || !derived.iter().flat_map(|p| p.iter()).all(|v| v.is_finite()) {
        return Err(DimDiameterError::NonFiniteInput(
            "DimDiameter: derived dimension coordinates are non-finite".to_string(),
        ));
    }
    let chord_len = norm(sub(circle_point, line_start));
    if !chord_len.is_finite()
        || chord_len <= 0.0
        || (chord_len - circle.diameter).abs() > 1e-6 * circle.diameter
    {
        return Err(DimDiameterError::DegenerateGeometry(
            "DimDiameter: world coordinates lack precision to represent diameter chord".to_string(),
        ));
    }

    let formatted_text = format_diameter_value(circle.diameter, style)?;

    Ok(DiameterDimension {
        circle,
        diameter: circle.diameter,
        line_start,
        circle_point,
        line_end,
        text_location,
        formatted_text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Standard 9-CV rational quadratic NURBS circle in XY plane centered at `center`.
    fn nurbs_circle_xy(center: Point3, r: f64) -> (Vec<f64>, Vec<f64>) {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let pts = [
            [1.0, 0.0, 0.0, 1.0],
            [1.0, 1.0, 0.0, w],
            [0.0, 1.0, 0.0, 1.0],
            [-1.0, 1.0, 0.0, w],
            [-1.0, 0.0, 0.0, 1.0],
            [-1.0, -1.0, 0.0, w],
            [0.0, -1.0, 0.0, 1.0],
            [1.0, -1.0, 0.0, w],
            [1.0, 0.0, 0.0, 1.0],
        ];
        let mut cvs = Vec::with_capacity(9 * 4);
        for [px, py, pz, pw] in pts {
            let x = center[0] + r * px;
            let y = center[1] + r * py;
            let z = center[2] + r * pz;
            cvs.extend_from_slice(&[x * pw, y * pw, z * pw, pw]);
        }
        let knots = vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
        (knots, cvs)
    }

    #[test]
    fn unit_circle_r12_5_gives_exact_diameter_25_and_formatted_text() {
        let target = DiameterTarget::AnalyticCircle {
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            radius: 12.5,
        };
        let dim =
            compute_diameter_dimension(&target, [20.0, 0.0, 0.0], &AnnotationStyleSpec::default())
                .expect("circle dimension");
        assert!((dim.diameter - 25.0).abs() <= 1e-12);
        assert_eq!(dim.formatted_text, "Ø25");
        assert_eq!(dim.line_start, [-12.5, 0.0, 0.0]);
        assert_eq!(dim.circle_point, [12.5, 0.0, 0.0]);
        assert_eq!(dim.line_end, [20.0, 0.0, 0.0]);
    }

    #[test]
    fn unit_nurbs_circle_r12_5_matches_closed_form() {
        let (knots, cvs) = nurbs_circle_xy([3.0, -4.0, 2.0], 12.5);
        let target = DiameterTarget::NurbsCurve {
            order: 3,
            knots,
            cvs,
            rational: true,
        };
        let dim =
            compute_diameter_dimension(&target, [3.0, 16.0, 10.0], &AnnotationStyleSpec::default())
                .expect("NURBS circle dimension");
        assert!((dim.diameter - 25.0).abs() / 25.0 <= 1e-12);
        assert_eq!(dim.formatted_text, "Ø25");
        assert!((dim.circle.center[0] - 3.0).abs() <= 1e-12);
        assert!((dim.circle.center[1] + 4.0).abs() <= 1e-12);
        assert!((dim.circle.center[2] - 2.0).abs() <= 1e-12);
        assert!((dim.text_location[2] - 2.0).abs() <= 1e-12);
    }

    #[test]
    fn unit_ignores_coarse_display_proxy_on_cylinder_hole_edge() {
        let proxy = DisplayProxyMesh {
            vertices: vec![
                [5.0, 0.0, 0.0],
                [0.0, 5.0, 0.0],
                [-5.0, 0.0, 0.0],
                [0.0, -5.0, 0.0],
            ],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
        };
        let target = DiameterTarget::SolidMasterEdge {
            master: MasterEdgeGeometry::CylinderFaceEdge {
                cylinder_origin: [10.0, 20.0, 0.0],
                cylinder_axis: [0.0, 0.0, 1.0],
                cylinder_radius: 12.5,
                edge_plane_origin: [10.0, 20.0, 8.0],
                edge_plane_normal: [0.0, 0.0, 1.0],
            },
            display_proxy: Some(proxy),
        };
        let dim =
            compute_diameter_dimension(&target, [30.0, 20.0, 8.0], &AnnotationStyleSpec::default())
                .expect("hole edge dimension");
        assert!((dim.diameter - 25.0).abs() / 25.0 <= 1e-12);
        assert_eq!(dim.formatted_text, "Ø25");
    }

    #[test]
    fn unit_refuses_non_circular_and_proxy_only() {
        let proxy_only = DiameterTarget::ProxyOnlyMesh {
            display_proxy: DisplayProxyMesh {
                vertices: vec![[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]],
                triangles: vec![[0, 1, 2]],
            },
        };
        assert!(matches!(
            recognize_circular_target(&proxy_only),
            Err(DimDiameterError::ProxyOnlyGeometry(_))
        ));

        let line = DiameterTarget::NonCircular {
            kind: NonCircularKind::Line,
        };
        let err = recognize_circular_target(&line).expect_err("line refused");
        assert!(err.to_string().contains("Line"));
    }
}
