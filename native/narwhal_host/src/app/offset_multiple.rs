//! SPDX-License-Identifier: GPL-3.0-or-later
//! OffsetMultiple (#1532): several curves offset by one distance, each to its own side or
//! all to both sides, as ONE Undo step. Every curve is what `Offset` makes of it with its
//! default options (`narwhal_pure_core::curve_offset`); the inputs stay.
//!
//! OURS: the prompts and the wording, `BothSides`, and that a curve without an offset is
//! named while the others are made. A side that has no offset is refused; it does not turn
//! into the other side.
use super::super::effects_curves::{curve_of_nc, joined, nc_of};
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::curve_offset::{one_of_several, Offsetted, Options, CAP_NONE, KIND_NURBS};
use narwhal_pure_core::offset_corners::CORNER_SHARP;

/// `Offset`'s defaults (command_core `offset::descriptor`).
const OPTIONS: Options = Options {
    corner: CORNER_SHARP,
    cap: CAP_NONE,
    loose: false,
    trim: true,
    tolerance: 1e-3,
};
/// The distance offered the first time, as Offset's.
const FIRST: f64 = 1.0;

#[derive(Default)]
pub(super) struct Session {
    both: bool,
    curves: Vec<hd::Id>,
    distance: Option<f64>,
    sides: Vec<P3>,
}

impl Session {
    pub(super) fn wants_distance(&self) -> bool {
        !self.curves.is_empty() && self.distance.is_none()
    }

    pub(super) fn wants_side(&self) -> bool {
        self.distance.is_some()
    }

    /// `BothSides` until the sides are asked for.
    pub(super) fn options(&self) -> Vec<String> {
        if self.wants_side() {
            return Vec::new();
        }
        vec![format!(
            "BothSides={}",
            if self.both { "Yes" } else { "No" }
        )]
    }

    pub(super) fn set(&mut self, value: Option<String>) -> Result<(), String> {
        self.both = yes(value, self.both).ok_or("BothSides must be Yes or No")?;
        Ok(())
    }
}

