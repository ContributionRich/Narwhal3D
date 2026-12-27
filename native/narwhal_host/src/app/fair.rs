//! SPDX-License-Identifier: GPL-3.0-or-later
//! Fair (#1434): evens out the curvature of curves within a typed tolerance
//! (`narwhal_pure_core::fair_crv`), as ONE Undo step. Degree and knots stay, and so do the
//! ends as far as `PreserveEnds` says.
//!
//! OURS: the options on the command line, Tangency as the default, and the wording.
use super::*;
use crate::app::curves1::approx_deviation;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::fair_crv::{fair, Refusal};

const ENDS: [&str; 3] = ["Position", "Tangency", "Curvature"];

/// What is asked for after the curves.
pub(super) struct Session {
    /// The model tolerance until another one is typed.
    tolerance: Option<f64>,
    ends: usize,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            tolerance: None,
            ends: 1,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        vec![format!("PreserveEnds={}", ENDS[self.ends])]
    }

    pub(super) fn set(&mut self, value: Option<String>) -> Result<(), String> {
        self.ends = match value {
            None => (self.ends + 1) % ENDS.len(),
            Some(v) => ENDS
                .iter()
                .position(|e| e.eq_ignore_ascii_case(&v))
                .ok_or("PreserveEnds: answer Position, Tangency or Curvature")?,
        };
        Ok(())
    }
}

fn why(r: Refusal) -> &'static str {
    match r {
        Refusal::Invalid => "has invalid data",
        Refusal::Degree => "has degree 1, so no curvature to even out",
        Refusal::Weights => "has weights; Fair needs a curve without them",
        Refusal::Unclamped => "is neither periodic nor clamped at its ends",
        Refusal::Kink => "may have a kink at a knot of full multiplicity; split it there first",
        Refusal::TooFew => "has too few control points to keep its ends like this",
        Refusal::Stops => "has a place without a direction, so without a curvature",
    }
}

impl App {
    fn fair_tolerance(&self) -> f64 {
        let typed = self.crv_tool.as_ref().and_then(|r| r.fair.tolerance);
        typed.unwrap_or_else(|| self.model_tolerance())
    }

    pub(super) fn fair_prompt(&self) -> String {
        format!(
            "Farthest the curves may move <{}>:",
            py_format_g(self.fair_tolerance())
        )
    }

