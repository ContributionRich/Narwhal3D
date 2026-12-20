//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact radial dimension measurement, circularity verification, leader layout,
//! and display-text formatting for `DimRadius`.
//!
//! Every measurement reads exact curve or analytic master-edge geometry
//! (analytic circles/arcs, rational NURBS curves via [`crate::nearest::Nurbs`],
//! or analytic B-rep master edges). Attached viewport tessellations / faceted
//! proxy meshes are never consulted for measurement or circularity checks.
//! Non-circular curves are explicitly refused with the offending object name.
//! The exact unrounded `f64` radius is preserved in [`DimRadiusRecord::radius`];
//! rounding occurs solely at text-formatting time through [`crate::unitformat`].

use crate::detmath::DetMath;
use crate::nearest::Nurbs;
use crate::unitformat::{format_checked, DisplayMode, UnitFormatError};
use std::f64::consts::PI;
use std::fmt;

/// Maximum allowed relative radial deviation for a curve to qualify as circular.
pub const RELATIVE_TOLERANCE: f64 = 1.0e-9;
/// Maximum allowed planarity deviation relative to radius.
pub const PLANARITY_TOLERANCE: f64 = 1.0e-9;
/// Maximum allowed tangent-to-radius or tangent-to-normal cosine error.
pub const TANGENT_ORTHO_TOLERANCE: f64 = 1.0e-8;
/// Minimum accepted radius or vector magnitude.
const MIN_RADIUS: f64 = 1.0e-12;
/// Minimum samples evaluated inside every non-empty knot span.
const SPAN_SAMPLES: usize = 8;
/// Maximum UTF-8 bytes allowed for style names, prefixes, or suffixes.
const MAX_STYLE_TEXT_BYTES: usize = 1024;
/// Maximum NURBS degree supported for exact verification.
const MAX_DEGREE: usize = 31;

/// Three-dimensional Euclidean point or vector `[x, y, z]`.
pub type Vec3 = [f64; 3];

/// Dimension text and arrow styling parameters for radial dimensions.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationStyle {
    pub name: String,
    pub display_mode: DisplayMode,
    pub precision: i64,
    pub suppress_trailing_zeros: bool,
    pub prefix: String,
    pub suffix: String,
    pub text_height: f64,
    pub arrow_size: f64,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            name: "Default".to_owned(),
            display_mode: DisplayMode::Decimal,
            precision: 2,
            suppress_trailing_zeros: true,
            prefix: "R".to_owned(),
            suffix: String::new(),
            text_height: 1.0,
            arrow_size: 1.0,
        }
    }
}

impl AnnotationStyle {
    /// Validate that all numeric style parameters, prefix/suffix lengths, and
    /// `unitformat` mode/precision rules are valid.
    pub fn validate(&self) -> Result<(), DimRadiusError> {
        if self.name.len() > MAX_STYLE_TEXT_BYTES
            || self.prefix.len() > MAX_STYLE_TEXT_BYTES
            || self.suffix.len() > MAX_STYLE_TEXT_BYTES
        {
            return Err(DimRadiusError::InvalidStyle {
                reason: "annotation style text exceeds maximum length".to_owned(),
            });
        }
        if !self.text_height.is_finite() || self.text_height <= 0.0 {
            return Err(DimRadiusError::InvalidStyle {
                reason: "annotation text height must be finite and positive".to_owned(),
            });
        }
        if !self.arrow_size.is_finite() || self.arrow_size <= 0.0 {
            return Err(DimRadiusError::InvalidStyle {
                reason: "annotation arrow size must be finite and positive".to_owned(),
            });
        }
        // Validate precision bounds using unitformat itself.
        format_checked(1.0, self.display_mode, self.precision)
            .map(|_| ())
            .map_err(DimRadiusError::FormatError)
    }
}

/// Exact error reasons for radial dimension extraction, placement, and formatting.
#[derive(Clone, Debug, PartialEq)]
pub enum DimRadiusError {
    NonFinite { context: &'static str },
    InvalidRadius { object_name: String },
    NonCircularCurve { object_name: String, reason: String },
    InvalidCurveData { object_name: String, reason: String },
    PointOnCurveDegenerate { object_name: String },
    FormatError(UnitFormatError),
    InvalidStyle { reason: String },
}

impl fmt::Display for DimRadiusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFinite { context } => {
                write!(f, "DimRadius: non-finite geometry in {context}")
            }
            Self::InvalidRadius { object_name } => {
                write!(
                    f,
                    "DimRadius: '{object_name}' has a non-positive or invalid radius"
                )
            }
            Self::NonCircularCurve {
                object_name,
                reason,
            } => {
                write!(f, "DimRadius: '{object_name}' is not circular ({reason})")
            }
            Self::InvalidCurveData {
                object_name,
                reason,
            } => {
                write!(
                    f,
                    "DimRadius: '{object_name}' has invalid exact curve data ({reason})"
                )
            }
            Self::PointOnCurveDegenerate { object_name } => {
                write!(
                    f,
                    "DimRadius: PointOnCurve for '{object_name}' projects onto the circle center"
                )
            }
            Self::FormatError(err) => {
                write!(f, "DimRadius: dimension text formatting failed ({err:?})")
            }
            Self::InvalidStyle { reason } => {
                write!(f, "DimRadius: invalid annotation style ({reason})")
            }
        }
    }
}

