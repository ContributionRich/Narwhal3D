//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Native `Curvature` command state machine and exact evaluation planning (#978).
//!
//! Delegates all exact NURBS differential geometry (first & second rational
//! derivatives, osculating circle, principal curvatures `k1`/`k2`, Gaussian `K`,
//! mean `H`) to `narwhal_pure_core::curvature`.

use crate::protocol::{Descriptor, OptionKind, OptionSpec, StepKind, Value};
use crate::text;
use narwhal_pure_core::curvature::{
    curve_curvature_at, curve_curvature_nearest, curve_record_curvature_nearest,
    surface_curvature_at, surface_curvature_nearest, surface_record_curvature_nearest,
    CurvatureCircle, CurvatureError, CurveCurvature, NurbsSurface, SurfaceCurvature,
};
use narwhal_pure_core::nearest::Nurbs;
use std::sync::{Arc, OnceLock};

pub const SELECT_PROMPT: &str = "Select curve or surface for curvature measurement:";
pub const PICK_PROMPT: &str =
    "Select point on curve or surface for curvature. Press Enter when done:";

/// Validated target curve or surface attached to a `Curvature` session.
#[derive(Clone, Debug, PartialEq)]
pub enum CurvatureTarget {
    NurbsCurve {
        order: usize,
        knots: Vec<f64>,
        cvs: Vec<f64>,
        rational: bool,
        closed: bool,
    },
    NurbsSurface {
        surface: NurbsSurface,
        closed_u: bool,
        closed_v: bool,
    },
    CurveRecord {
        bytes: Vec<u8>,
        closed: bool,
    },
    SurfaceRecord {
        bytes: Vec<u8>,
        closed_u: bool,
        closed_v: bool,
    },
}

impl CurvatureTarget {
    /// Construct a validated NURBS curve target.
    pub fn nurbs_curve(
        order: usize,
        knots: Vec<f64>,
        cvs: Vec<f64>,
        rational: bool,
        closed: bool,
    ) -> Result<Self, CurvatureError> {
        if !knots.iter().chain(cvs.iter()).all(|v| v.is_finite()) {
            return Err(CurvatureError::NonFinite);
        }
        Nurbs::new(order, &knots, &cvs, rational).ok_or(CurvatureError::InvalidGeometry)?;
        Ok(Self::NurbsCurve {
            order,
            knots,
            cvs,
            rational,
            closed,
        })
    }

    /// Construct a validated NURBS surface target.
    pub fn nurbs_surface(
        order: [usize; 2],
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        cvs: Vec<f64>,
        rational: bool,
        closed_u: bool,
        closed_v: bool,
    ) -> Result<Self, CurvatureError> {
        let surface = NurbsSurface::new(order, knots_u, knots_v, cvs, rational)
            .ok_or(CurvatureError::InvalidGeometry)?;
        Ok(Self::NurbsSurface {
            surface,
            closed_u,
            closed_v,
        })
    }

    /// Construct a curve target from an encoded openNURBS record.
    pub fn curve_record(bytes: Vec<u8>, closed: bool) -> Self {
        Self::CurveRecord { bytes, closed }
    }

    /// Construct a surface target from an encoded openNURBS record.
    pub fn surface_record(bytes: Vec<u8>, closed_u: bool, closed_v: bool) -> Self {
        Self::SurfaceRecord {
            bytes,
            closed_u,
            closed_v,
        }
    }

    /// Evaluate exact curvature at the closest point to `cursor`.
    pub fn evaluate_nearest(&self, cursor: [f64; 3]) -> Result<CurvatureSample, CurvatureError> {
        match self {
            Self::NurbsCurve {
                order,
                knots,
                cvs,
                rational,
                closed,
            } => {
                let nurbs = Nurbs::new(*order, knots, cvs, *rational)
                    .ok_or(CurvatureError::InvalidGeometry)?;
                let (param, eval) = curve_curvature_nearest(&nurbs, cursor, *closed)?;
                Ok(CurvatureSample::Curve { param, eval })
            }
            Self::NurbsSurface {
                surface,
                closed_u,
                closed_v,
            } => {
                let (u, v, eval) =
                    surface_curvature_nearest(surface, cursor, *closed_u, *closed_v)?;
                Ok(CurvatureSample::Surface { u, v, eval })
            }
            Self::CurveRecord { bytes, closed } => {
                let (param, eval) = curve_record_curvature_nearest(bytes, cursor, *closed)?;
                Ok(CurvatureSample::Curve { param, eval })
            }
            Self::SurfaceRecord {
                bytes,
                closed_u,
                closed_v,
            } => {
                let (u, v, eval) =
                    surface_record_curvature_nearest(bytes, cursor, *closed_u, *closed_v)?;
                Ok(CurvatureSample::Surface { u, v, eval })
            }
        }
    }

