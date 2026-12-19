//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure-Rust exact planar Hatch engine (#962).
//!
//! Implements exact planar curve validation, parity/nesting loop classification
//! (outer boundaries and inner holes), exact analytic/NURBS curve-curve
//! intersection and planar region extraction (`Boundary=Yes`), hatch pattern
//! and fill tables (Solid, line-family patterns, and gradients), transform
//! invariance (`pattern_scale` preserved when scaling hatch geometry), exact
//! Green's-theorem area calculation (reusing Gauss-Legendre quadrature from
//! `planar_area` for NURBS and closed-form Green integrals for lines/arcs), and
//! display/export-only clipped pattern-line generation.
//!
//! Geometry invariant: boundary loops stored in [`HatchObject`] are exact
//! copies of the input analytic circles, arcs, lines, polylines, NURBS, or
//! trimmed exact intersection segments — never tessellated polylines.

use crate::detmath::DetMath;
use crate::nearest::Nurbs;
use crate::nurbs_trim::Curve as NurbsTrimCurve;
use crate::planar_area::gauss_legendre;
use std::collections::{HashMap, HashSet};
use std::f64::consts::{PI, TAU};
use std::fmt;

/// Conservative admission caps.
pub const MAX_LOOPS: usize = 65_536;
pub const MAX_SEGMENTS: usize = 65_536;
pub const MAX_PATTERN_LINES: usize = 4_096;
pub const MAX_DASHES: usize = 256;
pub const MAX_GRADIENT_STOPS: usize = 256;
pub const MAX_DISPLAY_SEGMENTS: usize = 262_144;
pub const MAX_PAIR_CHECKS: usize = 5_000_000;
const MAX_NURBS_SUBDIV_WORK: usize = 16_384;
const MAX_ADAPTIVE_QUAD_EVALS: usize = 4_096;

const COPLANAR_BASE_TOL: f64 = 1e-7;
const VERTEX_SNAP_TOL: f64 = 1e-8;
const INTERSECT_TOL: f64 = 1e-9;
const AREA_EPS: f64 = 1e-12;
const LENGTH_EPS: f64 = 1e-12;
const NURBS_SUBDIV_DEPTH: usize = 28;
const NURBS_FLAT_TOL: f64 = 1e-7;

/// Structured errors returned by the Hatch core without panicking.
#[derive(Clone, Debug, PartialEq)]
pub enum HatchError {
    NonFinite { context: &'static str },
    EmptySelection,
    OpenCurve { index: usize },
    NonPlanar { index: usize },
    DegenerateCurve { index: usize },
    InvalidPatternScale { scale: f64 },
    InvalidPattern { reason: &'static str },
    PatternNotFound { name: String },
    InvalidPlane { reason: &'static str },
    InvalidTransform,
    NoClosedRegions,
    NoRegionSelected,
    CrossingCurves { a: usize, b: usize },
    LimitExceeded { context: &'static str },
}

impl fmt::Display for HatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFinite { context } => write!(f, "non-finite numeric value in {context}"),
            Self::EmptySelection => write!(f, "no curves selected for hatch"),
            Self::OpenCurve { index } => write!(f, "curve {index} is not closed"),
            Self::NonPlanar { index } => {
                write!(
                    f,
                    "curve {index} is non-planar or not coplanar with selection"
                )
            }
            Self::DegenerateCurve { index } => write!(f, "curve {index} is degenerate"),
            Self::InvalidPatternScale { scale } => {
                write!(f, "pattern scale must be finite and positive, got {scale}")
            }
            Self::InvalidPattern { reason } => write!(f, "invalid hatch pattern: {reason}"),
            Self::PatternNotFound { name } => write!(f, "hatch pattern not found: {name}"),
            Self::InvalidPlane { reason } => write!(f, "invalid plane frame: {reason}"),
            Self::InvalidTransform => write!(f, "invalid or non-finite transform matrix"),
            Self::NoClosedRegions => write!(f, "no closed planar regions found"),
            Self::NoRegionSelected => write!(f, "no region matched the selection criteria"),
            Self::CrossingCurves { a, b } => write!(
                f,
                "curves {a} and {b} cross; enable Boundary=Yes to hatch intersecting regions"
            ),
            Self::LimitExceeded { context } => write!(f, "resource limit exceeded: {context}"),
        }
    }
}

impl std::error::Error for HatchError {}

#[inline]
fn all_finite3(p: [f64; 3]) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

#[inline]
fn all_finite2(p: [f64; 2]) -> bool {
    p[0].is_finite() && p[1].is_finite()
}

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn scale3(v: [f64; 3], s: f64) -> [f64; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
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
fn norm3(v: [f64; 3]) -> f64 {
    dot3(v, v).sqrt()
}

#[inline]
fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    norm3(sub3(a, b))
}

#[inline]
fn dist2(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).dhypot(a[1] - b[1])
}

fn unitize3(v: [f64; 3]) -> Option<[f64; 3]> {
    if !all_finite3(v) {
        return None;
    }
    let len = norm3(v);
    if !len.is_finite() || len <= LENGTH_EPS {
        return None;
    }
    let u = [v[0] / len, v[1] / len, v[2] / len];
    all_finite3(u).then_some(u)
}

fn transform_point4x4(m: &[[f64; 4]; 4], p: [f64; 3]) -> Result<[f64; 3], HatchError> {
    let w = m[3][0] * p[0] + m[3][1] * p[1] + m[3][2] * p[2] + m[3][3];
    if !w.is_finite() || w.abs() <= 1e-15 {
        return Err(HatchError::InvalidTransform);
    }
    let out = [
        (m[0][0] * p[0] + m[0][1] * p[1] + m[0][2] * p[2] + m[0][3]) / w,
        (m[1][0] * p[0] + m[1][1] * p[1] + m[1][2] * p[2] + m[1][3]) / w,
        (m[2][0] * p[0] + m[2][1] * p[1] + m[2][2] * p[2] + m[2][3]) / w,
    ];
    if !all_finite3(out) {
        return Err(HatchError::InvalidTransform);
    }
    Ok(out)
}

fn transform_linear3x3(m: &[[f64; 4]; 4], v: [f64; 3]) -> Result<[f64; 3], HatchError> {
    let out = [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ];
    if !all_finite3(out) {
        return Err(HatchError::InvalidTransform);
    }
    Ok(out)
}

/// An orthonormal right-handed 3D plane frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaneFrame {
    pub origin: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub z_axis: [f64; 3],
}

impl PlaneFrame {
    pub const WORLD_XY: Self = Self {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };

    /// Build a right-handed orthonormal frame from an origin and normal.
    pub fn from_origin_normal(origin: [f64; 3], normal: [f64; 3]) -> Result<Self, HatchError> {
        if !all_finite3(origin) || !all_finite3(normal) {
            return Err(HatchError::NonFinite {
                context: "plane frame",
            });
        }
        let z = unitize3(normal).ok_or(HatchError::InvalidPlane {
            reason: "zero or degenerate normal",
        })?;
        // Use canonical World XY axes when normal aligns with +Z.
        if (z[2] - 1.0).abs() < 1e-12 && z[0].abs() < 1e-12 && z[1].abs() < 1e-12 {
            return Ok(Self {
                origin,
                x_axis: [1.0, 0.0, 0.0],
                y_axis: [0.0, 1.0, 0.0],
                z_axis: [0.0, 0.0, 1.0],
            });
        }
        let seed = if z[0].abs() < 0.9 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let x = unitize3(cross3(seed, z)).ok_or(HatchError::InvalidPlane {
            reason: "cannot build x axis",
        })?;
        let y = unitize3(cross3(z, x)).ok_or(HatchError::InvalidPlane {
            reason: "cannot build y axis",
        })?;
        Ok(Self {
            origin,
            x_axis: x,
            y_axis: y,
            z_axis: z,
        })
    }

    pub fn validate(&self) -> Result<(), HatchError> {
        if !all_finite3(self.origin)
            || !all_finite3(self.x_axis)
            || !all_finite3(self.y_axis)
            || !all_finite3(self.z_axis)
        {
            return Err(HatchError::NonFinite {
                context: "plane frame",
            });
        }
        let lx = norm3(self.x_axis);
        let ly = norm3(self.y_axis);
        let lz = norm3(self.z_axis);
        if (lx - 1.0).abs() > 1e-6 || (ly - 1.0).abs() > 1e-6 || (lz - 1.0).abs() > 1e-6 {
            return Err(HatchError::InvalidPlane {
                reason: "axes are not unit length",
            });
        }
        if dot3(self.x_axis, self.y_axis).abs() > 1e-6
            || dot3(self.y_axis, self.z_axis).abs() > 1e-6
            || dot3(self.z_axis, self.x_axis).abs() > 1e-6
        {
            return Err(HatchError::InvalidPlane {
                reason: "axes are not orthogonal",
            });
        }
        if dot3(cross3(self.x_axis, self.y_axis), self.z_axis) <= 0.0 {
            return Err(HatchError::InvalidPlane {
                reason: "frame is not right-handed",
            });
        }
        Ok(())
    }

    #[inline]
    pub fn project_with_dist(&self, p: [f64; 3]) -> Result<([f64; 2], f64), HatchError> {
        if !all_finite3(p) {
            return Err(HatchError::NonFinite { context: "point" });
        }
        let d = sub3(p, self.origin);
        let u = dot3(d, self.x_axis);
        let v = dot3(d, self.y_axis);
        let w = dot3(d, self.z_axis);
        if !u.is_finite() || !v.is_finite() || !w.is_finite() {
            return Err(HatchError::NonFinite {
                context: "projected point",
            });
        }
        Ok(([u, v], w))
    }

    #[inline]
    pub fn project(&self, p: [f64; 3]) -> Result<[f64; 2], HatchError> {
        Ok(self.project_with_dist(p)?.0)
    }

    #[inline]
    pub fn unproject(&self, uv: [f64; 2]) -> [f64; 3] {
        [
            self.origin[0] + uv[0] * self.x_axis[0] + uv[1] * self.y_axis[0],
            self.origin[1] + uv[0] * self.x_axis[1] + uv[1] * self.y_axis[1],
            self.origin[2] + uv[0] * self.x_axis[2] + uv[1] * self.y_axis[2],
        ]
    }

    fn transform(&self, m: &[[f64; 4]; 4]) -> Result<Self, HatchError> {
        let origin = transform_point4x4(m, self.origin)?;
        let tx = transform_linear3x3(m, self.x_axis)?;
        let ty = transform_linear3x3(m, self.y_axis)?;
        let n = cross3(tx, ty);
        let z = unitize3(n).ok_or(HatchError::InvalidTransform)?;
        let x = unitize3(tx).ok_or(HatchError::InvalidTransform)?;
        let y = unitize3(cross3(z, x)).ok_or(HatchError::InvalidTransform)?;
        Ok(Self {
            origin,
            x_axis: x,
            y_axis: y,
            z_axis: z,
        })
    }
}

/// Exact 3D line segment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExactLine3d {
    pub start: [f64; 3],
    pub end: [f64; 3],
}

/// Exact 3D analytic full circle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExactCircle3d {
    pub plane: PlaneFrame,
    pub radius: f64,
}

impl ExactCircle3d {
    pub fn point_at_angle(&self, theta: f64) -> [f64; 3] {
        let (s, c) = theta.dsin_cos();
        add3(
            self.plane.origin,
            add3(
                scale3(self.plane.x_axis, self.radius * c),
                scale3(self.plane.y_axis, self.radius * s),
            ),
        )
    }

    /// Convert an exact circle into an exact 9-CV rational quadratic NURBS curve.
    pub fn to_nurbs(&self) -> ExactNurbs3d {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let ring = [
            (1.0, 0.0, 1.0),
            (1.0, 1.0, w),
            (0.0, 1.0, 1.0),
            (-1.0, 1.0, w),
            (-1.0, 0.0, 1.0),
            (-1.0, -1.0, w),
            (0.0, -1.0, 1.0),
            (1.0, -1.0, w),
            (1.0, 0.0, 1.0),
        ];
        let mut cvs = Vec::with_capacity(9 * 4);
        for &(lx, ly, wt) in &ring {
            let p = self.plane.unproject([lx * self.radius, ly * self.radius]);
            cvs.extend_from_slice(&[p[0] * wt, p[1] * wt, p[2] * wt, wt]);
        }
        ExactNurbs3d {
            order: 3,
            rational: true,
            knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
            cvs,
        }
    }
}

/// Exact 3D analytic circular arc.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExactArc3d {
    pub plane: PlaneFrame,
    pub radius: f64,
    pub start_angle: f64,
    pub end_angle: f64,
}

impl ExactArc3d {
    pub fn point_at_angle(&self, theta: f64) -> [f64; 3] {
        let (s, c) = theta.dsin_cos();
        add3(
            self.plane.origin,
            add3(
                scale3(self.plane.x_axis, self.radius * c),
                scale3(self.plane.y_axis, self.radius * s),
            ),
        )
    }

    pub fn start_point(&self) -> [f64; 3] {
        self.point_at_angle(self.start_angle)
    }

    pub fn end_point(&self) -> [f64; 3] {
        self.point_at_angle(self.end_angle)
    }

    /// Convert an exact arc into an exact rational quadratic NURBS curve.
    pub fn to_nurbs(&self) -> Result<ExactNurbs3d, HatchError> {
        let sweep = self.end_angle - self.start_angle;
        let abs_sweep = sweep.abs();
        if !abs_sweep.is_finite() || abs_sweep <= LENGTH_EPS || abs_sweep > TAU + 1e-9 {
            return Err(HatchError::DegenerateCurve { index: 0 });
        }
        let spans = ((abs_sweep / (PI * 0.5)).ceil() as usize).clamp(1, 4);
        let dtheta = sweep / (spans as f64);
        let half = 0.5 * dtheta;
        let wt = half.dcos();
        let inv_wt = if wt.abs() > 1e-12 {
            1.0 / wt
        } else {
            return Err(HatchError::DegenerateCurve { index: 0 });
        };

        let cv_count = 2 * spans + 1;
        let mut cvs = Vec::with_capacity(cv_count * 4);
        let p0 = self.point_at_angle(self.start_angle);
        cvs.extend_from_slice(&[p0[0], p0[1], p0[2], 1.0]);

        let mut knots = Vec::with_capacity(cv_count + 3 - 2);
        knots.push(0.0);
        knots.push(0.0);
        for i in 0..spans {
            let a_mid = self.start_angle + (i as f64 + 0.5) * dtheta;
            let a_end = if i + 1 == spans {
                self.end_angle
            } else {
                self.start_angle + (i as f64 + 1.0) * dtheta
            };
            let (sm, cm) = a_mid.dsin_cos();
            let rm = self.radius * inv_wt;
            let pm = add3(
                self.plane.origin,
                add3(
                    scale3(self.plane.x_axis, rm * cm),
                    scale3(self.plane.y_axis, rm * sm),
                ),
            );
            cvs.extend_from_slice(&[pm[0] * wt, pm[1] * wt, pm[2] * wt, wt]);
            let pe = self.point_at_angle(a_end);
            cvs.extend_from_slice(&[pe[0], pe[1], pe[2], 1.0]);
            let k = (i + 1) as f64;
            knots.push(k);
            knots.push(k);
        }
        Ok(ExactNurbs3d {
            order: 3,
            rational: true,
            knots,
            cvs,
        })
    }
}

/// Exact 3D polyline.
#[derive(Clone, Debug, PartialEq)]
pub struct ExactPolyline3d {
    pub points: Vec<[f64; 3]>,
}

/// Exact 3D NURBS curve in openNURBS homogeneous representation.
#[derive(Clone, Debug, PartialEq)]
pub struct ExactNurbs3d {
    pub order: usize,
    pub rational: bool,
    pub knots: Vec<f64>,
    /// Homogeneous control points `[x*w, y*w, z*w, w, ...]`.
    pub cvs: Vec<f64>,
}

impl ExactNurbs3d {
    pub fn view(&self) -> Option<Nurbs<'_>> {
        Nurbs::new(self.order, &self.knots, &self.cvs, self.rational)
    }

    pub fn domain(&self) -> Result<(f64, f64), HatchError> {
        let view = self
            .view()
            .ok_or(HatchError::DegenerateCurve { index: 0 })?;
        let d = view.domain();
        if !d.0.is_finite() || !d.1.is_finite() || d.0 >= d.1 {
            return Err(HatchError::DegenerateCurve { index: 0 });
        }
        Ok(d)
    }

    pub fn endpoints(&self) -> Result<([f64; 3], [f64; 3]), HatchError> {
        let view = self
            .view()
            .ok_or(HatchError::DegenerateCurve { index: 0 })?;
        let (t0, t1) = view.domain();
        let p0 = view.point(t0);
        let p1 = view.point(t1);
        if !all_finite3(p0) || !all_finite3(p1) {
            return Err(HatchError::NonFinite { context: "NURBS" });
        }
        Ok((p0, p1))
    }

    fn trim_exact(&self, t0: f64, t1: f64) -> Result<Self, HatchError> {
        if !t0.is_finite() || !t1.is_finite() || t0 >= t1 {
            return Err(HatchError::DegenerateCurve { index: 0 });
        }
        let mut c = NurbsTrimCurve {
            order: self.order,
            rational: self.rational,
            knots: self.knots.clone(),
            cvs: self.cvs.clone(),
        };
        if !c.trim(t0, t1) {
            return Err(HatchError::DegenerateCurve { index: 0 });
        }
        Ok(Self {
            order: c.order,
            rational: c.rational,
            knots: c.knots,
            cvs: c.cvs,
        })
    }

    fn transform(&self, m: &[[f64; 4]; 4]) -> Result<Self, HatchError> {
        if !self.cvs.len().is_multiple_of(4) {
            return Err(HatchError::DegenerateCurve { index: 0 });
        }
        let mut out_cvs = Vec::with_capacity(self.cvs.len());
        for chunk in self.cvs.chunks_exact(4) {
            let w = chunk[3];
            if !w.is_finite() || w <= 0.0 {
                return Err(HatchError::DegenerateCurve { index: 0 });
            }
            let p = [chunk[0] / w, chunk[1] / w, chunk[2] / w];
            let tp = transform_point4x4(m, p)?;
            out_cvs.extend_from_slice(&[tp[0] * w, tp[1] * w, tp[2] * w, w]);
        }
        Ok(Self {
            order: self.order,
            rational: self.rational,
            knots: self.knots.clone(),
            cvs: out_cvs,
        })
    }
}

/// One exact segment inside a composite `ExactCurve3d::PolyCurve`.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactSegment3d {
    Line(ExactLine3d),
    Arc(ExactArc3d),
    Nurbs(ExactNurbs3d),
}

impl ExactSegment3d {
    pub fn start_point(&self) -> Result<[f64; 3], HatchError> {
        match self {
            Self::Line(l) => Ok(l.start),
            Self::Arc(a) => Ok(a.start_point()),
            Self::Nurbs(n) => Ok(n.endpoints()?.0),
        }
    }

    pub fn end_point(&self) -> Result<[f64; 3], HatchError> {
        match self {
            Self::Line(l) => Ok(l.end),
            Self::Arc(a) => Ok(a.end_point()),
            Self::Nurbs(n) => Ok(n.endpoints()?.1),
        }
    }

    fn transform(
        &self,
        m: &[[f64; 4]; 4],
        is_uniform_similarity: bool,
    ) -> Result<Self, HatchError> {
        match self {
            Self::Line(l) => Ok(Self::Line(ExactLine3d {
                start: transform_point4x4(m, l.start)?,
                end: transform_point4x4(m, l.end)?,
            })),
            Self::Arc(a) => {
                if is_uniform_similarity {
                    let tx = transform_linear3x3(m, a.plane.x_axis)?;
                    let scale = norm3(tx) / m[3][3].abs();
                    let new_plane = a.plane.transform(m)?;
                    let new_r = a.radius * scale;
                    if !new_r.is_finite() || new_r <= LENGTH_EPS {
                        return Err(HatchError::InvalidTransform);
                    }
                    Ok(Self::Arc(ExactArc3d {
                        plane: new_plane,
                        radius: new_r,
                        start_angle: a.start_angle,
                        end_angle: a.end_angle,
                    }))
                } else {
                    // Non-uniform scaling turns circular arcs into exact rational NURBS ellipses.
                    let nurbs = a.to_nurbs()?.transform(m)?;
                    Ok(Self::Nurbs(nurbs))
                }
            }
            Self::Nurbs(n) => Ok(Self::Nurbs(n.transform(m)?)),
        }
    }
}

/// Exact boundary curve preserved without tessellation.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactCurve3d {
    Line(ExactLine3d),
    Circle(ExactCircle3d),
    Arc(ExactArc3d),
    Polyline(ExactPolyline3d),
    Nurbs(ExactNurbs3d),
    PolyCurve(Vec<ExactSegment3d>),
}

