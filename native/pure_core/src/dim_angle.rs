//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact angular dimension (`DimAngle`) geometry computation, annotation record,
//! annotation style table, and document-unit formatting.
//!
//! All measurements operate strictly on exact analytic or NURBS curves/edges
//! (using [`crate::nearest::Nurbs`] for exact homogeneous de Boor evaluation)
//! and never on tessellated display meshes or polyline approximations.
//!
//! Stored measurements keep the full unrounded `binary64` radian and degree
//! values; rounding and unit formatting occur only at display time via
//! [`crate::unitformat`].

use crate::detmath::DetMath;
use std::f64::consts::{PI, TAU};

use crate::nearest::Nurbs;
use crate::unitformat::{format_checked, DisplayMode, UnitFormatError};

/// Three-dimensional Cartesian point or vector in model units.
pub type Point3 = [f64; 3];

/// Sixteen-byte stable identifier. All-zero is nil.
pub type StyleId = [u8; 16];

/// Geometric tolerance for zero-length / zero-radius / collinearity checks.
const EPS_LEN: f64 = 1e-12;
/// Angular/cross-product tolerance for parallel line detection.
const EPS_PARALLEL: f64 = 1e-12;
/// Relative coplanarity / circularity tolerance matching the 1e-9 exactness gate.
const REL_EXACT_TOL: f64 = 1e-9;
/// Maximum decimal precision accepted by [`crate::unitformat::DisplayMode::Decimal`].
pub const MAX_ANGLE_PRECISION: u8 = 12;

/// Typed errors returned by exact `DimAngle` geometry and formatting routines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DimAngleError {
    /// A coordinate, weight, knot, or style value is NaN or infinite.
    NonFinite,
    /// Zero-length segment/arm, zero radius, zero sweep, or degenerate plane.
    DegenerateGeometry,
    /// Two selected lines are parallel or collinear (no unique apex).
    ParallelLines,
    /// Two selected lines are skew (do not intersect in a common plane).
    SkewLines,
    /// Dimension-line location coincides with the apex/center or normal axis.
    DegenerateLocation,
    /// NURBS curve data failed structural validation.
    InvalidNurbs(String),
    /// A NURBS curve passed as an arc is not an exact circular arc.
    NotACircularArc,
    /// Curve kind does not match the prompt requirement (e.g. arc where linear required).
    UnsupportedCurveKind,
    /// Annotation style or style table validation failed.
    InvalidStyle(String),
    /// Display formatting failed in [`crate::unitformat`].
    FormatError(UnitFormatError),
}

impl From<UnitFormatError> for DimAngleError {
    fn from(err: UnitFormatError) -> Self {
        Self::FormatError(err)
    }
}

/// Exact analytic line segment (or linear B-rep master edge).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalyticLine {
    pub start: Point3,
    pub end: Point3,
}

impl AnalyticLine {
    /// Validate finiteness and non-zero length, returning the unit direction vector.
    pub fn unit_direction(&self) -> Result<Point3, DimAngleError> {
        validate_point(self.start)?;
        validate_point(self.end)?;
        let dir = sub(self.end, self.start);
        normalize(dir).ok_or(DimAngleError::DegenerateGeometry)
    }
}

/// Exact analytic circular arc in 3D space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalyticArc {
    /// Circle center in model coordinates.
    pub center: Point3,
    /// Unit normal of the arc plane (right-hand axis of positive sweep).
    pub normal: Point3,
    /// Unit radial vector from `center` to the arc start point.
    pub start_dir: Point3,
    /// Circle radius (> 0).
    pub radius: f64,
    /// Positive sweep angle in radians, in `(0, 2*PI]`.
    pub sweep_rad: f64,
}

impl AnalyticArc {
    /// Construct and validate an exact analytic arc.
    pub fn new(
        center: Point3,
        normal: Point3,
        start_dir: Point3,
        radius: f64,
        sweep_rad: f64,
    ) -> Result<Self, DimAngleError> {
        validate_point(center)?;
        validate_point(normal)?;
        validate_point(start_dir)?;
        if !radius.is_finite() || !sweep_rad.is_finite() {
            return Err(DimAngleError::NonFinite);
        }
        if radius <= EPS_LEN || sweep_rad <= EPS_LEN || sweep_rad > TAU + 1e-12 {
            return Err(DimAngleError::DegenerateGeometry);
        }
        let unit_normal = normalize(normal).ok_or(DimAngleError::DegenerateGeometry)?;
        let unit_start = normalize(start_dir).ok_or(DimAngleError::DegenerateGeometry)?;
        if dot(unit_normal, unit_start).abs() > 1e-6 {
            return Err(DimAngleError::DegenerateGeometry);
        }
        // Re-orthogonalize start_dir strictly into the normal plane for exact 2D frame math.
        let ortho_start = normalize(sub(
            unit_start,
            scale(unit_normal, dot(unit_start, unit_normal)),
        ))
        .ok_or(DimAngleError::DegenerateGeometry)?;
        let clamped_sweep = sweep_rad.min(TAU);
        Ok(Self {
            center,
            normal: unit_normal,
            start_dir: ortho_start,
            radius,
            sweep_rad: clamped_sweep,
        })
    }

    /// Construct an exact analytic arc from center, start point, end point, and plane normal.
    pub fn from_center_start_end_normal(
        center: Point3,
        start: Point3,
        end: Point3,
        normal: Point3,
    ) -> Result<Self, DimAngleError> {
        validate_point(center)?;
        validate_point(start)?;
        validate_point(end)?;
        validate_point(normal)?;
        let unit_normal = normalize(normal).ok_or(DimAngleError::DegenerateGeometry)?;
        let r1 = sub(start, center);
        let r2 = sub(end, center);
        let rad1 = norm(r1);
        let rad2 = norm(r2);
        if rad1 <= EPS_LEN || rad2 <= EPS_LEN {
            return Err(DimAngleError::DegenerateGeometry);
        }
        if (rad1 - rad2).abs() > REL_EXACT_TOL * rad1.max(rad2) {
            return Err(DimAngleError::NotACircularArc);
        }
        if dot(r1, unit_normal).abs() > REL_EXACT_TOL * rad1
            || dot(r2, unit_normal).abs() > REL_EXACT_TOL * rad2
        {
            return Err(DimAngleError::DegenerateGeometry);
        }
        let u1 = normalize(sub(r1, scale(unit_normal, dot(r1, unit_normal))))
            .ok_or(DimAngleError::DegenerateGeometry)?;
        let u2 = normalize(sub(r2, scale(unit_normal, dot(r2, unit_normal))))
            .ok_or(DimAngleError::DegenerateGeometry)?;
        let raw = signed_angle_0_to_tau(u1, u2, unit_normal);
        let sweep_rad = if start == end || raw == 0.0 {
            TAU
        } else if raw <= EPS_LEN {
            return Err(DimAngleError::DegenerateGeometry);
        } else {
            raw
        };
        Self::new(center, unit_normal, u1, 0.5 * (rad1 + rad2), sweep_rad)
    }