/// Owned openNURBS-layout NURBS curve buffers.
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsCurveData {
    pub order: usize,
    pub knots: Vec<f64>,
    pub cvs: Vec<f64>,
    pub rational: bool,
}

/// Analytic master solid edge representation (exact geometry, never tessellation).
#[derive(Clone, Debug, PartialEq)]
pub enum MasterEdgeKind {
    /// Circular edge of an exact cylinder master.
    CylinderCircle {
        center: Vec3,
        axis: Vec3,
        radius: f64,
    },
    /// Circular arc edge of an exact filleted solid/box master.
    FilletArc {
        center: Vec3,
        normal: Vec3,
        x_axis: Vec3,
        radius: f64,
        start_angle: f64,
        sweep_angle: f64,
    },
    /// Exact rational NURBS curve of a B-rep master edge.
    ExactNurbs(NurbsCurveData),
}

/// Exact geometry input for `DimRadius`.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactRadiusSource {
    AnalyticCircle {
        center: Vec3,
        normal: Vec3,
        x_axis: Vec3,
        radius: f64,
    },
    AnalyticArc {
        center: Vec3,
        normal: Vec3,
        x_axis: Vec3,
        radius: f64,
        start_angle: f64,
        sweep_angle: f64,
    },
    NurbsCurve(NurbsCurveData),
    AnalyticMasterEdge {
        master: MasterEdgeKind,
        /// Optional faceted viewport display proxy vertices attached to the edge.
        /// Explicitly ignored during exact dimension extraction.
        display_proxy: Option<Vec<Vec3>>,
    },
}

/// Validated exact circular geometry extracted from a curve or solid edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtractedCircle {
    pub center: Vec3,
    pub normal: Vec3,
    pub x_axis: Vec3,
    pub y_axis: Vec3,
    pub radius: f64,
    pub is_full_circle: bool,
    pub start_angle: f64,
    pub sweep_angle: f64,
}

/// Computed radial dimension record containing exact geometry and formatted text.
#[derive(Clone, Debug, PartialEq)]
pub struct DimRadiusRecord {
    pub object_name: String,
    pub center: Vec3,
    pub normal: Vec3,
    pub arrow_point: Vec3,
    pub text_location: Vec3,
    pub leader_points: Vec<Vec3>,
    /// Exact unrounded radius in model units.
    pub radius: f64,
    /// Display string formatted through [`crate::unitformat`], e.g. `"R12.5"`.
    pub formatted_text: String,
    pub style: AnnotationStyle,
    pub is_full_circle: bool,
}

#[inline]
fn all_finite(vals: &[f64]) -> bool {
    vals.iter().all(|v| v.is_finite())
}

#[inline]
fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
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
    dot(a, a).sqrt()
}

fn normalize(a: Vec3) -> Option<Vec3> {
    if !all_finite(&a) {
        return None;
    }
    let len = norm(a);
    if !len.is_finite() || len <= MIN_RADIUS {
        return None;
    }
    let out = [a[0] / len, a[1] / len, a[2] / len];
    all_finite(&out).then_some(out)
}

fn orthonormal_frame(normal: Vec3, hint_x: Option<Vec3>) -> Option<(Vec3, Vec3, Vec3)> {
    let z = normalize(normal)?;
    let x = if let Some(hx) = hint_x {
        let proj = sub(hx, scale(z, dot(hx, z)));
        normalize(proj)?
    } else {
        let ref_up = if z[2].abs() < 0.99 {
            [0.0, 0.0, 1.0]
        } else {
            [1.0, 0.0, 0.0]
        };
        normalize(cross(ref_up, z))?
    };
    let y = normalize(cross(z, x))?;
    Some((x, y, z))
}

