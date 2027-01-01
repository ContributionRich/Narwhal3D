// SPDX-License-Identifier: GPL-3.0-or-later
//! `SubCrv` of Radius and Diameter (#62): only a part of one curve is measured. The
//! prompts are those of the other measuring commands (Angle, Length, Intersect): the
//! curve, then the start and the end of the part. The part is cut exactly
//! (`narwhal_pure_core::subcrv::extract`) and only read: the curve stays as it is and
//! nothing is added. OURS: on a closed curve the part runs in the curve's own direction
//! from the start to the end, as for ExtractSubCrv, so it can cross the seam.

use super::*;

#[derive(Default)]
pub(super) struct Session {
    /// The picker runs: it asks for the curve, its start or its end.
    asking: bool,
    curve: Option<hd::Id>,
    from: Option<f64>,
    /// The part that is measured, and the curve it belongs to.
    chosen: Option<(hd::Id, NurbsCurve)>,
}

impl Session {
    /// `SubCrv`: the picker starts at the curve. A part chosen before is replaced by the
    /// next one.
    pub(super) fn start(&mut self) {
        self.asking = true;
    }

    pub(super) fn wants_curve(&self) -> bool {
        self.asking && self.curve.is_none()
    }

    pub(super) fn wants_point(&self) -> bool {
        self.asking && self.curve.is_some()
    }

    pub(super) fn asking(&self) -> bool {
        self.asking
    }

    pub(super) fn chosen(&self) -> Option<&(hd::Id, NurbsCurve)> {
        self.chosen.as_ref()
    }

    pub(super) fn prompt(&self) -> &'static str {
        match (self.curve, self.from) {
            (None, _) => "Select curve to temporarily shorten:",
            (_, None) => "Start of curve:",
            _ => "End of curve:",
        }
    }
}

impl App {
    /// The curve whose part is measured: exactly one.
    pub(super) fn radius_part_curve(&mut self, ids: &[hd::Id]) -> Changed {
        let cmd = self.crv_tool.as_ref().expect("running").kind.name();
        let &[id] = ids else {
            return self.curve_tool_say(format!("{cmd}: select one curve for SubCrv"), false);
        };
        if self.whole_curve(id).is_err() {
            let name = self.label_of(id);
            return self.curve_tool_say(
                format!("{cmd}: SubCrv needs a curve, and {name} is not one"),
                false,
            );
        }
        self.crv_tool.as_mut().expect("running").part.curve = Some(id);
        self.ask_curve_tool();
        quiet()
    }

