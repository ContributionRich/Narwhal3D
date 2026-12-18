//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact differential geometry on rational NURBS curves and surfaces (#978).
//!
//! Reuses `nearest::Nurbs` (openNURBS `ON_NurbsCurve::Evaluate` with exact
//! rational quotient rule) and `surface_offset::evaluate` (openNURBS
//! `ON_NurbsSurface::Evaluate` with exact rational quotient rule), as well as
//! `nurbs_record` / `surface_record` decoders for encoded curve/surface records.

use crate::detmath::DetMath;
use crate::nearest::{self, Nurbs, MAX_ORDER};
use crate::nurbs_record::{self, read_surface, SurfaceRecord, MAX_SURFACE_CVS};
use crate::surface_offset::{
    domain as surface_domain, evaluate as surface_evaluate, surface_is_valid,
};
use crate::surface_record;

const ZERO_SPEED_TOL: f64 = 1e-12;
const STRAIGHT_CURVATURE_TOL: f64 = 1e-12;
const SURFACE_DEGENERATE_TOL: f64 = 1e-12;
const SURFACE_METRIC_TOL: f64 = 1e-24;
const SURFACE_CLOSEST_TOL: f64 = 1e-9;

/// Errors returned by exact curve/surface curvature evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurvatureError {
    InvalidGeometry,
    ParameterOutOfDomain,
    NonFinite,
    DegenerateTangent,
    DegenerateSurface,
    EvaluationDeclined,
}

/// Osculating/principal curvature circle in 3D space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurvatureCircle {
    pub center: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub normal: [f64; 3],
    pub radius: f64,
}

/// Curve differential geometry at one parameter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurveCurvature {
    pub point: [f64; 3],
    pub tangent: [f64; 3],
    pub curvature_vector: [f64; 3],
    pub curvature: f64,
    pub radius: f64,
    pub center: Option<[f64; 3]>,
    pub circle_normal: Option<[f64; 3]>,
}

impl CurveCurvature {
    /// Osculating circle passing through `point`, or `None` when the curve is straight.
    pub fn circle(&self) -> Option<CurvatureCircle> {
        let center = self.center?;
        let normal = self.circle_normal?;
        if !self.radius.is_finite() || self.radius <= 0.0 {
            return None;
        }
        let radial = [
            self.point[0] - center[0],
            self.point[1] - center[1],
            self.point[2] - center[2],
        ];
        let x_axis = normalize3(radial)?;
        let y_axis = normalize3(cross3(normal, x_axis))?;
        Some(CurvatureCircle {
            center,
            x_axis,
            y_axis,
            normal,
            radius: self.radius,
        })
    }
}

/// Surface differential geometry at one `(u, v)` parameter pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceCurvature {
    pub point: [f64; 3],
    pub normal: [f64; 3],
    pub k1: f64,
    pub k2: f64,
    pub gaussian: f64,
    pub mean: f64,
    pub dir1: [f64; 3],
    pub dir2: [f64; 3],
}

impl SurfaceCurvature {
    /// Principal curvature circles (0, 1, or 2) passing through `point`.
    /// Flat principal directions (`|k| <= 1e-12`) have infinite radius and emit no circle.
    pub fn circles(&self) -> Vec<CurvatureCircle> {
        let mut out = Vec::with_capacity(2);
        for (k, dir) in [(self.k1, self.dir1), (self.k2, self.dir2)] {
            if !k.is_finite() || k.abs() <= STRAIGHT_CURVATURE_TOL {
                continue;
            }
            let radius = 1.0 / k.abs();
            let signed_r = 1.0 / k;
            let center = [
                self.point[0] + signed_r * self.normal[0],
                self.point[1] + signed_r * self.normal[1],
                self.point[2] + signed_r * self.normal[2],
            ];
            let radial = [
                self.point[0] - center[0],
                self.point[1] - center[1],
                self.point[2] - center[2],
            ];
            let Some(x_axis) = normalize3(radial) else {
                continue;
            };
            let Some(y_axis) = normalize3(dir) else {
                continue;
            };
            let Some(normal) = normalize3(cross3(x_axis, y_axis)) else {
                continue;
            };
            if center.iter().chain(normal.iter()).all(|v| v.is_finite()) && radius.is_finite() {
                out.push(CurvatureCircle {
                    center,
                    x_axis,
                    y_axis,
                    normal,
                    radius,
                });
            }
        }
        out
    }
}

