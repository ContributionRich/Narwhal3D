// SPDX-License-Identifier: GPL-3.0-or-later
//! GCon (#1485): the continuity between two curve ends. A child module of `curves1`,
//! sharing its running-tool state. Each curve is picked near the end to compare (a click
//! picks the curve and its end nearer the cursor on screen; a typed name is followed by a
//! point, the end nearer to it counting). The ends are evaluated on the exact NURBS --
//! position, first and second derivatives at the end parameter -- never on a polyline.
//! Nothing in the document changes and no Undo record is made.
//!
//! OURS (intended, reported): the report wording; tangency is the angle between the
//! directions in which the curves LEAVE the joint, opposite directions being tangent;
//! curvature is compared as the curvature vector (1 / radius towards the centre), equal
//! within `CURVATURE_TOLERANCE` relative to the larger, plus an absolute 1e-9; ends that
//! are apart more than the document's absolute tolerance are "not continuous". G3 and G4
//! are not implemented yet and say so.
use crate::app::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g as shown;
use narwhal_pure_core::nearest::Nurbs;

/// OURS: relative curvature agreement for G2.
pub(super) const CURVATURE_TOLERANCE: f64 = 1e-6;

/// GCon's picks so far.
#[derive(Clone, Debug, Default)]
pub(super) struct Session {
    /// A curve named but its end not yet given (typed input).
    pub(super) chosen: Option<hd::Id>,
    /// (curve, at its end?) per pick.
    pub(super) picks: Vec<(hd::Id, bool)>,
}

impl Session {
    pub(super) fn prompt(&self) -> &'static str {
        match (self.chosen, self.picks.len()) {
            (Some(_), _) => "Point near the end to compare:",
            (None, 0) => "Select first curve near end:",
            _ => "Select second curve near end:",
        }
    }
}

/// One curve end: its point, the unit direction leaving the joint, and the curvature
/// vector (zero for a straight end).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct End {
    pub point: P3,
    pub out: P3,
    pub curvature: P3,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// The end of `c` (its start when `at_end` is false), from the exact NURBS.
pub(super) fn end_of(c: &NurbsCurve, at_end: bool) -> Option<End> {
    let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
    let (t0, t1) = n.domain();
    let [p, d1, d2] = n.derivatives(if at_end { t1 } else { t0 });
    let l = len(d1);
    if !(l.is_finite() && l > 1e-300) || p.iter().chain(&d2).any(|v| !v.is_finite()) {
        return None;
    }
    let s = if at_end { -1.0 } else { 1.0 };
    Some(End {
        point: p,
        out: d1.map(|v| s * v / l),
        curvature: super::super::curv_graph::curvature(d1, d2),
    })
}

/// The comparison of two ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Continuity {
    pub distance: f64,
    /// Degrees between the first's incoming and the second's outgoing direction.
    pub tangent: f64,
    /// Radii of curvature (infinite when straight).
    pub radius: [f64; 2],
    /// Length of the difference of the curvature vectors.
    pub curvature: f64,
    /// 0, 1 or 2; `None`: the ends do not meet.
    pub level: Option<u8>,
}

pub(super) fn compare(a: End, b: End, tolerance: f64, angle_degrees: f64) -> Continuity {
    let distance = len(sub(a.point, b.point));
    let cos = -dot(a.out, b.out);
    let tangent = cos.clamp(-1.0, 1.0).acos().to_degrees();
    let radius = [a.curvature, b.curvature].map(|k| {
        let m = len(k);
        if m <= 1e-300 {
            f64::INFINITY
        } else {
            1.0 / m
        }
    });
    let curvature = len(sub(a.curvature, b.curvature));
    let larger = len(a.curvature).max(len(b.curvature));
    let level = if distance > tolerance {
        None
    } else if tangent > angle_degrees {
        Some(0)
    } else if curvature > CURVATURE_TOLERANCE * larger + 1e-9 {
        Some(1)
    } else {
        Some(2)
    };
    Continuity {
        distance,
        tangent,
        radius,
        curvature,
        level,
    }
}

fn radius_text(r: f64) -> String {
    if r.is_finite() {
        shown(r)
    } else {
        "infinite".into()
    }
}

