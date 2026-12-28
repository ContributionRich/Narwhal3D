// SPDX-License-Identifier: GPL-3.0-or-later
//! SplitEdge (#1534), NEW in the native host (run through `exactcmds`): one edge of a surface
//! or polysurface with an exact master becomes several edges, divided at picked points.
//!
//! Every new edge is on the edge's own curve and is shared by the same faces (geometry_core
//! `split_edge_v1`), so no surface and no curve changes. The OCCT work runs on the exact
//! worker in a live session, and the edit is ONE Undo record.
//!
//! OURS (reported): a click takes the object snap under the cursor, else the point of the
//! edge nearest the cursor; a point farther than the document tolerance from the edge is
//! rejected; a point within it of an end of the edge, or of a point picked before, is
//! ignored with a message. The object keeps no recipe: a recipe would rebuild the undivided
//! edge. Objects without an exact master and meshes are refused by name.
use super::exactcmds::{quiet, typed_point, Kind, Running, Step};
use super::facecmds::{prepared, FaceEditMade};
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::snap;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_host_select::PartKind;
use narwhal_pure_core::nearest::{search, Nurbs};

impl App {
    /// One preselected edge is the edge to split.
    pub(super) fn split_edge_start(&mut self, r: Running) -> Changed {
        let edges: Vec<(hd::Id, u32)> = self
            .sel_parts
            .iter()
            .filter(|p| p.1 == PartKind::Edge)
            .map(|p| (hd::Id(p.0.to_le_bytes()), p.2))
            .collect();
        self.exc = Some(r);
        match edges[..] {
            [] => {}
            [(id, edge)] => return self.split_edge_pick(id, edge),
            _ => {
                self.sel_parts.clear();
                return self.exc_say("SplitEdge: pick one edge to split".into());
            }
        }
        self.sync();
        quiet()
    }