/// Validated rational or non-rational NURBS surface in openNURBS layout.
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsSurface {
    record: SurfaceRecord,
}

impl NurbsSurface {
    /// Build a validated NURBS surface (`cvs` packed as `(i * count_v + j) * stride`,
    /// where `stride` is 4 homogeneous `(x*w, y*w, z*w, w)` if `rational` else 3).
    pub fn new(
        order: [usize; 2],
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        cvs: Vec<f64>,
        rational: bool,
    ) -> Option<Self> {
        let stride = if rational { 4 } else { 3 };
        if !(2..=MAX_ORDER).contains(&order[0]) || !(2..=MAX_ORDER).contains(&order[1]) {
            return None;
        }
        if knots_u.len() < 2 || knots_v.len() < 2 {
            return None;
        }
        let count_u = knots_u.len().checked_add(2)?.checked_sub(order[0])?;
        let count_v = knots_v.len().checked_add(2)?.checked_sub(order[1])?;
        if count_u < order[0] || count_v < order[1] {
            return None;
        }
        let total_cvs = count_u.checked_mul(count_v)?;
        if total_cvs > MAX_SURFACE_CVS || cvs.len() != total_cvs.checked_mul(stride)? {
            return None;
        }
        if !knots_u
            .iter()
            .chain(knots_v.iter())
            .chain(cvs.iter())
            .all(|v| v.is_finite())
        {
            return None;
        }
        if rational && cvs.chunks_exact(4).any(|cv| cv[3] <= 0.0) {
            return None;
        }
        let record = SurfaceRecord {
            rational,
            order,
            count: [count_u, count_v],
            knots: [knots_u, knots_v],
            cvs,
        };
        if !surface_is_valid(&record) {
            return None;
        }
        let (u0, u1) = surface_domain(&record, 0);
        let (v0, v1) = surface_domain(&record, 1);
        if !u0.is_finite()
            || !u1.is_finite()
            || u1 <= u0
            || !v0.is_finite()
            || !v1.is_finite()
            || v1 <= v0
        {
            return None;
        }
        Some(Self { record })
    }

    pub fn domain(&self, dir: usize) -> Option<(f64, f64)> {
        if dir > 1 {
            return None;
        }
        Some(surface_domain(&self.record, dir))
    }

    pub fn order(&self) -> [usize; 2] {
        self.record.order
    }

    pub fn count(&self) -> [usize; 2] {
        self.record.count
    }

    pub fn rational(&self) -> bool {
        self.record.rational
    }

    pub fn knots_u(&self) -> &[f64] {
        &self.record.knots[0]
    }

    pub fn knots_v(&self) -> &[f64] {
        &self.record.knots[1]
    }

    pub fn cvs(&self) -> &[f64] {
        &self.record.cvs
    }

    /// Evaluate exact `[P, Su, Sv, Suu, Suv, Svv]` at `(u, v)`.
    pub fn derivatives(&self, u: f64, v: f64) -> Result<[[f64; 3]; 6], CurvatureError> {
        let (u0, u1) = surface_domain(&self.record, 0);
        let (v0, v1) = surface_domain(&self.record, 1);
        if !u.is_finite() || !v.is_finite() || u < u0 || u > u1 || v < v0 || v > v1 {
            return Err(CurvatureError::ParameterOutOfDomain);
        }
        surface_evaluate(&self.record, u, v, 2, 0).map_err(|_| CurvatureError::EvaluationDeclined)
    }

