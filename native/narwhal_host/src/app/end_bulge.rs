//! SPDX-License-Identifier: GPL-3.0-or-later
//! EndBulge (#1645): reshape a curve near one end while its end keeps its position and,
//! as `Continuity` says, its tangent and curvature. Picks repeat until Enter, and the whole
//! session is ONE Undo step (Esc leaves the curve as it was).
//! The new location may be typed, clicked, or the picked place may be DRAGGED: the press
//! picks it, the curve previews through the cursor, the release is the edit.
//!
//! Surface EndBulge (a surface edited at a picked edge) is not implemented yet: a picked
//! surface says so instead of "is not a curve".
//!
//! Exact NURBS edit, never a refit: `Continuity=Position|Tangency|Curvature` keeps the
//! first 1, 2 or 3 control points at that end where they are (with the knots unchanged
//! that keeps the end point, end derivative and end second derivative exactly), and the
//! first free control point `P_k` moves by `(target - C(t)) / R_k(t)` -- `R_k` the curve's
//! own (rational) basis function at the picked parameter -- so the picked place lands
//! exactly on the target. A curve with too few control points for that (the free point
//! would be the other end) is first raised in degree by exact Bezier degree elevation;
//! a multi-span curve that would need that is refused by name.
//!
//! OURS: the end edited is the one nearer (in parameter) to the picked place; the picked
//! place is the exact nearest point of the curve; prompts and wording; closed curves are
//! refused.
use super::bend::New;
use super::*;
use narwhal_pure_core::coords_message::py_format_g;

const CONTINUITY: [&str; 3] = ["Position", "Tangency", "Curvature"];

/// The option, the edited curve so far and the pick in progress.
pub(super) struct Session {
    /// Control points kept at the end, less one (0 Position, 1 Tangency, 2 Curvature).
    continuity: usize,
    /// The curve after this session's edits (none until the first edit).
    work: Option<NurbsCurve>,
    /// The picked place's parameter on `work`, once picked.
    at: Option<f64>,
    edits: usize,
    /// Where (in the window) the press that picked the place was, while it is held: its
    /// release away from there is the new location (dragging the point).
    pub(super) press: Option<[f64; 2]>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            continuity: 2,
            work: None,
            at: None,
            edits: 0,
            press: None,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        vec![format!("Continuity={}", CONTINUITY[self.continuity])]
    }

    pub(super) fn picked(&self) -> bool {
        self.at.is_some()
    }

    pub(super) fn set(&mut self, value: Option<String>) -> Result<(), String> {
        self.continuity = match value {
            None => (self.continuity + 1) % CONTINUITY.len(),
            Some(v) => CONTINUITY
                .iter()
                .position(|c| c.eq_ignore_ascii_case(&v))
                .ok_or("Continuity: answer Position, Tangency or Curvature")?,
        };
        Ok(())
    }

    /// The curve as it would be with the picked place moved onto `cursor` (the live
    /// preview while choosing the new location or dragging), else the edits so far.
    pub(super) fn previewed(
        &self,
        base: Option<NurbsCurve>,
        cursor: Option<P3>,
    ) -> Option<NurbsCurve> {
        if let (Some(t), Some(q), Some(c)) = (self.at, cursor, base.as_ref()) {
            if let Ok(e) = end_bulged(c, t, q, self.continuity + 1) {
                return Some(e);
            }
        }
        self.work.clone()
    }

    /// Display of the edited curve (sampled for the viewport only).
    pub(super) fn wires(&self, base: Option<NurbsCurve>, cursor: Option<P3>) -> Vec<Vec<P3>> {
        let previewed = self.previewed(base, cursor);
        let Some(n) = previewed.as_ref().and_then(nurbs) else {
            return Vec::new();
        };
        let (a, b) = n.domain();
        vec![(0..=200)
            .map(|i| n.point(a + (b - a) * f64::from(i) / 200.0))
            .collect()]
    }
}

