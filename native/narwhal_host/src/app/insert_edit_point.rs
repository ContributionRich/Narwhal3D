// SPDX-License-Identifier: GPL-3.0-or-later
//! InsertEditPoint (#1632): one more edit point on a curve at every picked place. Each pick
//! puts one knot at the picked parameter, exactly
//! (`narwhal_pure_core::nurbs_kinks::insert_control_point`), so shape, degree and domain stay
//! the same. A NURBS curve has one edit point for each control point.
//!
//! OURS: the picks are kept until Enter and are then ONE Undo record; until then the control
//! polygon they give is drawn. `Undo` takes the last one back, Esc all of them. An end or a
//! full knot has an edit point of its own already: that is told and adds nothing.
use super::*;
use narwhal_pure_core::nurbs_kinks::{insert_control_point, InsertedKink};

const NAME: &str = "InsertEditPoint";

#[derive(Default)]
pub(super) struct Session {
    /// The curve as it was, then as each pick left it.
    curves: Vec<NurbsCurve>,
    /// `SubCrv` (MEASURED help: "Type subcrv to select part of a curve as input"): the picks
    /// are limited to the part between two picked places (DERIVED: inserting an edit point
    /// keeps the shape, so the part is where they may go). OURS: the part runs from the
    /// lower to the higher parameter of the two places.
    subcrv: bool,
    /// The parameters of the part's ends picked so far.
    ends: Vec<f64>,
}

impl Session {
    fn picks(&self) -> usize {
        self.curves.len().saturating_sub(1)
    }

    pub(super) fn shown(&self, chosen: bool) -> Vec<String> {
        if self.picks() > 0 {
            vec!["Undo".into()]
        } else if !chosen && !self.subcrv {
            vec!["SubCrv".into()]
        } else {
            Vec::new()
        }
    }

    pub(super) fn prompt(&self, chosen: bool) -> &'static str {
        match (chosen, self.subcrv, self.ends.len()) {
            (false, true, _) => "Select curve to temporarily shorten:",
            (false, false, _) => "Select curve for edit point insertion:",
            (true, true, 0) => "Start of curve:",
            (true, true, 1) => "End of curve:",
            _ => "Point on curve to add edit point. Press Enter when done:",
        }
    }

    /// `SubCrv`: the next curve picked is shortened first.
    pub(super) fn sub_curve(&mut self) {
        self.subcrv = true;
    }

    /// The control polygon with the new points.
    pub(super) fn wires(&self) -> Vec<Vec<P3>> {
        let Some(c) = self.curves.last().filter(|_| self.picks() > 0) else {
            return Vec::new();
        };
        let point = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
        vec![c.cvs.chunks_exact(4).map(point).collect()]
    }
}

impl App {
    fn edit_points(&mut self) -> &mut Session {
        &mut self.crv_tool.as_mut().expect("running").edit_points
    }

    pub(super) fn edit_point_at(&mut self, id: hd::Id, at: P3) -> Changed {
        let name = self.label_of(id);
        if self.edit_points().curves.is_empty() {
            match self.geometry_of(id) {
                Some(Geometry::Curve(c)) if nurbs(&c).is_some() => {
                    self.edit_points().curves.push(c);
                }
                None => return self.curve_tool_end(format!("No object named '{name}'"), false),
                _ => {
                    let said = format!("{NAME}: '{name}' is not a curve; nothing changed");
                    return self.curve_tool_end(said, false);
                }
            }
        }
        let c = self.edit_points().curves.last().expect("put there").clone();
        let n = nurbs(&c).expect("checked");
        let t = narwhal_pure_core::nearest::search(&n, at, is_closed(&c)).t;
        let shown = narwhal_pure_core::coords_message::py_format_g;
        let s = self.edit_points();
        if s.subcrv && s.ends.len() < 2 {
            s.ends.push(t);
            if s.ends.len() == 2 && s.ends[0] == s.ends[1] {
                s.ends.pop();
                return self.curve_tool_say(format!("{NAME}: the part has no length"), false);
            }
            s.ends.sort_by(f64::total_cmp);
            return self.curve_tool_say(format!("{name}: part end at {}", shown(t)), false);
        }
        if s.subcrv && (t <= s.ends[0] || t >= s.ends[1]) {
            let said = format!("{name}: {} is outside the part; nothing added", shown(t));
            return self.curve_tool_say(said, false);
        }
        let said = match insert_control_point(c.order, &c.knots, &c.cvs, c.rational, t) {
            Some(InsertedKink::Inserted { t, knots, cvs }) => {
                let made = NurbsCurve { knots, cvs, ..c };
                self.edit_points().curves.push(made);
                format!("{name}: edit point at {}", shown(t))
            }
            Some(InsertedKink::AlreadySharp(t)) => {
                format!("{name}: there is an edit point at {} already", shown(t))
            }
            Some(InsertedKink::AtEnd(_)) => {
                format!("{name}: the end of the curve has an edit point already")
            }
            None => {
                let said = format!("{NAME}: '{name}' has invalid curve data; nothing changed");
                return self.curve_tool_end(said, false);
            }
        };
        self.curve_tool_say(said, false)
    }