    /// The start, then the end of the part: the nearest points of the curve.
    pub(super) fn radius_part_point(&mut self, q: P3) -> Changed {
        use narwhal_pure_core::subcrv::{extract, SubCrvError};
        let r = self.crv_tool.as_ref().expect("running");
        let (cmd, id, from) = (r.kind.name(), r.part.curve.expect("chosen"), r.part.from);
        let (name, c) = match self.whole_curve(id) {
            Ok(v) => v,
            Err(e) => return self.curve_tool_end(e, false),
        };
        let closed = is_closed(&c);
        let n = nurbs(&c).expect("checked");
        let t = narwhal_pure_core::nearest::search(&n, q, closed).t;
        let Some(from) = from else {
            self.crv_tool.as_mut().expect("running").part.from = Some(t);
            self.ask_curve_tool();
            return quiet();
        };
        match extract(c.order, c.rational, &c.knots, &c.cvs, closed, from, t) {
            Ok((knots, cvs)) => {
                let part = NurbsCurve { knots, cvs, ..c };
                self.crv_tool.as_mut().expect("running").part = Session {
                    chosen: Some((id, part)),
                    ..Session::default()
                };
                self.curve_tool_say(
                    format!("{cmd}: only the chosen part of {name} is measured"),
                    false,
                )
            }
            Err(SubCrvError::Coincident) => self.curve_tool_say(
                format!("{cmd}: the start and the end of the part are the same point"),
                false,
            ),
            Err(_) => self.curve_tool_end(format!("{cmd}: {name} could not be cut"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    const CURVE: &str = "Select curve to temporarily shorten:";
    const START: &str = "Start of curve:";
    const END: &str = "End of curve:";

    /// Everything the command line said since `from` (an index of the transcript).
    fn since(a: &App, from: usize) -> String {
        a.hud.cmd.transcript()[from..].join("\n")
    }

    fn line(a: &App) -> usize {
        a.hud.cmd.transcript().len()
    }

    fn put(a: &mut App, g: Geometry) -> hd::Id {
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    /// y = x^2 for x from -1 to 1. Its radius of curvature at x is (1 + 4 x^2)^1.5 / 2.
    fn parabola() -> Geometry {
        Geometry::Curve(NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![-1.0, 1.0, 0.0, 1.0, 0.0, -1.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0],
            rational: false,
        })
    }

    /// A closed exact ellipse, x = 4 cos, y = 2 sin, that starts at (4, 0): the radius of
    /// curvature is 1 at its ends on the x axis and 8 at those on the y axis.
    fn ellipse() -> Geometry {
        let mut c = crate::geom::circle([0.0; 3], 4.0, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        for p in c.cvs.chunks_exact_mut(4) {
            p[1] *= 0.5;
        }
        Geometry::Curve(c)
    }

    fn undos(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    #[test]
    fn only_the_chosen_part_is_measured() {
        let mut a = app();
        // A circle beside it, nearer to the vertex than the part is.
        put(
            &mut a,
            Geometry::Curve(crate::geom::circle(
                [0.0, 0.3, 0.0],
                0.3,
                [0.0, -1.0, 0.0],
                [1.0, 0.0, 0.0],
            )),
        );
        let id = put(&mut a, parabola());
        let name = a.label_of(id);
        let (objects, before) = (a.scene.doc.objects.len(), undos(&a));
        typed(&mut a, "Radius\nSubCrv\n");
        assert_eq!(a.prompts_seen.last().unwrap(), CURVE);
        typed(&mut a, &format!("{name}\n"));
        assert_eq!(a.prompts_seen.last().unwrap(), START);
        // Beside the curve: the nearest points count, here those at x = 0.5 and x = 1.
        let d = 0.1 / 2f64.sqrt();
        typed(&mut a, &format!("{},{},0\n", 0.5 + d, 0.25 - d));
        assert_eq!(a.prompts_seen.last().unwrap(), END);
        typed(&mut a, "1,1,0\n");
        assert!(
            a.prompts_seen
                .last()
                .unwrap()
                .starts_with("Select point on curve for radius measurement."),
            "{:?}",
            a.prompts_seen.last()
        );
        let at = line(&a);
        typed(&mut a, "0.75,0.5625,0\n");
        let r = 3.25f64.powf(1.5) / 2.0;
        let t = since(&a, at);
        assert!(
            t.contains(&format!(
                "Radius = {}    Diameter = {}",
                num(r),
                num(2.0 * r)
            )),
            "{t}"
        );
        // The vertex belongs to the curve, but not to the part; the circle is left out.
        let at = line(&a);
        typed(&mut a, "0,0,0\n");
        let t = since(&a, at);
        assert!(
            t.contains(&format!(
                "Radius: that point is not on the chosen part of {name} (0.559"
            )),
            "{t}"
        );
        assert!(!t.contains("Radius = "), "{t}");
        // The start of the part is the nearest point there, and it is where it was picked.
        let at = line(&a);
        typed(&mut a, "0.5,0.25,0\n");
        let t = since(&a, at);
        assert!(t.contains("Radius = 1.41421356"), "{t}");
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        assert_eq!(a.geometry_of(id), Some(parabola()), "only read");
        assert_eq!(a.scene.doc.objects.len(), objects);
        assert_eq!(undos(&a), before);
    }

    #[test]
    fn a_part_of_a_closed_curve_follows_its_direction_across_the_seam() {
        for (from, to, on, off) in [
            ("0,-2,0", "0,2,0", "4,0,0", "-4,0,0"),
            ("0,2,0", "0,-2,0", "-4,0,0", "4,0,0"),
            ("0,2,0", "4,0,0", "-4,0,0", "2.828427125,1.414213562,0"),
        ] {
            let mut a = app();
            let id = put(&mut a, ellipse());
            let name = a.label_of(id);
            typed(&mut a, &format!("Diameter\nSubCrv\n{name}\n{from}\n{to}\n"));
            let at = line(&a);
            typed(&mut a, &format!("{on}\n"));
            let t = since(&a, at);
            assert!(t.contains("Diameter = 2    Radius = 1"), "{from} {t}");
            let at = line(&a);
            typed(&mut a, &format!("{off}\n"));
            let t = since(&a, at);
            assert!(t.contains("not on the chosen part"), "{from} {t}");
        }
    }

    #[test]
    fn a_wrong_answer_is_named_and_asked_again() {
        let mut a = app();
        let curve = put(&mut a, parabola());
        let point = put(&mut a, Geometry::Point([5.0, 5.0, 0.0]));
        let (curve, point) = (a.label_of(curve), a.label_of(point));
        typed(&mut a, "Radius\nSubCrv\n");
        let at = line(&a);
        typed(&mut a, &format!("{point}\n"));
        let t = since(&a, at);
        assert!(
            t.contains(&format!(
                "Radius: SubCrv needs a curve, and {point} is not one"
            )),
            "{t}"
        );
        assert_eq!(a.prompts_seen.last().unwrap(), CURVE);
        let at = line(&a);
        typed(&mut a, &format!("{curve} {point}\n"));
        assert!(since(&a, at).contains("Radius: select one curve for SubCrv"));
        assert_eq!(a.prompts_seen.last().unwrap(), CURVE);
        // The same point twice has nothing between: the end is asked for again.
        typed(&mut a, &format!("{curve}\n0,0,0\n"));
        let at = line(&a);
        typed(&mut a, "0,0,0\n");
        assert!(
            since(&a, at).contains("Radius: the start and the end of the part are the same point")
        );
        assert_eq!(a.prompts_seen.last().unwrap(), END);
        typed(&mut a, "-1,1,0\n");
        let at = line(&a);
        typed(&mut a, "-1,1,0\n");
        assert!(since(&a, at).contains("Radius = 5.590169944"));
        // Enter without an answer ends the command while a part is being chosen.
        typed(&mut a, "\nRadius\nSubCrv\n\n");
        assert!(a.crv_tool.is_none());
    }

    #[test]
    fn a_new_choice_replaces_the_part() {
        let mut a = app();
        let id = put(&mut a, parabola());
        let name = a.label_of(id);
        typed(
            &mut a,
            &format!("Radius\nSubCrv\n{name}\n0.5,0.25,0\n1,1,0\n"),
        );
        // SubCrv again: the other end.
        typed(&mut a, &format!("SubCrv\n{name}\n-0.5,0.25,0\n-1,1,0\n"));
        let at = line(&a);
        typed(&mut a, "1,1,0\n");
        assert!(since(&a, at).contains("not on the chosen part"));
        // SelectCurve: the whole curve again.
        typed(&mut a, "SelectCurve\n");
        assert_eq!(
            a.prompts_seen.last().unwrap().split(" (").next(),
            Some("Select curve")
        );
        typed(&mut a, &format!("{name}\n"));
        let at = line(&a);
        typed(&mut a, "1,1,0\n");
        assert!(since(&a, at).contains("Radius = 5.590169944"));
        // A part, then SelectCurve again: it asks for a curve, not for the one of before.
        typed(
            &mut a,
            &format!("SubCrv\n{name}\n0.5,0.25,0\n1,1,0\nSelectCurve\n"),
        );
        assert!(a.prompts_seen.last().unwrap().starts_with("Select curve ("));
        typed(&mut a, &format!("{name}\n1,1,0\n"));
        // And SubCrv while SelectCurve still waits for its curve.
        typed(&mut a, "\nRadius\nSelectCurve\nSubCrv\n");
        assert_eq!(a.prompts_seen.last().unwrap(), CURVE);
        typed(&mut a, &format!("{name}\n0.5,0.25,0\n1,1,0\n"));
        let at = line(&a);
        typed(&mut a, "0,0,0\n1,1,0\n");
        let t = since(&a, at);
        assert!(t.contains("not on the chosen part"), "{t}");
        assert!(t.contains("Radius = 5.590169944"), "{t}");
    }

    /// `MarkRadius=Yes` marks the measured point of the part as one Undo step.
    #[test]
    fn a_part_can_be_marked() {
        let mut a = app();
        let id = put(&mut a, parabola());
        let name = a.label_of(id);
        typed(
            &mut a,
            &format!("Radius\nMarkRadius=Yes\nSubCrv\n{name}\n-1,1,0\n0,0,0\n"),
        );
        let before = undos(&a);
        typed(&mut a, "0,0,0\n\n");
        assert_eq!(undos(&a), before + 1);
        let Geometry::Point(p) = a.scene.doc.objects[1].geometry else {
            panic!("a point")
        };
        assert!(dist(p, [0.0; 3]) < 1e-9, "{p:?}");
        let Geometry::Curve(c) = &a.scene.doc.objects[2].geometry else {
            panic!("a circle")
        };
        let (r, centre) = curvature_radius(c, 0.0);
        assert!((r - 0.5).abs() < 1e-9, "{r}");
        assert!(dist(centre.unwrap(), [0.0, 0.5, 0.0]) < 1e-9);
    }

    #[test]
    fn one_click_chooses_the_curve() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Radius\nSubCrv\n");
        let (x, y) = crate::snap::project(a.scene.camera(), [5.0, 0.0, 0.0]).unwrap();
        a.click(x, y);
        assert_eq!(a.prompts_seen.last().unwrap(), START);
    }
}