    /// Construct an exact analytic arc passing through `start`, `mid`, and `end`.
    pub fn from_three_points(
        start: Point3,
        mid: Point3,
        end: Point3,
    ) -> Result<Self, DimAngleError> {
        let (center, normal, radius) = circumcircle_3pt(start, mid, end)?;
        let u_start = normalize(sub(start, center)).ok_or(DimAngleError::DegenerateGeometry)?;
        let u_mid = normalize(sub(mid, center)).ok_or(DimAngleError::DegenerateGeometry)?;
        let u_end = normalize(sub(end, center)).ok_or(DimAngleError::DegenerateGeometry)?;

        let mut oriented_normal = normal;
        let phi_mid = signed_angle_0_to_tau(u_start, u_mid, oriented_normal);
        let mut phi_end = signed_angle_0_to_tau(u_start, u_end, oriented_normal);
        if phi_end <= EPS_LEN {
            phi_end = TAU;
        }
        if phi_mid > phi_end {
            oriented_normal = scale(oriented_normal, -1.0);
            phi_end = signed_angle_0_to_tau(u_start, u_end, oriented_normal);
            if phi_end <= EPS_LEN {
                phi_end = TAU;
            }
        }
        Self::new(center, oriented_normal, u_start, radius, phi_end)
    }
}

/// Exact NURBS curve data in homogeneous control-point coordinates `(x*w, y*w, z*w, w)`.
///
/// Accepts either openNURBS knot count (`cv_count + degree - 1`) or full clamped
/// B-spline knot count (`cv_count + degree + 1`).
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsCurveSpec {
    pub degree: usize,
    pub rational: bool,
    pub knots: Vec<f64>,
    pub cvs: Vec<[f64; 4]>,
}