    /// `Undo`: takes the last pick back.
    pub(super) fn edit_point_back(&mut self) -> Changed {
        self.edit_points().curves.pop();
        let left = self.edit_points().picks();
        self.curve_tool_say(format!("{NAME}: last pick undone ({left} left)"), false)
    }

    /// Enter: all picks as ONE Undo record.
    pub(super) fn edit_points_commit(&mut self) -> Changed {
        let id = self.crv_tool.as_ref().and_then(|r| r.first);
        let s = std::mem::take(self.edit_points());
        let count = s.picks();
        let (Some(id), Some(before), Some(after)) = (id, s.curves.first(), s.curves.last()) else {
            return self.curve_tool_end(format!("{NAME}: nothing changed"), false);
        };
        if count == 0 {
            return self.curve_tool_end(format!("{NAME}: nothing changed"), false);
        }
        let name = self.label_of(id);
        let same = matches!(self.geometry_of(id), Some(Geometry::Curve(c)) if c == *before);
        let Some(display) = self.display_name(id).filter(|_| same) else {
            let said = format!("{NAME}: '{name}' was changed meanwhile; nothing changed");
            return self.curve_tool_end(said, false);
        };
        let r = self.history.modify(&mut self.scene.doc, &[display], |g| {
            *g = Geometry::Curve(after.clone());
            Ok(())
        });
        self.scene.rebuild();
        if let Err(e) = r {
            return self.curve_tool_end(format!("{NAME}: {e}"), false);
        }
        let s = if count == 1 { "" } else { "s" };
        self.curve_tool_end(format!("{name}: {count} edit point{s} added"), true)
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn curve(a: &App) -> NurbsCurve {
        match &a.scene.doc.objects[0].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }

    /// `script` run, with its first object selected.
    fn drawn(script: &str) -> App {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        typed(&mut a, script);
        a.scene.selected = vec![0];
        a
    }

    const ARCH: &str = "Curve\n0,0,0\n0,6,0\n6,6,0\n6,0,0\n\n";

    /// The same point at each of 401 parameters.
    fn same_shape(a: &NurbsCurve, b: &NurbsCurve) {
        let (m, n) = (nurbs(a).unwrap(), nurbs(b).unwrap());
        assert_eq!(
            (a.order, a.rational, m.domain()),
            (b.order, b.rational, n.domain())
        );
        let (t0, t1) = m.domain();
        for k in 0..=400 {
            let t = t0 + (t1 - t0) * f64::from(k) / 400.0;
            assert!(dist(m.point(t), n.point(t)) < 1e-12, "another shape at {t}");
        }
    }

    #[test]
    fn insert_edit_point_adds_one_point_for_a_pick_and_keeps_the_shape() {
        let mut a = drawn(ARCH);
        a.scene.selected.clear();
        let (before, n) = (curve(&a), steps(&a));
        assert_eq!((before.order, before.cvs.len() / 4), (4, 4));
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, "InsertEditPoint\n");
        let ask = "Select curve for edit point insertion ( SubCrv ):";
        assert_eq!(a.curve_tool_prompt().unwrap(), ask);
        typed(&mut a, &format!("{id}\n"));
        let ask = "Point on curve to add edit point. Press Enter when done:";
        assert_eq!(a.curve_tool_prompt().unwrap(), ask);
        typed(&mut a, "3,4.5,0\n");
        assert!(last(&a).contains(": edit point at "), "{}", last(&a));
        assert_eq!(a.curve_tool_wires(None)[0].len(), 5, "the control polygon");
        assert_eq!(
            (curve(&a), steps(&a)),
            (before.clone(), n),
            "not before Enter"
        );
        typed(&mut a, "\n");
        assert!(last(&a).ends_with(": 1 edit point added"), "{}", last(&a));
        assert!(a.crv_tool.is_none());
        let after = curve(&a);
        assert_eq!((after.cvs.len() / 4, steps(&a)), (5, n + 1));
        same_shape(&before, &after);
        // By hand: knots 0 and 1 once more at the middle of a cubic arch.
        let (t0, t1) = nurbs(&before).unwrap().domain();
        let new = after.knots[3];
        assert_eq!(after.knots, [t0, t0, t0, new, t1, t1, t1]);
        assert!(
            (new - 0.5 * (t0 + t1)).abs() < 1e-6,
            "where it was picked: {new}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a), before);
    }

    #[test]
    fn insert_edit_point_keeps_a_circle_a_circle() {
        let mut a = drawn("Circle\n0,0,0\n2\n");
        let before = curve(&a);
        let at = 2.0 * std::f64::consts::FRAC_1_SQRT_2;
        typed(&mut a, &format!("InsertEditPoint\n{at},{at},0\n\n"));
        let after = curve(&a);
        assert_eq!(after.cvs.len(), before.cvs.len() + 4);
        assert!(after.rational);
        same_shape(&before, &after);
        let n = nurbs(&after).unwrap();
        let (t0, t1) = n.domain();
        for k in 0..=400 {
            let p = n.point(t0 + (t1 - t0) * f64::from(k) / 400.0);
            assert!((p[0].hypot(p[1]) - 2.0).abs() < 1e-12, "{p:?}");
        }
        // The new knot is where the circle was picked.
        let new = after.knots.iter().find(|k| !before.knots.contains(k));
        assert!(dist(n.point(*new.unwrap()), [at, at, 0.0]) < 1e-6);
    }

    #[test]
    fn undo_in_insert_edit_point_takes_the_last_pick_back() {
        let mut a = drawn(ARCH);
        let (before, n) = (curve(&a), steps(&a));
        typed(&mut a, "InsertEditPoint\n3,4.5,0\n");
        let one = a.curve_tool_wires(None);
        typed(&mut a, "0,3,0\n6,3,0\n");
        assert_eq!(a.curve_tool_wires(None)[0].len(), 7);
        assert!(a.curve_tool_prompt().unwrap().ends_with("( Undo ):"));
        typed(&mut a, "Undo\n");
        assert_eq!(last(&a), "InsertEditPoint: last pick undone (2 left)");
        typed(&mut a, "Undo\n");
        assert_eq!(a.curve_tool_wires(None), one, "the first pick again");
        typed(&mut a, "0,3,0\n\n");
        assert!(last(&a).ends_with(": 2 edit points added"), "{}", last(&a));
        assert_eq!((curve(&a).cvs.len() / 4, steps(&a)), (6, n + 1));
        same_shape(&before, &curve(&a));
        typed(&mut a, "Undo\n");
        assert_eq!(
            (curve(&a), steps(&a)),
            (before.clone(), n),
            "one step for all"
        );
        // All taken back: Enter changes nothing.
        a.scene.selected = vec![0];
        typed(&mut a, "InsertEditPoint\n3,4.5,0\nUndo\n");
        assert!(a.curve_tool_wires(None).is_empty());
        assert!(!a.curve_tool_prompt().unwrap().contains("Undo"));
        typed(&mut a, "\n");
        assert_eq!(last(&a), "InsertEditPoint: nothing changed");
        assert_eq!((curve(&a), steps(&a)), (before.clone(), n));
        // Esc drops the picks.
        a.scene.selected = vec![0];
        typed(&mut a, "InsertEditPoint\n3,4.5,0\n");
        a.curve_tool_cancel();
        assert!(a.crv_tool.is_none());
        assert_eq!((curve(&a), steps(&a)), (before, n));
    }

    #[test]
    fn insert_edit_point_names_what_takes_no_point() {
        // The corners of a polyline and the ends have edit points already.
        let mut a = drawn("Polyline\n0,0,0\n4,0,0\n4,4,0\n\n");
        let (before, n) = (curve(&a), steps(&a));
        typed(&mut a, "InsertEditPoint\n4,0,0\n");
        assert!(
            last(&a).contains("there is an edit point at "),
            "{}",
            last(&a)
        );
        typed(&mut a, "-1,0,0\n");
        assert!(last(&a).ends_with("the end of the curve has an edit point already"));
        assert!(a.curve_tool_wires(None).is_empty());
        typed(&mut a, "\n");
        assert_eq!((curve(&a), steps(&a)), (before, n));
        let mut a = drawn("Point\n1,2,0\n");
        typed(&mut a, "InsertEditPoint\n1,2,0\n");
        assert!(
            last(&a).ends_with("is not a curve; nothing changed"),
            "{}",
            last(&a)
        );
        assert!(a.crv_tool.is_none());
        // Changed by something else before Enter: that change stays.
        let mut a = drawn(ARCH);
        typed(&mut a, "InsertEditPoint\n3,4.5,0\n");
        let name = a.scene.doc.objects[0].id_string();
        let mut moved = curve(&a);
        moved.cvs[4] = 1.0;
        let put = |g: &mut Geometry| {
            *g = Geometry::Curve(moved.clone());
            Ok(())
        };
        a.history.modify(&mut a.scene.doc, &[name], put).unwrap();
        typed(&mut a, "\n");
        assert!(
            last(&a).ends_with("was changed meanwhile; nothing changed"),
            "{}",
            last(&a)
        );
        assert_eq!(curve(&a), moved);
    }

    /// SubCrv (MEASURED help option): two places bound the part; a pick outside it adds
    /// nothing, one inside adds the edit point there, shape kept.
    #[test]
    fn sub_crv_limits_the_picks_to_a_part() {
        let mut a = drawn(ARCH);
        a.scene.selected.clear();
        let (before, n) = (curve(&a), steps(&a));
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, "InsertEditPoint\n");
        assert!(a.prompt().ends_with("( SubCrv ):"), "{}", a.prompt());
        typed(&mut a, "SubCrv\n");
        assert_eq!(a.prompt(), "Select curve to temporarily shorten:");
        typed(&mut a, &format!("{id}\n"));
        assert_eq!(a.prompt(), "Start of curve:");
        typed(&mut a, "0,3,0\n");
        assert_eq!(a.prompt(), "End of curve:");
        typed(&mut a, "3,4.5,0\n");
        typed(&mut a, "6,3,0\n");
        assert!(
            last(&a).ends_with("is outside the part; nothing added"),
            "{}",
            last(&a)
        );
        assert!(a.curve_tool_wires(None).is_empty());
        typed(&mut a, "1.6905,4.095,0\n");
        assert!(last(&a).contains(": edit point at "), "{}", last(&a));
        typed(&mut a, "\n");
        let after = curve(&a);
        assert_eq!((after.cvs.len() / 4, steps(&a)), (5, n + 1));
        same_shape(&before, &after);
        let (t0, t1) = nurbs(&before).unwrap().domain();
        let new = (after.knots[3] - t0) / (t1 - t0);
        assert!((new - 0.35).abs() < 1e-3, "where it was picked: {new}");
    }

    /// Tab on the whole name starts it, not its catalog neighbour InsertKnot.
    #[test]
    fn tab_on_insert_edit_point_starts_it() {
        let mut a = app();
        typed(&mut a, "inserteditpoint\t");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("> InsertEditPoint"), "{t}");
    }
}