/// Build [`NurbsCurveData`] from Euclidean poles, optional weights, and either
/// openNURBS (`pole_count + degree - 1`) or full clamped (`pole_count + degree + 1`)
/// knot vectors.
pub fn nurbs_from_poles_weights_knots(
    object_name: &str,
    degree: usize,
    poles: &[Vec3],
    weights: Option<&[f64]>,
    knots: &[f64],
) -> Result<NurbsCurveData, DimRadiusError> {
    if degree == 0 || degree > MAX_DEGREE {
        return Err(DimRadiusError::InvalidCurveData {
            object_name: object_name.to_owned(),
            reason: format!("unsupported curve degree {degree}"),
        });
    }
    let order = degree + 1;
    let count = poles.len();
    if count < order {
        return Err(DimRadiusError::InvalidCurveData {
            object_name: object_name.to_owned(),
            reason: "control point count is less than curve order".to_owned(),
        });
    }
    for p in poles {
        if !all_finite(p) {
            return Err(DimRadiusError::NonFinite {
                context: "NURBS poles",
            });
        }
    }
    if !all_finite(knots) || knots.windows(2).any(|w| w[1] < w[0]) {
        return Err(DimRadiusError::InvalidCurveData {
            object_name: object_name.to_owned(),
            reason: "knot vector must be finite and non-decreasing".to_owned(),
        });
    }
    let expected_open = count + degree - 1;
    let expected_full = count + degree + 1;
    let open_knots = if knots.len() == expected_open {
        knots.to_vec()
    } else if knots.len() == expected_full {
        knots
            .get(1..knots.len() - 1)
            .ok_or_else(|| DimRadiusError::InvalidCurveData {
                object_name: object_name.to_owned(),
                reason: "invalid full knot vector length".to_owned(),
            })?
            .to_vec()
    } else {
        return Err(DimRadiusError::InvalidCurveData {
            object_name: object_name.to_owned(),
            reason: format!(
                "knot count {} matches neither open ({expected_open}) nor full ({expected_full})",
                knots.len()
            ),
        });
    };

    let mut cvs = Vec::with_capacity(count * 4);
    let mut rational = false;
    match weights {
        Some(ws) => {
            if ws.len() != count {
                return Err(DimRadiusError::InvalidCurveData {
                    object_name: object_name.to_owned(),
                    reason: "weights length does not match pole count".to_owned(),
                });
            }
            for (p, &w) in poles.iter().zip(ws.iter()) {
                if !w.is_finite() || w <= 0.0 {
                    return Err(DimRadiusError::InvalidCurveData {
                        object_name: object_name.to_owned(),
                        reason: "NURBS weight must be finite and positive".to_owned(),
                    });
                }
                if (w - 1.0).abs() > 0.0 {
                    rational = true;
                }
                let hx = p[0] * w;
                let hy = p[1] * w;
                let hz = p[2] * w;
                if !hx.is_finite() || !hy.is_finite() || !hz.is_finite() {
                    return Err(DimRadiusError::NonFinite {
                        context: "homogeneous NURBS control points",
                    });
                }
                cvs.extend_from_slice(&[hx, hy, hz, w]);
            }
        }
        None => {
            for p in poles {
                cvs.extend_from_slice(&[p[0], p[1], p[2], 1.0]);
            }
        }
    }

    Ok(NurbsCurveData {
        order,
        knots: open_knots,
        cvs,
        rational,
    })
}

/// Compute the exact 3D circumcircle `(center, normal, radius)` of three
/// non-collinear points `p0`, `p1`, `p2`.
fn circumcircle_3d(p0: Vec3, p1: Vec3, p2: Vec3) -> Option<(Vec3, Vec3, f64)> {
    let a = sub(p1, p0);
    let b = sub(p2, p0);
    let cross_ab = cross(a, b);
    let cross_sq = dot(cross_ab, cross_ab);
    let a_sq = dot(a, a);
    let b_sq = dot(b, b);
    let a_dot_b = dot(a, b);
    if !cross_sq.is_finite() || !a_sq.is_finite() || !b_sq.is_finite() || a_sq == 0.0 || b_sq == 0.0
    {
        return None;
    }
    // Scale-invariant collinearity check: sin^2(theta) = |a x b|^2 / (|a|^2 * |b|^2)
    let sin_sq = cross_sq / (a_sq * b_sq);
    if !sin_sq.is_finite() || sin_sq <= 1.0e-20 {
        return None;
    }
    let denom = 2.0 * cross_sq;
    let alpha = b_sq * (a_sq - a_dot_b) / denom;
    let beta = a_sq * (b_sq - a_dot_b) / denom;
    let offset = add(scale(a, alpha), scale(b, beta));
    let center = add(p0, offset);
    let radius = norm(offset);
    let cross_len = cross_sq.sqrt();
    if !cross_len.is_finite() || cross_len == 0.0 {
        return None;
    }
    let normal = [
        cross_ab[0] / cross_len,
        cross_ab[1] / cross_len,
        cross_ab[2] / cross_len,
    ];
    if !all_finite(&normal) || !all_finite(&center) || !radius.is_finite() || radius <= MIN_RADIUS {
        return None;
    }
    Some((center, normal, radius))
}

struct AnalyticCircleSpec {
    center: Vec3,
    normal: Vec3,
    x_axis: Option<Vec3>,
    radius: f64,
    start_angle: f64,
    sweep_angle: f64,
    is_full_circle: bool,
}