impl NurbsCurveSpec {
    /// Evaluate with a validated `Nurbs` instance without copying unnecessarily.
    fn with_nurbs<T, F>(&self, f: F) -> Result<T, DimAngleError>
    where
        F: FnOnce(&Nurbs<'_>) -> Result<T, DimAngleError>,
    {
        if self.degree == 0 || self.degree > 31 {
            return Err(DimAngleError::InvalidNurbs(
                "degree must be in 1..=31".to_owned(),
            ));
        }
        let order = self.degree + 1;
        let cv_count = self.cvs.len();
        if cv_count < order {
            return Err(DimAngleError::InvalidNurbs(
                "fewer control points than curve order".to_owned(),
            ));
        }
        for k in &self.knots {
            if !k.is_finite() {
                return Err(DimAngleError::NonFinite);
            }
        }
        if self.knots.windows(2).any(|w| w[1] < w[0]) {
            return Err(DimAngleError::InvalidNurbs(
                "knots must be non-decreasing".to_owned(),
            ));
        }
        for cv in &self.cvs {
            if !cv.iter().all(|v| v.is_finite()) {
                return Err(DimAngleError::NonFinite);
            }
            if cv[3] <= 0.0 {
                return Err(DimAngleError::InvalidNurbs(
                    "control point weight must be positive".to_owned(),
                ));
            }
            if !self.rational && (cv[3] - 1.0).abs() > 1e-12 {
                return Err(DimAngleError::InvalidNurbs(
                    "non-rational curve has non-unit weight".to_owned(),
                ));
            }
        }

        let opennurbs_len = cv_count + order - 2;
        let full_bspline_len = cv_count + order;
        let knot_slice: &[f64] = if self.knots.len() == opennurbs_len {
            &self.knots
        } else if self.knots.len() == full_bspline_len {
            &self.knots[1..self.knots.len() - 1]
        } else {
            return Err(DimAngleError::InvalidNurbs(format!(
                "knot count {} matches neither openNURBS ({opennurbs_len}) nor B-spline ({full_bspline_len})",
                self.knots.len()
            )));
        };

        let t0 = knot_slice[order - 2];
        let t1 = knot_slice[cv_count - 1];
        if !t0.is_finite() || !t1.is_finite() || t1 <= t0 {
            return Err(DimAngleError::InvalidNurbs(
                "curve parameter domain must have positive span".to_owned(),
            ));
        }

        let mut flat_cvs = Vec::with_capacity(cv_count * 4);
        for cv in &self.cvs {
            flat_cvs.extend_from_slice(cv);
        }

        let nurbs = Nurbs::new(order, knot_slice, &flat_cvs, self.rational)
            .ok_or_else(|| DimAngleError::InvalidNurbs("invalid NURBS arrays".to_owned()))?;
        f(&nurbs)
    }

    /// Classify an exact NURBS curve as an exact [`AnalyticLine`] or [`AnalyticArc`].
    pub fn classify(&self) -> Result<ExactCurveGeometry, DimAngleError> {
        self.with_nurbs(|nurbs| {
            let (t0, t1) = nurbs.domain();
            let p_start = nurbs.point(t0);
            let p_end = nurbs.point(t1);
            validate_point(p_start)?;
            validate_point(p_end)?;

            // 1. Exact linearity check: if start != end and all de Boor CVs + exact
            // interior evaluations lie collinearly on the segment [p_start, p_end],
            // treat as an exact linear curve/edge.
            let chord = sub(p_end, p_start);
            let chord_len = norm(chord);
            if chord_len > EPS_LEN {
                let dir = scale(chord, 1.0 / chord_len);
                let mut all_collinear = true;
                let tol = REL_EXACT_TOL * chord_len;
                for cv in &self.cvs {
                    let p = [cv[0] / cv[3], cv[1] / cv[3], cv[2] / cv[3]];
                    let rel = sub(p, p_start);
                    let perp = norm(cross(rel, dir));
                    if perp > tol {
                        all_collinear = false;
                        break;
                    }
                }
                if all_collinear {
                    for i in 1..8 {
                        let t = t0 + (t1 - t0) * (i as f64 / 8.0);
                        let p = nurbs.point(t);
                        let rel = sub(p, p_start);
                        if norm(cross(rel, dir)) > tol {
                            all_collinear = false;
                            break;
                        }
                    }
                }
                if all_collinear {
                    return Ok(ExactCurveGeometry::Line(AnalyticLine {
                        start: p_start,
                        end: p_end,
                    }));
                }
            }

            // 2. Exact circular arc check using exact rational NURBS evaluation across
            // every nonempty knot span.
            if self.degree < 2 {
                return Err(DimAngleError::NotACircularArc);
            }

            // Collect every distinct nonempty knot span boundary in [t0, t1] (no tolerance merging).
            let mut span_breaks = Vec::with_capacity(self.knots.len() + 2);
            span_breaks.push(t0);
            for &k in &self.knots {
                if k > t0 && k < t1 && span_breaks.last().is_none_or(|&prev| k > prev) {
                    span_breaks.push(k);
                }
            }
            span_breaks.push(t1);

            // Pick geometrically well-separated fit points across all knot spans.
            let (p_a, p_b, p_c) = select_circle_fit_points(nurbs, &span_breaks, t0, t1)?;
            let (center, mut normal, radius) = circumcircle_3pt(p_a, p_b, p_c)?;

            // A rational NURBS span of degree d has circle-residual degree <= 2d;
            // checking 2*d + 2 distinct points per span forces circularity and planarity
            // across the entire span without gaps between probes.
            let probes_per_span = (2 * self.degree + 2).max(6);
            for win in span_breaks.windows(2) {
                let sa = win[0];
                let sb = win[1];
                let ds = sb - sa;
                for sub_i in 0..=probes_per_span {
                    let t = sa + ds * (sub_i as f64 / probes_per_span as f64);
                    let [p, d1_vec, _] = nurbs.evaluate(t, 1);
                    validate_point(p)?;
                    let rel = sub(p, center);
                    let r_err = (norm(rel) - radius).abs();
                    let plane_err = dot(rel, normal).abs();
                    if r_err > REL_EXACT_TOL * radius || plane_err > REL_EXACT_TOL * radius {
                        return Err(DimAngleError::NotACircularArc);
                    }
                    if sub_i == probes_per_span / 2 {
                        if let (Some(u_rad), Some(t_hat)) = (normalize(rel), normalize(d1_vec)) {
                            if dot(u_rad, t_hat).abs() > 1e-6 {
                                return Err(DimAngleError::NotACircularArc);
                            }
                        }
                    }
                }
            }

            // Orient the plane normal from the exact start tangent C'(t0) (or interior
            // tangent if degenerate at t0).
            let u_start =
                normalize(sub(p_start, center)).ok_or(DimAngleError::DegenerateGeometry)?;
            let mut tang = nurbs.point_and_tangent(t0)[1];
            if norm(tang) <= EPS_LEN {
                let first_span_end = span_breaks.get(1).copied().unwrap_or(t1);
                tang = nurbs.point_and_tangent(t0 + 0.01 * (first_span_end - t0))[1];
            }
            let t_hat = normalize(tang).ok_or(DimAngleError::DegenerateGeometry)?;
            if dot(cross(u_start, t_hat), normal) < 0.0 {
                normal = scale(normal, -1.0);
            }

            // Accumulate oriented sweep across every nonempty knot span, requiring
            // consistent positive traversal and total sweep <= 1 turn (TAU).
            let mut accum_sweep = 0.0;
            for win in span_breaks.windows(2) {
                let span_sweep = accumulate_span_sweep(nurbs, center, normal, win[0], win[1], 0)?;
                if span_sweep <= -1e-9 {
                    return Err(DimAngleError::NotACircularArc);
                }
                accum_sweep += span_sweep;
            }
            if accum_sweep <= EPS_LEN || accum_sweep > TAU + 1e-4 {
                return Err(DimAngleError::NotACircularArc);
            }

            let u_end = normalize(sub(p_end, center)).ok_or(DimAngleError::DegenerateGeometry)?;
            let is_closed = norm(sub(p_end, p_start)) <= EPS_LEN * radius.max(1.0)
                && (accum_sweep - TAU).abs() <= 1e-3;
            let exact_sweep = if is_closed {
                TAU
            } else {
                let endpoint_angle = signed_angle_0_to_tau(u_start, u_end, normal);
                if endpoint_angle <= EPS_LEN && accum_sweep > PI {
                    TAU
                } else {
                    endpoint_angle
                }
            };

            let arc = AnalyticArc::new(center, normal, u_start, radius, exact_sweep)?;
            Ok(ExactCurveGeometry::Arc(arc))
        })
    }
}

/// Resolved exact curve geometry (never a tessellated mesh).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExactCurveGeometry {
    Line(AnalyticLine),
    Arc(AnalyticArc),
}

/// Caller-supplied exact curve/edge input.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactCurveInput {
    Line(AnalyticLine),
    Arc(AnalyticArc),
    Nurbs(NurbsCurveSpec),
}

impl ExactCurveInput {
    /// Classify into exact linear or circular-arc geometry.
    pub fn resolve(&self) -> Result<ExactCurveGeometry, DimAngleError> {
        match self {
            Self::Line(line) => {
                let _ = line.unit_direction()?;
                Ok(ExactCurveGeometry::Line(*line))
            }
            Self::Arc(arc) => {
                let validated = AnalyticArc::new(
                    arc.center,
                    arc.normal,
                    arc.start_dir,
                    arc.radius,
                    arc.sweep_rad,
                )?;
                Ok(ExactCurveGeometry::Arc(validated))
            }
            Self::Nurbs(spec) => spec.classify(),
        }
    }
}