/// Exact degree elevation of a single-span (Bezier) curve, in homogeneous coordinates.
pub(super) fn elevated(c: &NurbsCurve) -> Option<NurbsCurve> {
    let n = c.cvs.len() / 4;
    if n != c.order {
        return None;
    }
    let p = c.order - 1;
    let (a, b) = (c.knots[0], c.knots[c.knots.len() - 1]);
    let h: Vec<&[f64]> = c.cvs.chunks_exact(4).collect();
    let mut cvs = Vec::with_capacity(4 * (n + 1));
    for i in 0..=n {
        let s = i as f64 / (p + 1) as f64;
        cvs.extend((0..4).map(|k| {
            let prev = if i > 0 { h[i - 1][k] } else { 0.0 };
            let this = if i < n { h[i][k] } else { 0.0 };
            s * prev + (1.0 - s) * this
        }));
    }
    let mut knots = vec![a; p + 1];
    knots.extend(vec![b; p + 1]);
    Some(NurbsCurve {
        order: c.order + 1,
        knots,
        cvs,
        rational: c.rational,
    })
}

/// `c` with the place at parameter `t` moved onto `target`, keeping `keep` control points
/// at the end nearer `t` fixed.
pub(super) fn end_bulged(
    c: &NurbsCurve,
    t: f64,
    target: P3,
    keep: usize,
) -> Result<NurbsCurve, String> {
    if is_closed(c) {
        return Err("is closed; EndBulge needs an open curve".into());
    }
    let n0 = nurbs(c).ok_or("is not a valid curve")?;
    let (a, b) = n0.domain();
    let at_start = t - a <= b - t;
    let mut c = c.clone();
    while c.cvs.len() / 4 < keep + 2 {
        c = elevated(&c).ok_or(
            "has too few control points to keep its end like this, and raising the degree \
             of a curve of several spans is not implemented yet",
        )?;
    }
    let count = c.cvs.len() / 4;
    let j = if at_start { keep } else { count - 1 - keep };
    let n = nurbs(&c).ok_or("is not a valid curve")?;
    let from = n.point(t);
    // R_j(t): how far the place moves when control point j moves by 1 along x.
    let mut cvs = c.cvs.clone();
    cvs[4 * j] += cvs[4 * j + 3];
    let r = Nurbs::new(c.order, &c.knots, &cvs, c.rational)
        .ok_or("is not a valid curve")?
        .point(t)[0]
        - from[0];
    if r.abs() < 1e-9 {
        return Err(
            "cannot bulge there: the picked place is too far from the end for the first free \
             control point to move it"
                .into(),
        );
    }
    let mut cvs = c.cvs.clone();
    let w = cvs[4 * j + 3];
    for k in 0..3 {
        cvs[4 * j + k] += w * (target[k] - from[k]) / r;
    }
    Ok(NurbsCurve { cvs, ..c })
}

impl App {
    /// The curve being edited (with this session's edits), for the preview.
    pub(super) fn end_bulge_base(&self) -> Option<NurbsCurve> {
        self.end_bulge_curve().map(|(_, c)| c)
    }

    /// The release of the press that picked the place: away from the press (more than
    /// 3 px, the click tolerance) it gives the new location -- dragging the point. One
    /// drag is one edit of the session, so Enter still makes ONE Undo step.
    pub(crate) fn end_bulge_release(&mut self, x: f64, y: f64) -> Option<Changed> {
        let r = self.crv_tool.as_mut()?;
        if r.kind != Kind::EndBulge {
            return None;
        }
        let [px, py] = r.end_bulge.press.take()?;
        if !r.end_bulge.picked() || (x - px).hypot(y - py) <= 3.0 {
            return Some(quiet());
        }
        let Some(s) = self.snapped(x, y) else {
            return Some(quiet());
        };
        self.hud
            .cmd
            .message(format!("> {}", crate::app::world_pick_text(s.point)));
        let c = self.end_bulge_point(s.point);
        self.sync();
        Some(c)
    }