pub(super) fn report(c: &Continuity) -> String {
    let verdict = match c.level {
        None => "the curve ends do not meet: not continuous".to_string(),
        Some(n) => format!("curves are G{n} (G3 and G4 are not implemented yet)"),
    };
    format!(
        "GCon: end distance = {}; tangent difference = {} degrees; radius of curvature = {} \
         and {}; curvature difference = {}; {verdict}",
        shown(c.distance),
        shown(c.tangent),
        radius_text(c.radius[0]),
        radius_text(c.radius[1]),
        shown(c.curvature),
    )
}

impl App {
    fn gcon_session(&mut self) -> &mut Session {
        &mut self.crv_tool.as_mut().expect("running").gcon
    }

    fn gcon_say(&mut self, why: &str) -> Changed {
        self.curve_tool_say(format!("GCon: {why}"), false)
    }

    fn gcon_curve(&self, id: hd::Id) -> Option<NurbsCurve> {
        let o = self.scene.doc.objects.iter().find(|o| o.id == id.0)?;
        match &o.geometry {
            Geometry::Curve(c) => Some(c.clone()),
            _ => None,
        }
    }

    /// GCon: curve `id` chosen by name; its end comes next as a point.
    pub(super) fn gcon_object(&mut self, ids: &[hd::Id]) -> Changed {
        let [id] = ids else {
            return self.gcon_say("select one curve at a time");
        };
        if self.gcon_curve(*id).is_none() {
            return self.gcon_say("that is not a curve");
        }
        self.scene.selected.clear();
        self.gcon_session().chosen = Some(*id);
        self.ask_curve_tool();
        super::quiet()
    }

    /// The end of `id` that `away` (a distance to the pick) finds nearer.
    fn gcon_end(&mut self, id: hd::Id, away: impl Fn(P3) -> f64) -> Changed {
        let Some(c) = self.gcon_curve(id) else {
            return self.gcon_say("that is not a curve");
        };
        let (Some(s), Some(e)) = (end_of(&c, false), end_of(&c, true)) else {
            return self.gcon_say("that curve cannot be evaluated at its ends");
        };
        let at_end = away(e.point) < away(s.point);
        let g = self.gcon_session();
        g.chosen = None;
        g.picks.push((id, at_end));
        if g.picks.len() < 2 {
            self.ask_curve_tool();
            return super::quiet();
        }
        let picks = g.picks.clone();
        let ends: Vec<End> = picks
            .iter()
            .filter_map(|(id, at)| end_of(&self.gcon_curve(*id)?, *at))
            .collect();
        let [a, b] = ends[..] else {
            return self.curve_tool_end("GCon: the curves are gone".into(), false);
        };
        if picks[0] == picks[1] {
            return self.curve_tool_end("GCon: the same end was picked twice".into(), false);
        }
        let angle = self
            .history
            .authority
            .as_ref()
            .map_or(1.0, |a| a.doc.angle_tolerance_degrees());
        let c = compare(a, b, self.model_tolerance(), angle);
        self.curve_tool_end(report(&c), false)
    }

    pub(super) fn gcon_click(&mut self, x: f64, y: f64) -> Changed {
        let chosen = self.crv_tool.as_ref().and_then(|r| r.gcon.chosen);
        let picked = || {
            let k = self.pick_object(x, y)?;
            Some(hd::Id(self.scene.doc.objects[k as usize].id))
        };
        let (Some(id), Some(cam)) = (chosen.or_else(picked), self.view_camera(x, y).copied())
        else {
            return Changed::default();
        };
        self.gcon_end(id, |p| {
            crate::snap::project(&cam, p).map_or(f64::INFINITY, |(px, py)| (px - x).hypot(py - y))
        })
    }

    pub(super) fn gcon_point(&mut self, q: P3) -> Changed {
        let Some(id) = self.crv_tool.as_ref().and_then(|r| r.gcon.chosen) else {
            return super::quiet();
        };
        self.gcon_end(id, |p| len(sub(p, q)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn ids(a: &App) -> Vec<String> {
        a.scene.doc.objects.iter().map(|o| o.id_string()).collect()
    }

    /// GCon on curves 0 and 1, picked near `p` and `q`.
    fn gcon(a: &mut App, p: &str, q: &str) -> String {
        let (n, objects) = (undos(a), a.scene.doc.objects.clone());
        let i = ids(a);
        a.scene.selected.clear();
        typed(a, "GCon\n");
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Select first curve near end:"
        );
        typed(a, &format!("{}\n", i[0]));
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Point near the end to compare:"
        );
        typed(a, &format!("{p}\n"));
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Select second curve near end:"
        );
        typed(a, &format!("{}\n{q}\n", i[1]));
        assert!(a.crv_tool.is_none(), "GCon ends after the second end");
        assert_eq!(undos(a), n, "GCon makes no Undo record");
        assert_eq!(a.scene.doc.objects, objects, "GCon changes nothing");
        last(a)
    }