    /// Access the inner `SurfaceRecord` for crate-local nearest-point evaluation.
    pub(crate) fn as_record(&self) -> &SurfaceRecord {
        &self.record
    }
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm2(a: [f64; 3]) -> f64 {
    dot3(a, a)
}

fn normalize3(a: [f64; 3]) -> Option<[f64; 3]> {
    let n2 = norm2(a);
    let len = n2.sqrt();
    if !len.is_finite() || len <= ZERO_SPEED_TOL {
        return None;
    }
    let out = [a[0] / len, a[1] / len, a[2] / len];
    out.iter().all(|v| v.is_finite()).then_some(out)
}

/// Compute curve curvature from exact `[C, C', C'']` derivatives.
pub fn curve_curvature_from_derivatives(
    d: [[f64; 3]; 3],
) -> Result<CurveCurvature, CurvatureError> {
    if !d.iter().flatten().all(|v| v.is_finite()) {
        return Err(CurvatureError::NonFinite);
    }
    let [p, d1, d2] = d;
    let v2 = norm2(d1);
    let v = v2.sqrt();
    if !v2.is_finite() || !v.is_finite() || v <= ZERO_SPEED_TOL {
        return Err(CurvatureError::DegenerateTangent);
    }
    let tangent = [d1[0] / v, d1[1] / v, d1[2] / v];
    let a_dot_t = dot3(d2, tangent);
    let a_perp = [
        d2[0] - a_dot_t * tangent[0],
        d2[1] - a_dot_t * tangent[1],
        d2[2] - a_dot_t * tangent[2],
    ];
    let curvature_vector = [a_perp[0] / v2, a_perp[1] / v2, a_perp[2] / v2];
    let kappa = norm2(curvature_vector).sqrt();
    if !kappa.is_finite() {
        return Err(CurvatureError::NonFinite);
    }
    if kappa <= STRAIGHT_CURVATURE_TOL {
        return Ok(CurveCurvature {
            point: p,
            tangent,
            curvature_vector: [0.0; 3],
            curvature: 0.0,
            radius: f64::INFINITY,
            center: None,
            circle_normal: None,
        });
    }
    let radius = 1.0 / kappa;
    let r2 = radius * radius;
    let center = [
        p[0] + curvature_vector[0] * r2,
        p[1] + curvature_vector[1] * r2,
        p[2] + curvature_vector[2] * r2,
    ];
    let radial = [p[0] - center[0], p[1] - center[1], p[2] - center[2]];
    let circle_normal = normalize3(cross3(radial, tangent));
    if !radius.is_finite() || !center.iter().all(|c| c.is_finite()) {
        return Err(CurvatureError::NonFinite);
    }
    Ok(CurveCurvature {
        point: p,
        tangent,
        curvature_vector,
        curvature: kappa,
        radius,
        center: Some(center),
        circle_normal,
    })
}

/// Evaluate exact curve curvature on a NURBS curve at parameter `t`.
pub fn curve_curvature_at(curve: &Nurbs<'_>, t: f64) -> Result<CurveCurvature, CurvatureError> {
    let (t0, t1) = curve.domain();
    if !t.is_finite() || t < t0 || t > t1 {
        return Err(CurvatureError::ParameterOutOfDomain);
    }
    let d = curve.derivatives(t);
    curve_curvature_from_derivatives(d)
}

/// Evaluate exact curve curvature at the closest point to `target` on a NURBS curve.
pub fn curve_curvature_nearest(
    curve: &Nurbs<'_>,
    target: [f64; 3],
    closed: bool,
) -> Result<(f64, CurveCurvature), CurvatureError> {
    if !target.iter().all(|v| v.is_finite()) {
        return Err(CurvatureError::NonFinite);
    }
    let hit = nearest::search(curve, target, closed);
    let curv = curve_curvature_at(curve, hit.t)?;
    Ok((hit.t, curv))
}

/// Evaluate exact curve curvature on an encoded `ON_NurbsCurve` / `Curve` record at `t`.
pub fn curve_record_curvature_at(record: &[u8], t: f64) -> Result<CurveCurvature, CurvatureError> {
    if !t.is_finite() {
        return Err(CurvatureError::ParameterOutOfDomain);
    }
    if let Some(rec) = nurbs_record::read(record) {
        let mut knots = vec![0.0; rec.knot_count];
        let mut cvs = vec![0.0; rec.cv_doubles()];
        rec.write(&mut knots, &mut cvs);
        let nurbs = Nurbs::new(rec.order, &knots, &cvs, rec.rational)
            .ok_or(CurvatureError::InvalidGeometry)?;
        return curve_curvature_at(&nurbs, t);
    }
    if let Some(curve) = surface_record::Curve::read(record) {
        let eval = curve.evaluator().ok_or(CurvatureError::InvalidGeometry)?;
        let (t0, t1) = curve
            .domain()
            .map_err(|_| CurvatureError::InvalidGeometry)?;
        if t < t0 || t > t1 {
            return Err(CurvatureError::ParameterOutOfDomain);
        }
        let d = eval
            .evaluate(t, 2, 0)
            .map_err(|_| CurvatureError::EvaluationDeclined)?;
        return curve_curvature_from_derivatives(d);
    }
    Err(CurvatureError::InvalidGeometry)
}

/// Evaluate exact curve curvature at the closest point to `target` on an encoded `ON_NurbsCurve`.
pub fn curve_record_curvature_nearest(
    record: &[u8],
    target: [f64; 3],
    closed: bool,
) -> Result<(f64, CurveCurvature), CurvatureError> {
    let rec = nurbs_record::read(record).ok_or(CurvatureError::InvalidGeometry)?;
    let mut knots = vec![0.0; rec.knot_count];
    let mut cvs = vec![0.0; rec.cv_doubles()];
    rec.write(&mut knots, &mut cvs);
    let nurbs =
        Nurbs::new(rec.order, &knots, &cvs, rec.rational).ok_or(CurvatureError::InvalidGeometry)?;
    curve_curvature_nearest(&nurbs, target, closed)
}

/// Compute surface curvature from exact `[P, Su, Sv, Suu, Suv, Svv]` derivatives.
pub fn surface_curvature_from_derivatives(
    d: [[f64; 3]; 6],
) -> Result<SurfaceCurvature, CurvatureError> {
    if !d.iter().flatten().all(|v| v.is_finite()) {
        return Err(CurvatureError::NonFinite);
    }
    let [p, su, sv, suu, suv, svv] = d;
    let e = dot3(su, su);
    let f = dot3(su, sv);
    let g = dot3(sv, sv);
    let a = e.sqrt();
    let sv_len = g.sqrt();
    let scale = a * sv_len;
    let n_raw = cross3(su, sv);
    let area2 = norm2(n_raw);
    let area = area2.sqrt();
    let denom = e * g - f * f;
    if !scale.is_finite()
        || !area.is_finite()
        || !denom.is_finite()
        || a == 0.0
        || sv_len == 0.0
        || scale == 0.0
        || area <= SURFACE_DEGENERATE_TOL * scale
        || denom <= SURFACE_METRIC_TOL * (e * g)
    {
        return Err(CurvatureError::DegenerateSurface);
    }
    let normal = [n_raw[0] / area, n_raw[1] / area, n_raw[2] / area];
    let l = dot3(suu, normal);
    let m = dot3(suv, normal);
    let n_ff = dot3(svv, normal);

    // Orthonormal tangent basis (e1, e2): Su = a * e1, Sv = b * e1 + c * e2.
    let Some(e1) = normalize3(su) else {
        return Err(CurvatureError::DegenerateSurface);
    };
    let e2 = normalize3(cross3(normal, e1)).ok_or(CurvatureError::DegenerateSurface)?;
    let b = dot3(sv, e1);
    let c = dot3(sv, e2);
    if !c.is_finite() || c.abs() <= SURFACE_DEGENERATE_TOL * sv_len {
        return Err(CurvatureError::DegenerateSurface);
    }

    // Shape operator W in (e1, e2): symmetric 2x2 matrix [[w11, w12], [w12, w22]].
    // Computing disc via hypot((w11 - w22)/2, w12) avoids catastrophic cancellation at umbilics.
    let inv_a2 = 1.0 / (a * a);
    let w11 = l * inv_a2;
    let w12 = (a * m - b * l) * (inv_a2 / c);
    let w22 = (a * a * n_ff - 2.0 * a * b * m + b * b * l) * (inv_a2 / (c * c));
    if !w11.is_finite() || !w12.is_finite() || !w22.is_finite() {
        return Err(CurvatureError::NonFinite);
    }

    let mean = 0.5 * (w11 + w22);
    let gaussian = w11 * w22 - w12 * w12;
    let half_diff = 0.5 * (w11 - w22);
    let disc = half_diff.dhypot(w12);
    let k_plus = mean + disc;
    let k_minus = mean - disc;

    // Order so |k1| >= |k2| (breaking ties with k1 >= k2); k1*k2 == gaussian and (k1+k2)/2 == mean.
    let (k1, k2) = if k_minus.abs() > k_plus.abs() {
        (k_minus, k_plus)
    } else {
        (k_plus, k_minus)
    };

    let (dir1, dir2) = if disc <= SURFACE_DEGENERATE_TOL * (1.0 + mean.abs()) {
        (e1, e2)
    } else {
        let (u1, u2) = if (k1 - w22).abs() >= (k1 - w11).abs() {
            (k1 - w22, w12)
        } else {
            (w12, k1 - w11)
        };
        let v = [
            u1 * e1[0] + u2 * e2[0],
            u1 * e1[1] + u2 * e2[1],
            u1 * e1[2] + u2 * e2[2],
        ];
        let dir1 = normalize3(v).unwrap_or(e1);
        let dir2 = normalize3(cross3(normal, dir1)).ok_or(CurvatureError::DegenerateSurface)?;
        (dir1, dir2)
    };

    Ok(SurfaceCurvature {
        point: p,
        normal,
        k1,
        k2,
        gaussian,
        mean,
        dir1,
        dir2,
    })
}

/// Evaluate exact surface curvature on a `NurbsSurface` at `(u, v)`.
pub fn surface_curvature_at(
    srf: &NurbsSurface,
    u: f64,
    v: f64,
) -> Result<SurfaceCurvature, CurvatureError> {
    let d = srf.derivatives(u, v)?;
    surface_curvature_from_derivatives(d)
}

/// Evaluate exact surface curvature at the closest point to `target` on a `NurbsSurface`.
pub fn surface_curvature_nearest(
    srf: &NurbsSurface,
    target: [f64; 3],
    closed_u: bool,
    closed_v: bool,
) -> Result<(f64, f64, SurfaceCurvature), CurvatureError> {
    if !target.iter().all(|v| v.is_finite()) {
        return Err(CurvatureError::NonFinite);
    }
    let hit = nearest::search_nurbs_surface(
        srf.as_record(),
        closed_u,
        closed_v,
        target,
        SURFACE_CLOSEST_TOL,
    )
    .map_err(|_| CurvatureError::EvaluationDeclined)?;
    let curv = surface_curvature_at(srf, hit.u, hit.v)?;
    Ok((hit.u, hit.v, curv))
}

/// Evaluate exact surface curvature on an encoded `ON_NurbsSurface` or analytic surface record at `(u, v)`.
pub fn surface_record_curvature_at(
    record: &[u8],
    u: f64,
    v: f64,
) -> Result<SurfaceCurvature, CurvatureError> {
    if !u.is_finite() || !v.is_finite() {
        return Err(CurvatureError::ParameterOutOfDomain);
    }
    if let Some(srf) = read_surface(record) {
        if !surface_is_valid(&srf) {
            return Err(CurvatureError::InvalidGeometry);
        }
        let (u0, u1) = surface_domain(&srf, 0);
        let (v0, v1) = surface_domain(&srf, 1);
        if u < u0 || u > u1 || v < v0 || v > v1 {
            return Err(CurvatureError::ParameterOutOfDomain);
        }
        let d =
            surface_evaluate(&srf, u, v, 2, 0).map_err(|_| CurvatureError::EvaluationDeclined)?;
        return surface_curvature_from_derivatives(d);
    }
    if let Some(analytic) = surface_record::read(record) {
        let (u0, u1) = analytic
            .domain(0)
            .map_err(|_| CurvatureError::InvalidGeometry)?;
        let (v0, v1) = analytic
            .domain(1)
            .map_err(|_| CurvatureError::InvalidGeometry)?;
        if u < u0 || u > u1 || v < v0 || v > v1 {
            return Err(CurvatureError::ParameterOutOfDomain);
        }
        let d = analytic
            .evaluate(u, v, 2, 0)
            .map_err(|_| CurvatureError::EvaluationDeclined)?;
        return surface_curvature_from_derivatives(d);
    }
    Err(CurvatureError::InvalidGeometry)
}

/// Evaluate exact surface curvature at the closest point to `target` on an encoded `ON_NurbsSurface`.
pub fn surface_record_curvature_nearest(
    record: &[u8],
    target: [f64; 3],
    closed_u: bool,
    closed_v: bool,
) -> Result<(f64, f64, SurfaceCurvature), CurvatureError> {
    if !target.iter().all(|v| v.is_finite()) {
        return Err(CurvatureError::NonFinite);
    }
    let srf = read_surface(record).ok_or(CurvatureError::InvalidGeometry)?;
    if !surface_is_valid(&srf) {
        return Err(CurvatureError::InvalidGeometry);
    }
    let hit = nearest::search_nurbs_surface(&srf, closed_u, closed_v, target, SURFACE_CLOSEST_TOL)
        .map_err(|_| CurvatureError::EvaluationDeclined)?;
    let d = surface_evaluate(&srf, hit.u, hit.v, 2, 0)
        .map_err(|_| CurvatureError::EvaluationDeclined)?;
    let curv = surface_curvature_from_derivatives(d)?;
    Ok((hit.u, hit.v, curv))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI, TAU};

