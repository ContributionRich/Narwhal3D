//! SPDX-License-Identifier: GPL-3.0-or-later
//! OffsetMultiple (#1532): several curves offset by one distance, all to the side of ONE
//! click or all to both sides, as ONE Undo step. Every curve is what `Offset` makes of it
//! (`narwhal_pure_core::curve_offset`, exact where Offset is exact); the inputs stay.
//!
//! Reference help: open curves offset toward the click; when the click is inside a closed
//! curve the other closed curves offset inside too, and islands (closed curves inside other
//! closed curves) go the opposite way from their containers. Corner, Loose and OffsetCount
//! are the help's options (Corner is not shown while Loose=Yes).
//!
//! DERIVED: "inside" is read on the selected closed curves only: the click is inside when
//! any of them contains it, and a curve is an island when an odd number of the others
//! contain it. OffsetCount=n makes the offsets at d, 2d .. n*d.
//!
//! OURS: the prompts and the wording, `BothSides`, and that a curve without an offset is
//! named while the others are made. A side that has no offset is refused; it does not turn
//! into the other side. Corner=None of the help is not offered (Offset has no such corner).
use super::super::effects_curves::{curve_of_nc, joined, nc_of};
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::curve_offset::{
    offset_curve, one_of_several, Offsetted, Options, CAP_NONE, KIND_NURBS,
};
use narwhal_pure_core::offset_corners::{
    CORNER_CHAMFER, CORNER_ROUND, CORNER_SHARP, CORNER_SMOOTH,
};

/// The corners as Offset offers them (command_core `offset::CORNERS`).
const CORNERS: [(u32, &str); 4] = [
    (CORNER_SHARP, "Sharp"),
    (CORNER_ROUND, "Round"),
    (CORNER_SMOOTH, "Smooth"),
    (CORNER_CHAMFER, "Chamfer"),
];
/// The distance offered the first time, as Offset's.
const FIRST: f64 = 1.0;
/// OURS: the largest OffsetCount taken.
const MOST: u32 = 1000;

pub(super) struct Session {
    both: bool,
    corner: u32,
    loose: bool,
    count: u32,
    curves: Vec<hd::Id>,
    distance: Option<f64>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            both: false,
            corner: CORNER_SHARP,
            loose: false,
            count: 1,
            curves: Vec::new(),
            distance: None,
        }
    }
}

/// Where one curve goes: toward a point (open curves), outward or inward (closed curves, by
/// the sign), or to both sides.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Side {
    Toward(P3),
    Signed(f64),
    Both,
}

impl Session {
    pub(super) fn wants_distance(&self) -> bool {
        !self.curves.is_empty() && self.distance.is_none()
    }

    pub(super) fn wants_side(&self) -> bool {
        self.distance.is_some()
    }

    /// `Offset`'s options with this session's Corner and Loose.
    fn offset_options(&self) -> Options {
        Options {
            corner: self.corner,
            cap: CAP_NONE,
            loose: self.loose,
            trim: true,
            tolerance: 1e-3,
        }
    }

    /// The options, until the side is asked for.
    pub(super) fn options(&self) -> Vec<String> {
        if self.wants_side() {
            return Vec::new();
        }
        let yn = |b: bool| if b { "Yes" } else { "No" };
        let mut out = vec![format!("BothSides={}", yn(self.both))];
        if !self.loose {
            let corner = CORNERS
                .iter()
                .find(|c| c.0 == self.corner)
                .map_or("Sharp", |c| c.1);
            out.push(format!("Corner={corner}"));
        }
        out.push(format!("Loose={}", yn(self.loose)));
        out.push(format!("OffsetCount={}", self.count));
        out
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        match option {
            "Corner" => {
                let at = CORNERS.iter().position(|c| c.0 == self.corner).unwrap_or(0);
                self.corner = match value {
                    None => CORNERS[(at + 1) % CORNERS.len()].0,
                    Some(v) => {
                        let v = v.to_lowercase();
                        let found = CORNERS.iter().find(|c| c.1.to_lowercase().starts_with(&v));
                        found
                            .filter(|_| !v.is_empty())
                            .map(|c| c.0)
                            .ok_or("Corner must be Sharp, Round, Smooth or Chamfer".to_string())?
                    }
                };
            }
            "Loose" => {
                self.loose = yes(value, self.loose).ok_or("Loose must be Yes or No")?;
            }
            "OffsetCount" => {
                let n = value.and_then(|v| v.trim().parse::<u32>().ok());
                self.count = n.filter(|n| (1..=MOST).contains(n)).ok_or(format!(
                    "OffsetCount must be a whole number from 1 to {MOST}"
                ))?;
            }
            _ => {
                self.both = yes(value, self.both).ok_or("BothSides must be Yes or No")?;
            }
        }
        Ok(())
    }
}