fn build_analytic_circle(
    object_name: &str,
    spec: AnalyticCircleSpec,
) -> Result<ExtractedCircle, DimRadiusError> {
    let AnalyticCircleSpec {
        center,
        normal,
        x_axis,
        radius,
        start_angle,
        sweep_angle,
        is_full_circle,
    } = spec;
    if !all_finite(&center)
        || !all_finite(&normal)
        || !radius.is_finite()
        || !start_angle.is_finite()
        || !sweep_angle.is_finite()
    {
        return Err(DimRadiusError::NonFinite {
            context: "analytic circle/arc",
        });
    }
    if let Some(hx) = x_axis {
        if !all_finite(&hx) {
            return Err(DimRadiusError::NonFinite {
                context: "analytic circle x-axis",
            });
        }
    }
    if radius <= MIN_RADIUS {
        return Err(DimRadiusError::InvalidRadius {
            object_name: object_name.to_owned(),
        });
    }
    if !is_full_circle && (sweep_angle.abs() <= 1.0e-12 || sweep_angle.abs() > 2.0 * PI + 1.0e-9) {
        return Err(DimRadiusError::InvalidCurveData {
            object_name: object_name.to_owned(),
            reason: "arc sweep angle is zero or exceeds 2*PI".to_owned(),
        });
    }
    let (x, y, z) =
        orthonormal_frame(normal, x_axis).ok_or_else(|| DimRadiusError::InvalidCurveData {
            object_name: object_name.to_owned(),
            reason: "circle plane axes are degenerate".to_owned(),
        })?;
    Ok(ExtractedCircle {
        center,
        normal: z,
        x_axis: x,
        y_axis: y,
        radius,
        is_full_circle,
        start_angle,
        sweep_angle,
    })
}