    fn rational_circle_9_cvs(radius: f64) -> [(f64, f64, f64); 9] {
        let s = FRAC_1_SQRT_2;
        [
            (radius, 0.0, 1.0),
            (radius * s, radius * s, s),
            (0.0, radius, 1.0),
            (-radius * s, radius * s, s),
            (-radius, 0.0, 1.0),
            (-radius * s, -radius * s, s),
            (0.0, -radius, 1.0),
            (radius * s, -radius * s, s),
            (radius, 0.0, 1.0),
        ]
    }

    fn circle_knots() -> Vec<f64> {
        vec![
            0.0,
            0.0,
            FRAC_PI_2,
            FRAC_PI_2,
            PI,
            PI,
            3.0 * FRAC_PI_2,
            3.0 * FRAC_PI_2,
            TAU,
            TAU,
        ]
    }

    #[test]
    fn rational_circle_r4_has_exact_radius_and_center() {
        let ring = rational_circle_9_cvs(4.0);
        let mut cvs = Vec::with_capacity(9 * 4);
        for &(xw, yw, w) in &ring {
            cvs.extend([xw, yw, 0.0, w]);
        }
        let knots = circle_knots();
        let nurbs = Nurbs::new(3, &knots, &cvs, true).expect("valid circle");
        for i in 0..17 {
            let t = TAU * i as f64 / 16.0;
            let c = curve_curvature_at(&nurbs, t).expect("curvature");
            assert!((c.radius - 4.0).abs() < 1e-11, "t={t}: r={}", c.radius);
            assert!(
                (c.curvature - 0.25).abs() < 1e-11,
                "t={t}: k={}",
                c.curvature
            );
            let center = c.center.expect("center");
            for (got, want) in center.iter().zip([0.0, 0.0, 0.0]) {
                assert!((got - want).abs() < 1e-11, "center={center:?}");
            }
        }
    }