/// `p` projected on the plane through the origin normal to `n` (its largest axis dropped).
fn flat(p: P3, n: P3) -> [f64; 2] {
    let a = n.map(f64::abs);
    if a[2] >= a[0] && a[2] >= a[1] {
        [p[0], p[1]]
    } else if a[1] >= a[0] {
        [p[2], p[0]]
    } else {
        [p[1], p[2]]
    }
}

/// A closed curve's polygon, used ONLY to tell inside from outside (the offsets themselves
/// are made from the exact curve).
struct Loop {
    points: Vec<P3>,
    normal: P3,
}

impl Loop {
    fn of(c: &NurbsCurve) -> Option<Self> {
        let points = crate::tess::sample_curve(c, 0.0);
        if points.len() < 3 {
            return None;
        }
        let mut normal = [0.0; 3];
        for (k, p) in points.iter().enumerate() {
            let q = points[(k + 1) % points.len()];
            normal[0] += (p[1] - q[1]) * (p[2] + q[2]);
            normal[1] += (p[2] - q[2]) * (p[0] + q[0]);
            normal[2] += (p[0] - q[0]) * (p[1] + q[1]);
        }
        Some(Self { points, normal })
    }

    /// Even-odd: is `q` inside, seen along the loop's normal?
    fn contains(&self, q: P3) -> bool {
        let [x, y] = flat(q, self.normal);
        let mut inside = false;
        let n = self.points.len();
        for k in 0..n {
            let [x0, y0] = flat(self.points[k], self.normal);
            let [x1, y1] = flat(self.points[(k + 1) % n], self.normal);
            if (y0 > y) != (y1 > y) && x < x0 + (y - y0) * (x1 - x0) / (y1 - y0) {
                inside = !inside;
            }
        }
        inside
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

    /// Esc while the side is asked for: the curves stay selected.
    pub(super) fn offsets_restore(&mut self) {
        if let Some(r) = self.crv_tool.as_ref().filter(|r| r.offsets.wants_side()) {
            let curves = r.offsets.curves.clone();
            self.offsets_select(&curves);
        }
    }

    pub(super) fn offsets_prompt(&self, r: &Running) -> String {
        let s = &r.offsets;
        if s.wants_side() {
            return "Side to offset:".into();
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
            return self.offsets_run(None);
        }
        self.ask_curve_tool();
        quiet()
    }

    /// The one side click: every curve is offset by it.
    pub(super) fn offsets_side(&mut self, q: P3) -> Changed {
        self.offsets_run(Some(q))
    }

    /// Each curve's side for a click at `q` (or both sides without one), by the help's
    /// rule for open curves, closed curves and islands.
    fn offsets_sides(&self, curves: &[hd::Id], q: Option<P3>) -> Vec<Side> {
        let Some(q) = q else {
            return vec![Side::Both; curves.len()];
        };
        let shapes: Vec<Option<NurbsCurve>> = curves
            .iter()
            .map(|id| match self.geometry_of(*id) {
                Some(Geometry::Curve(c)) => Some(c),
                _ => None,
            })
            .collect();
        let loops: Vec<Option<Loop>> = shapes
            .iter()
            .map(|c| c.as_ref().filter(|c| nc_of(c).closed()).and_then(Loop::of))
            .collect();
        let clicked_inside = loops.iter().flatten().any(|l| l.contains(q));
        loops
            .iter()
            .enumerate()
            .map(|(k, own)| {
                let Some(own) = own else {
                    return Side::Toward(q);
                };
                let start = own.points[0];
                let depth = loops
                    .iter()
                    .enumerate()
                    .filter(|(j, l)| *j != k && l.as_ref().is_some_and(|l| l.contains(start)))
                    .count();
                let inward = clicked_inside != (depth % 2 == 1);
                Side::Signed(if inward { -1.0 } else { 1.0 })
            })
            .collect()
    }

    /// The offsets of one curve at `distance` to `side` (positive is outward for a closed
    /// curve: `curve_offset::offset_curve`).
    fn offsets_of(
        &self,
        id: hd::Id,
        distance: f64,
        side: Side,
        o: &Options,
    ) -> Result<Vec<Offsetted>, String> {
        let Some(Geometry::Curve(c)) = self.geometry_of(id) else {
            return Err("is gone".into());
        };
        let c = nc_of(&c);
        debug_assert_eq!(c.kind, KIND_NURBS);
        match side {
            Side::Toward(q) => one_of_several(&c, distance, Some(q), o),
            Side::Both => one_of_several(&c, distance, None, o),
            Side::Signed(s) => offset_curve(&c, s * distance, None, o).map(|r| vec![r]),
        }
    }

    /// Every curve's offsets (all `OffsetCount` of them) for a click at `q`, or an error
    /// naming why one curve has none.
    fn offsets_all(
        &self,
        s: &Session,
        q: Option<P3>,
    ) -> Vec<(hd::Id, Result<Vec<Offsetted>, String>)> {
        let d = s.distance.expect("given");
        let o = s.offset_options();
        let sides = self.offsets_sides(&s.curves, q);
        s.curves
            .iter()
            .zip(sides)
            .map(|(id, side)| {
                let mut all = Vec::new();
                for n in 1..=s.count {
                    match self.offsets_of(*id, d * f64::from(n), side, &o) {
                        Ok(made) => all.extend(made),
                        Err(e) => return (*id, Err(e)),
                    }
                }
                (*id, Ok(all))
            })
            .collect()
    }

    /// The offsets a click at the cursor gives. Display only.
    pub(super) fn offsets_wires(&self, r: &Running, cursor: Option<P3>) -> Vec<Vec<P3>> {
        let s = &r.offsets;
        if s.distance.is_none() || cursor.is_none() {
            return Vec::new();
        }
        let made = self.offsets_all(s, cursor);
        let parts = made.into_iter().filter_map(|(_, m)| m.ok()).flatten();
        parts
            .flat_map(|o| o.objects)
            .flatten()
            .map(|c| crate::tess::sample_curve(&curve_of_nc(&c), 0.0))
            .collect()
    }

    fn offsets_run(&mut self, q: Option<P3>) -> Changed {
        let s = std::mem::take(&mut self.crv_tool.as_mut().expect("running").offsets);
        let d = s.distance.expect("given");
        let (mut made, mut failed) = (Vec::new(), Vec::new());
        // How many are fitted, and the largest measured deviation of those.
        let mut fitted = (0, 0.0_f64);
        for (id, one) in self.offsets_all(&s, q) {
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
                Err(e) => failed.push(format!("'{}' was not offset: {e}", self.label_of(id))),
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
            let note = approx_deviation(fitted.1);
            let note = if s.loose {
                note.replacen("approximate", "loose", 1)
            } else {
                note
            };
            said += &format!("; {} {note}", fitted.0);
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

    fn circles(a: &App) -> Vec<(P3, f64)> {
        let mut out = Vec::new();
        for c in &curves(a)[..] {
            let n = nurbs(c).unwrap();
            let (lo, hi) = n.domain();
            let (p, q) = (n.point(lo), n.point(lo + (hi - lo) / 2.0));
            let center = [
                (p[0] + q[0]) / 2.0,
                (p[1] + q[1]) / 2.0,
                (p[2] + q[2]) / 2.0,
            ];
            let r = dist(p, center);
            assert!(round(c, center, r), "an exact circle");
            out.push((center, r));
        }
        out
    }

    /// Acceptance (reference help: one side click): circles r=2 and r=5 apart, one click
    /// outside both: both go outward to exactly r=3 and r=6 and the command ends. One Undo
    /// removes both.
    #[test]
    fn offset_multiple_one_click_outside_two_circles_apart() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\nCircle\n20,0,0\n5\n");
        let undo = undo_count(&a);
        select_all(&mut a);
        typed(&mut a, "OffsetMultiple\n");
        assert_eq!(
            a.prompt(),
            "Offset distance <1> ( BothSides=No  Corner=Sharp  Loose=No  OffsetCount=1 ):"
        );
        typed(&mut a, "1\n");
        assert_eq!(a.prompt(), "Side to offset:");
        assert_eq!(a.scene.selected, [0, 1], "all the curves stay highlighted");
        typed(&mut a, "10,30,0\n");
        assert!(a.crv_tool.is_none(), "one click ends the command");
        let made = circles(&a);
        assert_eq!(made.len(), 4, "{}", said(&a));
        let want = [([0.0; 3], 3.0), ([20.0, 0.0, 0.0], 6.0)];
        for ((c, r), (wc, wr)) in made[2..].iter().zip(want) {
            assert!(dist(*c, wc) < 1e-9 && (r - wr).abs() < 1e-12, "{c:?} {r}");
        }
        assert!(said(&a).ends_with("OffsetMultiple: 2 curves created (d=1)"));
        assert_eq!(undo_count(&a), undo + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curves(&a).len(), 2);
    }

    /// Reference help: an island (a closed curve inside another) goes the opposite way from
    /// its container. Clicked outside: the container goes out, the island in; clicked
    /// inside: the container goes in, the island out. The preview shows the same.
    #[test]
    fn offset_multiple_islands_go_the_opposite_way() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\nCircle\n0,0,0\n5\n");
        select_all(&mut a);
        typed(&mut a, "OffsetMultiple\n0.5\n");
        let wires = a.curve_tool_wires(Some([0.1, 0.0, 0.0]));
        assert_eq!(wires.len(), 2);
        let radius = |w: &Vec<P3>| dist(w[0], [0.0; 3]);
        assert!(
            (radius(&wires[0]) - 2.5).abs() < 1e-9,
            "{}",
            radius(&wires[0])
        );
        assert!(
            (radius(&wires[1]) - 4.5).abs() < 1e-9,
            "{}",
            radius(&wires[1])
        );
        typed(&mut a, "0.1,0,0\n");
        let made = curves(&a);
        assert!(round(&made[2], [0.0; 3], 2.5) && round(&made[3], [0.0; 3], 4.5));
        a.scene.selected = vec![0, 1];
        typed(&mut a, "OffsetMultiple\n\n9,9,0\n");
        assert_eq!(
            said(&a).lines().last().unwrap(),
            "OffsetMultiple: 2 curves created (d=0.5)"
        );
        let made = curves(&a);
        assert!(round(&made[4], [0.0; 3], 1.5) && round(&made[5], [0.0; 3], 5.5));
    }

    /// Acceptance (reference help OffsetCount): OffsetCount=2, d=1 on two circles: four new
    /// exact circles at d and 2d.
    #[test]
    fn offset_multiple_offset_count_makes_each_distance() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\nCircle\n20,0,0\n5\n");
        select_all(&mut a);
        typed(&mut a, "OffsetMultiple\nOffsetCount=2\n");
        assert!(a.prompt().contains("OffsetCount=2"), "{}", a.prompt());
        typed(&mut a, "OffsetCount=0\n");
        assert!(said(&a).ends_with("OffsetCount must be a whole number from 1 to 1000"));
        typed(&mut a, "1\n10,30,0\n");
        let made = circles(&a);
        assert_eq!(made.len(), 6, "{}", said(&a));
        let mut r: Vec<f64> = made[2..].iter().map(|m| m.1).collect();
        r.sort_by(f64::total_cmp);
        assert_eq!(r, [3.0, 4.0, 6.0, 7.0]);
        assert!(said(&a).ends_with("4 curves created (d=1)"), "{}", said(&a));
    }