fn verify_nurbs_circle(
    object_name: &str,
    data: &NurbsCurveData,
) -> Result<ExtractedCircle, DimRadiusError> {
    if data.order < 3 {
        return Err(DimRadiusError::NonCircularCurve {
            object_name: object_name.to_owned(),
            reason: "degree < 2 curve cannot be an exact circle or arc".to_owned(),
        });
    }
    if !all_finite(&data.knots) || !all_finite(&data.cvs) {
        return Err(DimRadiusError::NonFinite {
            context: "NURBS knots or control points",
        });
    }
    let curve = Nurbs::new(data.order, &data.knots, &data.cvs, data.rational).ok_or_else(|| {
        DimRadiusError::InvalidCurveData {
            object_name: object_name.to_owned(),
            reason: "malformed NURBS knots or control points".to_owned(),
        }
    })?;
    let (t0, t1) = curve.domain();
    if !t0.is_finite() || !t1.is_finite() || t1 <= t0 {
        return Err(DimRadiusError::InvalidCurveData {
            object_name: object_name.to_owned(),
            reason: "NURBS parameter domain is empty or non-finite".to_owned(),
        });
    }

    // Evaluate at 0, 1/3, 2/3 of the parameter domain so a closed 360-deg circle
    // yields three distinct points roughly 120 deg apart rather than coincident ends.
    let ta = t0;
    let tb = t0 + (t1 - t0) / 3.0;
    let tc = t0 + 2.0 * (t1 - t0) / 3.0;
    let p0 = curve.point(ta);
    let p1 = curve.point(tb);
    let p2 = curve.point(tc);
    if !all_finite(&p0) || !all_finite(&p1) || !all_finite(&p2) {
        return Err(DimRadiusError::NonCircularCurve {
            object_name: object_name.to_owned(),
            reason: "curve evaluation returned non-finite points".to_owned(),
        });
    }

    let (center, normal, radius) =
        circumcircle_3d(p0, p1, p2).ok_or_else(|| DimRadiusError::NonCircularCurve {
            object_name: object_name.to_owned(),
            reason: "sample points are collinear or degenerate".to_owned(),
        })?;

    let (x_axis, y_axis, z_axis) =
        orthonormal_frame(normal, Some(sub(p0, center))).ok_or_else(|| {
            DimRadiusError::NonCircularCurve {
                object_name: object_name.to_owned(),
                reason: "could not construct circle plane frame".to_owned(),
            }
        })?;

    // Verify every non-empty knot span inside the domain.
    let cv_count = data.cvs.len() / 4;
    let domain_knots = data.knots.get(data.order - 2..cv_count).ok_or_else(|| {
        DimRadiusError::InvalidCurveData {
            object_name: object_name.to_owned(),
            reason: "invalid domain knot slice".to_owned(),
        }
    })?;

    let mut total_sweep = 0.0_f64;
    let mut prev_dir: Option<(f64, f64)> = None;
    let mut sweep_sign: Option<f64> = None;

    // Span-wide planarity invariant: on any non-empty span, the order B-spline
    // basis functions are linearly independent and weights are positive, so
    // dot(C(t) - center, z_axis) == 0 everywhere on the span iff every active
    // control point on that span lies in the circle plane.
    let samples = (2 * data.order + 2).max(SPAN_SAMPLES);
    for (span_idx, pair) in domain_knots.windows(2).enumerate() {
        let s0 = pair[0];
        let s1 = pair[1];
        if s1 <= s0 {
            continue;
        }
        let span_cvs = data
            .cvs
            .get(span_idx * 4..(span_idx + data.order) * 4)
            .ok_or_else(|| DimRadiusError::InvalidCurveData {
                object_name: object_name.to_owned(),
                reason: "invalid span control point slice".to_owned(),
            })?;
        for cv in span_cvs.chunks_exact(4) {
            let w = cv[3];
            let cv_pt = [cv[0] / w, cv[1] / w, cv[2] / w];
            if !all_finite(&cv_pt) {
                return Err(DimRadiusError::NonCircularCurve {
                    object_name: object_name.to_owned(),
                    reason: "control point evaluation is non-finite".to_owned(),
                });
            }
            let cv_plane_err = dot(sub(cv_pt, center), z_axis).abs();
            if cv_plane_err > PLANARITY_TOLERANCE * radius {
                return Err(DimRadiusError::NonCircularCurve {
                    object_name: object_name.to_owned(),
                    reason: "curve control polygon leaves circle plane".to_owned(),
                });
            }
        }
        // Chebyshev-Lobatto nodes (>= 2*degree + 3 points) pin the degree-(2*degree)
        // circularity residual across the entire span.
        let mid = 0.5 * (s0 + s1);
        let half = 0.5 * (s1 - s0);
        for step in 0..=samples {
            let t = if step == 0 {
                s0
            } else if step == samples {
                s1
            } else {
                let theta = PI * (step as f64) / (samples as f64);
                mid - half * theta.dcos()
            };
            let [pt, deriv] = curve.point_and_tangent(t);
            if !all_finite(&pt) || !all_finite(&deriv) {
                return Err(DimRadiusError::NonCircularCurve {
                    object_name: object_name.to_owned(),
                    reason: "curve evaluation failed within knot span".to_owned(),
                });
            }
            let radial_vec = sub(pt, center);
            let plane_err = dot(radial_vec, z_axis).abs();
            if plane_err > PLANARITY_TOLERANCE * radius {
                return Err(DimRadiusError::NonCircularCurve {
                    object_name: object_name.to_owned(),
                    reason: "curve deviates from circle plane".to_owned(),
                });
            }
            let r_sample = norm(radial_vec);
            let radial_err = (r_sample - radius).abs();
            if radial_err > RELATIVE_TOLERANCE * radius {
                return Err(DimRadiusError::NonCircularCurve {
                    object_name: object_name.to_owned(),
                    reason: "radial distance deviates from circle radius".to_owned(),
                });
            }

            let d_norm = norm(deriv);
            if d_norm > MIN_RADIUS {
                let ortho_r = dot(radial_vec, deriv).abs();
                if ortho_r > TANGENT_ORTHO_TOLERANCE * radius * d_norm {
                    return Err(DimRadiusError::NonCircularCurve {
                        object_name: object_name.to_owned(),
                        reason: "curve tangent is not perpendicular to radius".to_owned(),
                    });
                }
                let ortho_n = dot(z_axis, deriv).abs();
                if ortho_n > TANGENT_ORTHO_TOLERANCE * d_norm {
                    return Err(DimRadiusError::NonCircularCurve {
                        object_name: object_name.to_owned(),
                        reason: "curve tangent leaves the circle plane".to_owned(),
                    });
                }
            }

            let cx = dot(radial_vec, x_axis) / r_sample;
            let cy = dot(radial_vec, y_axis) / r_sample;
            if let Some((px, py)) = prev_dir {
                let cross_step = px * cy - py * cx;
                let dot_step = px * cx + py * cy;
                let d_theta = cross_step.datan2(dot_step);
                if d_theta.abs() > 1.0e-12 {
                    let sign = d_theta.signum();
                    match sweep_sign {
                        Some(expected_sign) if (sign - expected_sign).abs() > 0.5 => {
                            return Err(DimRadiusError::NonCircularCurve {
                                object_name: object_name.to_owned(),
                                reason: "curve reverses angular direction".to_owned(),
                            });
                        }
                        None => sweep_sign = Some(sign),
                        _ => {}
                    }
                    total_sweep += d_theta;
                    if total_sweep.abs() > 2.0 * PI + 1.0e-6 {
                        return Err(DimRadiusError::NonCircularCurve {
                            object_name: object_name.to_owned(),
                            reason: "curve sweeps more than one full circle".to_owned(),
                        });
                    }
                }
            }
            prev_dir = Some((cx, cy));
        }
    }

    if total_sweep.abs() <= 1.0e-9 {
        return Err(DimRadiusError::NonCircularCurve {
            object_name: object_name.to_owned(),
            reason: "curve has zero angular sweep".to_owned(),
        });
    }

    let p_end = curve.point(t1);
    let closed_ends = norm(sub(p_end, p0)) <= RELATIVE_TOLERANCE * radius;
    let is_full_circle = closed_ends && (total_sweep.abs() - 2.0 * PI).abs() <= 1.0e-5;
    let sweep_angle = if is_full_circle {
        2.0 * PI * total_sweep.signum()
    } else {
        total_sweep
    };

    Ok(ExtractedCircle {
        center,
        normal: z_axis,
        x_axis,
        y_axis,
        radius,
        is_full_circle,
        start_angle: 0.0,
        sweep_angle,
    })
}