impl ExactCurve3d {
    pub fn line(start: [f64; 3], end: [f64; 3]) -> Self {
        Self::Line(ExactLine3d { start, end })
    }

    pub fn circle(plane: PlaneFrame, radius: f64) -> Self {
        Self::Circle(ExactCircle3d { plane, radius })
    }

    pub fn arc(plane: PlaneFrame, radius: f64, start_angle: f64, end_angle: f64) -> Self {
        Self::Arc(ExactArc3d {
            plane,
            radius,
            start_angle,
            end_angle,
        })
    }

    pub fn polyline(points: Vec<[f64; 3]>) -> Self {
        Self::Polyline(ExactPolyline3d { points })
    }

    pub fn rectangle(plane: PlaneFrame, min_uv: [f64; 2], max_uv: [f64; 2]) -> Self {
        let p0 = plane.unproject([min_uv[0], min_uv[1]]);
        let p1 = plane.unproject([max_uv[0], min_uv[1]]);
        let p2 = plane.unproject([max_uv[0], max_uv[1]]);
        let p3 = plane.unproject([min_uv[0], max_uv[1]]);
        Self::Polyline(ExactPolyline3d {
            points: vec![p0, p1, p2, p3, p0],
        })
    }

    pub fn nurbs(order: usize, rational: bool, knots: Vec<f64>, cvs: Vec<f64>) -> Self {
        Self::Nurbs(ExactNurbs3d {
            order,
            rational,
            knots,
            cvs,
        })
    }

    pub fn polycurve(segments: Vec<ExactSegment3d>) -> Self {
        Self::PolyCurve(segments)
    }

    pub fn transform(&self, m: &[[f64; 4]; 4]) -> Result<Self, HatchError> {
        let is_uniform = is_uniform_3d_similarity(m)?;
        match self {
            Self::Line(l) => Ok(Self::Line(ExactLine3d {
                start: transform_point4x4(m, l.start)?,
                end: transform_point4x4(m, l.end)?,
            })),
            Self::Circle(c) => {
                if is_uniform {
                    let tx = transform_linear3x3(m, c.plane.x_axis)?;
                    let scale = norm3(tx) / m[3][3].abs();
                    let new_plane = c.plane.transform(m)?;
                    let new_r = c.radius * scale;
                    if !new_r.is_finite() || new_r <= LENGTH_EPS {
                        return Err(HatchError::InvalidTransform);
                    }
                    Ok(Self::Circle(ExactCircle3d {
                        plane: new_plane,
                        radius: new_r,
                    }))
                } else {
                    Ok(Self::Nurbs(c.to_nurbs().transform(m)?))
                }
            }
            Self::Arc(a) => match ExactSegment3d::Arc(*a).transform(m, is_uniform)? {
                ExactSegment3d::Arc(arc) => Ok(Self::Arc(arc)),
                ExactSegment3d::Nurbs(nurbs) => Ok(Self::Nurbs(nurbs)),
                ExactSegment3d::Line(line) => Ok(Self::Line(line)),
            },
            Self::Polyline(p) => {
                let mut pts = Vec::with_capacity(p.points.len());
                for &pt in &p.points {
                    pts.push(transform_point4x4(m, pt)?);
                }
                Ok(Self::Polyline(ExactPolyline3d { points: pts }))
            }
            Self::Nurbs(n) => Ok(Self::Nurbs(n.transform(m)?)),
            Self::PolyCurve(segs) => {
                let mut out = Vec::with_capacity(segs.len());
                for seg in segs {
                    out.push(seg.transform(m, is_uniform)?);
                }
                Ok(Self::PolyCurve(out))
            }
        }
    }
}

fn is_uniform_3d_similarity(m: &[[f64; 4]; 4]) -> Result<bool, HatchError> {
    for row in m {
        if !row.iter().all(|v| v.is_finite()) {
            return Err(HatchError::InvalidTransform);
        }
    }
    if m[3][0].abs() > 1e-12
        || m[3][1].abs() > 1e-12
        || m[3][2].abs() > 1e-12
        || m[3][3].abs() <= 1e-15
    {
        return Err(HatchError::InvalidTransform);
    }
    let c0 = [m[0][0] / m[3][3], m[1][0] / m[3][3], m[2][0] / m[3][3]];
    let c1 = [m[0][1] / m[3][3], m[1][1] / m[3][3], m[2][1] / m[3][3]];
    let c2 = [m[0][2] / m[3][3], m[1][2] / m[3][3], m[2][2] / m[3][3]];
    let l0 = norm3(c0);
    let l1 = norm3(c1);
    let l2 = norm3(c2);
    if l0 <= LENGTH_EPS || l1 <= LENGTH_EPS || l2 <= LENGTH_EPS {
        return Err(HatchError::InvalidTransform);
    }
    let tol = 1e-9 * l0.max(l1).max(l2).max(1.0);
    let same_len = (l0 - l1).abs() <= tol && (l1 - l2).abs() <= tol;
    let ortho = dot3(c0, c1).abs() <= tol * l0
        && dot3(c1, c2).abs() <= tol * l1
        && dot3(c2, c0).abs() <= tol * l2;
    Ok(same_len && ortho)
}

fn scale_matrix(origin: [f64; 3], factors: [f64; 3]) -> Result<[[f64; 4]; 4], HatchError> {
    if !all_finite3(origin) || !all_finite3(factors) {
        return Err(HatchError::InvalidTransform);
    }
    if factors.contains(&0.0) {
        return Err(HatchError::InvalidTransform);
    }
    let [ox, oy, oz] = origin;
    let [sx, sy, sz] = factors;
    Ok([
        [sx, 0.0, 0.0, ox * (1.0 - sx)],
        [0.0, sy, 0.0, oy * (1.0 - sy)],
        [0.0, 0.0, sz, oz * (1.0 - sz)],
        [0.0, 0.0, 0.0, 1.0],
    ])
}

/// An exact planar boundary loop preserving the original curve representation.
#[derive(Clone, Debug, PartialEq)]
pub struct HatchLoop {
    pub curve: ExactCurve3d,
    pub plane: PlaneFrame,
}

impl HatchLoop {
    pub fn signed_area(&self) -> Result<f64, HatchError> {
        curve_signed_area_in_plane(&self.curve, &self.plane, 0)
    }

    pub fn exact_area(&self) -> Result<f64, HatchError> {
        Ok(self.signed_area()?.abs())
    }
}

/// One bounded hatch region: an outer boundary loop and zero or more inner hole loops.
#[derive(Clone, Debug, PartialEq)]
pub struct HatchRegion {
    pub outer: HatchLoop,
    pub holes: Vec<HatchLoop>,
}

impl HatchRegion {
    /// Exact region area = `outer.exact_area() - sum(hole.exact_area())`.
    pub fn exact_area(&self) -> Result<f64, HatchError> {
        let outer_area = self.outer.exact_area()?;
        let mut hole_area = 0.0;
        for hole in &self.holes {
            hole_area += hole.exact_area()?;
        }
        let net = outer_area - hole_area;
        if !net.is_finite() {
            return Err(HatchError::NonFinite {
                context: "region area",
            });
        }
        Ok(net)
    }

    pub fn transform(&mut self, m: &[[f64; 4]; 4]) -> Result<(), HatchError> {
        let new_plane = self.outer.plane.transform(m)?;
        let new_outer = self.outer.curve.transform(m)?;
        let mut new_holes = Vec::with_capacity(self.holes.len());
        for h in &self.holes {
            new_holes.push(HatchLoop {
                curve: h.curve.transform(m)?,
                plane: new_plane,
            });
        }
        self.outer = HatchLoop {
            curve: new_outer,
            plane: new_plane,
        };
        self.holes = new_holes;
        Ok(())
    }
}

/// Gradient fill kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GradientKind {
    Linear,
    Radial,
}

/// One color stop in a gradient fill (`position` in `[0.0, 1.0]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    pub position: f64,
    pub rgba: [f32; 4],
}

/// Gradient fill specification.
#[derive(Clone, Debug, PartialEq)]
pub struct GradientFill {
    pub kind: GradientKind,
    pub stops: Vec<GradientStop>,
    pub start_point: [f64; 2],
    pub end_point: [f64; 2],
    pub repeat: f64,
}

impl GradientFill {
    pub fn validate(&self) -> Result<(), HatchError> {
        if self.stops.len() < 2 || self.stops.len() > MAX_GRADIENT_STOPS {
            return Err(HatchError::InvalidPattern {
                reason: "gradient fill needs 2..=256 color stops",
            });
        }
        if !all_finite2(self.start_point)
            || !all_finite2(self.end_point)
            || !self.repeat.is_finite()
            || self.repeat <= 0.0
        {
            return Err(HatchError::InvalidPattern {
                reason: "invalid gradient geometry or repeat",
            });
        }
        let mut prev_pos = -1.0;
        for stop in &self.stops {
            if !stop.position.is_finite()
                || !(0.0..=1.0).contains(&stop.position)
                || stop.position < prev_pos
                || !stop.rgba.iter().all(|c| c.is_finite())
            {
                return Err(HatchError::InvalidPattern {
                    reason: "invalid gradient stop",
                });
            }
            prev_pos = stop.position;
        }
        Ok(())
    }
}

/// Hatch fill mode.
#[derive(Clone, Debug, PartialEq)]
pub enum HatchFillKind {
    Solid,
    Pattern,
    Gradient(GradientFill),
}

/// One line family in a CAD hatch pattern definition (angle, base, offset, dashes).
#[derive(Clone, Debug, PartialEq)]
pub struct HatchLineDefinition {
    pub angle_radians: f64,
    pub base_point: [f64; 2],
    pub offset: [f64; 2],
    /// Positive = pen down, negative = pen up, `0.0` = dot; empty = continuous line.
    pub dashes: Vec<f64>,
}

impl HatchLineDefinition {
    pub fn validate(&self) -> Result<(), HatchError> {
        if !self.angle_radians.is_finite()
            || !all_finite2(self.base_point)
            || !all_finite2(self.offset)
        {
            return Err(HatchError::NonFinite {
                context: "hatch pattern line",
            });
        }
        if self.offset[1].abs() <= LENGTH_EPS {
            return Err(HatchError::InvalidPattern {
                reason: "hatch line perpendicular offset must be non-zero",
            });
        }
        if self.dashes.len() > MAX_DASHES {
            return Err(HatchError::LimitExceeded {
                context: "hatch dash count",
            });
        }
        if self.dashes.iter().any(|d| !d.is_finite()) {
            return Err(HatchError::NonFinite {
                context: "hatch dash",
            });
        }
        if !self.dashes.is_empty() {
            let cycle_len: f64 = self.dashes.iter().map(|d| d.abs()).sum();
            if cycle_len <= LENGTH_EPS {
                return Err(HatchError::InvalidPattern {
                    reason: "hatch dash cycle length must be positive",
                });
            }
        }
        Ok(())
    }
}

/// Named hatch pattern definition.
#[derive(Clone, Debug, PartialEq)]
pub struct HatchPattern {
    pub name: String,
    pub description: String,
    pub fill_kind: HatchFillKind,
    pub lines: Vec<HatchLineDefinition>,
}

impl HatchPattern {
    pub fn solid(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            description: "Solid fill".to_owned(),
            fill_kind: HatchFillKind::Solid,
            lines: Vec::new(),
        }
    }

    pub fn validate(&self) -> Result<(), HatchError> {
        if self.name.trim().is_empty() {
            return Err(HatchError::InvalidPattern {
                reason: "pattern name must not be empty",
            });
        }
        if self.lines.len() > MAX_PATTERN_LINES {
            return Err(HatchError::LimitExceeded {
                context: "hatch pattern lines",
            });
        }
        match &self.fill_kind {
            HatchFillKind::Solid => {}
            HatchFillKind::Pattern => {
                if self.lines.is_empty() {
                    return Err(HatchError::InvalidPattern {
                        reason: "line pattern must define at least one line family",
                    });
                }
            }
            HatchFillKind::Gradient(g) => g.validate()?,
        }
        for line in &self.lines {
            line.validate()?;
        }
        Ok(())
    }
}

/// One entry in [`HatchPatternTable`].
#[derive(Clone, Debug, PartialEq)]
pub struct HatchPatternEntry {
    pub id: [u8; 16],
    pub index: usize,
    pub pattern: HatchPattern,
}

/// Document hatch pattern table (analogous to `linetype_table`).
#[derive(Clone, Debug, PartialEq)]
pub struct HatchPatternTable {
    entries: Vec<HatchPatternEntry>,
}

impl Default for HatchPatternTable {
    fn default() -> Self {
        Self::new_with_defaults()
    }
}

impl HatchPatternTable {
    pub fn new_empty() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub fn new_with_defaults() -> Self {
        let mut table = Self::new_empty();
        let defaults = [
            HatchPattern::solid("Solid"),
            HatchPattern {
                name: "Hatch1".to_owned(),
                description: "45 degree parallel lines".to_owned(),
                fill_kind: HatchFillKind::Pattern,
                lines: vec![HatchLineDefinition {
                    angle_radians: PI * 0.25,
                    base_point: [0.0, 0.0],
                    offset: [0.0, 1.0],
                    dashes: Vec::new(),
                }],
            },
            HatchPattern {
                name: "Hatch2".to_owned(),
                description: "135 degree parallel lines".to_owned(),
                fill_kind: HatchFillKind::Pattern,
                lines: vec![HatchLineDefinition {
                    angle_radians: PI * 0.75,
                    base_point: [0.0, 0.0],
                    offset: [0.0, 1.0],
                    dashes: Vec::new(),
                }],
            },
            HatchPattern {
                name: "Hatch3".to_owned(),
                description: "Horizontal parallel lines".to_owned(),
                fill_kind: HatchFillKind::Pattern,
                lines: vec![HatchLineDefinition {
                    angle_radians: 0.0,
                    base_point: [0.0, 0.0],
                    offset: [0.0, 1.0],
                    dashes: Vec::new(),
                }],
            },
            HatchPattern {
                name: "Cross".to_owned(),
                description: "45 / 135 degree crosshatch".to_owned(),
                fill_kind: HatchFillKind::Pattern,
                lines: vec![
                    HatchLineDefinition {
                        angle_radians: PI * 0.25,
                        base_point: [0.0, 0.0],
                        offset: [0.0, 1.0],
                        dashes: Vec::new(),
                    },
                    HatchLineDefinition {
                        angle_radians: PI * 0.75,
                        base_point: [0.0, 0.0],
                        offset: [0.0, 1.0],
                        dashes: Vec::new(),
                    },
                ],
            },
            HatchPattern {
                name: "Grid".to_owned(),
                description: "Orthogonal grid".to_owned(),
                fill_kind: HatchFillKind::Pattern,
                lines: vec![
                    HatchLineDefinition {
                        angle_radians: 0.0,
                        base_point: [0.0, 0.0],
                        offset: [0.0, 1.0],
                        dashes: Vec::new(),
                    },
                    HatchLineDefinition {
                        angle_radians: PI * 0.5,
                        base_point: [0.0, 0.0],
                        offset: [0.0, 1.0],
                        dashes: Vec::new(),
                    },
                ],
            },
            HatchPattern {
                name: "Dash".to_owned(),
                description: "45 degree dashed lines".to_owned(),
                fill_kind: HatchFillKind::Pattern,
                lines: vec![HatchLineDefinition {
                    angle_radians: PI * 0.25,
                    base_point: [0.0, 0.0],
                    offset: [0.0, 1.0],
                    dashes: vec![0.5, -0.25],
                }],
            },
        ];
        for (idx, pat) in defaults.into_iter().enumerate() {
            let mut id = [0u8; 16];
            id[0] = 0x48; // 'H'
            id[15] = (idx as u8).saturating_add(1);
            table.entries.push(HatchPatternEntry {
                id,
                index: idx,
                pattern: pat,
            });
        }
        table
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[HatchPatternEntry] {
        &self.entries
    }

    pub fn find_by_name(&self, name: &str) -> Option<&HatchPatternEntry> {
        let trimmed = name.trim();
        self.entries
            .iter()
            .find(|e| e.pattern.name.eq_ignore_ascii_case(trimmed))
    }

    pub fn add_pattern(
        &mut self,
        id: [u8; 16],
        pattern: HatchPattern,
    ) -> Result<usize, HatchError> {
        if id == [0u8; 16] {
            return Err(HatchError::InvalidPattern {
                reason: "pattern UUID cannot be nil",
            });
        }
        pattern.validate()?;
        if self.find_by_name(&pattern.name).is_some() {
            return Err(HatchError::InvalidPattern {
                reason: "duplicate pattern name",
            });
        }
        if self.entries.len() >= MAX_LOOPS {
            return Err(HatchError::LimitExceeded {
                context: "hatch pattern table",
            });
        }
        let index = self.entries.len();
        self.entries.push(HatchPatternEntry { id, index, pattern });
        Ok(index)
    }

    pub fn remove_by_name(&mut self, name: &str) -> bool {
        let trimmed = name.trim();
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.pattern.name.eq_ignore_ascii_case(trimmed))
        {
            self.entries.remove(pos);
            for (i, entry) in self.entries.iter_mut().enumerate() {
                entry.index = i;
            }
            true
        } else {
            false
        }
    }
}

/// Options governing Hatch creation and pattern attributes.
#[derive(Clone, Debug, PartialEq)]
pub struct HatchOptions {
    pub pattern_name: String,
    pub fill_kind: HatchFillKind,
    pub pattern_scale: f64,
    pub pattern_rotation: f64,
    pub base_point: [f64; 3],
    pub show_boundary: bool,
    pub boundary: bool,
    pub combine_regions: bool,
    pub all_regions: bool,
}

impl Default for HatchOptions {
    fn default() -> Self {
        Self {
            pattern_name: "Solid".to_owned(),
            fill_kind: HatchFillKind::Solid,
            pattern_scale: 1.0,
            pattern_rotation: 0.0,
            base_point: [0.0, 0.0, 0.0],
            show_boundary: false,
            boundary: false,
            combine_regions: false,
            all_regions: false,
        }
    }
}

impl HatchOptions {
    pub fn validate(&self, table: &HatchPatternTable) -> Result<(), HatchError> {
        if !self.pattern_scale.is_finite() {
            return Err(HatchError::NonFinite {
                context: "pattern_scale",
            });
        }
        if self.pattern_scale <= 0.0 {
            return Err(HatchError::InvalidPatternScale {
                scale: self.pattern_scale,
            });
        }
        if !self.pattern_rotation.is_finite() {
            return Err(HatchError::NonFinite {
                context: "pattern_rotation",
            });
        }
        if !all_finite3(self.base_point) {
            return Err(HatchError::NonFinite {
                context: "base_point",
            });
        }
        if let HatchFillKind::Gradient(g) = &self.fill_kind {
            g.validate()?;
        } else if table.find_by_name(&self.pattern_name).is_none() {
            return Err(HatchError::PatternNotFound {
                name: self.pattern_name.clone(),
            });
        }
        Ok(())
    }
}

/// Exact planar Hatch object whose boundary loops are exact copies of the
/// bounding curves (pattern lines are generated on demand for display/export).
#[derive(Clone, Debug, PartialEq)]
pub struct HatchObject {
    pub plane: PlaneFrame,
    pub regions: Vec<HatchRegion>,
    pub pattern_name: String,
    pub fill_kind: HatchFillKind,
    pub pattern_scale: f64,
    pub pattern_rotation: f64,
    pub base_point: [f64; 3],
    pub show_boundary: bool,
}

/// A display/export pattern line segment in 3D world coordinates.
pub type PatternLineSegment3d = ([f64; 3], [f64; 3]);

impl HatchObject {
    /// Total exact planar area across all regions (outer minus inner holes).
    pub fn exact_area(&self) -> Result<f64, HatchError> {
        let mut total = 0.0;
        for region in &self.regions {
            total += region.exact_area()?;
        }
        if !total.is_finite() {
            return Err(HatchError::NonFinite {
                context: "hatch total area",
            });
        }
        Ok(total)
    }

    /// Transform the hatch geometry while keeping `pattern_scale` invariant.
    pub fn transform(&mut self, matrix: &[[f64; 4]; 4]) -> Result<(), HatchError> {
        let new_plane = self.plane.transform(matrix)?;
        let new_base = transform_point4x4(matrix, self.base_point)?;
        let mut new_regions = Vec::with_capacity(self.regions.len());
        for r in &self.regions {
            let mut nr = r.clone();
            nr.transform(matrix)?;
            new_regions.push(nr);
        }
        self.plane = new_plane;
        self.base_point = new_base;
        self.regions = new_regions;
        // `self.pattern_scale` is intentionally preserved invariant under scaling/transform.
        Ok(())
    }

    /// Scale the hatch geometry about `origin` with `[sx, sy, sz]`, keeping
    /// `pattern_scale` invariant.
    pub fn scale(&mut self, origin: [f64; 3], factors: [f64; 3]) -> Result<(), HatchError> {
        let m = scale_matrix(origin, factors)?;
        self.transform(&m)
    }