    #[test]
    fn straight_line_reports_infinite_radius() {
        let knots = [0.0, 5.0];
        let cvs = [1.0, 2.0, 3.0, 1.0, 4.0, 6.0, 3.0, 1.0];
        let line = Nurbs::new(2, &knots, &cvs, false).expect("valid line");
        let c = curve_curvature_at(&line, 2.5).expect("line curvature");
        assert_eq!(c.curvature, 0.0);
        assert!(c.radius.is_infinite());
        assert_eq!(c.center, None);
        assert!(c.circle().is_none());
    }

    #[test]
    fn rational_sphere_r2_has_exact_principal_and_gaussian_curvature() {
        let s = FRAC_1_SQRT_2;
        let ring = rational_circle_9_cvs(1.0);
        let elev = [
            (0.0, -2.0, 1.0),
            (2.0 * s, -2.0 * s, s),
            (2.0, 0.0, 1.0),
            (2.0 * s, 2.0 * s, s),
            (0.0, 2.0, 1.0),
        ];
        let mut cvs = Vec::with_capacity(9 * 5 * 4);
        for &(cxw, cyw, wu) in &ring {
            for &(rxy, zw, wv) in &elev {
                cvs.extend([cxw * rxy, cyw * rxy, wu * zw, wu * wv]);
            }
        }
        let srf = NurbsSurface::new(
            [3, 3],
            circle_knots(),
            vec![-FRAC_PI_2, -FRAC_PI_2, 0.0, 0.0, FRAC_PI_2, FRAC_PI_2],
            cvs,
            true,
        )
        .expect("valid sphere");
        for &u in &[0.3, 1.1, 2.7, 4.2] {
            for &v in &[-0.8, 0.0, 0.7] {
                let c = surface_curvature_at(&srf, u, v).expect("sphere curvature");
                assert!((c.k1.abs() - 0.5).abs() < 1e-11, "k1={}", c.k1);
                assert!((c.k2.abs() - 0.5).abs() < 1e-11, "k2={}", c.k2);
                assert!((c.gaussian - 0.25).abs() < 1e-11, "K={}", c.gaussian);
                assert!((c.mean.abs() - 0.5).abs() < 1e-11, "H={}", c.mean);
                let circles = c.circles();
                assert_eq!(circles.len(), 2);
                for circle in circles {
                    assert!((circle.radius - 2.0).abs() < 1e-11);
                    assert!(circle.center.iter().all(|x| x.abs() < 1e-11));
                }
            }
        }
    }