    /// Edge `edge` (0-based OCCT edge order) of object `id` is the one to split.
    pub(super) fn split_edge_pick(&mut self, id: hd::Id, edge: u32) -> Changed {
        let master = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.object(id))
            .is_some_and(|o| o.master.is_some());
        if !master {
            return self.split_edge_no_master(id);
        }
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        r.edges = vec![(id, edge)];
        r.step = Step::EdgePoints;
        self.sel_parts = vec![(u128::from_le_bytes(id.0), PartKind::Edge, edge)];
        self.sync();
        quiet()
    }

    fn split_edge_no_master(&mut self, id: hd::Id) -> Changed {
        let label = self.label_of(id);
        self.exc_say(format!(
            "SplitEdge: {label} is not a surface or polysurface with an exact master -- pick \
             another edge"
        ))
    }

    /// A click at the edge prompt.
    pub(super) fn split_edge_click(&mut self, x: f64, y: f64) -> Changed {
        let hit = self.edge_at(x, y).and_then(|(name, i)| {
            let o = self.scene.doc.objects.iter();
            let id = o.into_iter().find(|o| o.id_string() == name)?.id;
            let edge = *self.scene.exact.get(&id)?.edge_ids.get(i - 1)?;
            Some((hd::Id(id), edge))
        });
        if let Some((id, edge)) = hit {
            return self.split_edge_pick(id, edge);
        }
        let other = self
            .pick_object(x, y)
            .and_then(|k| self.scene.doc.objects.get(k as usize))
            .filter(|o| matches!(o.geometry, Geometry::Brep { .. } | Geometry::Mesh { .. }))
            .map(|o| hd::Id(o.id));
        match other {
            Some(id) => self.split_edge_no_master(id),
            None => self.exc_say(
                "SplitEdge: there is no edge of a surface or polysurface under the cursor".into(),
            ),
        }
    }

    /// The picked edge: its shown polyline and its exact curve.
    fn split_edge_curve(&self) -> Option<(&[P3], &NurbsCurve)> {
        let (id, edge) = *self.exc.as_ref()?.edges.first()?;
        let shown = self.scene.exact.get(&id.0)?;
        // Both lists hold the edges with a 3D curve, in OCCT edge order.
        let curves = self.scene.exact.edges(&id.0);
        let k = shown.edge_ids.iter().position(|e| *e == edge)?;
        (curves.len() == shown.edges.len()).then(|| (&shown.edges[k][..], &curves[k]))
    }

    /// A click at the point prompt: the object snap there, else the point of the edge under
    /// the cursor.
    pub(super) fn split_edge_point_click(&mut self, x: f64, y: f64) -> Changed {
        let snapped = self
            .snapped(x, y)
            .filter(|s| matches!(s.kind, Some(snap::SnapKind::Osnap(_))));
        if let Some(s) = snapped {
            return self.split_edge_point(s.point);
        }
        let under = self.split_edge_curve().and_then(|(line, curve)| {
            let p = under_cursor(self.view_camera(x, y)?, line, x, y)?;
            nearest(curve, p)
        });
        match under {
            Some(p) => self.split_edge_point(p),
            None => self.exc_say("SplitEdge: that point is not on the edge -- pick another".into()),
        }
    }

    /// Point `p` for the split, checked against the exact edge.
    fn split_edge_point(&mut self, p: P3) -> Changed {
        let tolerance = self.split_edge_tolerance();
        let Some((on, ends)) = self.split_edge_curve().and_then(|(_, c)| {
            let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
            let (t0, t1) = n.domain();
            Some((nearest(c, p)?, [n.point(t0), n.point(t1)]))
        }) else {
            return self
                .exc_say("SplitEdge: the exact edge is not loaded yet -- pick again".into());
        };
        let r = self.exc.as_mut().expect("an edge is picked");
        let refused = if dist(on, p) > tolerance {
            "that point is not on the edge -- pick another"
        } else if ends.iter().any(|e| dist(*e, on) <= tolerance) {
            "that point is an end of the edge already (ignored)"
        } else if r.points.iter().any(|q| dist(*q, on) <= tolerance) {
            "that point is picked already (ignored)"
        } else {
            r.points.push(on);
            self.sync();
            return quiet();
        };
        self.exc_say(format!("SplitEdge: {refused}"))
    }

    fn split_edge_tolerance(&self) -> f64 {
        self.history
            .authority
            .as_ref()
            .map_or(crate::commands::DOCUMENT_TOLERANCE, |a| a.doc.units().1)
    }

    /// The points picked so far (marked in the views).
    pub(super) fn split_edge_picked(&self) -> &[P3] {
        self.exc.as_ref().map_or(&[], |r| &r.points)
    }

    /// Typed input: a point on the edge, or Enter to split.
    pub(super) fn split_edge_input(&mut self, text: &str) -> Changed {
        let Some(r) = self.exc.as_ref() else {
            return Changed::default();
        };
        if text.is_empty() {
            if r.points.is_empty() {
                return self.exc_end("SplitEdge cancelled".into(), false);
            }
            return self.split_edge_run();
        }
        if r.step == Step::Edges {
            return self.exc_say(format!(
                "SplitEdge: {text} -- typed edges are not implemented yet; pick the edge"
            ));
        }
        match typed_point(text).filter(|p| p.iter().all(|v| v.is_finite())) {
            Some(p) => self.split_edge_point(p),
            None => self.exc_say(format!("SplitEdge: {text} is not a point (x,y,z)")),
        }
    }

    fn split_edge_run(&mut self) -> Changed {
        let Some((&(id, edge), points)) = self
            .exc
            .as_ref()
            .and_then(|r| Some((r.edges.first()?, r.points.clone())))
        else {
            return Changed::default();
        };
        let tolerance = self.split_edge_tolerance();
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end("SplitEdge: no document".into(), false);
        };
        let source = a.doc.master_source(id, "SplitEdge");
        let label = self.label_of(id);
        let (bytes, format) = match source {
            Ok(s) => s,
            Err(e) => return self.exc_end(format!("SplitEdge: {label}: {}", e.message()), false),
        };
        self.face_edit_spawn(Kind::SplitEdge, move || {
            let (split, made) = hd::Document::edge_split(&bytes, edge, &points, tolerance, format)
                .map_err(|e| format!("{label}: {}", e.message()))?;
            let (prepared, _) = prepared(split)?;
            Ok(FaceEditMade::replaced(
                id,
                prepared,
                format!(
                    "SplitEdge: split edge {} of {label} into {made} edges",
                    edge + 1
                ),
            ))
        })
    }
}