/// Exact input variants for `DimAngle`.
#[derive(Clone, Debug, PartialEq)]
pub enum DimAngleMeasureInput {
    /// Dimension an exact circular arc, with dimension-line location selecting
    /// interior sweep or reflex angle.
    Arc {
        arc: ExactCurveInput,
        location: Point3,
    },
    /// Dimension the angle between two linear curves or analytic B-rep edges,
    /// with dimension-line location selecting one of the 4 quadrants.
    TwoLines {
        first: ExactCurveInput,
        second: ExactCurveInput,
        location: Point3,
    },
    /// Dimension the angle formed by an apex and two ray points, with location
    /// selecting interior or reflex angle.
    Points {
        apex: Point3,
        point1: Point3,
        point2: Point3,
        location: Point3,
    },
}

/// Exact unrounded angular dimension measurement result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DimAngleMeasurement {
    /// Exact unrounded angle in radians (`0 < angle_rad <= 2*PI`).
    pub angle_rad: f64,
    /// Exact unrounded angle in degrees (`angle_rad * 180 / PI`).
    pub angle_deg: f64,
    /// Vertex / center of the angular dimension.
    pub apex: Point3,
    /// Unit normal of the dimension plane (right-hand sweep from `ray1_dir` to `ray2_dir`).
    pub plane_normal: Point3,
    /// Unit direction of the first ray from `apex`.
    pub ray1_dir: Point3,
    /// Unit direction of the second ray from `apex`.
    pub ray2_dir: Point3,
    /// Distance from `apex` to the projected dimension-line location in the plane.
    pub arc_radius: f64,
    /// True when the selected sector is reflex (`angle_rad > PI`).
    pub is_reflex: bool,
}

impl DimAngleMeasurement {
    /// True when all measurement scalar and vector fields are finite.
    pub fn is_finite(&self) -> bool {
        self.angle_rad.is_finite()
            && self.angle_deg.is_finite()
            && self.arc_radius.is_finite()
            && self.apex.iter().all(|v| v.is_finite())
            && self.plane_normal.iter().all(|v| v.is_finite())
            && self.ray1_dir.iter().all(|v| v.is_finite())
            && self.ray2_dir.iter().all(|v| v.is_finite())
    }
}

/// Compute an exact angular dimension measurement from exact geometry.
pub fn compute_dim_angle(
    input: &DimAngleMeasureInput,
) -> Result<DimAngleMeasurement, DimAngleError> {
    match input {
        DimAngleMeasureInput::Arc { arc, location } => compute_arc_dim(arc, *location),
        DimAngleMeasureInput::TwoLines {
            first,
            second,
            location,
        } => compute_two_lines_dim(first, second, *location),
        DimAngleMeasureInput::Points {
            apex,
            point1,
            point2,
            location,
        } => compute_points_dim(*apex, *point1, *point2, *location),
    }
}

fn compute_arc_dim(
    curve: &ExactCurveInput,
    location: Point3,
) -> Result<DimAngleMeasurement, DimAngleError> {
    validate_point(location)?;
    let ExactCurveGeometry::Arc(arc) = curve.resolve()? else {
        return Err(DimAngleError::UnsupportedCurveKind);
    };

    let rel = sub(location, arc.center);
    let in_plane = sub(rel, scale(arc.normal, dot(rel, arc.normal)));
    let loc_radius = norm(in_plane);
    if !loc_radius.is_finite() {
        return Err(DimAngleError::NonFinite);
    }
    if loc_radius <= EPS_LEN {
        return Err(DimAngleError::DegenerateLocation);
    }
    let u_loc = scale(in_plane, 1.0 / loc_radius);
    let phi = signed_angle_0_to_tau(arc.start_dir, u_loc, arc.normal);

    let angle_tol = 1e-12;
    let end_dir = rotate_around_unit_axis(arc.start_dir, arc.normal, arc.sweep_rad);
    let in_sector = arc.sweep_rad >= TAU - angle_tol
        || phi <= arc.sweep_rad + angle_tol
        || phi >= TAU - angle_tol;
    let (angle_rad, ray1_dir, ray2_dir, plane_normal) = if in_sector {
        (arc.sweep_rad, arc.start_dir, end_dir, arc.normal)
    } else {
        // Location is in the reflex/explementary sector outside the arc sweep:
        // sweep goes from end_dir around +normal to start_dir.
        (TAU - arc.sweep_rad, end_dir, arc.start_dir, arc.normal)
    };

    let measurement = DimAngleMeasurement {
        angle_rad,
        angle_deg: angle_rad * (180.0 / PI),
        apex: arc.center,
        plane_normal,
        ray1_dir,
        ray2_dir,
        arc_radius: loc_radius,
        is_reflex: angle_rad > PI,
    };
    if !measurement.is_finite() {
        return Err(DimAngleError::NonFinite);
    }
    Ok(measurement)
}