    /// Generate clipped 3D pattern lines for display/export only.
    /// Does not modify stored exact boundary geometry.
    pub fn generate_pattern_lines(
        &self,
        table: &HatchPatternTable,
    ) -> Result<Vec<PatternLineSegment3d>, HatchError> {
        if !self.pattern_scale.is_finite() || self.pattern_scale <= 0.0 {
            return Err(HatchError::InvalidPatternScale {
                scale: self.pattern_scale,
            });
        }
        if !self.pattern_rotation.is_finite() || !all_finite3(self.base_point) {
            return Err(HatchError::NonFinite {
                context: "hatch pattern parameters",
            });
        }
        let pattern = match &self.fill_kind {
            HatchFillKind::Solid | HatchFillKind::Gradient(_) => return Ok(Vec::new()),
            HatchFillKind::Pattern => {
                &table
                    .find_by_name(&self.pattern_name)
                    .ok_or_else(|| HatchError::PatternNotFound {
                        name: self.pattern_name.clone(),
                    })?
                    .pattern
            }
        };
        if matches!(
            pattern.fill_kind,
            HatchFillKind::Solid | HatchFillKind::Gradient(_)
        ) {
            return Ok(Vec::new());
        }
        let base_2d = self.plane.project(self.base_point)?;
        let mut out = Vec::new();
        for region in &self.regions {
            let mut region_segs = Vec::new();
            collect_boundary_segs(&region.outer.curve, &self.plane, &mut region_segs)?;
            for hole in &region.holes {
                collect_boundary_segs(&hole.curve, &self.plane, &mut region_segs)?;
            }
            if region_segs.is_empty() {
                continue;
            }
            let (mut min_u, mut min_v, mut max_u, mut max_v) = (
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            );
            for s in &region_segs {
                let (bmin, bmax) = s.bbox();
                min_u = min_u.min(bmin[0]);
                min_v = min_v.min(bmin[1]);
                max_u = max_u.max(bmax[0]);
                max_v = max_v.max(bmax[1]);
            }
            let corners = [
                [min_u, min_v],
                [max_u, min_v],
                [max_u, max_v],
                [min_u, max_v],
            ];
            for def in &pattern.lines {
                def.validate()?;
                let theta = def.angle_radians + self.pattern_rotation;
                let (st, ct) = theta.dsin_cos();
                let dir = [ct, st];
                let perp = [-st, ct];
                let origin_local = [
                    base_2d[0]
                        + self.pattern_scale * (def.base_point[0] * ct - def.base_point[1] * st),
                    base_2d[1]
                        + self.pattern_scale * (def.base_point[0] * st + def.base_point[1] * ct),
                ];
                let step_v = def.offset[1] * self.pattern_scale;
                let step_u = def.offset[0] * self.pattern_scale;

                let mut s_min = f64::INFINITY;
                let mut s_max = f64::NEG_INFINITY;
                let mut t_min = f64::INFINITY;
                let mut t_max = f64::NEG_INFINITY;
                for c in corners {
                    let d = [c[0] - origin_local[0], c[1] - origin_local[1]];
                    let u = d[0] * dir[0] + d[1] * dir[1];
                    let v = d[0] * perp[0] + d[1] * perp[1];
                    s_min = s_min.min(u);
                    s_max = s_max.max(u);
                    t_min = t_min.min(v);
                    t_max = t_max.max(v);
                }
                let k_lo_f = (t_min / step_v).floor().min((t_max / step_v).floor());
                let k_hi_f = (t_min / step_v).ceil().max((t_max / step_v).ceil());
                if !k_lo_f.is_finite()
                    || !k_hi_f.is_finite()
                    || k_lo_f < -1e15
                    || k_hi_f > 1e15
                    || (k_hi_f - k_lo_f) > 50_000.0
                {
                    return Err(HatchError::LimitExceeded {
                        context: "hatch pattern display lines",
                    });
                }
                let k_lo = (k_lo_f as i64).saturating_sub(1);
                let k_hi = (k_hi_f as i64).saturating_add(1);
                let span_lines = k_hi.saturating_sub(k_lo).saturating_add(1);
                if span_lines > 50_000 {
                    return Err(HatchError::LimitExceeded {
                        context: "hatch pattern display lines",
                    });
                }

                for k in k_lo..=k_hi {
                    let kf = k as f64;
                    let line_origin = [
                        origin_local[0] + kf * (step_u * dir[0] + step_v * perp[0]),
                        origin_local[1] + kf * (step_u * dir[1] + step_v * perp[1]),
                    ];
                    let s_shift = s_min - kf * step_u - 1.0;
                    let s_end = s_max - kf * step_u + 1.0;
                    let p_a = [
                        line_origin[0] + s_shift * dir[0],
                        line_origin[1] + s_shift * dir[1],
                    ];
                    let p_b = [
                        line_origin[0] + s_end * dir[0],
                        line_origin[1] + s_end * dir[1],
                    ];
                    let ray = Seg2d::Line { a: p_a, b: p_b };
                    let mut params = Vec::new();
                    for seg in &region_segs {
                        let hits = intersect_seg2d(&ray, seg)?;
                        for (t_ray, _) in hits {
                            params.push(t_ray);
                        }
                    }
                    params.sort_by(f64::total_cmp);
                    let mut dedup: Vec<f64> = Vec::new();
                    for t in params {
                        if dedup.last().is_none_or(|&prev| (t - prev).abs() > 1e-9) {
                            dedup.push(t);
                        }
                    }
                    let line_len = dist2(p_a, p_b);
                    for pair in dedup.windows(2) {
                        let t0 = pair[0];
                        let t1 = pair[1];
                        if t1 - t0 <= 1e-11 {
                            continue;
                        }
                        let tm = 0.5 * (t0 + t1);
                        let pm = [
                            p_a[0] + tm * (p_b[0] - p_a[0]),
                            p_a[1] + tm * (p_b[1] - p_a[1]),
                        ];
                        if point_in_region_2d(pm, region, &self.plane)? == Containment::Inside {
                            let s0 = (t0 * line_len) + s_shift;
                            let s1 = (t1 * line_len) + s_shift;
                            if def.dashes.is_empty() {
                                let q0 =
                                    [line_origin[0] + s0 * dir[0], line_origin[1] + s0 * dir[1]];
                                let q1 =
                                    [line_origin[0] + s1 * dir[0], line_origin[1] + s1 * dir[1]];
                                out.push((self.plane.unproject(q0), self.plane.unproject(q1)));
                            } else {
                                emit_dashed_interval(
                                    &self.plane,
                                    line_origin,
                                    dir,
                                    s0,
                                    s1,
                                    &def.dashes,
                                    self.pattern_scale,
                                    &mut out,
                                )?;
                            }
                            if out.len() > MAX_DISPLAY_SEGMENTS {
                                return Err(HatchError::LimitExceeded {
                                    context: "hatch display segments",
                                });
                            }
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_dashed_interval(
    plane: &PlaneFrame,
    line_origin: [f64; 2],
    dir: [f64; 2],
    s0: f64,
    s1: f64,
    dashes: &[f64],
    scale: f64,
    out: &mut Vec<PatternLineSegment3d>,
) -> Result<(), HatchError> {
    let period: f64 = dashes.iter().map(|d| d.abs() * scale).sum();
    if period <= LENGTH_EPS {
        return Ok(());
    }
    let cycle_start = (s0 / period).floor() * period;
    let mut cursor = cycle_start;
    let mut safety = 0usize;
    while cursor < s1 && safety < MAX_DISPLAY_SEGMENTS {
        for &d in dashes {
            let len = d.abs() * scale;
            let seg_a = cursor.max(s0);
            let seg_b = (cursor + len).min(s1);
            if d > 0.0 && seg_b > seg_a + LENGTH_EPS {
                let qa = [
                    line_origin[0] + seg_a * dir[0],
                    line_origin[1] + seg_a * dir[1],
                ];
                let qb = [
                    line_origin[0] + seg_b * dir[0],
                    line_origin[1] + seg_b * dir[1],
                ];
                out.push((plane.unproject(qa), plane.unproject(qb)));
            }
            cursor += len;
            safety += 1;
            if cursor >= s1 || safety >= MAX_DISPLAY_SEGMENTS {
                break;
            }
        }
    }
    Ok(())
}

// ============================================================================
// Exact Validation, Plane Extraction, and Green's Theorem Integration
// ============================================================================

fn validate_curve_3d(curve: &ExactCurve3d, index: usize) -> Result<(), HatchError> {
    match curve {
        ExactCurve3d::Line(l) => {
            if !all_finite3(l.start) || !all_finite3(l.end) {
                return Err(HatchError::NonFinite { context: "line" });
            }
            if dist3(l.start, l.end) <= LENGTH_EPS {
                return Err(HatchError::DegenerateCurve { index });
            }
        }
        ExactCurve3d::Circle(c) => {
            c.plane.validate()?;
            if !c.radius.is_finite() {
                return Err(HatchError::NonFinite { context: "circle" });
            }
            if c.radius <= LENGTH_EPS {
                return Err(HatchError::DegenerateCurve { index });
            }
        }
        ExactCurve3d::Arc(a) => {
            a.plane.validate()?;
            if !a.radius.is_finite() || !a.start_angle.is_finite() || !a.end_angle.is_finite() {
                return Err(HatchError::NonFinite { context: "arc" });
            }
            let sweep = (a.end_angle - a.start_angle).abs();
            if a.radius <= LENGTH_EPS || sweep <= LENGTH_EPS || sweep > TAU + 1e-9 {
                return Err(HatchError::DegenerateCurve { index });
            }
        }
        ExactCurve3d::Polyline(p) => {
            if p.points.len() < 2 || p.points.len() > MAX_SEGMENTS {
                return Err(HatchError::DegenerateCurve { index });
            }
            for &pt in &p.points {
                if !all_finite3(pt) {
                    return Err(HatchError::NonFinite {
                        context: "polyline",
                    });
                }
            }
            let mut total_len = 0.0;
            for w in p.points.windows(2) {
                total_len += dist3(w[0], w[1]);
            }
            if total_len <= LENGTH_EPS {
                return Err(HatchError::DegenerateCurve { index });
            }
        }
        ExactCurve3d::Nurbs(n) => {
            if !n.knots.iter().chain(&n.cvs).all(|v| v.is_finite()) {
                return Err(HatchError::NonFinite { context: "NURBS" });
            }
            let view = n.view().ok_or(HatchError::DegenerateCurve { index })?;
            let (t0, t1) = view.domain();
            if !t0.is_finite() || !t1.is_finite() || t0 >= t1 {
                return Err(HatchError::DegenerateCurve { index });
            }
            // Check curve is not a single point.
            let mut chord_sum = 0.0;
            let mut prev = view.point(t0);
            if !all_finite3(prev) {
                return Err(HatchError::NonFinite { context: "NURBS" });
            }
            for k in 1..=16 {
                let t = t0 + (t1 - t0) * (k as f64) / 16.0;
                let cur = view.point(t);
                if !all_finite3(cur) {
                    return Err(HatchError::NonFinite { context: "NURBS" });
                }
                chord_sum += dist3(prev, cur);
                prev = cur;
            }
            if chord_sum <= LENGTH_EPS {
                return Err(HatchError::DegenerateCurve { index });
            }
        }
        ExactCurve3d::PolyCurve(segs) => {
            if segs.is_empty() || segs.len() > MAX_SEGMENTS {
                return Err(HatchError::DegenerateCurve { index });
            }
            for (si, seg) in segs.iter().enumerate() {
                match seg {
                    ExactSegment3d::Line(l) => validate_curve_3d(&ExactCurve3d::Line(*l), index)?,
                    ExactSegment3d::Arc(a) => validate_curve_3d(&ExactCurve3d::Arc(*a), index)?,
                    ExactSegment3d::Nurbs(n) => {
                        validate_curve_3d(&ExactCurve3d::Nurbs(n.clone()), index)?
                    }
                }
                if si > 0 {
                    if let Some(prev) = segs.get(si - 1) {
                        let p_end = prev.end_point()?;
                        let p_start = seg.start_point()?;
                        if dist3(p_end, p_start) > 1e-6 {
                            return Err(HatchError::DegenerateCurve { index });
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn curve_is_closed(curve: &ExactCurve3d, tol: f64) -> Result<bool, HatchError> {
    match curve {
        ExactCurve3d::Line(_) => Ok(false),
        ExactCurve3d::Circle(_) => Ok(true),
        ExactCurve3d::Arc(a) => Ok((a.end_angle - a.start_angle).abs() >= TAU - 1e-9),
        ExactCurve3d::Polyline(p) => {
            let (Some(&first), Some(&last)) = (p.points.first(), p.points.last()) else {
                return Ok(false);
            };
            Ok(p.points.len() >= 4 && dist3(first, last) <= tol)
        }
        ExactCurve3d::Nurbs(n) => {
            let (p0, p1) = n.endpoints()?;
            Ok(dist3(p0, p1) <= tol)
        }
        ExactCurve3d::PolyCurve(segs) => {
            let (Some(first), Some(last)) = (segs.first(), segs.last()) else {
                return Ok(false);
            };
            Ok(dist3(first.start_point()?, last.end_point()?) <= tol)
        }
    }
}

fn collect_plane_samples(curve: &ExactCurve3d, out: &mut Vec<[f64; 3]>) -> Result<(), HatchError> {
    match curve {
        ExactCurve3d::Line(l) => {
            out.push(l.start);
            out.push(l.end);
        }
        ExactCurve3d::Circle(c) => {
            for k in 0..8 {
                let a = TAU * (k as f64) / 8.0;
                out.push(c.point_at_angle(a));
            }
        }
        ExactCurve3d::Arc(a) => {
            for k in 0..=8 {
                let t = a.start_angle + (a.end_angle - a.start_angle) * (k as f64) / 8.0;
                out.push(a.point_at_angle(t));
            }
        }
        ExactCurve3d::Polyline(p) => {
            out.extend_from_slice(&p.points);
        }
        ExactCurve3d::Nurbs(n) => {
            collect_nurbs_plane_samples(n, out)?;
        }
        ExactCurve3d::PolyCurve(segs) => {
            for seg in segs {
                match seg {
                    ExactSegment3d::Line(l) => {
                        out.push(l.start);
                        out.push(l.end);
                    }
                    ExactSegment3d::Arc(a) => {
                        for k in 0..=8 {
                            let t =
                                a.start_angle + (a.end_angle - a.start_angle) * (k as f64) / 8.0;
                            out.push(a.point_at_angle(t));
                        }
                    }
                    ExactSegment3d::Nurbs(n) => {
                        collect_nurbs_plane_samples(n, out)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn collect_nurbs_plane_samples(
    n: &ExactNurbs3d,
    out: &mut Vec<[f64; 3]>,
) -> Result<(), HatchError> {
    let view = n.view().ok_or(HatchError::DegenerateCurve { index: 0 })?;
    let (t0, t1) = view.domain();
    let (_, knots) = view.degree_and_knots();
    let eps = (t1 - t0) * 1e-12;
    let mut cuts = vec![t0];
    for &k in knots {
        if t0 + eps < k && k < t1 - eps && cuts.last() != Some(&k) {
            cuts.push(k);
        }
    }
    cuts.push(t1);
    for w in cuts.windows(2) {
        let a = w[0];
        let b = w[1];
        for s in 0..=4 {
            let t = a + (b - a) * (s as f64) / 4.0;
            out.push(view.point(t));
        }
    }
    // Also check unweighted control points (convex hull guarantees full-curve planarity).
    for chunk in n.cvs.chunks_exact(4) {
        let w = chunk[3];
        if !w.is_finite() || w <= 0.0 {
            return Err(HatchError::DegenerateCurve { index: 0 });
        }
        out.push([chunk[0] / w, chunk[1] / w, chunk[2] / w]);
    }
    Ok(())
}

fn find_explicit_circle_or_arc_plane(curves: &[ExactCurve3d]) -> Option<PlaneFrame> {
    for c in curves {
        match c {
            ExactCurve3d::Circle(circle) => return Some(circle.plane),
            ExactCurve3d::Arc(arc) => return Some(arc.plane),
            ExactCurve3d::PolyCurve(segs) => {
                for s in segs {
                    if let ExactSegment3d::Arc(arc) = s {
                        return Some(arc.plane);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn fit_common_plane(curves: &[ExactCurve3d]) -> Result<PlaneFrame, HatchError> {
    if curves.is_empty() {
        return Err(HatchError::EmptySelection);
    }
    for (i, c) in curves.iter().enumerate() {
        validate_curve_3d(c, i)?;
    }

    let candidate_plane = if let Some(p) = find_explicit_circle_or_arc_plane(curves) {
        PlaneFrame::from_origin_normal(p.origin, p.z_axis)?
    } else {
        // Newell normal on the first curve's samples, else cross product across all samples.
        let mut first_pts = Vec::new();
        if let Some(first) = curves.first() {
            collect_plane_samples(first, &mut first_pts)?;
        }
        if let Some(frame) = newell_plane_frame(&first_pts)? {
            frame
        } else {
            let mut all_pts = Vec::new();
            for c in curves {
                collect_plane_samples(c, &mut all_pts)?;
            }
            if let Some(frame) = newell_plane_frame(&all_pts)? {
                frame
            } else {
                // Non-closed lines: find a well-separated baseline, then scan once for a non-collinear point.
                let origin = *all_pts.first().ok_or(HatchError::NonPlanar { index: 0 })?;
                let mut far_pt = origin;
                let mut max_d = 0.0;
                for &p in &all_pts {
                    let d = dist3(origin, p);
                    if d > max_d {
                        max_d = d;
                        far_pt = p;
                    }
                }
                if max_d <= LENGTH_EPS {
                    return Err(HatchError::NonPlanar { index: 0 });
                }
                let d1 = sub3(far_pt, origin);
                let mut best_n = [0.0; 3];
                let mut best_len = 0.0;
                for &p in &all_pts {
                    let n = cross3(d1, sub3(p, origin));
                    let l = norm3(n);
                    if l > best_len {
                        best_len = l;
                        best_n = n;
                    }
                }
                if best_len <= LENGTH_EPS {
                    return Err(HatchError::NonPlanar { index: 0 });
                }
                PlaneFrame::from_origin_normal(origin, best_n)?
            }
        }
    };

    // Verify all samples of every curve lie in `candidate_plane`.
    let mut all_extent = 0.0_f64;
    let mut per_curve_samples = Vec::with_capacity(curves.len());
    for c in curves {
        let mut pts = Vec::new();
        collect_plane_samples(c, &mut pts)?;
        for &p in &pts {
            all_extent = all_extent.max(dist3(p, candidate_plane.origin));
        }
        per_curve_samples.push(pts);
    }
    let tol = COPLANAR_BASE_TOL.max(all_extent * 1e-12);
    for (i, pts) in per_curve_samples.iter().enumerate() {
        for &p in pts {
            let (_, dev) = candidate_plane.project_with_dist(p)?;
            if dev.abs() > tol {
                return Err(HatchError::NonPlanar { index: i });
            }
        }
    }
    Ok(candidate_plane)
}

fn newell_plane_frame(pts: &[[f64; 3]]) -> Result<Option<PlaneFrame>, HatchError> {
    if pts.len() < 3 {
        return Ok(None);
    }
    let mut n = [0.0; 3];
    let len = pts.len();
    for i in 0..len {
        let Some(&p) = pts.get(i) else {
            return Ok(None);
        };
        let Some(&q) = pts.get((i + 1) % len) else {
            return Ok(None);
        };
        n[0] += (p[1] - q[1]) * (p[2] + q[2]);
        n[1] += (p[2] - q[2]) * (p[0] + q[0]);
        n[2] += (p[0] - q[0]) * (p[1] + q[1]);
    }
    let ln = norm3(n);
    if !ln.is_finite() || ln <= 1e-12 {
        return Ok(None);
    }
    let Some(&origin) = pts.first() else {
        return Ok(None);
    };
    let nrm = [n[0] / ln, n[1] / ln, n[2] / ln];
    let mut max_extent = 0.0_f64;
    let mut max_dev = 0.0_f64;
    for &p in pts {
        let d = sub3(p, origin);
        max_extent = max_extent.max(norm3(d));
        max_dev = max_dev.max(dot3(d, nrm).abs());
    }
    let tol = COPLANAR_BASE_TOL.max(max_extent * 1e-6);
    if max_dev > tol {
        return Err(HatchError::NonPlanar { index: 0 });
    }
    Ok(Some(PlaneFrame::from_origin_normal(origin, nrm)?))
}

/// Exact Green's theorem signed area of `curve` in `plane`.
fn curve_signed_area_in_plane(
    curve: &ExactCurve3d,
    plane: &PlaneFrame,
    index: usize,
) -> Result<f64, HatchError> {
    match curve {
        ExactCurve3d::Line(_) => Err(HatchError::OpenCurve { index }),
        ExactCurve3d::Circle(c) => {
            let sign = if dot3(c.plane.z_axis, plane.z_axis) >= 0.0 {
                1.0
            } else {
                -1.0
            };
            Ok(sign * PI * c.radius * c.radius)
        }
        ExactCurve3d::Arc(a) => {
            if (a.end_angle - a.start_angle).abs() < TAU - 1e-9 {
                return Err(HatchError::OpenCurve { index });
            }
            arc_green_area_in_plane(a, plane)
        }
        ExactCurve3d::Polyline(p) => {
            if !curve_is_closed(curve, 1e-6)? {
                return Err(HatchError::OpenCurve { index });
            }
            let mut sum = 0.0;
            for w in p.points.windows(2) {
                let a = plane.project(w[0])?;
                let b = plane.project(w[1])?;
                sum += 0.5 * (a[0] * b[1] - b[0] * a[1]);
            }
            Ok(sum)
        }
        ExactCurve3d::Nurbs(n) => {
            if !curve_is_closed(curve, 1e-6)? {
                return Err(HatchError::OpenCurve { index });
            }
            nurbs_green_area_in_plane(n, plane, index)
        }
        ExactCurve3d::PolyCurve(segs) => {
            if !curve_is_closed(curve, 1e-6)? {
                return Err(HatchError::OpenCurve { index });
            }
            let mut sum = 0.0;
            for seg in segs {
                sum += segment_green_area_in_plane(seg, plane, index)?;
            }
            Ok(sum)
        }
    }
}

fn segment_green_area_in_plane(
    seg: &ExactSegment3d,
    plane: &PlaneFrame,
    index: usize,
) -> Result<f64, HatchError> {
    match seg {
        ExactSegment3d::Line(l) => {
            let a = plane.project(l.start)?;
            let b = plane.project(l.end)?;
            Ok(0.5 * (a[0] * b[1] - b[0] * a[1]))
        }
        ExactSegment3d::Arc(a) => arc_green_area_in_plane(a, plane),
        ExactSegment3d::Nurbs(n) => nurbs_green_area_in_plane(n, plane, index),
    }
}

/// Exact Green's theorem integral `0.5 * \int (x dy - y dx)` on a circular arc
/// projected into `plane`.
fn arc_green_area_in_plane(arc: &ExactArc3d, plane: &PlaneFrame) -> Result<f64, HatchError> {
    let center = plane.project(arc.plane.origin)?;
    let ax = plane.project(add3(plane.origin, arc.plane.x_axis))?;
    let phi0 = ax[1].datan2(ax[0]);
    let s = if dot3(arc.plane.z_axis, plane.z_axis) >= 0.0 {
        1.0
    } else {
        -1.0
    };
    let theta0 = phi0 + s * arc.start_angle;
    let theta1 = phi0 + s * arc.end_angle;
    let r = arc.radius;
    let dtheta = theta1 - theta0;
    let val = 0.5
        * (r * r * dtheta + r * center[0] * (theta1.dsin() - theta0.dsin())
            - r * center[1] * (theta1.dcos() - theta0.dcos()));
    if !val.is_finite() {
        return Err(HatchError::NonFinite {
            context: "arc green integral",
        });
    }
    Ok(val)
}

/// Adaptive Gauss-Legendre Green's theorem integral `0.5 * \int (x dy - y dx)`
/// on a NURBS segment using the 24-point rule from `planar_area`.
fn gl24_nurbs_span(
    view: &Nurbs<'_>,
    plane: &PlaneFrame,
    nodes: &[f64],
    weights: &[f64],
    lo: f64,
    hi: f64,
) -> Result<(f64, f64), HatchError> {
    let half = 0.5 * (hi - lo);
    let mid = 0.5 * (hi + lo);
    let mut sum = 0.0;
    let mut abs_sum = 0.0;
    for (&xi, &w) in nodes.iter().zip(weights) {
        let t = mid + half * xi;
        let [p, dp] = view.point_and_tangent(t);
        let pt = plane.project(p)?;
        if !all_finite3(dp) {
            return Err(HatchError::NonFinite {
                context: "NURBS derivative",
            });
        }
        let dx = dot3(dp, plane.x_axis);
        let dy = dot3(dp, plane.y_axis);
        let contrib = w * half * 0.5 * (pt[0] * dy - pt[1] * dx);
        sum += contrib;
        abs_sum += contrib.abs();
    }
    if !sum.is_finite() || !abs_sum.is_finite() {
        return Err(HatchError::NonFinite {
            context: "NURBS green integral",
        });
    }
    Ok((sum, abs_sum))
}

#[allow(clippy::too_many_arguments)]
fn adaptive_gl24_span(
    view: &Nurbs<'_>,
    plane: &PlaneFrame,
    nodes: &[f64],
    weights: &[f64],
    lo: f64,
    hi: f64,
    whole: f64,
    tol: f64,
    depth: usize,
    evals: &mut usize,
) -> Result<f64, HatchError> {
    *evals += 2;
    if *evals > MAX_ADAPTIVE_QUAD_EVALS {
        return Err(HatchError::LimitExceeded {
            context: "NURBS area quadrature",
        });
    }
    let mid = 0.5 * (lo + hi);
    if mid <= lo || mid >= hi {
        return Ok(whole);
    }
    let (left, l_abs) = gl24_nurbs_span(view, plane, nodes, weights, lo, mid)?;
    let (right, r_abs) = gl24_nurbs_span(view, plane, nodes, weights, mid, hi)?;
    let combined = left + right;
    let local_tol = tol.max(1e-11 * (l_abs + r_abs));
    if (combined - whole).abs() <= local_tol {
        return Ok(combined);
    }
    if depth >= 44 {
        return Err(HatchError::LimitExceeded {
            context: "NURBS area convergence depth",
        });
    }
    let a = adaptive_gl24_span(
        view,
        plane,
        nodes,
        weights,
        lo,
        mid,
        left,
        tol * 0.5,
        depth + 1,
        evals,
    )?;
    let b = adaptive_gl24_span(
        view,
        plane,
        nodes,
        weights,
        mid,
        hi,
        right,
        tol * 0.5,
        depth + 1,
        evals,
    )?;
    Ok(a + b)
}

fn nurbs_green_area_in_plane(
    nurbs: &ExactNurbs3d,
    plane: &PlaneFrame,
    index: usize,
) -> Result<f64, HatchError> {
    let view = nurbs.view().ok_or(HatchError::DegenerateCurve { index })?;
    let (t0, t1) = view.domain();
    let eps = (t1 - t0) * 1e-12;
    let (_, knots) = view.degree_and_knots();
    let mut cuts = vec![t0];
    for &k in knots {
        if t0 + eps < k && k < t1 - eps && cuts.last() != Some(&k) {
            cuts.push(k);
        }
    }
    cuts.push(t1);
    let (nodes, weights) = gauss_legendre(24);
    let span_count = cuts.len().saturating_sub(1).max(1) as f64;
    let mut total = 0.0;
    let mut evals = 0usize;
    for w2 in cuts.windows(2) {
        let lo = w2[0];
        let hi = w2[1];
        let (whole, abs_est) = gl24_nurbs_span(&view, plane, &nodes, &weights, lo, hi)?;
        let span_tol = (1e-11 * (1.0 + abs_est)) / span_count;
        total += adaptive_gl24_span(
            &view, plane, &nodes, &weights, lo, hi, whole, span_tol, 0, &mut evals,
        )?;
    }
    if !total.is_finite() {
        return Err(HatchError::NonFinite {
            context: "NURBS green integral",
        });
    }
    Ok(total)
}

// ============================================================================
// 2D Exact Boundary Representation, Containment, & Planar Arrangement
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Containment {
    Inside,
    Outside,
    OnBoundary,
}

#[derive(Clone, Debug)]
enum Seg2d {
    Line {
        a: [f64; 2],
        b: [f64; 2],
    },
    Arc {
        center: [f64; 2],
        radius: f64,
        /// Start angle in `plane` `(x, y)` coordinates.
        theta0: f64,
        /// End angle in `plane` `(x, y)` coordinates (`theta1` may be `>` or `<` `theta0`).
        theta1: f64,
    },
    Nurbs {
        curve_3d: ExactNurbs3d,
        pts_2d: Vec<[f64; 2]>,
        weights: Vec<f64>,
    },
}

impl Seg2d {
    fn bbox(&self) -> ([f64; 2], [f64; 2]) {
        match self {
            Self::Line { a, b } => (
                [a[0].min(b[0]), a[1].min(b[1])],
                [a[0].max(b[0]), a[1].max(b[1])],
            ),
            Self::Arc {
                center,
                radius,
                theta0,
                theta1,
            } => arc2d_bbox(*center, *radius, *theta0, *theta1),
            Self::Nurbs { pts_2d, .. } => {
                let mut lo = [f64::INFINITY, f64::INFINITY];
                let mut hi = [f64::NEG_INFINITY, f64::NEG_INFINITY];
                for &p in pts_2d {
                    lo[0] = lo[0].min(p[0]);
                    lo[1] = lo[1].min(p[1]);
                    hi[0] = hi[0].max(p[0]);
                    hi[1] = hi[1].max(p[1]);
                }
                (lo, hi)
            }
        }
    }

    fn start_2d(&self, plane: &PlaneFrame) -> Result<[f64; 2], HatchError> {
        match self {
            Self::Line { a, .. } => Ok(*a),
            Self::Arc {
                center,
                radius,
                theta0,
                ..
            } => Ok([
                center[0] + radius * theta0.dcos(),
                center[1] + radius * theta0.dsin(),
            ]),
            Self::Nurbs { curve_3d, .. } => plane.project(curve_3d.endpoints()?.0),
        }
    }

    fn end_2d(&self, plane: &PlaneFrame) -> Result<[f64; 2], HatchError> {
        match self {
            Self::Line { b, .. } => Ok(*b),
            Self::Arc {
                center,
                radius,
                theta1,
                ..
            } => Ok([
                center[0] + radius * theta1.dcos(),
                center[1] + radius * theta1.dsin(),
            ]),
            Self::Nurbs { curve_3d, .. } => plane.project(curve_3d.endpoints()?.1),
        }
    }

    fn point_at_norm(&self, u: f64, plane: &PlaneFrame) -> Result<[f64; 2], HatchError> {
        match self {
            Self::Line { a, b } => Ok([a[0] + u * (b[0] - a[0]), a[1] + u * (b[1] - a[1])]),
            Self::Arc {
                center,
                radius,
                theta0,
                theta1,
            } => {
                let th = theta0 + u * (theta1 - theta0);
                Ok([
                    center[0] + radius * th.dcos(),
                    center[1] + radius * th.dsin(),
                ])
            }
            Self::Nurbs { curve_3d, .. } => {
                let view = curve_3d
                    .view()
                    .ok_or(HatchError::DegenerateCurve { index: 0 })?;
                let (t0, t1) = view.domain();
                plane.project(view.point(t0 + u * (t1 - t0)))
            }
        }
    }
}

fn arc2d_bbox(center: [f64; 2], radius: f64, theta0: f64, theta1: f64) -> ([f64; 2], [f64; 2]) {
    let p0 = [
        center[0] + radius * theta0.dcos(),
        center[1] + radius * theta0.dsin(),
    ];
    let p1 = [
        center[0] + radius * theta1.dcos(),
        center[1] + radius * theta1.dsin(),
    ];
    let mut lo = [p0[0].min(p1[0]), p0[1].min(p1[1])];
    let mut hi = [p0[0].max(p1[0]), p0[1].max(p1[1])];
    let (a_min, a_max) = if theta0 <= theta1 {
        (theta0, theta1)
    } else {
        (theta1, theta0)
    };
    let q_lo = (a_min / (PI * 0.5)).ceil() as i64;
    let q_hi = (a_max / (PI * 0.5)).floor() as i64;
    for q in q_lo..=q_hi {
        let a = (q as f64) * (PI * 0.5);
        let px = center[0] + radius * a.dcos();
        let py = center[1] + radius * a.dsin();
        lo[0] = lo[0].min(px);
        lo[1] = lo[1].min(py);
        hi[0] = hi[0].max(px);
        hi[1] = hi[1].max(py);
    }
    (lo, hi)
}

fn nurbs_to_seg2d(nurbs: &ExactNurbs3d, plane: &PlaneFrame) -> Result<Seg2d, HatchError> {
    if !nurbs.cvs.len().is_multiple_of(4) {
        return Err(HatchError::DegenerateCurve { index: 0 });
    }
    let mut pts_2d = Vec::with_capacity(nurbs.cvs.len() / 4);
    let mut weights = Vec::with_capacity(nurbs.cvs.len() / 4);
    for chunk in nurbs.cvs.chunks_exact(4) {
        let w = chunk[3];
        if !w.is_finite() || w <= 0.0 {
            return Err(HatchError::DegenerateCurve { index: 0 });
        }
        let p3 = [chunk[0] / w, chunk[1] / w, chunk[2] / w];
        pts_2d.push(plane.project(p3)?);
        weights.push(w);
    }
    Ok(Seg2d::Nurbs {
        curve_3d: nurbs.clone(),
        pts_2d,
        weights,
    })
}

fn arc3d_to_seg2d(arc: &ExactArc3d, plane: &PlaneFrame) -> Result<Seg2d, HatchError> {
    let center = plane.project(arc.plane.origin)?;
    let ax = plane.project(add3(plane.origin, arc.plane.x_axis))?;
    let phi0 = ax[1].datan2(ax[0]);
    let s = if dot3(arc.plane.z_axis, plane.z_axis) >= 0.0 {
        1.0
    } else {
        -1.0
    };
    Ok(Seg2d::Arc {
        center,
        radius: arc.radius,
        theta0: phi0 + s * arc.start_angle,
        theta1: phi0 + s * arc.end_angle,
    })
}

fn collect_boundary_segs(
    curve: &ExactCurve3d,
    plane: &PlaneFrame,
    out: &mut Vec<Seg2d>,
) -> Result<(), HatchError> {
    match curve {
        ExactCurve3d::Line(l) => {
            out.push(Seg2d::Line {
                a: plane.project(l.start)?,
                b: plane.project(l.end)?,
            });
        }
        ExactCurve3d::Circle(c) => {
            let center = plane.project(c.plane.origin)?;
            let ax = plane.project(add3(plane.origin, c.plane.x_axis))?;
            let phi0 = ax[1].datan2(ax[0]);
            let s = if dot3(c.plane.z_axis, plane.z_axis) >= 0.0 {
                1.0
            } else {
                -1.0
            };
            out.push(Seg2d::Arc {
                center,
                radius: c.radius,
                theta0: phi0,
                theta1: phi0 + s * TAU,
            });
        }
        ExactCurve3d::Arc(a) => {
            out.push(arc3d_to_seg2d(a, plane)?);
        }
        ExactCurve3d::Polyline(p) => {
            for w in p.points.windows(2) {
                let a = plane.project(w[0])?;
                let b = plane.project(w[1])?;
                if dist2(a, b) > LENGTH_EPS {
                    out.push(Seg2d::Line { a, b });
                }
            }
        }
        ExactCurve3d::Nurbs(n) => {
            out.push(nurbs_to_seg2d(n, plane)?);
        }
        ExactCurve3d::PolyCurve(segs) => {
            for seg in segs {
                match seg {
                    ExactSegment3d::Line(l) => out.push(Seg2d::Line {
                        a: plane.project(l.start)?,
                        b: plane.project(l.end)?,
                    }),
                    ExactSegment3d::Arc(a) => out.push(arc3d_to_seg2d(a, plane)?),
                    ExactSegment3d::Nurbs(n) => out.push(nurbs_to_seg2d(n, plane)?),
                }
            }
        }
    }
    Ok(())
}

fn point_on_seg2d(q: [f64; 2], seg: &Seg2d, tol: f64) -> Result<bool, HatchError> {
    match seg {
        Seg2d::Line { a, b } => {
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let len_sq = dx * dx + dy * dy;
            if len_sq <= LENGTH_EPS * LENGTH_EPS {
                return Ok(dist2(q, *a) <= tol);
            }
            let t = (((q[0] - a[0]) * dx + (q[1] - a[1]) * dy) / len_sq).clamp(0.0, 1.0);
            let proj = [a[0] + t * dx, a[1] + t * dy];
            Ok(dist2(q, proj) <= tol)
        }
        Seg2d::Arc {
            center,
            radius,
            theta0,
            theta1,
        } => {
            let d = dist2(q, *center);
            if (d - radius).abs() > tol {
                return Ok(false);
            }
            let ang = (q[1] - center[1]).datan2(q[0] - center[0]);
            Ok(angle_in_arc_interval(
                ang,
                *theta0,
                *theta1,
                tol / radius.max(1.0),
            ))
        }
        Seg2d::Nurbs { .. } => point_on_seg2d_with_plane(q, seg, &PlaneFrame::WORLD_XY, tol),
    }
}

fn point_on_seg2d_with_plane(
    q: [f64; 2],
    seg: &Seg2d,
    plane: &PlaneFrame,
    tol: f64,
) -> Result<bool, HatchError> {
    if let Seg2d::Nurbs { curve_3d, .. } = seg {
        let (bmin, bmax) = seg.bbox();
        if q[0] < bmin[0] - tol
            || q[0] > bmax[0] + tol
            || q[1] < bmin[1] - tol
            || q[1] > bmax[1] + tol
        {
            return Ok(false);
        }
        let view = curve_3d
            .view()
            .ok_or(HatchError::DegenerateCurve { index: 0 })?;
        let (t0, t1) = view.domain();
        let samples = 64usize;
        let mut best_t = t0;
        let mut best_d = f64::INFINITY;
        for k in 0..=samples {
            let t = t0 + (t1 - t0) * (k as f64) / (samples as f64);
            let p2 = plane.project(view.point(t))?;
            let d = dist2(q, p2);
            if d < best_d {
                best_d = d;
                best_t = t;
            }
        }
        // Refine with Newton steps along the curve.
        let mut t = best_t;
        for _ in 0..12 {
            let [p3, dp3] = view.point_and_tangent(t);
            let p2 = plane.project(p3)?;
            let dx = dot3(dp3, plane.x_axis);
            let dy = dot3(dp3, plane.y_axis);
            let denom = dx * dx + dy * dy;
            if denom <= 1e-24 {
                break;
            }
            let num = (p2[0] - q[0]) * dx + (p2[1] - q[1]) * dy;
            t = (t - num / denom).clamp(t0, t1);
        }
        let final_p2 = plane.project(view.point(t))?;
        return Ok(dist2(q, final_p2) <= tol);
    }
    point_on_seg2d(q, seg, tol)
}

fn seg2d_winding_contribution(
    q: [f64; 2],
    seg: &Seg2d,
    plane: &PlaneFrame,
    depth: usize,
) -> Result<f64, HatchError> {
    match seg {
        Seg2d::Line { a, b } => {
            let da = [a[0] - q[0], a[1] - q[1]];
            let db = [b[0] - q[0], b[1] - q[1]];
            let cross = da[0] * db[1] - da[1] * db[0];
            let dot = da[0] * db[0] + da[1] * db[1];
            Ok(cross.datan2(dot))
        }
        Seg2d::Arc {
            center,
            radius,
            theta0,
            theta1,
        } => {
            let sweep = theta1 - theta0;
            if sweep.abs() <= 1e-15 {
                return Ok(0.0);
            }
            if sweep.abs() > PI - 1e-6 {
                let mid = 0.5 * (theta0 + theta1);
                let left = Seg2d::Arc {
                    center: *center,
                    radius: *radius,
                    theta0: *theta0,
                    theta1: mid,
                };
                let right = Seg2d::Arc {
                    center: *center,
                    radius: *radius,
                    theta0: mid,
                    theta1: *theta1,
                };
                return Ok(seg2d_winding_contribution(q, &left, plane, depth + 1)?
                    + seg2d_winding_contribution(q, &right, plane, depth + 1)?);
            }
            let p0 = [
                center[0] + radius * theta0.dcos(),
                center[1] + radius * theta0.dsin(),
            ];
            let p1 = [
                center[0] + radius * theta1.dcos(),
                center[1] + radius * theta1.dsin(),
            ];
            let da = [p0[0] - q[0], p0[1] - q[1]];
            let db = [p1[0] - q[0], p1[1] - q[1]];
            let mut angle = (da[0] * db[1] - da[1] * db[0]).datan2(da[0] * db[0] + da[1] * db[1]);
            // Closed-form circular cap correction: for |sweep| < PI and `q` strictly inside the
            // circle's disk, the polar angle arg(P(theta) - q) is strictly monotonic, so the true
            // winding contribution has the exact same sign as `sweep` and magnitude in (0, TAU).
            if dist2(q, *center) < *radius {
                if sweep > 0.0 && angle <= 0.0 {
                    angle += TAU;
                } else if sweep < 0.0 && angle >= 0.0 {
                    angle -= TAU;
                }
            }
            Ok(angle)
        }
        Seg2d::Nurbs { curve_3d, .. } => {
            let (bmin, bmax) = seg.bbox();
            let in_bbox = q[0] >= bmin[0] - 1e-9
                && q[0] <= bmax[0] + 1e-9
                && q[1] >= bmin[1] - 1e-9
                && q[1] <= bmax[1] + 1e-9;
            let (t0, t1) = curve_3d.domain()?;
            if !in_bbox || depth >= 16 {
                // Control polygon convex hull does not contain `q`, so chord is homotopic to curve.
                let view = curve_3d
                    .view()
                    .ok_or(HatchError::DegenerateCurve { index: 0 })?;
                let p0 = plane.project(view.point(t0))?;
                let p1 = plane.project(view.point(t1))?;
                let da = [p0[0] - q[0], p0[1] - q[1]];
                let db = [p1[0] - q[0], p1[1] - q[1]];
                return Ok((da[0] * db[1] - da[1] * db[0]).datan2(da[0] * db[0] + da[1] * db[1]));
            }
            let tm = 0.5 * (t0 + t1);
            let left_3d = curve_3d.trim_exact(t0, tm)?;
            let right_3d = curve_3d.trim_exact(tm, t1)?;
            let left = nurbs_to_seg2d(&left_3d, plane)?;
            let right = nurbs_to_seg2d(&right_3d, plane)?;
            Ok(seg2d_winding_contribution(q, &left, plane, depth + 1)?
                + seg2d_winding_contribution(q, &right, plane, depth + 1)?)
        }
    }
}

fn point_in_loop_2d(
    q: [f64; 2],
    loop_curve: &ExactCurve3d,
    plane: &PlaneFrame,
) -> Result<Containment, HatchError> {
    if let ExactCurve3d::Circle(c) = loop_curve {
        let center = plane.project(c.plane.origin)?;
        let d = dist2(q, center);
        if (d - c.radius).abs() <= 1e-8 {
            return Ok(Containment::OnBoundary);
        }
        return Ok(if d < c.radius {
            Containment::Inside
        } else {
            Containment::Outside
        });
    }
    let mut segs = Vec::new();
    collect_boundary_segs(loop_curve, plane, &mut segs)?;
    point_in_segs_2d(q, &segs, plane)
}

fn point_in_segs_2d(
    q: [f64; 2],
    segs: &[Seg2d],
    plane: &PlaneFrame,
) -> Result<Containment, HatchError> {
    for seg in segs {
        if point_on_seg2d_with_plane(q, seg, plane, 1e-8)? {
            return Ok(Containment::OnBoundary);
        }
    }
    let mut total_angle = 0.0;
    for seg in segs {
        total_angle += seg2d_winding_contribution(q, seg, plane, 0)?;
    }
    let turns = (total_angle / TAU).round() as i64;
    Ok(if turns != 0 {
        Containment::Inside
    } else {
        Containment::Outside
    })
}

fn point_in_region_2d(
    q: [f64; 2],
    region: &HatchRegion,
    plane: &PlaneFrame,
) -> Result<Containment, HatchError> {
    let outer_c = point_in_loop_2d(q, &region.outer.curve, plane)?;
    if outer_c != Containment::Inside {
        return Ok(outer_c);
    }
    for hole in &region.holes {
        match point_in_loop_2d(q, &hole.curve, plane)? {
            Containment::Inside => return Ok(Containment::Outside),
            Containment::OnBoundary => return Ok(Containment::OnBoundary),
            Containment::Outside => {}
        }
    }
    Ok(Containment::Inside)
}

fn find_probe_point_for_loop(
    curve: &ExactCurve3d,
    plane: &PlaneFrame,
) -> Result<[f64; 2], HatchError> {
    let mut segs = Vec::new();
    collect_boundary_segs(curve, plane, &mut segs)?;
    if let Some(seg) = segs.first() {
        return seg.point_at_norm(0.5, plane);
    }
    Err(HatchError::DegenerateCurve { index: 0 })
}

fn loop_contains_loop(
    outer: &ExactCurve3d,
    inner: &ExactCurve3d,
    plane: &PlaneFrame,
) -> Result<bool, HatchError> {
    let mut inner_segs = Vec::new();
    collect_boundary_segs(inner, plane, &mut inner_segs)?;
    for seg in &inner_segs {
        for frac in [0.5, 0.25, 0.75] {
            let pt = seg.point_at_norm(frac, plane)?;
            match point_in_loop_2d(pt, outer, plane)? {
                Containment::Inside => return Ok(true),
                Containment::Outside => return Ok(false),
                Containment::OnBoundary => continue,
            }
        }
    }
    Ok(false)
}

fn count_source_segments(curves: &[ExactCurve3d]) -> Result<usize, HatchError> {
    let mut total = 0usize;
    for c in curves {
        let count = match c {
            ExactCurve3d::Polyline(p) => p.points.len().saturating_sub(1),
            ExactCurve3d::PolyCurve(segs) => segs.len(),
            _ => 1,
        };
        total = total.saturating_add(count);
        if total > MAX_SEGMENTS {
            return Err(HatchError::LimitExceeded {
                context: "input curve segments",
            });
        }
    }
    Ok(total)
}

fn seg_pair_lists_cross(
    segs_a: &[Seg2d],
    segs_b: &[Seg2d],
    same_loop: bool,
    pair_checks: &mut usize,
) -> Result<bool, HatchError> {
    if segs_a.is_empty() || segs_b.is_empty() {
        return Ok(false);
    }
    let boxes_a: Vec<([f64; 2], [f64; 2])> = segs_a.iter().map(Seg2d::bbox).collect();
    let boxes_b: Vec<([f64; 2], [f64; 2])> = if same_loop {
        boxes_a.clone()
    } else {
        segs_b.iter().map(Seg2d::bbox).collect()
    };
    let mut ord_a: Vec<usize> = (0..segs_a.len()).collect();
    ord_a.sort_by(|&u, &v| {
        let ux = boxes_a.get(u).map_or(0.0, |b| b.0[0]);
        let vx = boxes_a.get(v).map_or(0.0, |b| b.0[0]);
        ux.total_cmp(&vx)
    });
    let mut ord_b: Vec<usize> = (0..segs_b.len()).collect();
    if same_loop {
        ord_b.clone_from(&ord_a);
    } else {
        ord_b.sort_by(|&u, &v| {
            let ux = boxes_b.get(u).map_or(0.0, |b| b.0[0]);
            let vx = boxes_b.get(v).map_or(0.0, |b| b.0[0]);
            ux.total_cmp(&vx)
        });
    }

    let mut b_start = 0usize;
    let m = segs_a.len();
    for &ia in &ord_a {
        let Some(&(a_min, a_max)) = boxes_a.get(ia) else {
            continue;
        };
        while let Some(&ib_head) = ord_b.get(b_start) {
            if let Some(&(_, b_head_max)) = boxes_b.get(ib_head) {
                if b_head_max[0] + 1e-7 < a_min[0] {
                    b_start += 1;
                    continue;
                }
            }
            break;
        }
        for &ib in ord_b.get(b_start..).unwrap_or(&[]) {
            if same_loop {
                if ib <= ia {
                    continue;
                }
                let adjacent = ib == ia + 1 || (ia == 0 && ib + 1 == m);
                if adjacent {
                    continue;
                }
            }
            let Some(&(b_min, b_max)) = boxes_b.get(ib) else {
                continue;
            };
            if b_min[0] > a_max[0] + 1e-7 {
                break;
            }
            *pair_checks += 1;
            if *pair_checks > MAX_PAIR_CHECKS {
                return Err(HatchError::LimitExceeded {
                    context: "pairwise segment checks",
                });
            }
            if a_max[1] + 1e-7 < b_min[1] || b_max[1] + 1e-7 < a_min[1] {
                continue;
            }
            if let (Some(sa), Some(sb)) = (segs_a.get(ia), segs_b.get(ib)) {
                if !intersect_seg2d(sa, sb)?.is_empty() {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// Build hatch objects from closed planar curves using exact parity/nesting
/// classification (`Boundary=No`).
pub fn hatch_from_closed_curves(
    curves: &[ExactCurve3d],
    options: &HatchOptions,
    table: &HatchPatternTable,
) -> Result<Vec<HatchObject>, HatchError> {
    options.validate(table)?;
    if curves.is_empty() {
        return Err(HatchError::EmptySelection);
    }
    if curves.len() > MAX_LOOPS {
        return Err(HatchError::LimitExceeded {
            context: "hatch loops",
        });
    }
    count_source_segments(curves)?;
    for (i, c) in curves.iter().enumerate() {
        validate_curve_3d(c, i)?;
        if !curve_is_closed(c, 1e-6)? {
            return Err(HatchError::OpenCurve { index: i });
        }
    }
    let plane = fit_common_plane(curves)?;
    let mut areas = Vec::with_capacity(curves.len());
    for (i, c) in curves.iter().enumerate() {
        let sa = curve_signed_area_in_plane(c, &plane, i)?;
        if sa.abs() <= AREA_EPS {
            return Err(HatchError::DegenerateCurve { index: i });
        }
        areas.push(sa.abs());
    }

    let mut per_curve_segs = Vec::with_capacity(curves.len());
    let mut per_curve_bbox = Vec::with_capacity(curves.len());
    let mut pair_checks = 0usize;
    for (i, c) in curves.iter().enumerate() {
        let mut segs = Vec::new();
        collect_boundary_segs(c, &plane, &mut segs)?;
        if segs.len() >= 4 && seg_pair_lists_cross(&segs, &segs, true, &mut pair_checks)? {
            return Err(HatchError::CrossingCurves { a: i, b: i });
        }
        let mut bmin = [f64::INFINITY, f64::INFINITY];
        let mut bmax = [f64::NEG_INFINITY, f64::NEG_INFINITY];
        for s in &segs {
            let (smin, smax) = s.bbox();
            bmin[0] = bmin[0].min(smin[0]);
            bmin[1] = bmin[1].min(smin[1]);
            bmax[0] = bmax[0].max(smax[0]);
            bmax[1] = bmax[1].max(smax[1]);
        }
        per_curve_segs.push(segs);
        per_curve_bbox.push((bmin, bmax));
    }

    // Sweep-and-prune by min_x to check boundary crossings and containment in bounded work.
    let n = curves.len();
    let mut order_x: Vec<usize> = (0..n).collect();
    order_x.sort_by(|&a, &b| {
        let ax = per_curve_bbox.get(a).map_or(0.0, |bb| bb.0[0]);
        let bx = per_curve_bbox.get(b).map_or(0.0, |bb| bb.0[0]);
        ax.total_cmp(&bx)
    });

    let mut depth = vec![0usize; n];
    let mut parent = vec![None::<usize>; n];
    let mut parent_area = vec![f64::INFINITY; n];

    for pos_a in 0..n {
        let Some(&idx_a) = order_x.get(pos_a) else {
            continue;
        };
        let Some(&(a_min, a_max)) = per_curve_bbox.get(idx_a) else {
            continue;
        };
        for pos_b in (pos_a + 1)..n {
            let Some(&idx_b) = order_x.get(pos_b) else {
                continue;
            };
            let Some(&(b_min, b_max)) = per_curve_bbox.get(idx_b) else {
                continue;
            };
            if b_min[0] > a_max[0] + 1e-7 {
                break;
            }
            pair_checks += 1;
            if pair_checks > MAX_PAIR_CHECKS {
                return Err(HatchError::LimitExceeded {
                    context: "pairwise loop checks",
                });
            }
            if a_max[1] + 1e-7 < b_min[1] || b_max[1] + 1e-7 < a_min[1] {
                continue;
            }

            // Refuse properly crossing closed loops when Boundary=No.
            if let (Some(segs_a), Some(segs_b)) =
                (per_curve_segs.get(idx_a), per_curve_segs.get(idx_b))
            {
                if seg_pair_lists_cross(segs_a, segs_b, false, &mut pair_checks)? {
                    return Err(HatchError::CrossingCurves {
                        a: idx_a.min(idx_b),
                        b: idx_a.max(idx_b),
                    });
                }
            }

            let (Some(&area_a), Some(&area_b)) = (areas.get(idx_a), areas.get(idx_b)) else {
                continue;
            };
            let (Some(ca), Some(cb)) = (curves.get(idx_a), curves.get(idx_b)) else {
                continue;
            };
            if area_a > area_b + AREA_EPS && loop_contains_loop(ca, cb, &plane)? {
                if let Some(d) = depth.get_mut(idx_b) {
                    *d += 1;
                }
                if area_a < parent_area.get(idx_b).copied().unwrap_or(f64::INFINITY) {
                    if let Some(pa) = parent_area.get_mut(idx_b) {
                        *pa = area_a;
                    }
                    if let Some(p) = parent.get_mut(idx_b) {
                        *p = Some(idx_a);
                    }
                }
            } else if area_b > area_a + AREA_EPS && loop_contains_loop(cb, ca, &plane)? {
                if let Some(d) = depth.get_mut(idx_a) {
                    *d += 1;
                }
                if area_b < parent_area.get(idx_a).copied().unwrap_or(f64::INFINITY) {
                    if let Some(pa) = parent_area.get_mut(idx_a) {
                        *pa = area_b;
                    }
                    if let Some(p) = parent.get_mut(idx_a) {
                        *p = Some(idx_b);
                    }
                }
            }
        }
    }

    let mut children_by_parent: Vec<Vec<usize>> = vec![Vec::new(); n];
    for j in 0..n {
        if depth.get(j).copied().unwrap_or(0) % 2 == 1 {
            if let Some(pi) = parent.get(j).copied().flatten() {
                if let Some(bucket) = children_by_parent.get_mut(pi) {
                    bucket.push(j);
                }
            }
        }
    }

    let mut regions = Vec::new();
    for i in 0..n {
        if depth.get(i).copied().unwrap_or(0) % 2 == 0 {
            let Some(outer_curve) = curves.get(i) else {
                continue;
            };
            let mut holes = Vec::new();
            if let Some(child_indices) = children_by_parent.get(i) {
                for &j in child_indices {
                    if let Some(hole_curve) = curves.get(j) {
                        holes.push(HatchLoop {
                            curve: hole_curve.clone(),
                            plane,
                        });
                    }
                }
            }
            regions.push(HatchRegion {
                outer: HatchLoop {
                    curve: outer_curve.clone(),
                    plane,
                },
                holes,
            });
        }
    }

    if regions.is_empty() {
        return Err(HatchError::NoClosedRegions);
    }

    assemble_hatch_objects(plane, regions, options)
}

fn assemble_hatch_objects(
    plane: PlaneFrame,
    regions: Vec<HatchRegion>,
    options: &HatchOptions,
) -> Result<Vec<HatchObject>, HatchError> {
    if options.combine_regions {
        Ok(vec![HatchObject {
            plane,
            regions,
            pattern_name: options.pattern_name.clone(),
            fill_kind: options.fill_kind.clone(),
            pattern_scale: options.pattern_scale,
            pattern_rotation: options.pattern_rotation,
            base_point: options.base_point,
            show_boundary: options.show_boundary,
        }])
    } else {
        Ok(regions
            .into_iter()
            .map(|r| HatchObject {
                plane,
                regions: vec![r],
                pattern_name: options.pattern_name.clone(),
                fill_kind: options.fill_kind.clone(),
                pattern_scale: options.pattern_scale,
                pattern_rotation: options.pattern_rotation,
                base_point: options.base_point,
                show_boundary: options.show_boundary,
            })
            .collect())
    }
}

// ============================================================================
// Analytic & NURBS Pairwise Intersection + Planar Face Extraction (Boundary=Yes)
// ============================================================================

#[inline]
fn wrap_0_tau(a: f64) -> f64 {
    let r = a.rem_euclid(TAU);
    if r >= TAU {
        0.0
    } else {
        r
    }
}

fn angle_in_arc_interval(ang: f64, theta0: f64, theta1: f64, tol: f64) -> bool {
    let (lo, hi) = if theta0 <= theta1 {
        (theta0, theta1)
    } else {
        (theta1, theta0)
    };
    let sweep = hi - lo;
    if sweep >= TAU - tol {
        return true;
    }
    let delta = wrap_0_tau(ang - lo);
    delta <= sweep + tol || delta >= TAU - tol
}

fn arc_parameter_for_angle(ang: f64, theta0: f64, theta1: f64) -> Option<f64> {
    let sweep = theta1 - theta0;
    let abs_sweep = sweep.abs();
    if abs_sweep <= LENGTH_EPS {
        return None;
    }
    let u = if sweep > 0.0 {
        wrap_0_tau(ang - theta0) / sweep
    } else {
        wrap_0_tau(theta0 - ang) / abs_sweep
    };
    if (-1e-7..=1.0 + 1e-7).contains(&u) {
        Some(u.clamp(0.0, 1.0))
    } else {
        None
    }
}

fn intersect_seg2d(a: &Seg2d, b: &Seg2d) -> Result<Vec<(f64, f64)>, HatchError> {
    let (ba0, ba1) = a.bbox();
    let (bb0, bb1) = b.bbox();
    if ba1[0] + 1e-7 < bb0[0]
        || bb1[0] + 1e-7 < ba0[0]
        || ba1[1] + 1e-7 < bb0[1]
        || bb1[1] + 1e-7 < ba0[1]
    {
        return Ok(Vec::new());
    }
    match (a, b) {
        (Seg2d::Line { a: p0, b: p1 }, Seg2d::Line { a: q0, b: q1 }) => {
            Ok(intersect_line_line_2d(*p0, *p1, *q0, *q1))
        }
        (
            Seg2d::Line { a: p0, b: p1 },
            Seg2d::Arc {
                center,
                radius,
                theta0,
                theta1,
            },
        ) => Ok(intersect_line_arc_2d(
            *p0, *p1, *center, *radius, *theta0, *theta1,
        )),
        (
            Seg2d::Arc {
                center,
                radius,
                theta0,
                theta1,
            },
            Seg2d::Line { a: p0, b: p1 },
        ) => Ok(
            intersect_line_arc_2d(*p0, *p1, *center, *radius, *theta0, *theta1)
                .into_iter()
                .map(|(u, v)| (v, u))
                .collect(),
        ),
        (
            Seg2d::Arc {
                center: c1,
                radius: r1,
                theta0: a0,
                theta1: a1,
            },
            Seg2d::Arc {
                center: c2,
                radius: r2,
                theta0: b0,
                theta1: b1,
            },
        ) => Ok(intersect_arc_arc_2d(*c1, *r1, *a0, *a1, *c2, *r2, *b0, *b1)),
        _ => intersect_nurbs_involved_2d(a, b),
    }
}

fn intersect_line_line_2d(
    p0: [f64; 2],
    p1: [f64; 2],
    q0: [f64; 2],
    q1: [f64; 2],
) -> Vec<(f64, f64)> {
    let dx1 = p1[0] - p0[0];
    let dy1 = p1[1] - p0[1];
    let dx2 = q1[0] - q0[0];
    let dy2 = q1[1] - q0[1];
    let det = dx1 * dy2 - dy1 * dx2;
    let scale = (dx1.dhypot(dy1) * dx2.dhypot(dy2)).max(1.0);
    if det.abs() <= 1e-12 * scale {
        // Collinear check: emit overlap endpoints if collinear.
        let cross_off = (q0[0] - p0[0]) * dy1 - (q0[1] - p0[1]) * dx1;
        let len1_sq = dx1 * dx1 + dy1 * dy1;
        if len1_sq <= LENGTH_EPS * LENGTH_EPS || cross_off.abs() > 1e-9 * len1_sq.sqrt() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let proj =
            |pt: [f64; 2]| -> f64 { ((pt[0] - p0[0]) * dx1 + (pt[1] - p0[1]) * dy1) / len1_sq };
        let len2_sq = dx2 * dx2 + dy2 * dy2;
        let proj_q =
            |pt: [f64; 2]| -> f64 { ((pt[0] - q0[0]) * dx2 + (pt[1] - q0[1]) * dy2) / len2_sq };
        for (u, qpt) in [(proj(q0), 0.0), (proj(q1), 1.0)] {
            if (-1e-9..=1.0 + 1e-9).contains(&u) {
                out.push((u.clamp(0.0, 1.0), qpt));
            }
        }
        for (ppt, u) in [(p0, 0.0), (p1, 1.0)] {
            let v = proj_q(ppt);
            if (-1e-9..=1.0 + 1e-9).contains(&v) {
                out.push((u, v.clamp(0.0, 1.0)));
            }
        }
        return out;
    }
    let rx = q0[0] - p0[0];
    let ry = q0[1] - p0[1];
    let u = (rx * dy2 - ry * dx2) / det;
    let v = (rx * dy1 - ry * dx1) / det;
    if (-1e-9..=1.0 + 1e-9).contains(&u) && (-1e-9..=1.0 + 1e-9).contains(&v) {
        vec![(u.clamp(0.0, 1.0), v.clamp(0.0, 1.0))]
    } else {
        Vec::new()
    }
}

fn intersect_line_arc_2d(
    p0: [f64; 2],
    p1: [f64; 2],
    center: [f64; 2],
    radius: f64,
    theta0: f64,
    theta1: f64,
) -> Vec<(f64, f64)> {
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let fx = p0[0] - center[0];
    let fy = p0[1] - center[1];
    let a = dx * dx + dy * dy;
    if a <= LENGTH_EPS * LENGTH_EPS {
        return Vec::new();
    }
    let b = 2.0 * (fx * dx + fy * dy);
    let c = fx * fx + fy * fy - radius * radius;
    let disc = b * b - 4.0 * a * c;
    let scale = a * radius * radius;
    if disc < -1e-9 * scale.max(1.0) {
        return Vec::new();
    }
    let sq = disc.max(0.0).sqrt();
    let ts = if sq <= 1e-12 * a {
        vec![-b / (2.0 * a)]
    } else {
        vec![(-b - sq) / (2.0 * a), (-b + sq) / (2.0 * a)]
    };
    let mut out = Vec::new();
    for t in ts {
        if (-1e-9..=1.0 + 1e-9).contains(&t) {
            let tc = t.clamp(0.0, 1.0);
            let px = p0[0] + tc * dx;
            let py = p0[1] + tc * dy;
            let ang = (py - center[1]).datan2(px - center[0]);
            if let Some(u) = arc_parameter_for_angle(ang, theta0, theta1) {
                out.push((tc, u));
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn intersect_arc_arc_2d(
    c1: [f64; 2],
    r1: f64,
    a0: f64,
    a1: f64,
    c2: [f64; 2],
    r2: f64,
    b0: f64,
    b1: f64,
) -> Vec<(f64, f64)> {
    let dx = c2[0] - c1[0];
    let dy = c2[1] - c1[1];
    let d = dx.dhypot(dy);
    let tol = 1e-9 * r1.max(r2).max(1.0);
    if d > r1 + r2 + tol || d < (r1 - r2).abs() - tol {
        return Vec::new();
    }
    if d <= tol {
        if (r1 - r2).abs() <= tol {
            let mut out = Vec::new();
            for ang in [a0, a1, b0, b1] {
                if let (Some(u1), Some(u2)) = (
                    arc_parameter_for_angle(ang, a0, a1),
                    arc_parameter_for_angle(ang, b0, b1),
                ) {
                    if !out
                        .iter()
                        .any(|&(eu1, _): &(f64, f64)| (eu1 - u1).abs() <= 1e-7)
                    {
                        out.push((u1, u2));
                    }
                }
            }
            return out;
        }
        return Vec::new();
    }
    let a = (r1 * r1 - r2 * r2 + d * d) / (2.0 * d);
    let h_sq = (r1 * r1 - a * a).max(0.0);
    let h = h_sq.sqrt();
    let ux = dx / d;
    let uy = dy / d;
    let mx = c1[0] + a * ux;
    let my = c1[1] + a * uy;
    let candidates = if h <= 1e-11 * r1.max(r2).max(1.0) {
        vec![[mx, my]]
    } else {
        vec![[mx + h * (-uy), my + h * ux], [mx - h * (-uy), my - h * ux]]
    };
    let mut out = Vec::new();
    for pt in candidates {
        let ang1 = (pt[1] - c1[1]).datan2(pt[0] - c1[0]);
        let ang2 = (pt[1] - c2[1]).datan2(pt[0] - c2[0]);
        if let (Some(u1), Some(u2)) = (
            arc_parameter_for_angle(ang1, a0, a1),
            arc_parameter_for_angle(ang2, b0, b1),
        ) {
            out.push((u1, u2));
        }
    }
    out
}

#[derive(Clone)]
enum SubCurve2d {
    Line {
        a: [f64; 2],
        b: [f64; 2],
        u0: f64,
        u1: f64,
    },
    Arc {
        center: [f64; 2],
        radius: f64,
        theta0: f64,
        theta1: f64,
        u0: f64,
        u1: f64,
    },
    Nurbs {
        pts: Vec<[f64; 2]>,
        weights: Vec<f64>,
        order: usize,
        knots: Vec<f64>,
        rational: bool,
        dom_min: f64,
        dom_max: f64,
        t0: f64,
        t1: f64,
    },
}

impl SubCurve2d {
    fn from_seg(seg: &Seg2d) -> Result<Self, HatchError> {
        match seg {
            Seg2d::Line { a, b } => Ok(Self::Line {
                a: *a,
                b: *b,
                u0: 0.0,
                u1: 1.0,
            }),
            Seg2d::Arc {
                center,
                radius,
                theta0,
                theta1,
            } => Ok(Self::Arc {
                center: *center,
                radius: *radius,
                theta0: *theta0,
                theta1: *theta1,
                u0: 0.0,
                u1: 1.0,
            }),
            Seg2d::Nurbs {
                curve_3d,
                pts_2d,
                weights,
            } => {
                let (t0, t1) = curve_3d.domain()?;
                Ok(Self::Nurbs {
                    pts: pts_2d.clone(),
                    weights: weights.clone(),
                    order: curve_3d.order,
                    knots: curve_3d.knots.clone(),
                    rational: curve_3d.rational,
                    dom_min: t0,
                    dom_max: t1,
                    t0,
                    t1,
                })
            }
        }
    }

    fn bbox(&self) -> ([f64; 2], [f64; 2]) {
        match self {
            Self::Line { a, b, .. } => (
                [a[0].min(b[0]), a[1].min(b[1])],
                [a[0].max(b[0]), a[1].max(b[1])],
            ),
            Self::Arc {
                center,
                radius,
                theta0,
                theta1,
                ..
            } => arc2d_bbox(*center, *radius, *theta0, *theta1),
            Self::Nurbs { pts, .. } => {
                let mut lo = [f64::INFINITY, f64::INFINITY];
                let mut hi = [f64::NEG_INFINITY, f64::NEG_INFINITY];
                for &p in pts {
                    lo[0] = lo[0].min(p[0]);
                    lo[1] = lo[1].min(p[1]);
                    hi[0] = hi[0].max(p[0]);
                    hi[1] = hi[1].max(p[1]);
                }
                (lo, hi)
            }
        }
    }

    fn norm_range(&self) -> (f64, f64) {
        match self {
            Self::Line { u0, u1, .. } | Self::Arc { u0, u1, .. } => (*u0, *u1),
            Self::Nurbs {
                dom_min,
                dom_max,
                t0,
                t1,
                ..
            } => {
                let span = dom_max - dom_min;
                ((t0 - dom_min) / span, (t1 - dom_min) / span)
            }
        }
    }

    fn eval(&self, u_norm: f64) -> ([f64; 2], [f64; 2]) {
        match self {
            Self::Line { a, b, u0, u1 } => {
                let s = if (u1 - u0).abs() > 1e-18 {
                    (u_norm - u0) / (u1 - u0)
                } else {
                    0.0
                };
                let p = [a[0] + s * (b[0] - a[0]), a[1] + s * (b[1] - a[1])];
                let d = [(b[0] - a[0]) / (u1 - u0), (b[1] - a[1]) / (u1 - u0)];
                (p, d)
            }
            Self::Arc {
                center,
                radius,
                theta0,
                theta1,
                u0,
                u1,
            } => {
                let s = if (u1 - u0).abs() > 1e-18 {
                    (u_norm - u0) / (u1 - u0)
                } else {
                    0.0
                };
                let th = theta0 + s * (theta1 - theta0);
                let dth = (theta1 - theta0) / (u1 - u0);
                let (st, ct) = th.dsin_cos();
                let p = [center[0] + radius * ct, center[1] + radius * st];
                let d = [-radius * st * dth, radius * ct * dth];
                (p, d)
            }
            Self::Nurbs {
                pts,
                weights,
                order,
                knots,
                rational,
                dom_min,
                dom_max,
                ..
            } => {
                let mut cvs = Vec::with_capacity(pts.len() * 4);
                for (p, &w) in pts.iter().zip(weights) {
                    cvs.extend_from_slice(&[p[0] * w, p[1] * w, 0.0, w]);
                }
                if let Some(view) = Nurbs::new(*order, knots, &cvs, *rational) {
                    let span = dom_max - dom_min;
                    let t = dom_min + u_norm * span;
                    let [p, dp] = view.point_and_tangent(t);
                    ([p[0], p[1]], [dp[0] * span, dp[1] * span])
                } else {
                    ([0.0, 0.0], [0.0, 0.0])
                }
            }
        }
    }

    fn is_linear_enough(&self) -> bool {
        let (u0, u1) = self.norm_range();
        let (pa, _) = self.eval(u0);
        let (pb, _) = self.eval(u1);
        let dx = pb[0] - pa[0];
        let dy = pb[1] - pa[1];
        let len = dx.dhypot(dy);
        if let Self::Nurbs { pts, .. } = self {
            // Convex-hull bound over all subcurve control points certifies flatness rigorously.
            let len_sq = dx * dx + dy * dy;
            for &cp in pts {
                let d = if len_sq <= LENGTH_EPS * LENGTH_EPS {
                    dist2(cp, pa)
                } else {
                    let t =
                        (((cp[0] - pa[0]) * dx + (cp[1] - pa[1]) * dy) / len_sq).clamp(0.0, 1.0);
                    let proj = [pa[0] + t * dx, pa[1] + t * dy];
                    dist2(cp, proj)
                };
                if d > NURBS_FLAT_TOL {
                    return false;
                }
            }
            return len <= 0.5;
        }
        let (pm, _) = self.eval(0.5 * (u0 + u1));
        if len <= LENGTH_EPS {
            return dist2(pm, pa) <= NURBS_FLAT_TOL;
        }
        let dist = ((pm[0] - pa[0]) * dy - (pm[1] - pa[1]) * dx).abs() / len;
        dist <= NURBS_FLAT_TOL && len <= 0.5
    }

    fn split_mid(&self) -> Option<(Self, Self)> {
        match self {
            Self::Line { a, b, u0, u1 } => {
                let um = 0.5 * (u0 + u1);
                let pm = [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])];
                Some((
                    Self::Line {
                        a: *a,
                        b: pm,
                        u0: *u0,
                        u1: um,
                    },
                    Self::Line {
                        a: pm,
                        b: *b,
                        u0: um,
                        u1: *u1,
                    },
                ))
            }
            Self::Arc {
                center,
                radius,
                theta0,
                theta1,
                u0,
                u1,
            } => {
                let um = 0.5 * (u0 + u1);
                let tm = 0.5 * (theta0 + theta1);
                Some((
                    Self::Arc {
                        center: *center,
                        radius: *radius,
                        theta0: *theta0,
                        theta1: tm,
                        u0: *u0,
                        u1: um,
                    },
                    Self::Arc {
                        center: *center,
                        radius: *radius,
                        theta0: tm,
                        theta1: *theta1,
                        u0: um,
                        u1: *u1,
                    },
                ))
            }
            Self::Nurbs {
                pts,
                weights,
                order,
                knots,
                rational,
                dom_min,
                dom_max,
                t0,
                t1,
            } => {
                let tm = 0.5 * (t0 + t1);
                if tm <= *t0 || tm >= *t1 {
                    return None;
                }
                let mut cvs = Vec::with_capacity(pts.len() * 4);
                for (p, &w) in pts.iter().zip(weights) {
                    cvs.extend_from_slice(&[p[0] * w, p[1] * w, 0.0, w]);
                }
                let mut left = NurbsTrimCurve {
                    order: *order,
                    rational: *rational,
                    knots: knots.clone(),
                    cvs: cvs.clone(),
                };
                let mut right = NurbsTrimCurve {
                    order: *order,
                    rational: *rational,
                    knots: knots.clone(),
                    cvs,
                };
                if !left.trim(*t0, tm) || !right.trim(tm, *t1) {
                    return None;
                }
                let unpack = |c: &NurbsTrimCurve| -> (Vec<[f64; 2]>, Vec<f64>) {
                    let mut p2 = Vec::with_capacity(c.cv_count());
                    let mut ws = Vec::with_capacity(c.cv_count());
                    for chunk in c.cvs.chunks_exact(4) {
                        let w = chunk[3];
                        p2.push([chunk[0] / w, chunk[1] / w]);
                        ws.push(w);
                    }
                    (p2, ws)
                };
                let (lp, lw) = unpack(&left);
                let (rp, rw) = unpack(&right);
                Some((
                    Self::Nurbs {
                        pts: lp,
                        weights: lw,
                        order: left.order,
                        knots: left.knots,
                        rational: left.rational,
                        dom_min: *dom_min,
                        dom_max: *dom_max,
                        t0: *t0,
                        t1: tm,
                    },
                    Self::Nurbs {
                        pts: rp,
                        weights: rw,
                        order: right.order,
                        knots: right.knots,
                        rational: right.rational,
                        dom_min: *dom_min,
                        dom_max: *dom_max,
                        t0: tm,
                        t1: *t1,
                    },
                ))
            }
        }
    }
}

fn subdiv_intersect_2d(
    a: &SubCurve2d,
    b: &SubCurve2d,
    depth: usize,
    work: &mut usize,
    hits: &mut Vec<(f64, f64, [f64; 2])>,
) -> Result<(), HatchError> {
    *work += 1;
    if *work > MAX_NURBS_SUBDIV_WORK || hits.len() > MAX_NURBS_SUBDIV_WORK {
        return Err(HatchError::LimitExceeded {
            context: "NURBS intersection subdivision",
        });
    }
    let (a0, a1) = a.bbox();
    let (b0, b1) = b.bbox();
    if a1[0] + 1e-7 < b0[0] || b1[0] + 1e-7 < a0[0] || a1[1] + 1e-7 < b0[1] || b1[1] + 1e-7 < a0[1]
    {
        return Ok(());
    }
    if depth >= NURBS_SUBDIV_DEPTH || (a.is_linear_enough() && b.is_linear_enough()) {
        let (ua0, ua1) = a.norm_range();
        let (ub0, ub1) = b.norm_range();
        let (pa0, _) = a.eval(ua0);
        let (pa1, _) = a.eval(ua1);
        let (pb0, _) = b.eval(ub0);
        let (pb1, _) = b.eval(ub1);
        let seeds = intersect_line_line_2d(pa0, pa1, pb0, pb1);
        let seed_pairs = if seeds.is_empty() {
            vec![(0.5 * (ua0 + ua1), 0.5 * (ub0 + ub1))]
        } else {
            seeds
                .into_iter()
                .map(|(sa, sb)| (ua0 + sa * (ua1 - ua0), ub0 + sb * (ub1 - ub0)))
                .collect()
        };
        for (mut ua, mut ub) in seed_pairs {
            for _ in 0..16 {
                let (pa, dva) = a.eval(ua);
                let (pb, dvb) = b.eval(ub);
                let fx = pa[0] - pb[0];
                let fy = pa[1] - pb[1];
                if fx.dhypot(fy) <= INTERSECT_TOL {
                    let pt = [0.5 * (pa[0] + pb[0]), 0.5 * (pa[1] + pb[1])];
                    if !hits.iter().any(|(_, _, kp)| dist2(pt, *kp) <= 1e-6) {
                        hits.push((ua, ub, pt));
                    }
                    break;
                }
                let det = dva[0] * (-dvb[1]) - dva[1] * (-dvb[0]);
                if det.abs() <= 1e-22 {
                    break;
                }
                let dua = (fx * (-dvb[1]) - fy * (-dvb[0])) / det;
                let dub = (dva[0] * fy - dva[1] * fx) / det;
                let next_a = (ua - dua).clamp(ua0, ua1);
                let next_b = (ub - dub).clamp(ub0, ub1);
                if (next_a - ua).abs() < 1e-15 && (next_b - ub).abs() < 1e-15 {
                    break;
                }
                ua = next_a;
                ub = next_b;
            }
            let (pa, _) = a.eval(ua);
            let (pb, _) = b.eval(ub);
            if dist2(pa, pb) <= 1e-7 {
                let pt = [0.5 * (pa[0] + pb[0]), 0.5 * (pa[1] + pb[1])];
                if !hits.iter().any(|(_, _, kp)| dist2(pt, *kp) <= 1e-6) {
                    hits.push((ua, ub, pt));
                }
            }
        }
        return Ok(());
    }

    let a_parts = if a.is_linear_enough() {
        None
    } else {
        a.split_mid()
    };
    let b_parts = if b.is_linear_enough() {
        None
    } else {
        b.split_mid()
    };
    match (a_parts, b_parts) {
        (Some((al, ar)), Some((bl, br))) => {
            subdiv_intersect_2d(&al, &bl, depth + 1, work, hits)?;
            subdiv_intersect_2d(&al, &br, depth + 1, work, hits)?;
            subdiv_intersect_2d(&ar, &bl, depth + 1, work, hits)?;
            subdiv_intersect_2d(&ar, &br, depth + 1, work, hits)?;
        }
        (Some((al, ar)), None) => {
            subdiv_intersect_2d(&al, b, depth + 1, work, hits)?;
            subdiv_intersect_2d(&ar, b, depth + 1, work, hits)?;
        }
        (None, Some((bl, br))) => {
            subdiv_intersect_2d(a, &bl, depth + 1, work, hits)?;
            subdiv_intersect_2d(a, &br, depth + 1, work, hits)?;
        }
        (None, None) => {
            subdiv_intersect_2d(a, b, NURBS_SUBDIV_DEPTH, work, hits)?;
        }
    }
    Ok(())
}

fn intersect_nurbs_involved_2d(a: &Seg2d, b: &Seg2d) -> Result<Vec<(f64, f64)>, HatchError> {
    if let (
        Seg2d::Nurbs {
            curve_3d: ca,
            pts_2d: pa,
            weights: wa,
        },
        Seg2d::Nurbs {
            curve_3d: cb,
            pts_2d: pb,
            weights: wb,
        },
    ) = (a, b)
    {
        if pa.len() == pb.len()
            && !pa.is_empty()
            && ca.order == cb.order
            && ca.rational == cb.rational
        {
            let same_fwd = pa.iter().zip(pb).all(|(&x, &y)| dist2(x, y) <= 1e-7)
                && wa.iter().zip(wb).all(|(&u, &v)| (u - v).abs() <= 1e-7);
            if same_fwd {
                return Ok(vec![(0.0, 0.0), (1.0, 1.0)]);
            }
            let same_rev = pa
                .iter()
                .zip(pb.iter().rev())
                .all(|(&x, &y)| dist2(x, y) <= 1e-7)
                && wa
                    .iter()
                    .zip(wb.iter().rev())
                    .all(|(&u, &v)| (u - v).abs() <= 1e-7);
            if same_rev {
                return Ok(vec![(0.0, 1.0), (1.0, 0.0)]);
            }
        }
    }
    let sa = SubCurve2d::from_seg(a)?;
    let sb = SubCurve2d::from_seg(b)?;
    let mut raw = Vec::new();
    let mut work = 0usize;
    subdiv_intersect_2d(&sa, &sb, 0, &mut work, &mut raw)?;
    raw.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut kept: Vec<(f64, f64, [f64; 2])> = Vec::new();
    for (ua, ub, pt) in raw {
        if !kept.iter().any(|(_, _, kp)| dist2(pt, *kp) <= 1e-6) {
            kept.push((ua, ub, pt));
        }
    }
    Ok(kept.into_iter().map(|(ua, ub, _)| (ua, ub)).collect())
}

// ----------------------------------------------------------------------------
// Planar Arrangement & Minimal Bounded Face Extraction
// ----------------------------------------------------------------------------

#[derive(Clone)]
struct ArrangementEdge {
    seg_3d: ExactSegment3d,
    seg_2d: Seg2d,
    v_start: usize,
    v_end: usize,
}

#[derive(Clone, Copy)]
struct HalfEdgeDir {
    edge_idx: usize,
    forward: bool,
    outgoing_angle: f64,
    signed_curvature: f64,
}

#[derive(Clone)]
struct ArrangementFace {
    signed_area: f64,
    half_edges: Vec<(usize, bool)>,
    companion_pos: Option<usize>,
    loop_3d: ExactCurve3d,
    segs_2d: Vec<Seg2d>,
}

fn split_curve_at_norm_params(
    curve: &ExactCurve3d,
    _plane: &PlaneFrame,
    params: &[f64],
) -> Result<Vec<ExactSegment3d>, HatchError> {
    let mut sorted: Vec<f64> = params
        .iter()
        .copied()
        .filter(|u| u.is_finite() && *u > 1e-7 && *u < 1.0 - 1e-7)
        .collect();
    sorted.sort_by(f64::total_cmp);
    let mut unique = Vec::new();
    for u in sorted {
        if unique.last().is_none_or(|&prev| u - prev > 1e-7) {
            unique.push(u);
        }
    }

    match curve {
        ExactCurve3d::Line(l) => {
            let mut cuts = vec![0.0];
            cuts.extend(unique);
            cuts.push(1.0);
            let mut out = Vec::with_capacity(cuts.len() - 1);
            for w in cuts.windows(2) {
                let p0 = add3(l.start, scale3(sub3(l.end, l.start), w[0]));
                let p1 = add3(l.start, scale3(sub3(l.end, l.start), w[1]));
                if dist3(p0, p1) > VERTEX_SNAP_TOL {
                    out.push(ExactSegment3d::Line(ExactLine3d { start: p0, end: p1 }));
                }
            }
            Ok(out)
        }
        ExactCurve3d::Circle(c) => {
            let mut cyclic: Vec<f64> = params
                .iter()
                .copied()
                .filter(|u| u.is_finite())
                .map(|u| {
                    let w = u.rem_euclid(1.0);
                    if w >= 1.0 - 1e-7 {
                        0.0
                    } else {
                        w
                    }
                })
                .collect();
            cyclic.sort_by(f64::total_cmp);
            let mut ring: Vec<f64> = Vec::new();
            for u in cyclic {
                if ring.last().is_none_or(|&prev| u - prev > 1e-7) {
                    ring.push(u);
                }
            }
            if ring.len() >= 2 {
                if let (Some(&first), Some(&last)) = (ring.first(), ring.last()) {
                    if (first + 1.0) - last <= 1e-7 {
                        ring.pop();
                    }
                }
            }
            if ring.len() < 2 {
                // 0 or 1 intersection: split at antipodal point in c.plane's local parameter direction.
                let a0 = ring.first().copied().unwrap_or(0.0) * TAU;
                let a_mid = a0 + PI;
                let a_end = a0 + TAU;
                return Ok(vec![
                    ExactSegment3d::Arc(ExactArc3d {
                        plane: c.plane,
                        radius: c.radius,
                        start_angle: a0,
                        end_angle: a_mid,
                    }),
                    ExactSegment3d::Arc(ExactArc3d {
                        plane: c.plane,
                        radius: c.radius,
                        start_angle: a_mid,
                        end_angle: a_end,
                    }),
                ]);
            }
            let mut out = Vec::with_capacity(ring.len());
            for i in 0..ring.len() {
                let u_a = *ring
                    .get(i)
                    .ok_or(HatchError::DegenerateCurve { index: 0 })?;
                let u_b = if i + 1 < ring.len() {
                    *ring
                        .get(i + 1)
                        .ok_or(HatchError::DegenerateCurve { index: 0 })?
                } else {
                    *ring
                        .first()
                        .ok_or(HatchError::DegenerateCurve { index: 0 })?
                        + 1.0
                };
                let a0 = u_a * TAU;
                let a1 = u_b * TAU;
                if (a1 - a0).abs() > 1e-9 {
                    out.push(ExactSegment3d::Arc(ExactArc3d {
                        plane: c.plane,
                        radius: c.radius,
                        start_angle: a0,
                        end_angle: a1,
                    }));
                }
            }
            Ok(out)
        }
        ExactCurve3d::Arc(a) => {
            let mut cuts = vec![0.0];
            cuts.extend(unique);
            cuts.push(1.0);
            let mut out = Vec::with_capacity(cuts.len() - 1);
            for w in cuts.windows(2) {
                let ang0 = a.start_angle + w[0] * (a.end_angle - a.start_angle);
                let ang1 = a.start_angle + w[1] * (a.end_angle - a.start_angle);
                if (ang1 - ang0).abs() * a.radius > VERTEX_SNAP_TOL {
                    out.push(ExactSegment3d::Arc(ExactArc3d {
                        plane: a.plane,
                        radius: a.radius,
                        start_angle: ang0,
                        end_angle: ang1,
                    }));
                }
            }
            Ok(out)
        }
        ExactCurve3d::Nurbs(n) => {
            let (t0, t1) = n.domain()?;
            let span = t1 - t0;
            let mut cuts = vec![0.0];
            cuts.extend(unique);
            cuts.push(1.0);
            let mut out = Vec::with_capacity(cuts.len() - 1);
            for w in cuts.windows(2) {
                let ta = t0 + w[0] * span;
                let tb = t0 + w[1] * span;
                if tb - ta > 1e-12 * span {
                    let trimmed = n.trim_exact(ta, tb)?;
                    if let Ok((p0, p1)) = trimmed.endpoints() {
                        if dist3(p0, p1) > VERTEX_SNAP_TOL || (w[1] - w[0]) > 1e-6 {
                            out.push(ExactSegment3d::Nurbs(trimmed));
                        }
                    }
                }
            }
            Ok(out)
        }
        ExactCurve3d::Polyline(_) | ExactCurve3d::PolyCurve(_) => {
            Err(HatchError::DegenerateCurve { index: 0 })
        }
    }
}

fn decompose_to_atomic_curves(curve: &ExactCurve3d) -> Vec<ExactCurve3d> {
    match curve {
        ExactCurve3d::Polyline(p) => {
            let mut out = Vec::new();
            for w in p.points.windows(2) {
                if dist3(w[0], w[1]) > VERTEX_SNAP_TOL {
                    out.push(ExactCurve3d::Line(ExactLine3d {
                        start: w[0],
                        end: w[1],
                    }));
                }
            }
            out
        }
        ExactCurve3d::PolyCurve(segs) => segs
            .iter()
            .map(|s| match s {
                ExactSegment3d::Line(l) => ExactCurve3d::Line(*l),
                ExactSegment3d::Arc(a) => ExactCurve3d::Arc(*a),
                ExactSegment3d::Nurbs(n) => ExactCurve3d::Nurbs(n.clone()),
            })
            .collect(),
        other => vec![other.clone()],
    }
}

fn curve_to_seg2d(curve: &ExactCurve3d, plane: &PlaneFrame) -> Result<Seg2d, HatchError> {
    match curve {
        ExactCurve3d::Line(l) => Ok(Seg2d::Line {
            a: plane.project(l.start)?,
            b: plane.project(l.end)?,
        }),
        ExactCurve3d::Circle(c) => {
            let center = plane.project(c.plane.origin)?;
            let ax = plane.project(add3(plane.origin, c.plane.x_axis))?;
            let phi0 = ax[1].datan2(ax[0]);
            let s = if dot3(c.plane.z_axis, plane.z_axis) >= 0.0 {
                1.0
            } else {
                -1.0
            };
            Ok(Seg2d::Arc {
                center,
                radius: c.radius,
                theta0: phi0,
                theta1: phi0 + s * TAU,
            })
        }
        ExactCurve3d::Arc(a) => arc3d_to_seg2d(a, plane),
        ExactCurve3d::Nurbs(n) => nurbs_to_seg2d(n, plane),
        ExactCurve3d::Polyline(_) | ExactCurve3d::PolyCurve(_) => {
            Err(HatchError::DegenerateCurve { index: 0 })
        }
    }
}

fn seg2d_outgoing_tangent_and_curvature(
    seg: &Seg2d,
    at_start: bool,
    plane: &PlaneFrame,
) -> Result<(f64, f64), HatchError> {
    match seg {
        Seg2d::Line { a, b } => {
            let dir = if at_start {
                [b[0] - a[0], b[1] - a[1]]
            } else {
                [a[0] - b[0], a[1] - b[1]]
            };
            Ok((wrap_0_tau(dir[1].datan2(dir[0])), 0.0))
        }
        Seg2d::Arc {
            radius,
            theta0,
            theta1,
            ..
        } => {
            let sweep = theta1 - theta0;
            let sign = if sweep >= 0.0 { 1.0 } else { -1.0 };
            let (ang, dir_sign) = if at_start {
                (*theta0, sign)
            } else {
                (*theta1, -sign)
            };
            let tx = -ang.dsin() * dir_sign;
            let ty = ang.dcos() * dir_sign;
            // Curvature relative to outgoing traversal direction.
            let curv = dir_sign / (*radius).max(1e-12);
            Ok((wrap_0_tau(ty.datan2(tx)), curv))
        }
        Seg2d::Nurbs { curve_3d, .. } => {
            let view = curve_3d
                .view()
                .ok_or(HatchError::DegenerateCurve { index: 0 })?;
            let (t0, t1) = view.domain();
            let t = if at_start { t0 } else { t1 };
            let dir_sign = if at_start { 1.0 } else { -1.0 };
            let [_, dp, ddp] = view.derivatives(t);
            let tx = dot3(dp, plane.x_axis) * dir_sign;
            let ty = dot3(dp, plane.y_axis) * dir_sign;
            let speed_sq = tx * tx + ty * ty;
            let curv = if speed_sq > 1e-24 {
                let ddx = dot3(ddp, plane.x_axis);
                let ddy = dot3(ddp, plane.y_axis);
                let cross = tx * ddy - ty * ddx;
                cross / (speed_sq * speed_sq.sqrt())
            } else {
                0.0
            };
            Ok((wrap_0_tau(ty.datan2(tx)), curv))
        }
    }
}

fn segment_3d_reverse(seg: &ExactSegment3d) -> ExactSegment3d {
    match seg {
        ExactSegment3d::Line(l) => ExactSegment3d::Line(ExactLine3d {
            start: l.end,
            end: l.start,
        }),
        ExactSegment3d::Arc(a) => ExactSegment3d::Arc(ExactArc3d {
            plane: a.plane,
            radius: a.radius,
            start_angle: a.end_angle,
            end_angle: a.start_angle,
        }),
        ExactSegment3d::Nurbs(n) => {
            // Reverse NURBS parameterization by reversing CVs and reflecting knots.
            let cv_count = n.cvs.len() / 4;
            let mut rev_cvs = Vec::with_capacity(n.cvs.len());
            for i in (0..cv_count).rev() {
                if let Some(chunk) = n.cvs.get(i * 4..i * 4 + 4) {
                    rev_cvs.extend_from_slice(chunk);
                }
            }
            let (Some(&k0), Some(&k1)) = (n.knots.first(), n.knots.last()) else {
                return ExactSegment3d::Nurbs(n.clone());
            };
            let rev_knots: Vec<f64> = n.knots.iter().rev().map(|&k| k0 + k1 - k).collect();
            ExactSegment3d::Nurbs(ExactNurbs3d {
                order: n.order,
                rational: n.rational,
                knots: rev_knots,
                cvs: rev_cvs,
            })
        }
    }
}

fn seg2d_reverse(
    seg: &Seg2d,
    rev_3d: &ExactSegment3d,
    plane: &PlaneFrame,
) -> Result<Seg2d, HatchError> {
    match (seg, rev_3d) {
        (Seg2d::Line { a, b }, _) => Ok(Seg2d::Line { a: *b, b: *a }),
        (
            Seg2d::Arc {
                center,
                radius,
                theta0,
                theta1,
            },
            _,
        ) => Ok(Seg2d::Arc {
            center: *center,
            radius: *radius,
            theta0: *theta1,
            theta1: *theta0,
        }),
        (Seg2d::Nurbs { .. }, ExactSegment3d::Nurbs(n)) => nurbs_to_seg2d(n, plane),
        _ => Err(HatchError::DegenerateCurve { index: 0 }),
    }
}

fn build_loop_from_cycle(
    cycle: &[(usize, bool)],
    edges: &[ArrangementEdge],
    plane: &PlaneFrame,
) -> Result<(ExactCurve3d, f64, Vec<Seg2d>), HatchError> {
    let mut segs_3d = Vec::with_capacity(cycle.len());
    let mut segs_2d = Vec::with_capacity(cycle.len());
    let mut signed_area = 0.0;
    for &(eidx, fwd) in cycle {
        let edge = edges.get(eidx).ok_or(HatchError::NoClosedRegions)?;
        let (s3, s2) = if fwd {
            (edge.seg_3d.clone(), edge.seg_2d.clone())
        } else {
            let r3 = segment_3d_reverse(&edge.seg_3d);
            let r2 = seg2d_reverse(&edge.seg_2d, &r3, plane)?;
            (r3, r2)
        };
        signed_area += segment_green_area_in_plane(&s3, plane, 0)?;
        segs_3d.push(s3);
        segs_2d.push(s2);
    }
    let loop_3d = ExactCurve3d::PolyCurve(segs_3d);
    Ok((loop_3d, signed_area, segs_2d))
}

struct VertexIndex {
    vertices: Vec<[f64; 2]>,
    buckets: HashMap<(i64, i64), Vec<usize>>,
}

impl VertexIndex {
    const CELL: f64 = 1e-4;

    fn new() -> Self {
        Self {
            vertices: Vec::new(),
            buckets: HashMap::new(),
        }
    }

    fn key(pt: [f64; 2]) -> (i64, i64) {
        let kx = (pt[0] / Self::CELL).floor();
        let ky = (pt[1] / Self::CELL).floor();
        let ix = if kx.is_finite() && kx.abs() < 1e15 {
            kx as i64
        } else {
            0
        };
        let iy = if ky.is_finite() && ky.abs() < 1e15 {
            ky as i64
        } else {
            0
        };
        (ix, iy)
    }

    fn get_or_insert(&mut self, pt: [f64; 2]) -> usize {
        let (cx, cy) = Self::key(pt);
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(bucket) = self
                    .buckets
                    .get(&(cx.saturating_add(dx), cy.saturating_add(dy)))
                {
                    for &idx in bucket {
                        if let Some(&v) = self.vertices.get(idx) {
                            if dist2(v, pt) <= VERTEX_SNAP_TOL {
                                return idx;
                            }
                        }
                    }
                }
            }
        }
        let idx = self.vertices.len();
        self.vertices.push(pt);
        self.buckets.entry((cx, cy)).or_default().push(idx);
        idx
    }

    fn len(&self) -> usize {
        self.vertices.len()
    }
}

/// Extract bounded planar regions from intersecting or closed curves (`Boundary=Yes`).
///
/// - When `options.all_regions` is `true`, every bounded atomic region is included.
/// - Otherwise `pick_points` (3D points on the common plane) selects the bounded
///   region(s) containing each pick point.
/// - When `options.combine_regions` is `true`, adjacent selected faces sharing edges
///   are merged by cancelling twin half-edges, and disjoint faces are grouped into
///   one [`HatchObject`].
pub fn hatch_from_boundary_curves(
    curves: &[ExactCurve3d],
    pick_points: &[[f64; 3]],
    options: &HatchOptions,
    table: &HatchPatternTable,
) -> Result<Vec<HatchObject>, HatchError> {
    options.validate(table)?;
    if curves.is_empty() {
        return Err(HatchError::EmptySelection);
    }
    if curves.len() > MAX_LOOPS {
        return Err(HatchError::LimitExceeded {
            context: "boundary curves",
        });
    }
    count_source_segments(curves)?;
    for &p in pick_points {
        if !all_finite3(p) {
            return Err(HatchError::NonFinite {
                context: "pick point",
            });
        }
    }
    let plane = fit_common_plane(curves)?;

    // Check pick points are coplanar.
    let mut pick_2d = Vec::with_capacity(pick_points.len());
    for &p in pick_points {
        let (uv, dev) = plane.project_with_dist(p)?;
        if dev.abs() > 1e-5 {
            return Err(HatchError::NonPlanar { index: 0 });
        }
        pick_2d.push(uv);
    }

    // Decompose into atomic curves (lines, circles, arcs, NURBS).
    let mut atomic = Vec::new();
    for c in curves {
        atomic.extend(decompose_to_atomic_curves(c));
    }
    if atomic.len() > MAX_SEGMENTS {
        return Err(HatchError::LimitExceeded {
            context: "atomic boundary segments",
        });
    }

    let mut segs_2d = Vec::with_capacity(atomic.len());
    for c in &atomic {
        segs_2d.push(curve_to_seg2d(c, &plane)?);
    }

    // Collect pairwise intersection parameters using sweep-and-prune by min_x.
    let seg_bboxes: Vec<([f64; 2], [f64; 2])> = segs_2d.iter().map(Seg2d::bbox).collect();
    let mut order_x: Vec<usize> = (0..atomic.len()).collect();
    order_x.sort_by(|&a, &b| {
        let ax = seg_bboxes.get(a).map_or(0.0, |bb| bb.0[0]);
        let bx = seg_bboxes.get(b).map_or(0.0, |bb| bb.0[0]);
        ax.total_cmp(&bx)
    });

    let mut cut_params = vec![Vec::<f64>::new(); atomic.len()];
    let mut pair_checks = 0usize;
    for pos_a in 0..order_x.len() {
        let Some(&i) = order_x.get(pos_a) else {
            continue;
        };
        let Some(&(a_min, a_max)) = seg_bboxes.get(i) else {
            continue;
        };
        for pos_b in (pos_a + 1)..order_x.len() {
            let Some(&j) = order_x.get(pos_b) else {
                continue;
            };
            let Some(&(b_min, b_max)) = seg_bboxes.get(j) else {
                continue;
            };
            if b_min[0] > a_max[0] + 1e-7 {
                break;
            }
            pair_checks += 1;
            if pair_checks > MAX_PAIR_CHECKS {
                return Err(HatchError::LimitExceeded {
                    context: "pairwise boundary intersection checks",
                });
            }
            if a_max[1] + 1e-7 < b_min[1] || b_max[1] + 1e-7 < a_min[1] {
                continue;
            }
            let (Some(sa), Some(sb)) = (segs_2d.get(i), segs_2d.get(j)) else {
                continue;
            };
            let hits = intersect_seg2d(sa, sb)?;
            for (ua, ub) in hits {
                if let Some(ca) = cut_params.get_mut(i) {
                    ca.push(ua);
                }
                if let Some(cb) = cut_params.get_mut(j) {
                    cb.push(ub);
                }
            }
        }
    }

    // Standalone closed circles/NURBS with 0 intersections become direct closed faces;
    // split all intersected curves into arrangement edges.
    let mut standalone_loops = Vec::new();
    let mut vertices = VertexIndex::new();
    let mut edges: Vec<ArrangementEdge> = Vec::new();
    let mut edges_by_pair: HashMap<(usize, usize), Vec<usize>> = HashMap::new();

    for (i, c) in atomic.iter().enumerate() {
        let params = cut_params.get(i).map(Vec::as_slice).unwrap_or(&[]);
        let has_interior_cuts = params
            .iter()
            .any(|&u| u.is_finite() && u > 1e-7 && u < 1.0 - 1e-7);
        if matches!(c, ExactCurve3d::Circle(_) | ExactCurve3d::Nurbs(_))
            && !has_interior_cuts
            && curve_is_closed(c, 1e-6)?
        {
            // Check if a circle's seam u=0 was hit (e.g. tangent at 0); if params empty, standalone.
            let has_seam_hit = !params.is_empty();
            if !has_seam_hit {
                standalone_loops.push(c.clone());
                continue;
            }
        }

        let pieces = split_curve_at_norm_params(c, &plane, params)?;
        for piece in pieces {
            if edges.len() >= MAX_DISPLAY_SEGMENTS {
                return Err(HatchError::LimitExceeded {
                    context: "split arrangement edges",
                });
            }
            let seg2 = match &piece {
                ExactSegment3d::Line(l) => Seg2d::Line {
                    a: plane.project(l.start)?,
                    b: plane.project(l.end)?,
                },
                ExactSegment3d::Arc(a) => arc3d_to_seg2d(a, &plane)?,
                ExactSegment3d::Nurbs(n) => nurbs_to_seg2d(n, &plane)?,
            };
            let s2 = seg2.start_2d(&plane)?;
            let e2 = seg2.end_2d(&plane)?;
            let m2 = seg2.point_at_norm(0.5, &plane)?;
            let v_start = vertices.get_or_insert(s2);
            let v_end = vertices.get_or_insert(e2);
            if v_start == v_end && dist2(s2, m2) <= VERTEX_SNAP_TOL {
                continue;
            }
            let pair_key = (v_start.min(v_end), v_start.max(v_end));
            // Skip duplicate overlapping edge among candidates sharing endpoints.
            let dup = edges_by_pair.get(&pair_key).is_some_and(|cands| {
                cands.iter().any(|&eidx| {
                    edges.get(eidx).is_some_and(|existing| {
                        let same_dir = existing.v_start == v_start && existing.v_end == v_end;
                        let rev_dir = existing.v_start == v_end && existing.v_end == v_start;
                        if !same_dir && !rev_dir {
                            return false;
                        }
                        existing
                            .seg_2d
                            .point_at_norm(0.5, &plane)
                            .is_ok_and(|em| dist2(em, m2) <= 1e-6)
                    })
                })
            });
            if !dup {
                let new_idx = edges.len();
                edges.push(ArrangementEdge {
                    seg_3d: piece,
                    seg_2d: seg2,
                    v_start,
                    v_end,
                });
                edges_by_pair.entry(pair_key).or_default().push(new_idx);
            }
        }
    }

    // Iteratively prune dangling degree <= 1 edges.
    let mut alive = vec![true; edges.len()];
    loop {
        let mut deg = vec![0usize; vertices.len()];
        for (idx, e) in edges.iter().enumerate() {
            if alive.get(idx).copied().unwrap_or(false) {
                if let Some(d) = deg.get_mut(e.v_start) {
                    *d += 1;
                }
                if let Some(d) = deg.get_mut(e.v_end) {
                    *d += 1;
                }
            }
        }
        let mut changed = false;
        for (idx, e) in edges.iter().enumerate() {
            if alive.get(idx).copied().unwrap_or(false)
                && (deg.get(e.v_start).copied().unwrap_or(0) <= 1
                    || deg.get(e.v_end).copied().unwrap_or(0) <= 1)
            {
                if let Some(slot) = alive.get_mut(idx) {
                    *slot = false;
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Build vertex outgoing half-edge lists sorted CCW by (angle, curvature).
    let mut outgoing: Vec<Vec<HalfEdgeDir>> = vec![Vec::new(); vertices.len()];
    for (idx, e) in edges.iter().enumerate() {
        if !alive.get(idx).copied().unwrap_or(false) {
            continue;
        }
        let (ang_f, curv_f) = seg2d_outgoing_tangent_and_curvature(&e.seg_2d, true, &plane)?;
        let (ang_r, curv_r) = seg2d_outgoing_tangent_and_curvature(&e.seg_2d, false, &plane)?;
        if let Some(list) = outgoing.get_mut(e.v_start) {
            list.push(HalfEdgeDir {
                edge_idx: idx,
                forward: true,
                outgoing_angle: ang_f,
                signed_curvature: curv_f,
            });
        }
        if let Some(list) = outgoing.get_mut(e.v_end) {
            list.push(HalfEdgeDir {
                edge_idx: idx,
                forward: false,
                outgoing_angle: ang_r,
                signed_curvature: curv_r,
            });
        }
    }
    for list in &mut outgoing {
        list.sort_by(|a, b| {
            let da = a.outgoing_angle - b.outgoing_angle;
            if da.abs() > 1e-9 {
                a.outgoing_angle.total_cmp(&b.outgoing_angle)
            } else {
                a.signed_curvature.total_cmp(&b.signed_curvature)
            }
        });
    }

    // Extract minimal cycles via planar face walk.
    let mut visited = vec![[false; 2]; edges.len()];
    let mut pos_faces: Vec<ArrangementFace> = Vec::new();
    let mut hole_cycles: Vec<ArrangementFace> = Vec::new();

    for (start_edge, e) in edges.iter().enumerate() {
        if !alive.get(start_edge).copied().unwrap_or(false) {
            continue;
        }
        for start_fwd in [true, false] {
            let dir_slot = usize::from(!start_fwd);
            if visited
                .get(start_edge)
                .and_then(|v| v.get(dir_slot))
                .copied()
                .unwrap_or(true)
            {
                continue;
            }
            let mut cycle = Vec::new();
            let mut cur_edge = start_edge;
            let mut cur_fwd = start_fwd;
            let mut ok = true;
            let mut guard = 0usize;
            while guard <= edges.len() * 2 + 2 {
                guard += 1;
                let slot = usize::from(!cur_fwd);
                if let Some(v) = visited.get_mut(cur_edge).and_then(|arr| arr.get_mut(slot)) {
                    if *v {
                        if cur_edge == start_edge && cur_fwd == start_fwd && !cycle.is_empty() {
                            break;
                        }
                        ok = false;
                        break;
                    }
                    *v = true;
                }
                cycle.push((cur_edge, cur_fwd));

                let target_vid = edges
                    .get(cur_edge)
                    .map(|ed| if cur_fwd { ed.v_end } else { ed.v_start })
                    .unwrap_or(e.v_end);
                let list = outgoing
                    .get(target_vid)
                    .ok_or(HatchError::NoClosedRegions)?;
                if list.is_empty() {
                    ok = false;
                    break;
                }
                let twin_pos = list
                    .iter()
                    .position(|he| he.edge_idx == cur_edge && he.forward != cur_fwd);
                let Some(pos) = twin_pos else {
                    ok = false;
                    break;
                };
                let next_pos = (pos + list.len() - 1) % list.len();
                let Some(next_he) = list.get(next_pos) else {
                    ok = false;
                    break;
                };
                cur_edge = next_he.edge_idx;
                cur_fwd = next_he.forward;
                if cur_edge == start_edge && cur_fwd == start_fwd {
                    break;
                }
            }
            if ok && !cycle.is_empty() {
                let (loop_3d, signed_area, segs_2d) =
                    build_loop_from_cycle(&cycle, &edges, &plane)?;
                if signed_area > AREA_EPS {
                    pos_faces.push(ArrangementFace {
                        signed_area,
                        half_edges: cycle,
                        companion_pos: None,
                        loop_3d,
                        segs_2d,
                    });
                } else if signed_area < -AREA_EPS {
                    hole_cycles.push(ArrangementFace {
                        signed_area,
                        half_edges: cycle,
                        companion_pos: None,
                        loop_3d,
                        segs_2d,
                    });
                }
            }
        }
    }

    // Add standalone closed loops (e.g. non-intersecting circle inside a box),
    // deduplicating geometrically coincident standalone loops.
    for sc in standalone_loops {
        let sa = curve_signed_area_in_plane(&sc, &plane, 0)?.abs();
        if sa <= AREA_EPS {
            continue;
        }
        let mut s2 = Vec::new();
        collect_boundary_segs(&sc, &plane, &mut s2)?;
        let probe = find_probe_point_for_loop(&sc, &plane)?;
        let mut is_dup = false;
        for existing in &pos_faces {
            if (existing.signed_area - sa).abs() <= AREA_EPS {
                let on_same = existing
                    .segs_2d
                    .iter()
                    .any(|es| point_on_seg2d_with_plane(probe, es, &plane, 1e-6).unwrap_or(false));
                if on_same {
                    is_dup = true;
                    break;
                }
            }
        }
        if is_dup {
            continue;
        }
        let companion_idx = pos_faces.len();
        pos_faces.push(ArrangementFace {
            signed_area: sa,
            half_edges: Vec::new(),
            companion_pos: None,
            loop_3d: sc.clone(),
            segs_2d: s2.clone(),
        });
        hole_cycles.push(ArrangementFace {
            signed_area: -sa,
            half_edges: Vec::new(),
            companion_pos: Some(companion_idx),
            loop_3d: sc,
            segs_2d: s2,
        });
    }

    if pos_faces.is_empty() {
        return Err(HatchError::NoClosedRegions);
    }

    // Assign each positive face its immediate inner hole cycles (negative cycles strictly inside it
    // that are not inside a smaller positive face inside it).
    let mut face_regions: Vec<HatchRegion> = Vec::with_capacity(pos_faces.len());
    let mut face_hole_indices: Vec<Vec<usize>> = Vec::with_capacity(pos_faces.len());
    for (fi, face) in pos_faces.iter().enumerate() {
        let mut holes = Vec::new();
        let mut h_indices = Vec::new();
        for (hci, hc) in hole_cycles.iter().enumerate() {
            let hc_abs = hc.signed_area.abs();
            if hc_abs >= face.signed_area - AREA_EPS {
                continue;
            }
            let probe = find_probe_point_for_loop(&hc.loop_3d, &plane)?;
            if point_in_segs_2d(probe, &face.segs_2d, &plane)? != Containment::Inside {
                continue;
            }
            // Check no strictly smaller positive face also contains `probe` (unless `hc` IS that face).
            let mut deeper = false;
            for (fj, other) in pos_faces.iter().enumerate() {
                if fi == fj {
                    continue;
                }
                if other.signed_area < face.signed_area - AREA_EPS
                    && other.signed_area > hc_abs + AREA_EPS
                    && point_in_segs_2d(probe, &other.segs_2d, &plane)? == Containment::Inside
                {
                    deeper = true;
                    break;
                }
            }
            if !deeper {
                holes.push(HatchLoop {
                    curve: hc.loop_3d.clone(),
                    plane,
                });
                h_indices.push(hci);
            }
        }
        face_regions.push(HatchRegion {
            outer: HatchLoop {
                curve: face.loop_3d.clone(),
                plane,
            },
            holes,
        });
        face_hole_indices.push(h_indices);
    }

    // Select faces based on `all_regions` or `pick_points`.
    let selected_indices: Vec<usize> = if options.all_regions {
        (0..face_regions.len()).collect()
    } else {
        if pick_2d.is_empty() {
            return Err(HatchError::NoRegionSelected);
        }
        let mut chosen = Vec::new();
        for &pt in &pick_2d {
            // Choose the innermost (smallest-area) face region containing `pt`.
            let mut best: Option<(usize, f64)> = None;
            for (ri, reg) in face_regions.iter().enumerate() {
                if point_in_region_2d(pt, reg, &plane)? == Containment::Inside {
                    let area = reg.exact_area()?;
                    if best.is_none_or(|(_, ba)| area < ba) {
                        best = Some((ri, area));
                    }
                }
            }
            if let Some((ri, _)) = best {
                if !chosen.contains(&ri) {
                    chosen.push(ri);
                }
            }
        }
        if chosen.is_empty() {
            return Err(HatchError::NoRegionSelected);
        }
        chosen
    };

    let selected_regions: Vec<HatchRegion> =
        if options.combine_regions && selected_indices.len() > 1 {
            merge_selected_boundary_faces(
                &selected_indices,
                &pos_faces,
                &hole_cycles,
                &face_hole_indices,
                &face_regions,
                &edges,
                &outgoing,
                &plane,
            )?
        } else {
            selected_indices
                .into_iter()
                .filter_map(|idx| face_regions.get(idx).cloned())
                .collect()
        };

    assemble_hatch_objects(plane, selected_regions, options)
}

#[allow(clippy::too_many_arguments)]
fn merge_selected_boundary_faces(
    selected_indices: &[usize],
    pos_faces: &[ArrangementFace],
    hole_cycles: &[ArrangementFace],
    face_hole_indices: &[Vec<usize>],
    _face_regions: &[HatchRegion],
    edges: &[ArrangementEdge],
    outgoing: &[Vec<HalfEdgeDir>],
    plane: &PlaneFrame,
) -> Result<Vec<HatchRegion>, HatchError> {
    let selected_set: HashSet<usize> = selected_indices.iter().copied().collect();
    let mut dir_counts: Vec<[usize; 2]> = vec![[0, 0]; edges.len()];
    let mut outer_loops: Vec<(HatchLoop, f64, Vec<Seg2d>)> = Vec::new();
    let mut hole_loops: Vec<(HatchLoop, f64)> = Vec::new();
    let mut absorbed_standalone: HashSet<usize> = HashSet::new();
    let mut unabsorbed_standalone_indices: Vec<usize> = Vec::new();

    for &idx in selected_indices {
        let Some(face) = pos_faces.get(idx) else {
            continue;
        };
        if !face.half_edges.is_empty() {
            for &(eidx, fwd) in &face.half_edges {
                let slot = usize::from(!fwd);
                if let Some(c) = dir_counts.get_mut(eidx).and_then(|arr| arr.get_mut(slot)) {
                    *c += 1;
                }
            }
        } else {
            unabsorbed_standalone_indices.push(idx);
        }
        // Include both sides of hole boundaries in unified cancellation accounting:
        // - arrangement hole cycles cancel against selected inner arrangement faces
        //   (and any partial-selection remainder is reconstructed in `hole_loops`)
        // - standalone hole cycles cancel when their companion disk is also selected
        if let Some(h_indices) = face_hole_indices.get(idx) {
            for &hci in h_indices {
                if let Some(hc) = hole_cycles.get(hci) {
                    if !hc.half_edges.is_empty() {
                        for &(eidx, fwd) in &hc.half_edges {
                            let slot = usize::from(!fwd);
                            if let Some(c) =
                                dir_counts.get_mut(eidx).and_then(|arr| arr.get_mut(slot))
                            {
                                *c += 1;
                            }
                        }
                    } else if let Some(pf_idx) = hc.companion_pos {
                        if selected_set.contains(&pf_idx) {
                            absorbed_standalone.insert(pf_idx);
                        } else {
                            hole_loops.push((
                                HatchLoop {
                                    curve: hc.loop_3d.clone(),
                                    plane: *plane,
                                },
                                hc.signed_area.abs(),
                            ));
                        }
                    }
                }
            }
        }
    }

    for idx in unabsorbed_standalone_indices {
        if absorbed_standalone.contains(&idx) {
            continue;
        }
        if let Some(face) = pos_faces.get(idx) {
            outer_loops.push((
                HatchLoop {
                    curve: face.loop_3d.clone(),
                    plane: *plane,
                },
                face.signed_area.abs(),
                face.segs_2d.clone(),
            ));
        }
    }

    // Cancel twin half-edges shared by two selected faces (including arrangement hole boundaries).
    let mut surviving = vec![[false; 2]; edges.len()];
    for (eidx, counts) in dir_counts.iter().enumerate() {
        let fwd_n = counts[0];
        let rev_n = counts[1];
        if fwd_n > rev_n {
            if let Some(s) = surviving.get_mut(eidx) {
                s[0] = true;
            }
        } else if rev_n > fwd_n {
            if let Some(s) = surviving.get_mut(eidx) {
                s[1] = true;
            }
        }
    }

    // Reconstruct boundary loops from surviving directed half-edges.
    let mut used = vec![[false; 2]; edges.len()];

    for (start_edge, surv) in surviving.iter().enumerate() {
        for start_fwd in [true, false] {
            let dir_slot = usize::from(!start_fwd);
            if !surv.get(dir_slot).copied().unwrap_or(false)
                || used
                    .get(start_edge)
                    .and_then(|u| u.get(dir_slot))
                    .copied()
                    .unwrap_or(true)
            {
                continue;
            }
            let mut cycle = Vec::new();
            let mut cur_edge = start_edge;
            let mut cur_fwd = start_fwd;
            let mut ok = true;
            let mut guard = 0usize;
            while guard <= edges.len() * 2 + 2 {
                guard += 1;
                let slot = usize::from(!cur_fwd);
                if let Some(u) = used.get_mut(cur_edge).and_then(|arr| arr.get_mut(slot)) {
                    if *u {
                        if cur_edge == start_edge && cur_fwd == start_fwd && !cycle.is_empty() {
                            break;
                        }
                        ok = false;
                        break;
                    }
                    *u = true;
                }
                cycle.push((cur_edge, cur_fwd));

                let Some(ed) = edges.get(cur_edge) else {
                    ok = false;
                    break;
                };
                let target_vid = if cur_fwd { ed.v_end } else { ed.v_start };
                let Some(list) = outgoing.get(target_vid) else {
                    ok = false;
                    break;
                };
                let Some(pos) = list
                    .iter()
                    .position(|he| he.edge_idx == cur_edge && he.forward != cur_fwd)
                else {
                    ok = false;
                    break;
                };

                // Walk backward (CW) around `target_vid` to find the next surviving outgoing half-edge.
                let mut chosen: Option<(usize, bool)> = None;
                for step in 1..=list.len() {
                    let cand_idx = (pos + list.len() - (step % list.len())) % list.len();
                    if let Some(he) = list.get(cand_idx) {
                        let he_slot = usize::from(!he.forward);
                        let is_surv = surviving
                            .get(he.edge_idx)
                            .and_then(|s| s.get(he_slot))
                            .copied()
                            .unwrap_or(false);
                        let is_used = used
                            .get(he.edge_idx)
                            .and_then(|u| u.get(he_slot))
                            .copied()
                            .unwrap_or(true);
                        if is_surv
                            && (!is_used || (he.edge_idx == start_edge && he.forward == start_fwd))
                        {
                            chosen = Some((he.edge_idx, he.forward));
                            break;
                        }
                    }
                }
                let Some((ne, nf)) = chosen else {
                    ok = false;
                    break;
                };
                cur_edge = ne;
                cur_fwd = nf;
                if cur_edge == start_edge && cur_fwd == start_fwd {
                    break;
                }
            }
            if ok && !cycle.is_empty() {
                let (loop_3d, signed_area, segs_2d) = build_loop_from_cycle(&cycle, edges, plane)?;
                if signed_area > AREA_EPS {
                    outer_loops.push((
                        HatchLoop {
                            curve: loop_3d,
                            plane: *plane,
                        },
                        signed_area,
                        segs_2d,
                    ));
                } else if signed_area < -AREA_EPS {
                    hole_loops.push((
                        HatchLoop {
                            curve: loop_3d,
                            plane: *plane,
                        },
                        signed_area.abs(),
                    ));
                }
            }
        }
    }

    // Assign each hole loop to its smallest enclosing outer loop.
    let mut merged: Vec<HatchRegion> = outer_loops
        .iter()
        .map(|(outer, _, _)| HatchRegion {
            outer: outer.clone(),
            holes: Vec::new(),
        })
        .collect();

    for (hole, ha) in hole_loops {
        let probe = find_probe_point_for_loop(&hole.curve, plane)?;
        let mut best: Option<(usize, f64)> = None;
        for (oi, (_, oa, o_segs)) in outer_loops.iter().enumerate() {
            if *oa > ha + AREA_EPS
                && point_in_segs_2d(probe, o_segs, plane)? == Containment::Inside
                && best.is_none_or(|(_, ba)| *oa < ba)
            {
                best = Some((oi, *oa));
            }
        }
        if let Some((oi, _)) = best {
            if let Some(reg) = merged.get_mut(oi) {
                reg.holes.push(hole);
            }
        }
    }

    Ok(merged)
}

/// Unified entry point: dispatches between closed-curve nesting (`Boundary=No`)
/// and exact planar region extraction (`Boundary=Yes`).
pub fn hatch_curves(
    curves: &[ExactCurve3d],
    pick_points: &[[f64; 3]],
    options: &HatchOptions,
    table: &HatchPatternTable,
) -> Result<Vec<HatchObject>, HatchError> {
    if options.boundary {
        hatch_from_boundary_curves(curves, pick_points, options, table)
    } else {
        hatch_from_closed_curves(curves, options, table)
    }
}

/// Inspect exact candidate regions produced by `Boundary=Yes` without requiring
/// pick points yet (useful for interactive region picking).
pub fn extract_boundary_regions(
    curves: &[ExactCurve3d],
) -> Result<(PlaneFrame, Vec<HatchRegion>), HatchError> {
    let table = HatchPatternTable::new_with_defaults();
    let opts = HatchOptions {
        boundary: true,
        all_regions: true,
        combine_regions: false,
        ..HatchOptions::default()
    };
    let hatches = hatch_from_boundary_curves(curves, &[], &opts, &table)?;
    let Some(first) = hatches.first() else {
        return Err(HatchError::NoClosedRegions);
    };
    let plane = first.plane;
    let regions = hatches.into_iter().flat_map(|h| h.regions).collect();
    Ok((plane, regions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arc_green_integral_matches_circle_and_semicircle() {
        let full = ExactArc3d {
            plane: PlaneFrame::WORLD_XY,
            radius: 3.0,
            start_angle: 0.0,
            end_angle: TAU,
        };
        let a_full = arc_green_area_in_plane(&full, &PlaneFrame::WORLD_XY).unwrap();
        assert!((a_full - 9.0 * PI).abs() < 1e-12);

        let semi = ExactArc3d {
            plane: PlaneFrame::from_origin_normal([2.0, -1.0, 0.0], [0.0, 0.0, 1.0]).unwrap(),
            radius: 2.0,
            start_angle: 0.0,
            end_angle: PI,
        };
        let chord = ExactLine3d {
            start: semi.end_point(),
            end: semi.start_point(),
        };
        let poly =
            ExactCurve3d::PolyCurve(vec![ExactSegment3d::Arc(semi), ExactSegment3d::Line(chord)]);
        let a_semi = curve_signed_area_in_plane(&poly, &PlaneFrame::WORLD_XY, 0).unwrap();
        assert!((a_semi - 2.0 * PI).abs() < 1e-12);
    }

    #[test]
    fn winding_point_in_loop_classifies_circle_and_boundary() {
        let circle = ExactCurve3d::circle(PlaneFrame::WORLD_XY, 2.5);
        assert_eq!(
            point_in_loop_2d([0.5, 0.5], &circle, &PlaneFrame::WORLD_XY).unwrap(),
            Containment::Inside
        );
        assert_eq!(
            point_in_loop_2d([2.5, 0.0], &circle, &PlaneFrame::WORLD_XY).unwrap(),
            Containment::OnBoundary
        );
        assert_eq!(
            point_in_loop_2d([3.0, 0.0], &circle, &PlaneFrame::WORLD_XY).unwrap(),
            Containment::Outside
        );
    }

    #[test]
    fn pattern_table_defaults_validate_cleanly() {
        let table = HatchPatternTable::new_with_defaults();
        assert!(table.len() >= 7);
        for entry in table.entries() {
            entry.pattern.validate().unwrap();
        }
    }
}