    /// Evaluate exact curve curvature at an explicit parameter `t`.
    pub fn evaluate_curve_at(&self, t: f64) -> Result<CurvatureSample, CurvatureError> {
        match self {
            Self::NurbsCurve {
                order,
                knots,
                cvs,
                rational,
                ..
            } => {
                let nurbs = Nurbs::new(*order, knots, cvs, *rational)
                    .ok_or(CurvatureError::InvalidGeometry)?;
                let eval = curve_curvature_at(&nurbs, t)?;
                Ok(CurvatureSample::Curve { param: t, eval })
            }
            _ => Err(CurvatureError::InvalidGeometry),
        }
    }

    /// Evaluate exact surface curvature at explicit `(u, v)` parameters.
    pub fn evaluate_surface_at(&self, u: f64, v: f64) -> Result<CurvatureSample, CurvatureError> {
        match self {
            Self::NurbsSurface { surface, .. } => {
                let eval = surface_curvature_at(surface, u, v)?;
                Ok(CurvatureSample::Surface { u, v, eval })
            }
            _ => Err(CurvatureError::InvalidGeometry),
        }
    }
}

/// Exact curvature sample at a point on a curve or surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CurvatureSample {
    Curve {
        param: f64,
        eval: CurveCurvature,
    },
    Surface {
        u: f64,
        v: f64,
        eval: SurfaceCurvature,
    },
}

impl CurvatureSample {
    pub fn point(&self) -> [f64; 3] {
        match self {
            Self::Curve { eval, .. } => eval.point,
            Self::Surface { eval, .. } => eval.point,
        }
    }

    pub fn circles(&self) -> Vec<CurvatureCircle> {
        match self {
            Self::Curve { eval, .. } => eval.circle().into_iter().collect(),
            Self::Surface { eval, .. } => eval.circles(),
        }
    }

    pub fn report(&self) -> String {
        match self {
            Self::Curve { eval, .. } => format_curve_report(eval),
            Self::Surface { eval, .. } => format_surface_report(eval),
        }
    }
}

/// Planned geometry additions when `MarkCurvature=Yes`.
#[derive(Clone, Debug, PartialEq)]
pub struct MarkCurvaturePlan {
    pub point: [f64; 3],
    pub circles: Vec<CurvatureCircle>,
}

impl MarkCurvaturePlan {
    pub fn from_sample(sample: &CurvatureSample) -> Self {
        Self {
            point: sample.point(),
            circles: sample.circles(),
        }
    }

    /// Encode as `nc_session_effect_points`: `[point, center0, x0, y0, [r0, 0, 0], ...]`.
    pub fn to_effect_points(&self) -> Vec<[f64; 3]> {
        let mut pts = Vec::with_capacity(1 + self.circles.len() * 4);
        pts.push(self.point);
        for c in &self.circles {
            pts.push(c.center);
            pts.push(c.x_axis);
            pts.push(c.y_axis);
            pts.push([c.radius, 0.0, 0.0]);
        }
        pts
    }
}

/// Session state for `Curvature`.
#[derive(Clone, Debug, PartialEq)]
pub struct CurvatureState {
    pub mark_curvature: bool,
    pub selected_name: Option<String>,
    pub target: Option<CurvatureTarget>,
    pub live_cursor: Option<[f64; 3]>,
    pub live_sample: Option<CurvatureSample>,
    pub last_pick: Option<CurvatureSample>,
    pub last_report: Option<String>,
    pub reported_count: usize,
    pub mark_plan: Option<MarkCurvaturePlan>,
    pub completed: bool,
}

impl Default for CurvatureState {
    fn default() -> Self {
        Self::new(false)
    }
}

impl CurvatureState {
    pub fn new(mark_curvature: bool) -> Self {
        Self {
            mark_curvature,
            selected_name: None,
            target: None,
            live_cursor: None,
            live_sample: None,
            last_pick: None,
            last_report: None,
            reported_count: 0,
            mark_plan: None,
            completed: false,
        }
    }

    /// Update live cursor location and, when a target is attached, compute the live curvature circle(s).
    pub fn update_cursor(
        &mut self,
        cursor: [f64; 3],
    ) -> Result<Option<CurvatureSample>, CurvatureError> {
        if !cursor.iter().all(|v| v.is_finite()) {
            return Err(CurvatureError::NonFinite);
        }
        self.live_cursor = Some(cursor);
        self.live_sample = None;
        if let Some(target) = &self.target {
            let sample = target.evaluate_nearest(cursor)?;
            self.live_sample = Some(sample);
            Ok(Some(sample))
        } else {
            Ok(None)
        }
    }