    /// Reference help Corner: Round fills the convex corner with an arc (a rational curve);
    /// Sharp makes a polyline. Corner is hidden while Loose=Yes.
    #[test]
    fn offset_multiple_corner_and_loose_options() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n10,0,0\n10,10,0\n\n");
        typed(&mut a, "Polyline\n0,20,0\n10,20,0\n10,30,0\n\n");
        assert_eq!(curves(&a).len(), 2, "{}", said(&a));
        select_all(&mut a);
        typed(&mut a, "OffsetMultiple\n1\n30,-10,0\n");
        assert!(
            curves(&a)[2..].iter().all(|c| !c.rational),
            "Sharp: polylines"
        );
        a.scene.selected = vec![0, 1];
        typed(&mut a, "OffsetMultiple\nCorner=Round\n");
        assert!(a.prompt().contains("Corner=Round"), "{}", a.prompt());
        typed(&mut a, "Loose=Yes\n");
        assert!(!a.prompt().contains("Corner="), "{}", a.prompt());
        typed(&mut a, "Loose=No\n1\n30,-10,0\n");
        let made = curves(&a);
        assert_eq!(made.len(), 6, "{}", said(&a));
        assert!(
            made[4..].iter().all(|c| c.rational),
            "Round: an arc at the corner"
        );
    }

    /// Reference help Loose: the offset moves the edit points, so a free-form curve keeps its
    /// degree and knots, and is named loose.
    #[test]
    fn offset_multiple_loose_keeps_the_parameter_structure() {
        let mut a = app();
        let s = NurbsCurve {
            order: 4,
            knots: vec![0., 0., 0., 1., 2., 2., 2.],
            cvs: vec![
                0., 0., 0., 1., 3., 6., 0., 1., 7., -4., 0., 1., 10., 2., 0., 1., 14., 0., 0., 1.,
            ],
            rational: false,
        };
        a.history
            .add(&mut a.scene.doc, Geometry::Curve(s.clone()))
            .unwrap();
        a.scene.rebuild();
        typed(&mut a, "Line\n0,20,0\n10,20,0\n");
        select_all(&mut a);
        typed(&mut a, "OffsetMultiple\nLoose=Yes\n0.5\n5,10,0\n");
        let made = curves(&a);
        assert_eq!(made.len(), 4, "{}", said(&a));
        assert_eq!((made[2].order, &made[2].knots), (s.order, &s.knots));
        assert!(
            said(&a).contains("1 loose: largest deviation"),
            "{}",
            said(&a)
        );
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
        assert!(a
            .prompt()
            .starts_with("Offset distance <1> ( BothSides=Yes "));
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
        typed(&mut a, "OffsetMultiple\n6\n1,21,0\n");
        let made = curves(&a);
        assert_eq!(made.len(), 3, "{}", said(&a));
        assert_eq!(nurbs(&made[2]).unwrap().point(0.0)[1], 6.0);
        let want = format!("1 curve created (d=6); '{arc}' was not offset: inward offset 6");
        assert!(said(&a).contains(&want), "{}", said(&a));
        // All fail: nothing is created, and there is no Undo step.
        typed(&mut a, "Undo\nArc\n0,20,0\n5,20,0\n0,25,0\n");
        a.scene.selected = vec![0, 2];
        let undo = undo_count(&a);
        typed(&mut a, "OffsetMultiple\n6\n0,20,0\n");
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
        typed(&mut a, "OffsetMultiple\n0.5\n5,10,0\n");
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
        assert!(a
            .prompt()
            .starts_with("Select curves to offset ( BothSides=No "));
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
        typed(&mut a, "2\n");
        assert_eq!(a.prompt(), "Side to offset:");
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        assert_eq!(a.scene.selected, [0, 1]);
        assert_eq!((curves(&a).len(), undo_count(&a)), (2, undo));
    }
}