impl App {
    /// The curves are chosen: whatever else was selected is left out, and said so.
    pub(super) fn offsets_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        let mut curves: Vec<hd::Id> = Vec::new();
        let mut other = 0;
        for id in ids {
            match self.geometry_of(id) {
                Some(Geometry::Curve(_)) if curves.contains(&id) => {}
                Some(Geometry::Curve(_)) => curves.push(id),
                _ => other += 1,
            }
        }
        if other > 0 {
            let s = if other == 1 { " is" } else { "s are" };
            let left_out = format!("OffsetMultiple: {other} object{s} not a curve and left out");
            self.hud.cmd.message(left_out);
        }
        self.offsets_select(&curves);
        if curves.len() < 2 {
            return self.curve_tool_say("OffsetMultiple: select two or more curves".into(), false);
        }
        self.crv_tool.as_mut().expect("running").offsets.curves = curves;
        self.ask_curve_tool();
        quiet()
    }

    fn offsets_select(&mut self, ids: &[hd::Id]) {
        let objects = &self.scene.doc.objects;
        let at = |id: &hd::Id| objects.iter().position(|o| o.id == id.0).map(|k| k as u32);
        self.scene.selected = ids.iter().filter_map(at).collect();
    }

    /// Esc while a curve is highlighted for its side: all of them are selected again.
    pub(super) fn offsets_restore(&mut self) {
        if let Some(r) = self.crv_tool.as_ref().filter(|r| r.offsets.wants_side()) {
            let curves = r.offsets.curves.clone();
            self.offsets_select(&curves);
        }
    }

    pub(super) fn offsets_prompt(&self, r: &Running) -> String {
        let s = &r.offsets;
        if s.wants_side() {
            let (k, n) = (s.sides.len(), s.curves.len());
            let name = self.label_of(s.curves[k]);
            return format!("Side to offset '{name}' to ({} of {n}):", k + 1);
        }
        if s.wants_distance() {
            let last = py_format_g(self.offsets_last.unwrap_or(FIRST));
            return format!("Offset distance <{last}>:");
        }
        "Select curves to offset:".into()
    }

    /// The typed distance; Enter takes the last one.
    pub(super) fn offsets_distance(&mut self, text: &str) -> Changed {
        let typed = if text.is_empty() {
            Some(self.offsets_last.unwrap_or(FIRST))
        } else {
            text.parse::<f64>().ok()
        };
        let Some(d) = typed.filter(|d| d.is_finite() && *d > 0.0) else {
            return self.curve_tool_say(
                "OffsetMultiple: the distance must be a number above 0".into(),
                false,
            );
        };
        self.offsets_last = Some(d);
        let r = self.crv_tool.as_mut().expect("running");
        r.offsets.distance = Some(d);
        if r.offsets.both {
            return self.offsets_run();
        }
        self.offsets_next()
    }

    /// The side of the next curve, which is the one highlighted.
    fn offsets_next(&mut self) -> Changed {
        let s = &self.crv_tool.as_ref().expect("running").offsets;
        let id = s.curves[s.sides.len()];
        self.offsets_select(&[id]);
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn offsets_side(&mut self, q: P3) -> Changed {
        let s = &mut self.crv_tool.as_mut().expect("running").offsets;
        s.sides.push(q);
        if s.sides.len() < s.curves.len() {
            return self.offsets_next();
        }
        self.offsets_run()
    }

    fn offsets_of(
        &self,
        id: hd::Id,
        distance: f64,
        side: Option<P3>,
    ) -> Result<Vec<Offsetted>, String> {
        let Some(Geometry::Curve(c)) = self.geometry_of(id) else {
            return Err("is gone".into());
        };
        let c = nc_of(&c);
        debug_assert_eq!(c.kind, KIND_NURBS);
        one_of_several(&c, distance, side, &OPTIONS)
    }

    /// The offset a click at the cursor gives the highlighted curve. Display only.
    pub(super) fn offsets_wires(&self, r: &Running, cursor: Option<P3>) -> Vec<Vec<P3>> {
        let s = &r.offsets;
        let (Some(d), Some(q)) = (s.distance, cursor) else {
            return Vec::new();
        };
        let made = self.offsets_of(s.curves[s.sides.len()], d, Some(q));
        let parts = made.into_iter().flatten().flat_map(|o| o.objects).flatten();
        parts
            .map(|c| crate::tess::sample_curve(&curve_of_nc(&c), 0.0))
            .collect()
    }

    fn offsets_run(&mut self) -> Changed {
        let s = std::mem::take(&mut self.crv_tool.as_mut().expect("running").offsets);
        let d = s.distance.expect("given");
        let (mut made, mut failed) = (Vec::new(), Vec::new());
        // How many are fitted, and the largest measured deviation of those.
        let mut fitted = (0, 0.0_f64);
        for (k, id) in s.curves.iter().enumerate() {
            let one = self.offsets_of(*id, d, s.sides.get(k).copied());
            let one = one.and_then(|all| {
                let objects = all.iter().flat_map(|o| &o.objects);
                let shapes = objects
                    .map(|o| joined(&o.iter().map(curve_of_nc).collect::<Vec<_>>()))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok((all, shapes))
            });
            match one {
                Ok((all, shapes)) => {
                    for o in all.iter().filter(|o| !o.exact) {
                        fitted = (fitted.0 + 1, fitted.1.max(o.deviation));
                    }
                    made.extend(shapes);
                }
                Err(e) => failed.push(format!("'{}' was not offset: {e}", self.label_of(*id))),
            }
        }
        let count = made.len();
        if count > 0 {
            if let Err(e) = self.commit_exact("OffsetMultiple", &[], made, None, Vec::new()) {
                return self.curve_tool_end(format!("OffsetMultiple: {e}"), false);
            }
        }
        let mut said = match count {
            0 => "OffsetMultiple: nothing was created".to_string(),
            1 => format!("OffsetMultiple: 1 curve created (d={})", py_format_g(d)),
            n => format!("OffsetMultiple: {n} curves created (d={})", py_format_g(d)),
        };
        if fitted.0 > 0 {
            said += &format!("; {} {}", fitted.0, approx_deviation(fitted.1));
        }
        for f in failed {
            said += &format!("; {f}");
        }
        self.curve_tool_end(said, count > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn curves(a: &App) -> Vec<NurbsCurve> {
        let all = a.scene.doc.objects.iter();
        all.filter_map(|o| match &o.geometry {
            Geometry::Curve(c) => Some(c.clone()),
            _ => None,
        })
        .collect()
    }

    fn undo_count(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn select_all(a: &mut App) {
        a.scene.selected = (0..a.scene.doc.objects.len() as u32).collect();
    }

    /// Every sampled point of `c` lies `r` from `center`: an exact circle or arc.
    fn round(c: &NurbsCurve, center: P3, r: f64) -> bool {
        let n = nurbs(c).unwrap();
        let (a, b) = n.domain();
        (0..=64).all(|i| {
            let p = n.point(a + (b - a) * f64::from(i) / 64.0);
            (dist(p, center) - r).abs() < 1e-12
        })
    }

    fn length(c: &NurbsCurve) -> f64 {
        let n = nurbs(c).unwrap();
        let (a, b) = n.domain();
        dist(n.point(a), n.point(b))
    }

    /// Acceptance: two concentric circles, outward: the radii are exactly 3 and 6. One Undo
    /// removes both. The curve that waits for its side is the one highlighted.
    #[test]
    fn offset_multiple_of_two_circles_outward_is_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\nCircle\n0,0,0\n5\n");
        let undo = undo_count(&a);
        select_all(&mut a);
        typed(&mut a, "OffsetMultiple\n");
        assert_eq!(a.prompt(), "Offset distance <1> ( BothSides=No ):");
        typed(&mut a, "1\n");
        assert!(a.prompt().ends_with("' to (1 of 2):"), "{}", a.prompt());
        assert_eq!(a.scene.selected, [0]);
        typed(&mut a, "20,0,0\n");
        assert!(a.prompt().ends_with("' to (2 of 2):"), "{}", a.prompt());
        assert_eq!(a.scene.selected, [1]);
        typed(&mut a, "0,20,0\n");
        assert!(a.crv_tool.is_none());
        let made = curves(&a);
        assert_eq!(made.len(), 4, "{}", said(&a));
        for (c, r) in made.iter().zip([2.0, 5.0, 3.0, 6.0]) {
            assert!(round(c, [0.0; 3], r), "{r}");
        }
        assert!(said(&a).ends_with("OffsetMultiple: 2 curves created (d=1)"));
        assert_eq!(undo_count(&a), undo + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curves(&a).len(), 2);
    }

    /// Each curve has its own side: one circle inward, the other outward. The distance used
    /// last is offered, and the preview shows the side of the cursor.
    #[test]
    fn offset_multiple_asks_each_curve_for_its_side() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\nCircle\n0,0,0\n5\n");
        select_all(&mut a);
        typed(&mut a, "OffsetMultiple\n0.5\n");
        let wires = a.curve_tool_wires(Some([0.1, 0.0, 0.0]));
        assert!(
            !wires.is_empty()
                && wires[0]
                    .iter()
                    .all(|p| (dist(*p, [0.; 3]) - 1.5).abs() < 1e-9)
        );
        typed(&mut a, "0.1,0,0\n9,0,0\n");
        let made = curves(&a);
        assert!(round(&made[2], [0.0; 3], 1.5) && round(&made[3], [0.0; 3], 5.5));
        a.scene.selected = vec![0, 1];
        typed(&mut a, "OffsetMultiple\n");
        assert_eq!(a.prompt(), "Offset distance <0.5> ( BothSides=No ):");
    }

    /// Acceptance: a line and an arc to both sides are four exact curves.
    #[test]
    fn offset_multiple_both_sides_of_a_line_and_an_arc() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Arc\n0,20,0\n4,20,0\n0,24,0\n");
        assert_eq!(curves(&a).len(), 2, "{}", said(&a));
        select_all(&mut a);
        typed(&mut a, "OffsetMultiple\nBothSides=Yes\n");
        assert_eq!(a.prompt(), "Offset distance <1> ( BothSides=Yes ):");
        typed(&mut a, "1\n");
        assert!(a.crv_tool.is_none(), "no side is asked for");
        let made = curves(&a);
        assert_eq!(made.len(), 6, "{}", said(&a));
        let mut ys = Vec::new();
        for c in &made[2..4] {
            assert_eq!((c.order, c.cvs.len()), (2, 8), "a line");
            assert_eq!(length(c), 10.0);
            ys.push(nurbs(c).unwrap().point(0.0)[1]);
        }
        ys.sort_by(f64::total_cmp);
        assert_eq!(ys, [-1.0, 1.0]);
        let r = |r: f64| made[4..].iter().any(|c| round(c, [0., 20., 0.], r));
        assert!(r(3.0) && r(5.0));
        assert!(!said(&a).contains("approximate"));
    }

    /// Acceptance: an arc inward past its radius is named, and the other curve is made. It
    /// is not offset outward instead.
    #[test]
    fn offset_multiple_makes_the_others_when_one_curve_fails() {
        let mut a = app();
        typed(&mut a, "Arc\n0,20,0\n4,20,0\n0,24,0\nLine\n0,0,0\n10,0,0\n");
        select_all(&mut a);
        let arc = a.label_of(hd::Id(a.scene.doc.objects[0].id));
        typed(&mut a, "OffsetMultiple\n6\n1,21,0\n5,9,0\n");
        let made = curves(&a);
        assert_eq!(made.len(), 3, "{}", said(&a));
        assert_eq!(nurbs(&made[2]).unwrap().point(0.0)[1], 6.0);
        let want = format!("1 curve created (d=6); '{arc}' was not offset: inward offset 6");
        assert!(said(&a).contains(&want), "{}", said(&a));
        // All fail: nothing is created, and there is no Undo step.
        typed(&mut a, "Undo\nArc\n0,40,0\n4,40,0\n0,44,0\n");
        a.scene.selected = vec![0, 2];
        let undo = undo_count(&a);
        typed(&mut a, "OffsetMultiple\n6\n1,21,0\n1,41,0\n");
        assert!(said(&a).contains("nothing was created"), "{}", said(&a));
        assert_eq!((curves(&a).len(), undo_count(&a)), (3, undo));
    }

    /// Each result is what Offset makes of that curve, a free-form one included: that one is
    /// named approximate, with its measured deviation.
    #[test]
    fn offset_multiple_matches_offset_and_names_a_fit() {
        let mut a = app();
        let s = NurbsCurve {
            order: 4,
            knots: vec![0., 0., 0., 1., 1., 1.],
            cvs: vec![
                0., 0., 0., 1., 3., 6., 0., 1., 7., -4., 0., 1., 10., 2., 0., 1.,
            ],
            rational: false,
        };
        a.history.add(&mut a.scene.doc, Geometry::Curve(s)).unwrap();
        a.scene.rebuild();
        typed(&mut a, "Line\n0,20,0\n10,20,0\n");
        for k in [0, 1] {
            a.scene.selected = vec![k];
            typed(&mut a, "Offset\nDistance=0.5\n5,10,0\n");
        }
        let single = curves(&a)[2..].to_vec();
        assert_eq!(single.len(), 2, "{}", said(&a));
        typed(&mut a, "Undo\nUndo\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "OffsetMultiple\n0.5\n5,10,0\n5,10,0\n");
        assert_eq!(curves(&a)[2..], single);
        let end = said(&a);
        let (_, d) = end
            .rsplit_once("; 1 approximate: largest deviation ")
            .unwrap_or_else(|| panic!("{end}"));
        let d: f64 = d.parse().unwrap();
        assert!(d > 0.0 && d <= 1e-3, "{d}");
    }

    /// Other objects are left out with a message, a wrong distance asks again, fewer than
    /// two curves ask again, and Esc leaves the document and selects the curves again.
    #[test]
    fn offset_multiple_refuses_and_cancels_without_a_change() {
        let mut a = app();
        typed(
            &mut a,
            "Line\n0,0,0\n10,0,0\nLine\n0,5,0\n10,5,0\nPoint\n1,1,0\n",
        );
        let undo = undo_count(&a);
        a.scene.selected = vec![0, 2];
        typed(&mut a, "OffsetMultiple\n");
        assert!(said(&a).contains("1 object is not a curve and left out"));
        assert!(said(&a).ends_with("select two or more curves"));
        assert_eq!(a.prompt(), "Select curves to offset ( BothSides=No ):");
        select_all(&mut a);
        typed(&mut a, "\n");
        assert_eq!(a.scene.selected, [0, 1]);
        for bad in ["0", "-1", "nan", "inf", "wide"] {
            typed(&mut a, &format!("{bad}\n"));
            assert!(
                said(&a).ends_with("the distance must be a number above 0"),
                "{bad}"
            );
            assert!(a.prompt().starts_with("Offset distance <1>"), "{bad}");
        }
        typed(&mut a, "2\n5,1,0\n");
        assert_eq!(a.scene.selected, [1]);
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        assert_eq!(a.scene.selected, [0, 1]);
        assert_eq!((curves(&a).len(), undo_count(&a)), (2, undo));
    }
}