/// Extract exact circular geometry from any supported curve or analytic master edge.
///
/// Any attached display proxy mesh on `AnalyticMasterEdge` is explicitly ignored.
/// Non-circular curves are refused with `DimRadiusError::NonCircularCurve` naming
/// `object_name`.
pub fn extract_circle(
    object_name: &str,
    source: &ExactRadiusSource,
) -> Result<ExtractedCircle, DimRadiusError> {
    match source {
        ExactRadiusSource::AnalyticCircle {
            center,
            normal,
            x_axis,
            radius,
        } => build_analytic_circle(
            object_name,
            AnalyticCircleSpec {
                center: *center,
                normal: *normal,
                x_axis: Some(*x_axis),
                radius: *radius,
                start_angle: 0.0,
                sweep_angle: 2.0 * PI,
                is_full_circle: true,
            },
        ),
        ExactRadiusSource::AnalyticArc {
            center,
            normal,
            x_axis,
            radius,
            start_angle,
            sweep_angle,
        } => {
            let is_full = (sweep_angle.abs() - 2.0 * PI).abs() <= 1.0e-9;
            build_analytic_circle(
                object_name,
                AnalyticCircleSpec {
                    center: *center,
                    normal: *normal,
                    x_axis: Some(*x_axis),
                    radius: *radius,
                    start_angle: *start_angle,
                    sweep_angle: *sweep_angle,
                    is_full_circle: is_full,
                },
            )
        }
        ExactRadiusSource::NurbsCurve(data) => verify_nurbs_circle(object_name, data),
        ExactRadiusSource::AnalyticMasterEdge {
            master,
            display_proxy: _,
        } => match master {
            MasterEdgeKind::CylinderCircle {
                center,
                axis,
                radius,
            } => build_analytic_circle(
                object_name,
                AnalyticCircleSpec {
                    center: *center,
                    normal: *axis,
                    x_axis: None,
                    radius: *radius,
                    start_angle: 0.0,
                    sweep_angle: 2.0 * PI,
                    is_full_circle: true,
                },
            ),
            MasterEdgeKind::FilletArc {
                center,
                normal,
                x_axis,
                radius,
                start_angle,
                sweep_angle,
            } => {
                let is_full = (sweep_angle.abs() - 2.0 * PI).abs() <= 1.0e-9;
                build_analytic_circle(
                    object_name,
                    AnalyticCircleSpec {
                        center: *center,
                        normal: *normal,
                        x_axis: Some(*x_axis),
                        radius: *radius,
                        start_angle: *start_angle,
                        sweep_angle: *sweep_angle,
                        is_full_circle: is_full,
                    },
                )
            }
            MasterEdgeKind::ExactNurbs(data) => verify_nurbs_circle(object_name, data),
        },
    }
}

/// Normalize an angle difference into `[-PI, PI]`.
fn wrap_angle_signed(delta: f64) -> f64 {
    let mut d = (delta + PI).rem_euclid(2.0 * PI) - PI;
    if d <= -PI {
        d += 2.0 * PI;
    }
    d
}

/// Clamp `angle` onto the arc `[start_angle, start_angle + sweep_angle]` by
/// picking the nearest arc point (either inside the sweep or the closer endpoint).
fn clamp_angle_to_arc(circle: &ExtractedCircle, angle: f64) -> f64 {
    if circle.is_full_circle {
        return angle;
    }
    let sweep = circle.sweep_angle;
    let abs_sweep = sweep.abs();
    let dir = sweep.signum();
    let rel = ((angle - circle.start_angle) * dir).rem_euclid(2.0 * PI);
    if rel <= abs_sweep {
        return circle.start_angle + dir * rel;
    }
    let end_angle = circle.start_angle + sweep;
    let d_start = wrap_angle_signed(angle - circle.start_angle).abs();
    let d_end = wrap_angle_signed(angle - end_angle).abs();
    if d_start <= d_end {
        circle.start_angle
    } else {
        end_angle
    }
}