    fn end_bulge_curve(&self) -> Option<(hd::Id, NurbsCurve)> {
        let r = self.crv_tool.as_ref()?;
        let id = r.first?;
        if let Some(w) = &r.end_bulge.work {
            return Some((id, w.clone()));
        }
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) => Some((id, c)),
            _ => None,
        }
    }

    pub(super) fn end_bulge_prompt(&self) -> &'static str {
        let r = self.crv_tool.as_ref().expect("running");
        match (r.first.is_some(), r.end_bulge.picked()) {
            (false, _) => "Select curve to adjust near its end:",
            (true, false) => "Point on curve to edit. Press Enter when done:",
            (true, true) => "New location for the point:",
        }
    }

    pub(super) fn end_bulge_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        let Some(id) = ids.first().copied() else {
            return quiet();
        };
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) if !is_closed(&c) => {}
            Some(Geometry::Curve(_)) => {
                self.scene.selected.clear();
                let e = format!(
                    "EndBulge: '{}' is closed; pick an open curve",
                    self.label_of(id)
                );
                return self.curve_tool_say(e, false);
            }
            Some(Geometry::Brep { .. }) => {
                // Rhino's EndBulge also edits a surface at a picked edge; that exact
                // control-point edit is not built yet, so say so (rule 4) instead of
                // refusing the surface as if it were the wrong kind of object.
                self.scene.selected.clear();
                return self.curve_tool_say(
                    "Surface EndBulge: not implemented yet (pick a curve)".into(),
                    false,
                );
            }
            _ => {
                self.scene.selected.clear();
                let e = format!("EndBulge: '{}' is not a curve", self.label_of(id));
                return self.curve_tool_say(e, false);
            }
        }
        self.crv_tool.as_mut().expect("running").first = Some(id);
        self.scene.selected.clear();
        self.ask_curve_tool();
        quiet()
    }

    /// The place on the curve (its nearest point to `q`), then where it goes.
    pub(super) fn end_bulge_point(&mut self, q: P3) -> Changed {
        let Some((id, c)) = self.end_bulge_curve() else {
            return self.curve_tool_end("EndBulge: the curve is gone".into(), false);
        };
        let n = nurbs(&c).expect("a valid curve");
        let r = self.crv_tool.as_ref().expect("running");
        let Some(t) = r.end_bulge.at else {
            let t = narwhal_pure_core::nearest::search(&n, q, false).t;
            self.crv_tool.as_mut().expect("running").end_bulge.at = Some(t);
            self.ask_curve_tool();
            return quiet();
        };
        let keep = r.end_bulge.continuity + 1;
        let from = n.point(t);
        let s = &mut self.crv_tool.as_mut().expect("running").end_bulge;
        s.at = None;
        s.press = None;
        match end_bulged(&c, t, q, keep) {
            Ok(e) => {
                s.work = Some(e);
                s.edits += 1;
                let said = format!("EndBulge: moved by {}", py_format_g(dist(q, from)));
                self.curve_tool_say(said, false)
            }
            Err(e) => {
                let e = format!("EndBulge: '{}' {e}", self.label_of(id));
                self.curve_tool_say(e, false)
            }
        }
    }

    /// Enter: the session's edits go into the document as ONE Undo step.
    pub(super) fn end_bulge_finish(&mut self) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (Some(id), Some(work)) = (r.first, r.end_bulge.work.clone()) else {
            return self.curve_tool_end("EndBulge: nothing changed".into(), false);
        };
        let edits = r.end_bulge.edits;
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        if let Err(e) = self.bend_in_place(vec![(id, New::Shape(Geometry::Curve(work)))]) {
            return self.curve_tool_end(format!("EndBulge: {e}"), false);
        }
        let s = if edits == 1 { "" } else { "s" };
        self.curve_tool_end(
            format!("EndBulge: the curve changed ({edits} edit{s})"),
            true,
        )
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
        a.history
            .authority
            .as_ref()
            .map_or(0, |h| h.doc.undo_count())
    }

    fn curve(a: &App, i: usize) -> NurbsCurve {
        match &a.scene.doc.objects[i].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        }
    }

    /// A planar degree-3 curve of 8 control points, uneven knots.
    fn cubic() -> NurbsCurve {
        let pts = [
            [0., 0.],
            [1., 1.],
            [3., 1.5],
            [5., 0.5],
            [7., 2.],
            [9., 1.],
            [10., 3.],
            [12., 2.],
        ];
        NurbsCurve {
            order: 4,
            knots: vec![0., 0., 0., 1., 2.5, 3., 4., 6., 6., 6.],
            cvs: pts.iter().flat_map(|p| [p[0], p[1], 0.0, 1.0]).collect(),
            rational: false,
        }
    }

    fn ends(c: &NurbsCurve, t: f64) -> [[f64; 3]; 3] {
        nurbs(c).unwrap().derivatives(t)
    }

    fn curvature(d: [[f64; 3]; 3]) -> f64 {
        let (v, a) = (d[1], d[2]);
        let cr = [
            v[1] * a[2] - v[2] * a[1],
            v[2] * a[0] - v[0] * a[2],
            v[0] * a[1] - v[1] * a[0],
        ];
        dist(cr, [0.; 3]) / dist(v, [0.; 3]).powi(3)
    }

    /// Acceptance: Tangency keeps end point and end tangent to 1e-12; the curve passes
    /// through the new location; the far end stays.
    #[test]
    fn tangency_keeps_the_end_and_hits_the_target() {
        let c = cubic();
        let (t, target) = (1.2, [2.0, 3.0, 0.5]);
        let e = end_bulged(&c, t, target, 2).unwrap();
        let (d0, d1) = (ends(&c, 0.0), ends(&e, 0.0));
        assert!(dist(d0[0], d1[0]) < 1e-12 && dist(d0[1], d1[1]) < 1e-12);
        assert!(dist(nurbs(&e).unwrap().point(t), target) < 1e-12);
        assert_eq!((e.order, &e.knots), (c.order, &c.knots));
        assert_eq!(&e.cvs[28..32], &c.cvs[28..32], "the far end stays");
        // only the first free control point moved
        let moved: Vec<usize> = (0..8)
            .filter(|i| e.cvs[4 * i..4 * i + 4] != c.cvs[4 * i..4 * i + 4])
            .collect();
        assert_eq!(moved, vec![2]);
    }

    /// Acceptance: Curvature keeps end curvature within 1e-9 (here at the far end:
    /// the place picked nearer the end at parameter 6).
    #[test]
    fn curvature_keeps_the_end_curvature() {
        let c = cubic();
        let (t, target) = (5.0, [10.0, 0.0, 0.0]);
        let e = end_bulged(&c, t, target, 3).unwrap();
        let (d0, d1) = (ends(&c, 6.0), ends(&e, 6.0));
        assert!(dist(d0[0], d1[0]) < 1e-12 && dist(d0[1], d1[1]) < 1e-12);
        assert!((curvature(d0) - curvature(d1)).abs() < 1e-9);
        assert!(dist(nurbs(&e).unwrap().point(t), target) < 1e-12);
        assert_eq!(&e.cvs[0..4], &c.cvs[0..4], "the other end stays");
        // Position alone lets the tangent change
        let p = end_bulged(&c, t, target, 1).unwrap();
        assert!(dist(ends(&p, 6.0)[1], d0[1]) > 1e-3);
        assert!(dist(ends(&p, 6.0)[0], d0[0]) < 1e-12);
    }

    /// A line has too few points: it is raised in degree exactly first.
    #[test]
    fn a_line_is_raised_in_degree_exactly() {
        let line = NurbsCurve {
            order: 2,
            knots: vec![0., 4.],
            cvs: vec![0., 0., 0., 1., 4., 0., 0., 1.],
            rational: false,
        };
        let up = elevated(&elevated(&line).unwrap()).unwrap();
        assert_eq!((up.order, up.cvs.len()), (4, 16));
        for i in 0..=8 {
            let u = f64::from(i) / 2.0;
            assert!(dist(nurbs(&up).unwrap().point(u), [u, 0., 0.]) < 1e-14);
        }
        let e = end_bulged(&line, 1.0, [1.0, 1.0, 0.0], 2).unwrap();
        assert_eq!(e.order, 4);
        assert!(dist(nurbs(&e).unwrap().point(1.0), [1.0, 1.0, 0.0]) < 1e-12);
        assert!(dist(ends(&e, 0.0)[1], ends(&up, 0.0)[1]) < 1e-12);
        assert!(dist(nurbs(&e).unwrap().point(4.0), [4.0, 0.0, 0.0]) < 1e-12);
    }

    fn app_with_curve() -> (App, String, NurbsCurve, usize) {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(
            &mut a,
            "Curve\n0,0,0\n2,1,0\n4,0,0\n6,1,0\n8,0,0\n10,1,0\n\n",
        );
        let name = a.scene.doc.objects[0].id_string();
        let (c, n) = (curve(&a, 0), undos(&a));
        (a, name, c, n)
    }

    /// In the app: two edits, Enter, ONE Undo step that restores the curve.
    #[test]
    fn end_bulge_in_the_app_is_one_undo() {
        let (mut a, name, before, n) = app_with_curve();
        typed(
            &mut a,
            &format!("EndBulge\n{name}\nContinuity=Tangency\n2,1,0\n2,3,0\n1,1,0\n1,2,0\n\n"),
        );
        assert!(
            said(&a).contains("EndBulge: the curve changed (2 edits)"),
            "{}",
            said(&a)
        );
        let after = curve(&a, 0);
        assert_ne!(after, before);
        let (d0, d1) = (ends(&before, 0.0), ends(&after, 0.0));
        assert!(dist(d0[0], d1[0]) < 1e-12 && dist(d0[1], d1[1]) < 1e-12);
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), before);
    }

    /// Esc after an edit leaves the curve unchanged and makes no Undo step.
    #[test]
    fn escape_leaves_the_curve_unchanged() {
        let (mut a, name, before, n) = app_with_curve();
        typed(&mut a, &format!("EndBulge\n{name}\n2,1,0\n2,3,0\n"));
        assert!(a.crv_tool.is_some());
        a.key(crate::app::Key::Esc, 0, "");
        assert_eq!(curve(&a, 0), before);
        assert_eq!(undos(&a), n);
    }

    /// Dragging the point: the press picks the place, the preview follows the cursor
    /// (passing exactly through it), the release is the edit, and Enter is ONE Undo step.
    #[test]
    fn dragging_the_point_previews_then_edits_with_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = crate::app::tests::four_views();
        a.scene.active = 0; // Top
        typed(
            &mut a,
            "Curve\n0,0,0\n2,1,0\n4,0,0\n6,1,0\n8,0,0\n10,1,0\n\n",
        );
        let name = a.scene.doc.objects[0].id_string();
        let (before, n) = (curve(&a, 0), undos(&a));
        typed(&mut a, &format!("EndBulge\n{name}\n"));
        let on = nurbs(&before)
            .unwrap()
            .point(0.2 * nurbs(&before).unwrap().domain().1);
        let cam = a.scene.views[0].camera;
        let (x0, y0) = crate::snap::project(&cam, on).unwrap();
        a.cursor(x0, y0);
        a.press_with(x0, y0, false, false);
        let r = a.crv_tool.as_ref().unwrap();
        assert!(
            r.end_bulge.picked() && r.end_bulge.press.is_some(),
            "{}",
            said(&a)
        );
        let target = [2.0, 4.0, 0.0];
        let (x1, y1) = crate::snap::project(&cam, target).unwrap();
        a.cursor(x1, y1);
        // live preview through the cursor, the document untouched
        let w = a.curve_tool_wires(Some(target));
        assert_eq!(w.len(), 1);
        let near = w[0]
            .iter()
            .map(|p| dist(*p, target))
            .fold(f64::INFINITY, f64::min);
        assert!(near < 0.1, "preview misses the cursor by {near}");
        assert_eq!(curve(&a, 0), before);
        a.release(x1, y1);
        assert!(said(&a).contains("EndBulge: moved by"), "{}", said(&a));
        assert_eq!(undos(&a), n, "no Undo step before Enter");
        typed(&mut a, "\n");
        assert!(
            said(&a).contains("EndBulge: the curve changed (1 edit)"),
            "{}",
            said(&a)
        );
        let after = curve(&a, 0);
        assert_ne!(after, before);
        assert!(dist(ends(&after, 0.0)[1], ends(&before, 0.0)[1]) < 1e-12);
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), before);
    }

    /// A surface picked for EndBulge says the surface edit is not implemented yet --
    /// not "is not a curve", which made the toolbar's surface row look broken.
    #[test]
    fn a_surface_says_surface_end_bulge_is_not_implemented() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n4,4,0\n");
        assert!(matches!(
            a.scene.doc.objects[0].geometry,
            Geometry::Brep { .. }
        ));
        let name = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("EndBulge\n{name}\n"));
        let t = said(&a);
        assert!(t.contains("Surface EndBulge: not implemented yet"), "{t}");
        assert!(!t.contains("is not a curve"), "{t}");
    }
}