    #[test]
    fn rational_cylinder_r3_has_exact_principal_and_gaussian_curvature() {
        let ring = rational_circle_9_cvs(3.0);
        let mut cvs = Vec::with_capacity(9 * 2 * 4);
        for &(xw, yw, w) in &ring {
            for &z in &[0.0, 10.0] {
                cvs.extend([xw, yw, z * w, w]);
            }
        }
        let srf = NurbsSurface::new([3, 2], circle_knots(), vec![0.0, 10.0], cvs, true)
            .expect("valid cylinder");
        let c = surface_curvature_at(&srf, 0.9, 4.0).expect("cylinder curvature");
        assert!((c.k1.abs() - (1.0 / 3.0)).abs() < 1e-11, "k1={}", c.k1);
        assert!(c.k2.abs() < 1e-12, "k2={}", c.k2);
        assert!(c.gaussian.abs() < 1e-12, "K={}", c.gaussian);
        assert!((c.mean.abs() - (1.0 / 6.0)).abs() < 1e-11, "H={}", c.mean);
        let circles = c.circles();
        assert_eq!(circles.len(), 1);
        assert!((circles[0].radius - 3.0).abs() < 1e-11);
        assert!(circles[0].center[0].abs() < 1e-11);
        assert!(circles[0].center[1].abs() < 1e-11);
        assert!((circles[0].center[2] - 4.0).abs() < 1e-11);
    }