fn dist(a: P3, b: P3) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

/// The point of the exact curve `c` nearest `p`.
fn nearest(c: &NurbsCurve, p: P3) -> Option<P3> {
    let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
    let (t0, t1) = n.domain();
    let closed = dist(n.point(t0), n.point(t1)) <= 1e-9;
    let mut best = search(&n, p, closed).point;
    for end in [n.point(t0), n.point(t1)] {
        if dist(end, p) < dist(best, p) {
            best = end;
        }
    }
    Some(best)
}

/// The point of the polyline `line` under the cursor, within the sub-object pick aperture: on
/// its nearest segment on screen, the point closest to the pick ray in space (a perspective
/// view does not keep ratios along a segment).
fn under_cursor(cam: &crate::camera::Camera, line: &[P3], x: f64, y: f64) -> Option<P3> {
    let mut best: Option<(f64, P3, P3)> = None;
    for w in line.windows(2) {
        let (Some(a), Some(b)) = (snap::project(cam, w[0]), snap::project(cam, w[1])) else {
            continue;
        };
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let l2 = dx * dx + dy * dy;
        let t = if l2 > 0.0 {
            (((x - a.0) * dx + (y - a.1) * dy) / l2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let d = (a.0 + t * dx - x).hypot(a.1 + t * dy - y);
        if d <= narwhal_host_select::SUBOBJECT_PICK_PX && best.is_none_or(|b| d < b.0) {
            best = Some((d, w[0], w[1]));
        }
    }
    let (_, a, b) = best?;
    let along = [0, 1, 2].map(|i| b[i] - a[i]);
    let (o, d) = cam.ray(x, y);
    let p = snap::ray_axis_point(o, d, a, along)?;
    let dot = |u: P3, v: P3| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
    let t = dot([0, 1, 2].map(|i| p[i] - a[i]), along) / dot(along, along);
    let t = t.clamp(0.0, 1.0);
    Some([0, 1, 2].map(|i| a[i] + t * along[i]))
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::boolean_bg_tests::{counters, doc, wait};
    use super::super::facecmds::tests::{last, summary};
    use super::super::tests::{app, typed};
    use super::*;
    use crate::exact;

    /// `command` run in a new app: its one object.
    fn with(command: &str, background: bool) -> (App, hd::Id) {
        let mut a = app();
        typed(&mut a, command);
        a.background_exact = background;
        let id = hd::Id(a.scene.doc.objects.last().unwrap().id);
        (a, id)
    }

    fn with_box(background: bool) -> (App, hd::Id) {
        with("Box\n0,0,0\n4,4,0\n4\n", background)
    }

    fn inspect(a: &App, id: hd::Id) -> exact::Inspection {
        exact::inspect_brep(&doc(a).object(id).unwrap().master.as_ref().unwrap().bintools).unwrap()
    }

    /// (faces, edges, vertices).
    fn counts(a: &App, id: hd::Id) -> (u64, u64, u64) {
        let i = inspect(a, id);
        (i.face_count, i.edge_count, i.vertex_count)
    }

    /// The edge of `id` through `p`: its topology index.
    fn edge_through(a: &App, id: hd::Id, p: P3) -> u32 {
        let shown = a.scene.exact.get(&id.0).unwrap();
        let curves = a.scene.exact.edges(&id.0);
        assert_eq!(curves.len(), shown.edge_ids.len());
        let k = curves
            .iter()
            .position(|c| dist(nearest(c, p).unwrap(), p) < 1e-9)
            .expect("an edge there");
        shown.edge_ids[k]
    }

    fn start(a: &mut App, id: hd::Id, p: P3) {
        typed(a, "SplitEdge\n");
        assert_eq!(a.exc_prompt().as_deref(), Some("Select edge to split:"));
        let edge = edge_through(a, id, p);
        a.split_edge_pick(id, edge);
        assert_eq!(
            a.exc_prompt().as_deref(),
            Some("Points on edge to split. Press Enter when done:")
        );
    }

    fn click_at(a: &mut App, p: P3) {
        let (x, y) = snap::project(a.scene.camera(), p).unwrap();
        a.click(x, y);
    }

    fn volume(a: &App, id: hd::Id) -> f64 {
        summary(a, id)["volume"].as_f64().unwrap()
    }

    /// Issue test 1 and the Undo half of 3.
    #[test]
    fn a_box_edge_split_at_its_midpoint_is_one_undo_step() {
        let (mut a, id) = with_box(false);
        assert_eq!(counts(&a, id), (6, 12, 8));
        let (v, undos) = (volume(&a, id), doc(&a).undo_count());
        start(&mut a, id, [2.0, 0.0, 4.0]);
        typed(&mut a, "2,0,4\n");
        assert_eq!(a.split_edge_picked(), [[2.0, 0.0, 4.0]]);
        assert_eq!(doc(&a).undo_count(), undos, "nothing yet");
        typed(&mut a, "\n");
        assert!(last(&a).ends_with("into 2 edges"), "{}", last(&a));
        assert!(a.exc.is_none() && a.sel_parts.is_empty());
        assert_eq!(counts(&a, id), (6, 13, 9));
        assert_eq!(inspect(&a, id).valid, 1);
        let s = summary(&a, id);
        assert_eq!(s["airtight"], true);
        assert_eq!(s["face_types"], serde_json::json!({"PLANE": 6}));
        assert!((volume(&a, id) - v).abs() <= 1e-9 * v);
        assert_eq!(a.scene.exact.get(&id.0).unwrap().edges.len(), 13, "shown");
        assert_eq!(doc(&a).undo_count(), undos + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(counts(&a, id), (6, 12, 8));
        typed(&mut a, "Redo\n");
        assert_eq!(counts(&a, id), (6, 13, 9));
    }

    /// Issue test 2: every edge piece of the top circle is on the exact circle.
    #[test]
    fn a_cylinder_top_circle_split_at_two_points_keeps_its_radius() {
        let (mut a, id) = with("Cylinder\n0,0,0\n3\n5\n", false);
        assert_eq!(counts(&a, id), (3, 3, 2));
        let v = volume(&a, id);
        start(&mut a, id, [0.0, 3.0, 5.0]);
        typed(&mut a, "0,3,5\n-1.8,-2.4,5\n\n");
        assert!(last(&a).ends_with("into 3 edges"), "{}", last(&a));
        assert_eq!(counts(&a, id), (3, 5, 4));
        assert!((volume(&a, id) - v).abs() <= 1e-9 * v);
        let s = summary(&a, id);
        assert_eq!(
            s["face_types"],
            serde_json::json!({"CYLINDER": 1, "PLANE": 2})
        );
        let mut arcs = 0;
        for c in a.scene.exact.edges(&id.0) {
            let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
            let (t0, t1) = n.domain();
            let at = |i: i32| n.point(t0 + (t1 - t0) * f64::from(i) / 32.0);
            if (0..=32).any(|i| (at(i)[2] - 5.0).abs() > 1e-12) {
                continue;
            }
            arcs += 1;
            for i in 0..=32 {
                assert!((at(i)[0].hypot(at(i)[1]) - 3.0).abs() < 1e-12);
            }
        }
        assert_eq!(arcs, 3);
    }

    /// Issue test 3: both file formats keep the split, and so does a later exact edit.
    #[test]
    fn save_and_reopen_and_a_later_move_keep_the_split() {
        let (mut a, id) = with_box(false);
        start(&mut a, id, [2.0, 0.0, 4.0]);
        typed(&mut a, "1,0,4\n\n");
        let dir = std::env::temp_dir().join(format!("nw-splitedge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for file in ["model.narwhal", "model.3dm"] {
            let path = dir.join(file);
            typed(&mut a, &format!("SaveAs {}\n", path.display()));
            let mut b = app();
            b.request_file(path);
            assert_eq!(b.scene.doc.objects.len(), 1, "{file}");
            let id = hd::Id(b.scene.doc.objects[0].id);
            assert_eq!(counts(&b, id), (6, 13, 9), "{file}");
            assert_eq!(b.scene.exact.get(&id.0).unwrap().edges.len(), 13, "{file}");
            edge_through(&b, id, [0.5, 0.0, 4.0]);
            typed(&mut b, "SelAll\nMove\n0,0,0\n10,0,0\n");
            assert_eq!(counts(&b, id), (6, 13, 9), "{file} moved");
            let vertices = &b.scene.exact.get(&id.0).unwrap().vertices;
            assert!(vertices.iter().any(|v| dist(*v, [11.0, 0.0, 4.0]) < 1e-9));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Clicks: the edge under the cursor, the point of the edge nearest the cursor, and the
    /// midpoint object snap.
    #[test]
    fn clicks_pick_the_edge_and_points_on_it() {
        let (mut a, id) = with_box(false);
        a.scene.camera_mut().zoom_extents([0.0; 3], [4.0; 3]);
        a.sync();
        typed(&mut a, "SplitEdge\n");
        let edge = edge_through(&a, id, [1.2, 0.0, 4.0]);
        click_at(&mut a, [1.2, 0.0, 4.0]);
        assert_eq!(a.exc.as_ref().unwrap().edges, [(id, edge)]);
        click_at(&mut a, [1.2, 0.0, 4.0]);
        let p = a.split_edge_picked()[0];
        assert!((p[0] - 1.2).abs() < 1e-6, "{p:?}");
        assert!(p[1].abs() < 1e-12 && (p[2] - 4.0).abs() < 1e-12, "{p:?}");
        assert!(a.osnap.enabled.contains(narwhal_host_snaps::Mode::Mid));
        if !a.hud.flag("osnap") {
            a.hud.toggle("osnap");
        }
        let (x, y) = snap::project(a.scene.camera(), [2.0, 0.0, 4.0]).unwrap();
        a.click(x + 2.0, y);
        let p = a.split_edge_picked()[1];
        assert!(dist(p, [2.0, 0.0, 4.0]) < 1e-12, "{p:?}");
        assert_eq!(a.hud.marks.part_points.len() % 2, 0, "both picks marked");
        assert!(!a.hud.marks.part_points.is_empty());
        typed(&mut a, "\n");
        assert_eq!(counts(&a, id), (6, 14, 10));
    }

    #[test]
    fn end_repeated_and_off_edge_points_are_named_and_change_nothing() {
        let (mut a, id) = with_box(false);
        let undos = doc(&a).undo_count();
        start(&mut a, id, [2.0, 0.0, 4.0]);
        for (text, want) in [
            ("0,0,4", "is an end of the edge already (ignored)"),
            ("3.995,0,4", "is an end of the edge already (ignored)"),
            ("2,0.02,4", "is not on the edge -- pick another"),
            ("5,0,4", "is not on the edge -- pick another"),
            ("abc", "is not a point (x,y,z)"),
        ] {
            typed(&mut a, &format!("{text}\n"));
            assert!(last(&a).ends_with(want), "{text}: {}", last(&a));
            assert!(a.split_edge_picked().is_empty(), "{text}");
        }
        typed(&mut a, "2,0,4\n2.005,0,4\n");
        assert!(last(&a).ends_with("is picked already (ignored)"));
        assert_eq!(a.split_edge_picked().len(), 1);
        a.exc_cancel();
        assert_eq!(last(&a), "SplitEdge cancelled");
        typed(&mut a, "SplitEdge\n");
        assert_eq!(a.split_edge_picked().len(), 0, "the edge stays selected");
        typed(&mut a, "\n");
        assert_eq!(last(&a), "SplitEdge cancelled");
        assert_eq!(counts(&a, id), (6, 12, 8));
        assert_eq!(doc(&a).undo_count(), undos);
    }

    /// A refusal from the kernel is named and leaves the object as it was.
    #[test]
    fn a_kernel_refusal_leaves_the_object_unchanged() {
        let (mut a, id) = with_box(false);
        let undos = doc(&a).undo_count();
        start(&mut a, id, [2.0, 0.0, 4.0]);
        a.exc.as_mut().unwrap().points = vec![[2.0, 1.0, 4.0]];
        typed(&mut a, "\n");
        assert!(
            last(&a).ends_with("a point is not on the edge"),
            "{}",
            last(&a)
        );
        assert!(a.exc.is_none());
        assert_eq!(counts(&a, id), (6, 12, 8));
        assert_eq!(doc(&a).undo_count(), undos);
    }

    #[test]
    fn a_preselected_edge_goes_straight_to_the_points() {
        let (mut a, id) = with_box(false);
        let edge = edge_through(&a, id, [2.0, 0.0, 4.0]);
        let part = |e| (u128::from_le_bytes(id.0), PartKind::Edge, e);
        a.sel_parts = vec![part(edge)];
        typed(&mut a, "SplitEdge\n2,0,4\n\n");
        assert_eq!(counts(&a, id), (6, 13, 9));
        a.sel_parts = vec![part(0), part(1)];
        typed(&mut a, "SplitEdge\n");
        assert_eq!(last(&a), "SplitEdge: pick one edge to split");
        assert_eq!(a.exc_prompt().as_deref(), Some("Select edge to split:"));
    }

    /// A cone's apex is a degenerate edge that is numbered but not drawn: the drawn edges
    /// after it still name their own topology.
    #[test]
    fn a_cone_base_splits_although_its_apex_edge_is_not_drawn() {
        let (mut a, id) = with("Cone\n0,0,0\n3\n5\n", false);
        let (f, e, v) = counts(&a, id);
        a.scene
            .camera_mut()
            .zoom_extents([-3.0; 3], [3.0, 3.0, 5.0]);
        a.sync();
        typed(&mut a, "SplitEdge\n");
        let p = [-1.8, -2.4, 0.0];
        click_at(&mut a, p);
        let edge = edge_through(&a, id, p);
        assert_eq!(a.exc.as_ref().unwrap().edges, [(id, edge)]);
        typed(&mut a, "-1.8,-2.4,0\n\n");
        assert!(last(&a).ends_with("into 2 edges"), "{}", last(&a));
        assert_eq!(counts(&a, id), (f, e + 1, v + 1));
    }

    #[test]
    fn a_live_split_runs_on_the_worker_with_the_synchronous_result() {
        let run = |background| {
            let (mut a, id) = with_box(background);
            start(&mut a, id, [2.0, 0.0, 4.0]);
            typed(&mut a, "1,0,4\n3,0,4\n");
            let before = counters();
            typed(&mut a, "\n");
            if background {
                assert!(a.exact_job_running());
                assert_eq!(counters(), before, "no OCCT work on the UI thread");
                wait(&mut a);
            }
            assert_eq!(counts(&a, id), (6, 14, 10));
            (summary(&a, id), doc(&a).undo_count())
        };
        assert_eq!(run(true), run(false));
    }

    #[test]
    fn a_mesh_is_refused_by_name() {
        let (mut a, id) = with("MeshBox\n0,0,0\n2,3,0\n4\n1\n1\n1\n", false);
        typed(&mut a, "SplitEdge\n");
        a.split_edge_pick(id, 0);
        assert!(last(&a).contains("exact master"), "{}", last(&a));
        assert_eq!(a.exc_prompt().as_deref(), Some("Select edge to split:"));
    }

    #[test]
    fn the_command_is_wired() {
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&"SplitEdge"));
        assert!(crate::app::HOST_DISPATCH_KEYS.contains(&"splitedge"));
        assert!(crate::help_lines::help_line("SplitEdge").is_some());
        let mut a = app();
        a.run_chrome_command("splitedge");
        assert_eq!(a.exc_prompt().as_deref(), Some("Select edge to split:"));
    }
}