    /// The curves are chosen: the tolerance is next.
    pub(super) fn fair_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        for id in &ids {
            if !matches!(self.geometry_of(*id), Some(Geometry::Curve(_))) {
                let name = self.label_of(*id);
                self.scene.selected.clear();
                return self.curve_tool_say(format!("Fair: '{name}' is not a curve"), false);
            }
        }
        let r = self.crv_tool.as_mut().expect("running");
        r.first = ids.first().copied();
        r.set = ids;
        self.ask_curve_tool();
        quiet()
    }

    /// The typed tolerance; Enter alone takes the one shown.
    pub(super) fn fair_input(&mut self, text: &str) -> Changed {
        if !text.is_empty() {
            match text.parse::<f64>() {
                Ok(v) if v.is_finite() && v > 0.0 => {
                    self.crv_tool.as_mut().expect("running").fair.tolerance = Some(v);
                }
                _ => {
                    let e = format!("Fair: type a distance above 0, not \"{text}\"");
                    return self.curve_tool_say(e, false);
                }
            }
        }
        let tolerance = self.fair_tolerance();
        let r = self.crv_tool.as_ref().expect("running");
        let (ids, held) = (r.set.clone(), r.fair.ends + 1);
        let mut new: Vec<(hd::Id, NurbsCurve)> = Vec::new();
        let (mut moved, mut left) = (0.0f64, 0.0f64);
        for id in &ids {
            let Some(Geometry::Curve(c)) = self.geometry_of(*id) else {
                return self.curve_tool_end("Fair: a curve is gone".into(), false);
            };
            match fair(c.order, &c.knots, &c.cvs, tolerance, held) {
                Ok(None) => {}
                Ok(Some(f)) => {
                    moved = moved.max(f.moved);
                    left = left.max(f.left);
                    new.push((*id, NurbsCurve { cvs: f.cvs, ..c }));
                }
                Err(e) => {
                    let e = format!("Fair: '{}' {}; nothing changed", self.label_of(*id), why(e));
                    return self.curve_tool_say(e, false);
                }
            }
        }
        if new.is_empty() {
            return self.curve_tool_end("Fair: already fair; nothing changed".into(), false);
        }
        let names: Vec<String> = new
            .iter()
            .filter_map(|(id, _)| self.display_name(*id))
            .collect();
        // The caller rebuilds the scene for a changed document, which clears the selection.
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        let done = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                if let Some((_, c)) = new.iter().find(|(n, _)| n.0 == *id) {
                    *g = Geometry::Curve(c.clone());
                }
                Ok(())
            });
        if let Err(e) = done {
            return self.curve_tool_end(format!("Fair: {e}"), false);
        }
        let which = match (new.len(), ids.len()) {
            (1, 1) => "the curve".to_string(),
            (n, all) => format!("{n} of {all} curves"),
        };
        let said = format!(
            "Fair: {which} faired, {}; the change of curvature is down to {:.1}%",
            approx_deviation(moved),
            100.0 * left
        );
        self.curve_tool_end(said, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn put(a: &mut App, g: Geometry) -> hd::Id {
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn curve(a: &App, id: hd::Id) -> NurbsCurve {
        match a.geometry_of(id) {
            Some(Geometry::Curve(c)) => c,
            g => panic!("{g:?}"),
        }
    }

    fn select(a: &mut App, ids: &[hd::Id]) {
        let at = |id: &hd::Id| a.scene.doc.objects.iter().position(|o| o.id == id.0);
        a.scene.selected = ids.iter().map(|id| at(id).unwrap() as u32).collect();
    }

    /// A flat arch of degree 3 with one control point off by 0.01.
    fn dented(a: &mut App) -> hd::Id {
        let xs = [0., 1., 3., 6., 9., 12., 15., 18., 20., 21.];
        let mut cvs: Vec<f64> = xs
            .iter()
            .flat_map(|x| [*x, 0.004 * x * (21.0 - x), 0.0, 1.0])
            .collect();
        cvs[17] += 0.01;
        put(
            a,
            Geometry::Curve(NurbsCurve {
                order: 4,
                knots: vec![0., 0., 0., 1., 2., 3., 4., 5., 6., 7., 7., 7.],
                cvs,
                rational: false,
            }),
        )
    }

    /// The change of curvature along a plane curve, squared, from differences of points.
    fn unevenness(c: &NurbsCurve) -> f64 {
        let n = nurbs(c).unwrap();
        let p: Vec<P3> = (0..=700).map(|i| n.point(f64::from(i) / 100.0)).collect();
        let bend: Vec<f64> = p
            .windows(3)
            .map(|w| {
                let (a, b) = (sub(w[1], w[0]), sub(w[2], w[1]));
                let area = a[0] * b[1] - a[1] * b[0];
                2.0 * area / (dist(w[0], w[1]) * dist(w[1], w[2]) * dist(w[0], w[2]))
            })
            .collect();
        bend.windows(2)
            .zip(p.windows(2).skip(1))
            .map(|(k, p)| (k[1] - k[0]) * (k[1] - k[0]) / dist(p[0], p[1]))
            .sum()
    }

    /// Acceptance 1: a control point off by 0.01, tolerance 0.02. The curve stays within the
    /// tolerance, its curvature changes less, degree and knots stay. One Undo step.
    #[test]
    fn fair_takes_a_dent_out_within_the_tolerance_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let (c, d) = (dented(&mut a), dented(&mut a));
        typed(&mut a, "Line\n0,5,0\n9,7,0\n");
        let line = hd::Id(a.scene.doc.objects.last().unwrap().id);
        let straight = curve(&a, line);
        // The degree of a line is 1; raised it is a straight cubic.
        let cubic = put(
            &mut a,
            Geometry::Curve(NurbsCurve {
                order: 4,
                knots: vec![0., 0., 0., 1., 1., 1.],
                cvs: vec![
                    0., 5., 0., 1., 1., 5., 0., 1., 5., 5., 0., 1., 9., 5., 0., 1.,
                ],
                rational: false,
            }),
        );
        let before = curve(&a, c);
        select(&mut a, &[c, d, cubic]);
        let n = undos(&a);
        typed(&mut a, "Fair\n");
        assert_eq!(
            a.prompt(),
            "Farthest the curves may move <0.01> ( PreserveEnds=Tangency ):"
        );
        typed(&mut a, "0.02\n");
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        let after = curve(&a, c);
        assert_eq!((after.order, &after.knots), (4, &before.knots));
        let (p, q) = (nurbs(&before).unwrap(), nurbs(&after).unwrap());
        let far = (0..=700)
            .map(|i| f64::from(i) / 100.0)
            .map(|t| dist(p.point(t), q.point(t)))
            .fold(0.0, f64::max);
        assert!(far > 1e-4 && far <= 0.02, "{far}: {}", said(&a));
        assert!(unevenness(&after) < 0.8 * unevenness(&before));
        assert_eq!(curve(&a, d), after);
        assert!(said(&a).contains("Fair: 2 of 3 curves faired, approximate: largest deviation 0.0"));
        assert_eq!((a.scene.selected.len(), undos(&a)), (3, n + 1));
        typed(&mut a, "Undo\n");
        assert_eq!((curve(&a, c), curve(&a, d)), (before.clone(), before));
        assert_eq!(curve(&a, line), straight);
    }

    /// Acceptance 2: what PreserveEnds keeps, at both ends.
    #[test]
    fn fair_keeps_the_ends_as_told() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        for (option, held) in [("Position", 1), ("Tangency", 2), ("Curvature", 3)] {
            let mut a = app();
            let c = dented(&mut a);
            let before = curve(&a, c);
            select(&mut a, &[c]);
            typed(&mut a, &format!("Fair\nPreserveEnds={option}\n0.02\n"));
            let after = curve(&a, c);
            let (p, q) = (&before.cvs, &after.cvs);
            // The control points that make the end points, tangents and curvatures.
            assert_eq!(p[..4 * held], q[..4 * held], "{option}");
            assert_eq!(p[40 - 4 * held..], q[40 - 4 * held..], "{option}");
            assert_ne!(p[4 * held..4 * held + 4], q[4 * held..4 * held + 4]);
            assert!(said(&a).contains("Fair: the curve faired, approximate: largest deviation 0.0"));
        }
    }

    /// Acceptance 3: a straight curve stays. Enter takes the tolerance shown.
    #[test]
    fn fair_leaves_a_straight_curve() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = put(
            &mut a,
            Geometry::Curve(NurbsCurve {
                order: 4,
                knots: vec![0., 0., 0., 1., 2., 2., 2.],
                cvs: [0., 1., 5., 6., 9.]
                    .iter()
                    .flat_map(|x| [*x, 2.0 * x, 1.0, 1.0])
                    .collect(),
                rational: false,
            }),
        );
        let (before, n) = (curve(&a, id), undos(&a));
        a.scene.selected.clear();
        typed(&mut a, "Fair\n");
        assert_eq!(a.prompt(), "Select curves to fair:");
        typed(
            &mut a,
            &format!("{}\nPreserveEnds=Position\n\n", id.to_uuid_string()),
        );
        assert!(said(&a).ends_with("Fair: already fair; nothing changed"));
        assert_eq!((curve(&a, id), undos(&a)), (before, n));
        // The shown tolerance is the one that is used.
        let c = dented(&mut a);
        let before = curve(&a, c);
        select(&mut a, &[c]);
        typed(&mut a, "Fair\n\n");
        let far = |a: &App| {
            let (p, q) = (&before.cvs, curve(a, c).cvs);
            p.chunks(4)
                .zip(q.chunks(4))
                .map(|(p, q)| dist([p[0], p[1], p[2]], [q[0], q[1], q[2]]))
                .fold(0.0, f64::max)
        };
        let shown = far(&a);
        assert!(shown > 0.0099 && shown <= 0.01, "{shown}: {}", said(&a));
        // A typed one is used in its place.
        typed(&mut a, "Undo\n");
        select(&mut a, &[c]);
        typed(&mut a, "Fair\n0.002\n");
        let typed = far(&a);
        assert!(typed > 0.0019 && typed <= 0.002, "{typed}: {}", said(&a));
    }

    #[test]
    fn fair_refuses_by_name() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = dented(&mut a);
        typed(&mut a, "Circle\n0,0,0\n5\n");
        let circle = hd::Id(a.scene.doc.objects.last().unwrap().id);
        typed(&mut a, "Line\n0,5,0\n9,7,0\n");
        let line = hd::Id(a.scene.doc.objects.last().unwrap().id);
        typed(&mut a, "Point\n1,2,0\n");
        let point = hd::Id(a.scene.doc.objects.last().unwrap().id);
        let (before, n) = (curve(&a, c), undos(&a));
        for (id, why) in [
            (
                circle,
                "has weights; Fair needs a curve without them; nothing changed",
            ),
            (
                line,
                "has degree 1, so no curvature to even out; nothing changed",
            ),
        ] {
            select(&mut a, &[c, id]);
            typed(&mut a, "Fair\n0.02\n");
            assert!(said(&a).ends_with(why), "{}", said(&a));
            assert!(a.crv_tool.is_some());
            a.key(crate::app::Key::Esc, 0, "");
        }
        select(&mut a, &[c, point]);
        typed(&mut a, "Fair\n");
        assert!(said(&a).ends_with("is not a curve"));
        assert_eq!(a.prompt(), "Select curves to fair:");
        a.key(crate::app::Key::Esc, 0, "");
        select(&mut a, &[c]);
        typed(&mut a, "Fair\n");
        for bad in ["0", "-1", "nan", "inf", "much"] {
            typed(&mut a, &format!("{bad}\n"));
            assert!(said(&a).ends_with(&format!("a distance above 0, not \"{bad}\"")));
        }
        typed(&mut a, "PreserveEnds=Nothing\n");
        assert!(said(&a).ends_with("PreserveEnds: answer Position, Tangency or Curvature"));
        // The option alone goes on to the next one; a click changes nothing.
        typed(&mut a, "PreserveEnds\n");
        assert!(a.prompt().ends_with("( PreserveEnds=Curvature ):"));
        a.scene.selected.clear();
        let cam = *a.scene.camera();
        let (x, y) = crate::snap::project(&cam, [5.0, 0.0, 0.0]).unwrap();
        assert!(a.pick_object(x, y).is_some(), "the click must hit");
        a.click(x, y);
        assert!(a.scene.selected.is_empty());
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        assert_eq!((curve(&a, c), undos(&a)), (before, n));
    }
}