    #[test]
    fn validation_rejects_invalid_surfaces_and_out_of_domain_params() {
        assert!(
            NurbsSurface::new([1, 2], vec![0.0, 1.0], vec![0.0, 1.0], vec![0.0; 12], false)
                .is_none()
        );
        assert!(NurbsSurface::new(
            [2, 2],
            vec![0.0, 1.0],
            vec![0.0, 1.0],
            vec![0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0],
            true
        )
        .is_none());
        let srf = NurbsSurface::new(
            [2, 2],
            vec![0.0, 1.0],
            vec![0.0, 1.0],
            vec![
                0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0,
            ],
            false,
        );
        assert!(srf.is_none());
    }

    #[test]
    fn large_parameter_domain_plane_remains_regular() {
        let srf = NurbsSurface::new(
            [2, 2],
            vec![0.0, 1e8],
            vec![0.0, 1e8],
            vec![
                0.0, 0.0, 0.0, //
                0.0, 1.0, 0.0, //
                1.0, 0.0, 0.0, //
                1.0, 1.0, 0.0,
            ],
            false,
        )
        .expect("valid planar patch");
        let c = surface_curvature_at(&srf, 5e7, 5e7).expect("regular regardless of domain scale");
        assert_eq!(c.k1, 0.0);
        assert_eq!(c.k2, 0.0);
        assert_eq!(c.gaussian, 0.0);
        assert_eq!(c.mean, 0.0);
    }
}