fn compute_two_lines_dim(
    first: &ExactCurveInput,
    second: &ExactCurveInput,
    location: Point3,
) -> Result<DimAngleMeasurement, DimAngleError> {
    validate_point(location)?;
    let ExactCurveGeometry::Line(l1) = first.resolve()? else {
        return Err(DimAngleError::UnsupportedCurveKind);
    };
    let ExactCurveGeometry::Line(l2) = second.resolve()? else {
        return Err(DimAngleError::UnsupportedCurveKind);
    };

    let d1 = l1.unit_direction()?;
    let d2 = l2.unit_direction()?;
    let cross_12 = cross(d1, d2);
    let sin_mag = norm(cross_12);
    if sin_mag <= EPS_PARALLEL {
        return Err(DimAngleError::ParallelLines);
    }
    let base_normal = scale(cross_12, 1.0 / sin_mag);

    // Closest points on the infinite lines L1(s) = l1.start + s*d1, L2(t) = l2.start + t*d2,
    // solved via cross-products so near-parallel lines do not suffer 1 - dot^2 cancellation.
    let r = sub(l2.start, l1.start);
    let denom = dot(cross_12, cross_12);
    if !denom.is_finite() || denom <= EPS_PARALLEL * EPS_PARALLEL {
        return Err(DimAngleError::ParallelLines);
    }
    let s = dot(cross(r, d2), cross_12) / denom;
    let t = dot(cross(r, d1), cross_12) / denom;
    let q1 = add(l1.start, scale(d1, s));
    let q2 = add(l2.start, scale(d2, t));
    let sep = norm(sub(q1, q2));

    // Local segment scale + machine-roundoff bound for distant intersections (never
    // scales skew tolerance with world origin or 1e-9 * extrapolated apex distance).
    let seg_scale = 1.0_f64
        .max(norm(sub(l1.end, l1.start)))
        .max(norm(sub(l2.end, l2.start)));
    let apex_roundoff = 1e-13 * (s.abs() + t.abs());

    if !sep.is_finite() || !seg_scale.is_finite() || !apex_roundoff.is_finite() {
        return Err(DimAngleError::NonFinite);
    }
    if sep > REL_EXACT_TOL * seg_scale + apex_roundoff {
        return Err(DimAngleError::SkewLines);
    }

    let apex = scale(add(q1, q2), 0.5);
    let rel = sub(location, apex);
    let v_plane = sub(rel, scale(base_normal, dot(rel, base_normal)));
    let loc_radius = norm(v_plane);
    if !loc_radius.is_finite() {
        return Err(DimAngleError::NonFinite);
    }
    if loc_radius <= EPS_LEN {
        return Err(DimAngleError::DegenerateLocation);
    }

    // Express v_plane in the {d1, d2} basis: v_plane = c1 * d1 + c2 * d2.
    // The signs of (c1, c2) uniquely identify which of the 4 quadrants/sectors
    // around `apex` contains `v_plane`.
    let basis_det = dot(cross_12, base_normal);
    let c1 = dot(cross(v_plane, d2), base_normal) / basis_det;
    let c2 = dot(cross(d1, v_plane), base_normal) / basis_det;

    let s1 = if c1 >= 0.0 { 1.0 } else { -1.0 };
    let s2 = if c2 >= 0.0 { 1.0 } else { -1.0 };
    let ray1_dir = scale(d1, s1);
    let ray2_dir = scale(d2, s2);

    let ray_cross = cross(ray1_dir, ray2_dir);
    let angle_rad = norm(ray_cross).datan2(dot(ray1_dir, ray2_dir));
    let plane_normal = normalize(ray_cross).unwrap_or(base_normal);

    let measurement = DimAngleMeasurement {
        angle_rad,
        angle_deg: angle_rad * (180.0 / PI),
        apex,
        plane_normal,
        ray1_dir,
        ray2_dir,
        arc_radius: loc_radius,
        is_reflex: false,
    };
    if !measurement.is_finite() {
        return Err(DimAngleError::NonFinite);
    }
    Ok(measurement)
}

fn compute_points_dim(
    apex: Point3,
    point1: Point3,
    point2: Point3,
    location: Point3,
) -> Result<DimAngleMeasurement, DimAngleError> {
    validate_point(apex)?;
    validate_point(point1)?;
    validate_point(point2)?;
    validate_point(location)?;

    let u1 = normalize(sub(point1, apex)).ok_or(DimAngleError::DegenerateGeometry)?;
    let u2 = normalize(sub(point2, apex)).ok_or(DimAngleError::DegenerateGeometry)?;
    let cross_12 = cross(u1, u2);
    let sin_mag = norm(cross_12);

    if sin_mag <= 1e-15 {
        if dot(u1, u2) > 0.0 {
            // Coincident ray directions (0 deg) are degenerate for an angular dimension.
            return Err(DimAngleError::DegenerateGeometry);
        }
        // Opposite rays (180 deg straight angle): plane comes from `location`.
        let rel = sub(location, apex);
        let perp = sub(rel, scale(u1, dot(rel, u1)));
        let loc_radius = norm(rel);
        if !loc_radius.is_finite() {
            return Err(DimAngleError::NonFinite);
        }
        if norm(perp) <= EPS_LEN {
            return Err(DimAngleError::DegenerateLocation);
        }
        let plane_normal = normalize(cross(u1, perp)).ok_or(DimAngleError::DegenerateLocation)?;
        let measurement = DimAngleMeasurement {
            angle_rad: PI,
            angle_deg: 180.0,
            apex,
            plane_normal,
            ray1_dir: u1,
            ray2_dir: u2,
            arc_radius: loc_radius,
            is_reflex: false,
        };
        if !measurement.is_finite() {
            return Err(DimAngleError::NonFinite);
        }
        return Ok(measurement);
    }

    let base_normal = scale(cross_12, 1.0 / sin_mag);
    let interior_rad = sin_mag.datan2(dot(u1, u2));

    let rel = sub(location, apex);
    let v_plane = sub(rel, scale(base_normal, dot(rel, base_normal)));
    let loc_radius = norm(v_plane);
    if !loc_radius.is_finite() {
        return Err(DimAngleError::NonFinite);
    }
    if loc_radius <= EPS_LEN {
        return Err(DimAngleError::DegenerateLocation);
    }
    let u_loc = scale(v_plane, 1.0 / loc_radius);
    let phi = signed_angle_0_to_tau(u1, u_loc, base_normal);

    let angle_tol = 1e-12;
    let in_interior = phi <= interior_rad + angle_tol || phi >= TAU - angle_tol;
    let (angle_rad, ray1_dir, ray2_dir, plane_normal) = if in_interior {
        (interior_rad, u1, u2, base_normal)
    } else {
        (TAU - interior_rad, u2, u1, base_normal)
    };

    let measurement = DimAngleMeasurement {
        angle_rad,
        angle_deg: angle_rad * (180.0 / PI),
        apex,
        plane_normal,
        ray1_dir,
        ray2_dir,
        arc_radius: loc_radius,
        is_reflex: angle_rad > PI,
    };
    if !measurement.is_finite() {
        return Err(DimAngleError::NonFinite);
    }
    Ok(measurement)
}

/// Document angle display format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AngleFormat {
    DecimalDegrees,
    DegreesMinutesSeconds,
    Radians,
    Gradians,
}