fn circle_point_at_angle(circle: &ExtractedCircle, angle: f64) -> Vec3 {
    let (s, c) = angle.dsin_cos();
    add(
        circle.center,
        add(
            scale(circle.x_axis, circle.radius * c),
            scale(circle.y_axis, circle.radius * s),
        ),
    )
}

/// Project a 3D `PointOnCurve` candidate onto `circle`, returning the exact
/// arrow touch point lying on the circle or arc.
pub fn resolve_point_on_curve(
    circle: &ExtractedCircle,
    object_name: &str,
    point: Vec3,
) -> Result<Vec3, DimRadiusError> {
    if !all_finite(&point) {
        return Err(DimRadiusError::NonFinite {
            context: "PointOnCurve",
        });
    }
    let delta = sub(point, circle.center);
    let dx = dot(delta, circle.x_axis);
    let dy = dot(delta, circle.y_axis);
    let planar_len = dx.dhypot(dy);
    if !planar_len.is_finite() || planar_len <= MIN_RADIUS {
        return Err(DimRadiusError::PointOnCurveDegenerate {
            object_name: object_name.to_owned(),
        });
    }
    let angle = clamp_angle_to_arc(circle, dy.datan2(dx));
    let pt = circle_point_at_angle(circle, angle);
    if !all_finite(&pt) {
        return Err(DimRadiusError::NonFinite {
            context: "arrow point",
        });
    }
    Ok(pt)
}

/// Format an exact radius into display text using [`crate::unitformat`].
pub fn format_radius(radius: f64, style: &AnnotationStyle) -> Result<String, DimRadiusError> {
    if !radius.is_finite() {
        return Err(DimRadiusError::NonFinite { context: "radius" });
    }
    style.validate()?;
    let mut formatted = format_checked(radius, style.display_mode, style.precision)
        .map_err(DimRadiusError::FormatError)?;
    if style.display_mode == DisplayMode::Decimal
        && style.suppress_trailing_zeros
        && formatted.contains('.')
    {
        while formatted.ends_with('0') {
            formatted.pop();
        }
        if formatted.ends_with('.') {
            formatted.pop();
        }
    }
    Ok(format!("{}{formatted}{}", style.prefix, style.suffix))
}

/// Construct a complete [`DimRadiusRecord`] from an extracted circle, optional
/// `PointOnCurve`, dimension location, and annotation style.
pub fn build_dim_radius(
    circle: &ExtractedCircle,
    object_name: &str,
    point_on_curve: Option<Vec3>,
    dim_location: Vec3,
    style: &AnnotationStyle,
) -> Result<DimRadiusRecord, DimRadiusError> {
    if !all_finite(&dim_location) {
        return Err(DimRadiusError::NonFinite {
            context: "dimension location",
        });
    }
    let formatted_text = format_radius(circle.radius, style)?;

    let arrow_point = match point_on_curve {
        Some(p) => resolve_point_on_curve(circle, object_name, p)?,
        None => match resolve_point_on_curve(circle, object_name, dim_location) {
            Ok(p) => p,
            Err(DimRadiusError::PointOnCurveDegenerate { .. }) => {
                let fallback_angle = circle.start_angle + 0.5 * circle.sweep_angle;
                let pt = circle_point_at_angle(circle, fallback_angle);
                if !all_finite(&pt) {
                    return Err(DimRadiusError::NonFinite {
                        context: "arrow point",
                    });
                }
                pt
            }
            Err(err) => return Err(err),
        },
    };

    let radial_dir = normalize(sub(arrow_point, circle.center)).ok_or_else(|| {
        DimRadiusError::InvalidRadius {
            object_name: object_name.to_owned(),
        }
    })?;

    // Project dim_location onto the circle's plane.
    let offset = sub(dim_location, circle.center);
    let planar_offset = sub(offset, scale(circle.normal, dot(offset, circle.normal)));
    let text_location = add(circle.center, planar_offset);

    let radial_proj = dot(planar_offset, radial_dir);
    let radial_elbow = add(circle.center, scale(radial_dir, radial_proj));
    if !all_finite(&text_location) || !all_finite(&radial_elbow) {
        return Err(DimRadiusError::NonFinite {
            context: "dimension leader geometry",
        });
    }
    let perp_dist = norm(sub(text_location, radial_elbow));
    if !perp_dist.is_finite() {
        return Err(DimRadiusError::NonFinite {
            context: "dimension leader geometry",
        });
    }

    let leader_points = if perp_dist <= 1.0e-9 * circle.radius.max(1.0) {
        vec![circle.center, arrow_point, text_location]
    } else {
        vec![circle.center, arrow_point, radial_elbow, text_location]
    };
    if leader_points.iter().any(|p| !all_finite(p)) {
        return Err(DimRadiusError::NonFinite {
            context: "dimension leader geometry",
        });
    }

    Ok(DimRadiusRecord {
        object_name: object_name.to_owned(),
        center: circle.center,
        normal: circle.normal,
        arrow_point,
        text_location,
        leader_points,
        radius: circle.radius,
        formatted_text,
        style: style.clone(),
        is_full_circle: circle.is_full_circle,
    })
}