    #[test]
    fn gcon_collinear_lines_are_g2() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n4,0,0\n9,0,0\n");
        let r = gcon(&mut a, "3.9,0,0", "4.1,0,0");
        assert_eq!(
            r,
            "GCon: end distance = 0; tangent difference = 0 degrees; radius of curvature = \
             infinite and infinite; curvature difference = 0; curves are G2 (G3 and G4 are \
             not implemented yet)"
        );
    }

    #[test]
    fn gcon_square_corner_is_g0_at_90_degrees() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n4,0,0\n4,3,0\n");
        let r = gcon(&mut a, "4,0,0", "4,0.1,0");
        assert!(r.contains("tangent difference = 90 degrees"), "{r}");
        assert!(
            r.ends_with("curves are G0 (G3 and G4 are not implemented yet)"),
            "{r}"
        );
    }

    #[test]
    fn gcon_apart_is_not_continuous() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n4.5,0,0\n9,0,0\n");
        let r = gcon(&mut a, "4,0,0", "4.5,0,0");
        assert!(r.starts_with("GCon: end distance = 0.5;"), "{r}");
        assert!(
            r.ends_with("the curve ends do not meet: not continuous"),
            "{r}"
        );
    }

    /// The picked end counts: the far end of the second line is 9 away.
    #[test]
    fn gcon_uses_the_end_nearer_the_pick() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n4,0,0\n9,0,0\n");
        let r = gcon(&mut a, "0.1,0,0", "8,0,0");
        assert!(r.starts_with("GCon: end distance = 9;"), "{r}");
    }

    /// A line then a tangent arc of radius 2 (exact NURBS ends, no polyline).
    #[test]
    fn gcon_line_into_tangent_arc_is_g1() {
        let line = NurbsCurve {
            order: 2,
            knots: vec![0., 1.],
            cvs: vec![-4., 0., 0., 1., 0., 0., 0., 1.],
            rational: false,
        };
        // Quarter circle centre (0,2) from (0,0) to (2,2), rational quadratic.
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let arc = NurbsCurve {
            order: 3,
            knots: vec![0., 0., 1., 1.],
            cvs: vec![0., 0., 0., 1., 2. * w, 0., 0., w, 2., 2., 0., 1.],
            rational: true,
        };
        let a = end_of(&line, true).unwrap();
        let b = end_of(&arc, false).unwrap();
        let c = compare(a, b, 0.001, 1.0);
        assert!(c.distance < 1e-15 && c.tangent < 1e-9, "{c:?}");
        assert!(c.radius[0].is_infinite());
        assert!((c.radius[1] - 2.0).abs() < 1e-12, "{c:?}");
        assert_eq!(c.level, Some(1));
        // Two such arcs meeting tangentially (the second mirrored) are G2.
        let mirrored = NurbsCurve {
            cvs: vec![0., 0., 0., 1., -2. * w, 0., 0., w, -2., 2., 0., 1.],
            ..arc.clone()
        };
        let m = end_of(&mirrored, false).unwrap();
        let d = compare(b, m, 0.001, 1.0);
        assert!((d.tangent - 0.0).abs() < 1e-9, "{d:?}");
        assert_eq!(d.level, Some(2), "{d:?}");
        // Bending the other way at the same radius is only G1.
        let opposite = NurbsCurve {
            cvs: vec![0., 0., 0., 1., -2. * w, 0., 0., w, -2., -2., 0., 1.],
            ..arc
        };
        let o = end_of(&opposite, false).unwrap();
        assert_eq!(compare(b, o, 0.001, 1.0).level, Some(1));
    }

    #[test]
    fn gcon_refuses_a_surface() {
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
        let i = ids(&a);
        a.scene.selected.clear();
        typed(&mut a, &format!("GCon\n{}\n", i[0]));
        assert_eq!(last(&a), "GCon: that is not a curve");
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Select first curve near end:"
        );
    }
}