impl AngleFormat {
    /// Parse a document angle format name case-insensitively.
    pub fn parse(raw: &str) -> Result<Self, DimAngleError> {
        let key = raw.trim().to_ascii_lowercase();
        match key.as_str() {
            "degrees" | "decimaldegrees" | "decimal_degrees" | "deg" => Ok(Self::DecimalDegrees),
            "dms" | "degreesminutesseconds" | "degrees_minutes_seconds" => {
                Ok(Self::DegreesMinutesSeconds)
            }
            "radians" | "rad" => Ok(Self::Radians),
            "gradians" | "grad" | "grade" | "grades" => Ok(Self::Gradians),
            _ => Err(DimAngleError::InvalidStyle(format!(
                "unknown angle format `{raw}`"
            ))),
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::DecimalDegrees => "DecimalDegrees",
            Self::DegreesMinutesSeconds => "DegreesMinutesSeconds",
            Self::Radians => "Radians",
            Self::Gradians => "Gradians",
        }
    }
}

/// Annotation style definition for angular dimensions.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationStyle {
    pub id: StyleId,
    pub name: String,
    pub angle_format: AngleFormat,
    pub angle_precision: u8,
    pub zero_suppress_trailing: bool,
    pub text_height: f64,
    pub arrow_size: f64,
}

impl AnnotationStyle {
    /// Default project annotation style (`DecimalDegrees`, precision 2, trailing zeros trimmed).
    pub fn default_style() -> Self {
        Self {
            id: [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
            name: "Default".to_owned(),
            angle_format: AngleFormat::DecimalDegrees,
            angle_precision: 2,
            zero_suppress_trailing: true,
            text_height: 1.0,
            arrow_size: 1.0,
        }
    }

    /// Validate invariants of an annotation style record.
    pub fn validate(&self) -> Result<(), DimAngleError> {
        if self.id == [0u8; 16] {
            return Err(DimAngleError::InvalidStyle(
                "annotation style id must not be nil".to_owned(),
            ));
        }
        if self.name.trim().is_empty() || self.name != self.name.trim() {
            return Err(DimAngleError::InvalidStyle(
                "annotation style name must be non-empty without leading or trailing whitespace"
                    .to_owned(),
            ));
        }
        if self.angle_precision > MAX_ANGLE_PRECISION {
            return Err(DimAngleError::InvalidStyle(format!(
                "angle precision {} exceeds maximum {MAX_ANGLE_PRECISION}",
                self.angle_precision
            )));
        }
        if !self.text_height.is_finite() || !self.arrow_size.is_finite() {
            return Err(DimAngleError::NonFinite);
        }
        if self.text_height <= 0.0 || self.arrow_size < 0.0 {
            return Err(DimAngleError::InvalidStyle(
                "text height must be positive and arrow size non-negative".to_owned(),
            ));
        }
        Ok(())
    }
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self::default_style()
    }
}

/// Document annotation style table.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationStyleTable {
    styles: Vec<AnnotationStyle>,
    current_style: String,
}

impl Default for AnnotationStyleTable {
    fn default() -> Self {
        let def = AnnotationStyle::default_style();
        let name = def.name.clone();
        Self {
            styles: vec![def],
            current_style: name,
        }
    }
}

impl AnnotationStyleTable {
    /// Create a style table seeded with the `"Default"` style.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace a validated style by case-insensitive name, preserving unique IDs.
    pub fn upsert(&mut self, style: AnnotationStyle) -> Result<(), DimAngleError> {
        style.validate()?;
        let same_name_idx = self
            .styles
            .iter()
            .position(|s| s.name.trim().eq_ignore_ascii_case(style.name.trim()));
        if self
            .styles
            .iter()
            .enumerate()
            .any(|(idx, s)| Some(idx) != same_name_idx && s.id == style.id)
        {
            return Err(DimAngleError::InvalidStyle(
                "annotation style id is already in use by another style".to_owned(),
            ));
        }
        if let Some(idx) = same_name_idx {
            if self.styles[idx].id != style.id {
                return Err(DimAngleError::InvalidStyle(
                    "cannot change annotation style id on update".to_owned(),
                ));
            }
            self.styles[idx] = style;
        } else {
            self.styles.push(style);
        }
        Ok(())
    }

    /// Look up a style by case-insensitive name.
    pub fn get(&self, name: &str) -> Option<&AnnotationStyle> {
        self.styles
            .iter()
            .find(|s| s.name.trim().eq_ignore_ascii_case(name.trim()))
    }

    /// Look up a style by its 16-byte ID.
    pub fn get_by_id(&self, id: StyleId) -> Option<&AnnotationStyle> {
        self.styles.iter().find(|s| s.id == id)
    }

    /// Set the current default annotation style name.
    pub fn set_current(&mut self, name: &str) -> Result<(), DimAngleError> {
        let Some(found) = self.get(name) else {
            return Err(DimAngleError::InvalidStyle(format!(
                "annotation style `{name}` not found"
            )));
        };
        self.current_style = found.name.clone();
        Ok(())
    }

    /// Current active annotation style.
    pub fn current(&self) -> Result<&AnnotationStyle, DimAngleError> {
        self.get(&self.current_style).ok_or_else(|| {
            DimAngleError::InvalidStyle(format!(
                "current annotation style `{}` is missing",
                self.current_style
            ))
        })
    }

    /// All styles in insertion order.
    pub fn styles(&self) -> &[AnnotationStyle] {
        &self.styles
    }
}

/// Persisted angular dimension annotation record.
#[derive(Clone, Debug, PartialEq)]
pub struct AngularDimensionRecord {
    pub style_name: String,
    pub measurement: DimAngleMeasurement,
    pub location: Point3,
    pub text_override: Option<String>,
}

impl AngularDimensionRecord {
    /// Format the displayed text using `table` (or return `text_override` if set).
    pub fn formatted_text(&self, table: &AnnotationStyleTable) -> Result<String, DimAngleError> {
        if let Some(override_text) = &self.text_override {
            return Ok(override_text.clone());
        }
        let style = table.get(&self.style_name).ok_or_else(|| {
            DimAngleError::InvalidStyle(format!("annotation style `{}` not found", self.style_name))
        })?;
        format_angle(self.measurement.angle_rad, style)
    }
}