/// Convenience helper: extract exact circle geometry and build a [`DimRadiusRecord`]
/// in one call.
pub fn compute_dim_radius(
    object_name: &str,
    source: &ExactRadiusSource,
    point_on_curve: Option<Vec3>,
    dim_location: Vec3,
    style: &AnnotationStyle,
) -> Result<DimRadiusRecord, DimRadiusError> {
    let circle = extract_circle(object_name, source)?;
    build_dim_radius(&circle, object_name, point_on_curve, dim_location, style)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standard_nurbs_circle(center: Vec3, radius: f64) -> NurbsCurveData {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let pts = [
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [-1.0, 1.0, 0.0],
            [-1.0, 0.0, 0.0],
            [-1.0, -1.0, 0.0],
            [0.0, -1.0, 0.0],
            [1.0, -1.0, 0.0],
            [1.0, 0.0, 0.0],
        ];
        let weights = [1.0, w, 1.0, w, 1.0, w, 1.0, w, 1.0];
        let mut cvs = Vec::with_capacity(9 * 4);
        for (p, wt) in pts.iter().zip(weights.iter()) {
            let world = [
                center[0] + radius * p[0],
                center[1] + radius * p[1],
                center[2] + radius * p[2],
            ];
            cvs.extend_from_slice(&[world[0] * wt, world[1] * wt, world[2] * wt, *wt]);
        }
        let h = PI * 0.5;
        let knots = vec![
            0.0,
            0.0,
            h,
            h,
            2.0 * h,
            2.0 * h,
            3.0 * h,
            3.0 * h,
            4.0 * h,
            4.0 * h,
        ];
        NurbsCurveData {
            order: 3,
            knots,
            cvs,
            rational: true,
        }
    }

    #[test]
    fn analytic_and_nurbs_circle_r12_5_gives_exact_radius_and_r12_5_text() {
        let style = AnnotationStyle::default();
        let src = ExactRadiusSource::AnalyticCircle {
            center: [1.0, -2.0, 3.0],
            normal: [0.0, 0.0, 1.0],
            x_axis: [1.0, 0.0, 0.0],
            radius: 12.5,
        };
        let rec = compute_dim_radius("Circle_12_5", &src, None, [20.0, -2.0, 3.0], &style)
            .expect("analytic circle must measure");
        assert!((rec.radius - 12.5).abs() <= 1.0e-12);
        assert_eq!(rec.formatted_text, "R12.5");
        assert_eq!(rec.arrow_point, [13.5, -2.0, 3.0]);

        let nurbs_src =
            ExactRadiusSource::NurbsCurve(standard_nurbs_circle([1.0, -2.0, 3.0], 12.5));
        let nurbs_rec = compute_dim_radius(
            "NurbsCircle_12_5",
            &nurbs_src,
            None,
            [20.0, -2.0, 3.0],
            &style,
        )
        .expect("rational NURBS circle must measure");
        assert!((nurbs_rec.radius - 12.5).abs() <= 1.0e-12 * 12.5);
        assert_eq!(nurbs_rec.formatted_text, "R12.5");
    }

    #[test]
    fn degree_3_freeform_spline_refused_with_object_name() {
        let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let poles = vec![
            [0.0, 0.0, 0.0],
            [2.0, 5.0, 0.0],
            [6.0, 1.0, 0.0],
            [9.0, 4.0, 0.0],
        ];
        let data = nurbs_from_poles_weights_knots("FreeformSpline_A", 3, &poles, None, &knots)
            .expect("valid NURBS buffer");
        let err = extract_circle("FreeformSpline_A", &ExactRadiusSource::NurbsCurve(data))
            .expect_err("degree-3 free-form spline must be refused");
        match &err {
            DimRadiusError::NonCircularCurve { object_name, .. } => {
                assert_eq!(object_name, "FreeformSpline_A");
            }
            other => panic!("unexpected error variant: {other:?}"),
        }
        assert!(err.to_string().contains("FreeformSpline_A"));
    }

    #[test]
    fn unrounded_radius_is_preserved_while_text_formats_through_unitformat() {
        let style = AnnotationStyle {
            precision: 2,
            ..AnnotationStyle::default()
        };
        let src = ExactRadiusSource::AnalyticCircle {
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            x_axis: [1.0, 0.0, 0.0],
            radius: 12.504_321,
        };
        let rec = compute_dim_radius("PreciseCircle", &src, None, [20.0, 0.0, 0.0], &style)
            .expect("valid circle");
        assert!((rec.radius - 12.504_321).abs() <= 1.0e-15);
        assert_eq!(rec.formatted_text, "R12.5");
    }
}