    /// Preview points `[point, center0, x0, y0, [r0, 0, 0], ...]` for the live cursor sample.
    pub fn preview_points(&self) -> Vec<[f64; 3]> {
        let Some(sample) = &self.live_sample else {
            return Vec::new();
        };
        MarkCurvaturePlan::from_sample(sample).to_effect_points()
    }
}

fn clean_zero(v: f64) -> f64 {
    if v.abs() <= 1e-12 {
        0.0
    } else {
        v
    }
}

fn fmt_num(v: f64) -> String {
    text::format_g(clean_zero(v))
}

fn fmt_vec3(v: [f64; 3]) -> String {
    format!("({}, {}, {})", fmt_num(v[0]), fmt_num(v[1]), fmt_num(v[2]))
}

/// Format a curve curvature report (radius and center, or infinite radius when straight).
pub fn format_curve_report(c: &CurveCurvature) -> String {
    match c.center {
        Some(center) if c.radius.is_finite() => {
            format!(
                "Radius = {}    Center = {}",
                fmt_num(c.radius),
                fmt_vec3(center)
            )
        }
        _ => "Radius = infinite".into(),
    }
}

/// Format a surface curvature report (point, normal, k1, k2, Gaussian K, Mean H).
pub fn format_surface_report(s: &SurfaceCurvature) -> String {
    format!(
        "Point = {}    Normal = {}    k1 = {}    k2 = {}    Gaussian = {}    Mean = {}",
        fmt_vec3(s.point),
        fmt_vec3(s.normal),
        fmt_num(s.k1),
        fmt_num(s.k2),
        fmt_num(s.gaussian),
        fmt_num(s.mean),
    )
}

/// Canonical `Curvature` descriptor.
pub fn descriptor(mark_curvature_default: bool) -> Arc<Descriptor> {
    if !mark_curvature_default {
        static CURVATURE_DEFAULT: OnceLock<Arc<Descriptor>> = OnceLock::new();
        CURVATURE_DEFAULT
            .get_or_init(|| build_descriptor(false))
            .clone()
    } else {
        static CURVATURE_MARK: OnceLock<Arc<Descriptor>> = OnceLock::new();
        CURVATURE_MARK
            .get_or_init(|| build_descriptor(true))
            .clone()
    }
}

fn build_descriptor(mark_curvature_default: bool) -> Arc<Descriptor> {
    Arc::new(Descriptor {
        name: "Curvature".into(),
        steps: vec![
            (SELECT_PROMPT.into(), StepKind::Objects),
            (PICK_PROMPT.into(), StepKind::Point),
        ],
        variable_points: false,
        options: vec![OptionSpec {
            name: "MarkCurvature".into(),
            kind: OptionKind::Toggle,
            default: Some(Value::Bool(mark_curvature_default)),
        }],
        preselect_names: 1,
        cancel_on_empty_set: true,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: vec![vec![0], vec![0]],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_cursor_clears_stale_sample_when_evaluation_fails() {
        let mut st = CurvatureState::new(false);
        let s2 = 0.5_f64.sqrt();
        let knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
        let mut cvs = Vec::with_capacity(9 * 4);
        let raw = [
            (4.0, 0.0, 0.0, 1.0),
            (4.0, 4.0, 0.0, s2),
            (0.0, 4.0, 0.0, 1.0),
            (-4.0, 4.0, 0.0, s2),
            (-4.0, 0.0, 0.0, 1.0),
            (-4.0, -4.0, 0.0, s2),
            (0.0, -4.0, 0.0, 1.0),
            (4.0, -4.0, 0.0, s2),
            (4.0, 0.0, 0.0, 1.0),
        ];
        for (x, y, z, w) in raw {
            cvs.extend_from_slice(&[x * w, y * w, z * w, w]);
        }
        st.target = Some(CurvatureTarget::nurbs_curve(3, knots.to_vec(), cvs, true, true).unwrap());
        assert!(st.update_cursor([4.0, 0.0, 0.0]).unwrap().is_some());
        assert!(!st.preview_points().is_empty());

        // Malformed curve record fails live evaluation and must clear the stale preview.
        st.target = Some(CurvatureTarget::curve_record(vec![0, 1, 2], false));
        assert!(st.update_cursor([1.0, 0.0, 0.0]).is_err());
        assert!(st.live_sample.is_none());
        assert!(st.preview_points().is_empty());
    }
}