/// Format an unrounded angle in radians using [`crate::unitformat`] and `style`.
pub fn format_angle(angle_rad: f64, style: &AnnotationStyle) -> Result<String, DimAngleError> {
    style.validate()?;
    if !angle_rad.is_finite() {
        return Err(DimAngleError::NonFinite);
    }

    let deg = angle_rad * (180.0 / PI);
    match style.angle_format {
        AngleFormat::DecimalDegrees => {
            let num = format_decimal_unitformat(
                deg,
                style.angle_precision,
                style.zero_suppress_trailing,
            )?;
            Ok(format!("{num}°"))
        }
        AngleFormat::Radians => {
            let num = format_decimal_unitformat(
                angle_rad,
                style.angle_precision,
                style.zero_suppress_trailing,
            )?;
            Ok(format!("{num} rad"))
        }
        AngleFormat::Gradians => {
            let grad = angle_rad * (200.0 / PI);
            let num = format_decimal_unitformat(
                grad,
                style.angle_precision,
                style.zero_suppress_trailing,
            )?;
            Ok(format!("{num} grad"))
        }
        AngleFormat::DegreesMinutesSeconds => {
            format_dms(deg, style.angle_precision, style.zero_suppress_trailing)
        }
    }
}

fn format_decimal_unitformat(
    value: f64,
    precision: u8,
    zero_suppress_trailing: bool,
) -> Result<String, DimAngleError> {
    let mut rendered = format_checked(value, DisplayMode::Decimal, i64::from(precision))?;
    if zero_suppress_trailing && rendered.contains('.') {
        while rendered.ends_with('0') {
            rendered.pop();
        }
        if rendered.ends_with('.') {
            rendered.pop();
        }
    }
    Ok(rendered)
}

fn format_dms(
    deg: f64,
    sec_precision: u8,
    zero_suppress_trailing: bool,
) -> Result<String, DimAngleError> {
    let sign = if deg < 0.0 { "-" } else { "" };
    let abs_deg = deg.abs();
    if !abs_deg.is_finite() || abs_deg > 1e12 {
        return Err(DimAngleError::FormatError(
            UnitFormatError::InvalidOperation,
        ));
    }
    let mut whole_deg = abs_deg.floor() as u64;
    let rem_min = (abs_deg - whole_deg as f64) * 60.0;
    let mut whole_min = rem_min.floor() as u64;
    let raw_sec = (rem_min - whole_min as f64) * 60.0;

    let mut sec_str = format_decimal_unitformat(raw_sec, sec_precision, zero_suppress_trailing)?;
    if sec_str.parse::<f64>().unwrap_or(0.0) >= 60.0 {
        sec_str = format_decimal_unitformat(0.0, sec_precision, zero_suppress_trailing)?;
        whole_min += 1;
        if whole_min >= 60 {
            whole_min -= 60;
            whole_deg += 1;
        }
    }
    Ok(format!("{sign}{whole_deg}°{whole_min}'{sec_str}\""))
}

fn validate_point(p: Point3) -> Result<(), DimAngleError> {
    if p.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(DimAngleError::NonFinite)
    }
}

fn add(a: Point3, b: Point3) -> Point3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: Point3, b: Point3) -> Point3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: Point3, s: f64) -> Point3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn dot(a: Point3, b: Point3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Point3, b: Point3) -> Point3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm(a: Point3) -> f64 {
    let m = a[0].abs().max(a[1].abs()).max(a[2].abs());
    if m == 0.0 || !m.is_finite() {
        return m;
    }
    let x = a[0] / m;
    let y = a[1] / m;
    let z = a[2] / m;
    m * (x * x + y * y + z * z).sqrt()
}

fn select_circle_fit_points(
    nurbs: &Nurbs<'_>,
    span_breaks: &[f64],
    t0: f64,
    t1: f64,
) -> Result<(Point3, Point3, Point3), DimAngleError> {
    let p_start = nurbs.point(t0);
    let p_end = nurbs.point(t1);
    validate_point(p_start)?;
    validate_point(p_end)?;

    let mut candidates = Vec::with_capacity(span_breaks.len() * 2 + 4);
    for win in span_breaks.windows(2) {
        let sa = win[0];
        let sb = win[1];
        candidates.push(nurbs.point(0.5 * (sa + sb)));
        candidates.push(nurbs.point(sa + (sb - sa) / 3.0));
        candidates.push(nurbs.point(sa + 2.0 * (sb - sa) / 3.0));
    }
    candidates.push(nurbs.point(t0 + (t1 - t0) / 3.0));
    candidates.push(nurbs.point(t0 + 2.0 * (t1 - t0) / 3.0));

    // If start and end are distinct enough, pick the third point maximizing triangle area.
    if norm(sub(p_end, p_start)) > EPS_LEN {
        let mut best_area = -1.0_f64;
        let mut best_p = p_start;
        for &cand in &candidates {
            if validate_point(cand).is_err() {
                continue;
            }
            let area = norm(cross(sub(cand, p_start), sub(p_end, p_start)));
            if area > best_area {
                best_area = area;
                best_p = cand;
            }
        }
        if best_area > 0.0 {
            return Ok((p_start, best_p, p_end));
        }
    }

    // Closed or near-closed curve: find the point farthest from p_start, then maximize triangle area.
    let mut far_dist = -1.0_f64;
    let mut p_far = p_start;
    for &cand in &candidates {
        if validate_point(cand).is_err() {
            continue;
        }
        let d = norm(sub(cand, p_start));
        if d > far_dist {
            far_dist = d;
            p_far = cand;
        }
    }
    let mut best_area = -1.0_f64;
    let mut p_third = p_start;
    for &cand in &candidates {
        if validate_point(cand).is_err() {
            continue;
        }
        let area = norm(cross(sub(cand, p_start), sub(p_far, p_start)));
        if area > best_area {
            best_area = area;
            p_third = cand;
        }
    }
    if best_area <= 0.0 {
        return Err(DimAngleError::NotACircularArc);
    }
    Ok((p_start, p_third, p_far))
}

fn accumulate_span_sweep(
    nurbs: &Nurbs<'_>,
    center: Point3,
    normal: Point3,
    t_a: f64,
    t_b: f64,
    depth: u8,
) -> Result<f64, DimAngleError> {
    let p_a = nurbs.point(t_a);
    let p_b = nurbs.point(t_b);
    let u_a = normalize(sub(p_a, center)).ok_or(DimAngleError::DegenerateGeometry)?;
    let u_b = normalize(sub(p_b, center)).ok_or(DimAngleError::DegenerateGeometry)?;
    let t_mid = 0.5 * (t_a + t_b);
    let p_mid = nurbs.point(t_mid);
    let u_mid = normalize(sub(p_mid, center)).ok_or(DimAngleError::DegenerateGeometry)?;

    let d1 = signed_angle_pi(u_a, u_mid, normal);
    let d2 = signed_angle_pi(u_mid, u_b, normal);
    if depth < 12
        && (d1.abs() > std::f64::consts::FRAC_PI_2 || d2.abs() > std::f64::consts::FRAC_PI_2)
    {
        let left = accumulate_span_sweep(nurbs, center, normal, t_a, t_mid, depth + 1)?;
        let right = accumulate_span_sweep(nurbs, center, normal, t_mid, t_b, depth + 1)?;
        return Ok(left + right);
    }
    Ok(d1 + d2)
}

fn normalize(a: Point3) -> Option<Point3> {
    let len = norm(a);
    if !len.is_finite() || len <= EPS_LEN {
        return None;
    }
    let out = [a[0] / len, a[1] / len, a[2] / len];
    out.iter().all(|v| v.is_finite()).then_some(out)
}

fn signed_angle_pi(from: Point3, to: Point3, normal: Point3) -> f64 {
    let sin_val = dot(cross(from, to), normal);
    let cos_val = dot(from, to);
    sin_val.datan2(cos_val)
}

fn signed_angle_0_to_tau(from: Point3, to: Point3, normal: Point3) -> f64 {
    let raw = signed_angle_pi(from, to, normal);
    if raw < 0.0 {
        raw + TAU
    } else {
        raw
    }
}

fn rotate_around_unit_axis(v: Point3, axis: Point3, angle_rad: f64) -> Point3 {
    let (sin_a, cos_a) = angle_rad.dsin_cos();
    let k_cross_v = cross(axis, v);
    let k_dot_v = dot(axis, v);
    add(
        add(scale(v, cos_a), scale(k_cross_v, sin_a)),
        scale(axis, k_dot_v * (1.0 - cos_a)),
    )
}

/// Exact 3-point circumcircle `(center, unit_normal, radius)` in 3D.
fn circumcircle_3pt(
    a: Point3,
    b: Point3,
    c: Point3,
) -> Result<(Point3, Point3, f64), DimAngleError> {
    validate_point(a)?;
    validate_point(b)?;
    validate_point(c)?;
    let ab = sub(b, a);
    let ac = sub(c, a);
    let bc = sub(c, b);
    let ab_len = norm(ab);
    let ac_len = norm(ac);
    let bc_len = norm(bc);
    if ab_len <= EPS_LEN || ac_len <= EPS_LEN || bc_len <= EPS_LEN {
        return Err(DimAngleError::NotACircularArc);
    }
    let u_ab = scale(ab, 1.0 / ab_len);
    let u_ac = scale(ac, 1.0 / ac_len);
    if norm(cross(u_ab, u_ac)) <= EPS_PARALLEL {
        return Err(DimAngleError::NotACircularArc);
    }
    let n_raw = cross(ab, ac);
    let denom_sq = dot(n_raw, n_raw);
    if !denom_sq.is_finite() || denom_sq == 0.0 {
        return Err(DimAngleError::NotACircularArc);
    }
    let normal = scale(n_raw, 1.0 / denom_sq.sqrt());
    let ab_sq = dot(ab, ab);
    let ac_sq = dot(ac, ac);
    let offset = scale(
        sub(
            scale(cross(n_raw, ab), ac_sq),
            scale(cross(n_raw, ac), ab_sq),
        ),
        0.5 / denom_sq,
    );
    let center = add(a, offset);
    let radius = norm(sub(a, center));
    if !radius.is_finite() || radius <= EPS_LEN {
        return Err(DimAngleError::NotACircularArc);
    }
    Ok((center, normal, radius))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_45_and_135_degree_quadrant_selection() {
        let l1 = ExactCurveInput::Line(AnalyticLine {
            start: [0.0, 0.0, 0.0],
            end: [5.0, 0.0, 0.0],
        });
        let l2 = ExactCurveInput::Line(AnalyticLine {
            start: [0.0, 0.0, 0.0],
            end: [3.0, 3.0, 0.0],
        });
        let m45 = compute_dim_angle(&DimAngleMeasureInput::TwoLines {
            first: l1.clone(),
            second: l2.clone(),
            location: [2.0, 1.0, 0.0],
        })
        .unwrap();
        assert!((m45.angle_deg - 45.0).abs() < 1e-12);

        let m135 = compute_dim_angle(&DimAngleMeasureInput::TwoLines {
            first: l1,
            second: l2,
            location: [-1.0, 0.5, 0.0],
        })
        .unwrap();
        assert!((m135.angle_deg - 135.0).abs() < 1e-12);
    }

    #[test]
    fn unit_rational_nurbs_arc_120_degrees() {
        // Exact degree-2 rational NURBS arc from 0 deg to 120 deg, R = 10.
        let half = (60.0_f64).to_radians();
        let w = half.dcos();
        let r = 10.0;
        let x_tan = r;
        let y_tan = r * half.dtan();
        let p2 = [
            r * (120.0_f64).to_radians().dcos(),
            r * (120.0_f64).to_radians().dsin(),
            0.0,
        ];
        let nurbs = NurbsCurveSpec {
            degree: 2,
            rational: true,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![
                [r, 0.0, 0.0, 1.0],
                [x_tan * w, y_tan * w, 0.0, w],
                [p2[0], p2[1], 0.0, 1.0],
            ],
        };
        let m = compute_dim_angle(&DimAngleMeasureInput::Arc {
            arc: ExactCurveInput::Nurbs(nurbs),
            location: [5.0, 8.0, 0.0],
        })
        .unwrap();
        assert!((m.angle_deg - 120.0).abs() < 1e-11);
    }
}
