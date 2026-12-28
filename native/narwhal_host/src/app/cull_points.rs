// SPDX-License-Identifier: GPL-3.0-or-later
//! CullControlPolygon (#1538): the control points on the far side of surfaces are neither
//! drawn nor picked, view by view. The command itself (prompt and options) is in `nzcmds`.
//!
//! OURS: a point is on the far side when the face's normal at its Greville parameters points
//! away from the viewer (`pure_core::cull_control_polygon`); a segment of the polygon goes
//! when both its ends do. A session setting, off at the start and not saved; it changes no
//! geometry and is no Undo step. Curves keep all their points, selected points stay selected.
use super::App;
use crate::camera::Camera;
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::cull_control_polygon as far;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

type Normals = Rc<[Option<P3>]>;

#[derive(Default)]
pub(super) struct Cull {
    pub on: bool,
    /// Per object the document revision its normals were made for: an orbit needs them for
    /// every frame.
    made: RefCell<HashMap<[u8; 16], (u64, Normals)>>,
}

impl Cull {
    pub(super) fn state(&self) -> String {
        let on = if self.on { "enabled" } else { "disabled" };
        format!("Control polygon culling is {on}")
    }

    /// PointsOn and PointsOff: the points may be those of another document now.
    pub(super) fn forget(&self) {
        self.made.borrow_mut().clear();
    }
}

/// The parts of a run of control point numbers whose segments are drawn: a segment is not
/// when both its ends are culled.
pub(super) fn shown_runs<'a>(run: &'a [usize], culled: &HashSet<usize>) -> Vec<&'a [usize]> {
    if culled.is_empty() {
        return vec![run];
    }
    run.chunk_by(|a, b| !(culled.contains(a) && culled.contains(b)))
        .filter(|r| r.len() > 1)
        .collect()
}

impl App {
    /// The numbers of the control points `p` of `id` that `cam` sees on the far side of their
    /// surface; none while CullControlPolygon is off.
    pub(super) fn culled_points(&self, cam: &Camera, id: &[u8; 16], p: &[P3]) -> HashSet<usize> {
        let normals = if self.cull.on {
            self.point_normals(id)
        } else {
            None
        };
        let Some(normals) = normals.filter(|n| n.len() == p.len()) else {
            return HashSet::new();
        };
        // A Gumball drag turns the points it shows, so it turns their normals too.
        let live = self.gumball_live_transform(id);
        let away = |k: &usize| {
            normals[*k].is_some_and(|n| {
                let n = live.map_or(n, |m| far::mapped(&m, n));
                far::faces_away(n, cam.ray_to(p[*k]).1)
            })
        };
        (0..p.len()).filter(away).collect()
    }

    /// The face normal at every control point of a surface; `None` for anything else.
    fn point_normals(&self, id: &[u8; 16]) -> Option<Normals> {
        let doc = self.history.authority.as_ref().map(|a| &a.doc);
        let revision = doc.map(|d| d.revision());
        if let Some((made, n)) = self.cull.made.borrow().get(id) {
            if Some(*made) == revision {
                return Some(n.clone());
            }
        }
        let shown = self.scene.doc.objects.iter().find(|o| &o.id == id)?;
        if matches!(shown.geometry, Geometry::Curve(_)) {
            return None;
        }
        use hd::display::DisplayGeometry as D;
        let normals = match doc.and_then(|d| d.display(hd::Id(*id)).ok()) {
            Some(D::Surface(s)) => far::normals(s.order, [&s.knots[0], &s.knots[1]], &s.cvs, false),
            Some(D::Brep { faces, .. }) => {
                let [f] = &faces[..] else { return None };
                let s = &f.surface;
                far::normals(s.order, [&s.knots[0], &s.knots[1]], &s.cvs, f.reversed)
            }
            _ => None,
        }?;
        let normals: Normals = normals.into();
        if let Some(r) = revision {
            let mut made = self.cull.made.borrow_mut();
            made.insert(*id, (r, normals.clone()));
        }
        Some(normals)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use super::*;
    use crate::document::{Face, NurbsSurface};
    use crate::snap;

    /// A sphere of radius 5 about the origin as one surface: 9 control points around, 5 from
    /// the south pole to the north pole, so point `5 * i + j` is in row `j` from below. Its
    /// normals point outward.
    fn sphere() -> Geometry {
        let w = 0.5f64.sqrt();
        let ring = [
            [1., 0.],
            [1., 1.],
            [0., 1.],
            [-1., 1.],
            [-1., 0.],
            [-1., -1.],
            [0., -1.],
            [1., -1.],
            [1., 0.],
        ];
        let half = [[0., -1.], [1., -1.], [1., 0.], [1., 1.], [0., 1.]];
        let mut cvs = Vec::new();
        for (i, [x, y]) in ring.iter().enumerate() {
            for (j, [r, z]) in half.iter().enumerate() {
                let w = [1.0, w][i % 2] * [1.0, w][j % 2];
                cvs.extend([5.0 * x * r * w, 5.0 * y * r * w, 5.0 * z * w, w]);
            }
        }
        let face = Face {
            surface: NurbsSurface {
                order: [3, 3],
                count: [9, 5],
                knots: [
                    vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.],
                    vec![0., 0., 1., 1., 2., 2.],
                ],
                cvs,
                rational: true,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        Geometry::Brep {
            faces: vec![face],
            edges: Vec::new(),
        }
    }

    /// The sphere with its points on and nothing selected; four views, the first is Top.
    fn points_on() -> (App, [u8; 16]) {
        let mut a = four_views();
        a.scene.active = 0;
        a.history.add(&mut a.scene.doc, sphere()).unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        a.sync();
        let id = a.scene.doc.objects[0].id;
        assert_eq!(a.control_points(&id).len(), 45);
        (a, id)
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// The culled points in view 0, and whether it draws just the others.
    fn culled(a: &App, id: [u8; 16]) -> Vec<usize> {
        let (cam, p) = (a.scene.views[0].camera, a.control_points(&id));
        let mut v: Vec<usize> = a.culled_points(&cam, &id, &p).into_iter().collect();
        v.sort_unstable();
        let drawn = a.hud.marks.points.iter();
        let drawn = drawn.filter(|m| cam.contains(m.0 .0, m.0 .1)).count();
        assert_eq!(drawn, p.len() - v.len(), "the points drawn");
        v
    }

    fn row(j: usize) -> Vec<usize> {
        (0..9).map(|i| 5 * i + j).collect()
    }

    /// A rectangle over the whole of view 0.
    fn window(a: &mut App) -> Vec<usize> {
        let c = a.scene.views[0].camera;
        a.press_with(c.x0 + 3.0, c.y0 + c.height - 3.0, false, false);
        a.release(c.x0 + c.width - 3.0, c.y0 + 30.0);
        let mut v: Vec<usize> = a.sel_points.iter().map(|p| p.1).collect();
        v.sort_unstable();
        v
    }

    /// Turns view 0, a parallel one, to look down or up.
    fn look(a: &mut App, down: bool) {
        let cam = &mut a.scene.views[0].camera;
        cam.rotation = [[0., 1., 0., 0.], [1., 0., 0., 0.]][usize::from(down)];
        let want = [0.0, 0.0, if down { -1.0 } else { 1.0 }];
        assert_eq!((cam.parallel, cam.forward()), (true, want));
        a.sync();
    }

    /// The runs of the polygon drawn in view 0.
    fn runs(a: &App) -> usize {
        let c = a.scene.views[0].camera;
        let polygon = a.hud.marks.polygon.iter();
        let here = polygon.filter(|m| m.0 == [c.x0, c.y0, c.width, c.height]);
        here.count()
    }

    /// Acceptance: seen from the top the points whose normal faces down are gone and are not
    /// picked, the others stay; from the bottom it is the other way round. The poles have no
    /// normal and the equator's is square to the view, so both stay.
    #[test]
    fn the_far_side_of_a_sphere_is_culled_view_by_view() {
        let (mut a, id) = points_on();
        assert!(culled(&a, id).is_empty());
        assert_eq!(window(&mut a).len(), 45);
        a.sel_points.clear();
        typed(&mut a, "CullControlPolygon\nEnable\n");
        assert_eq!(last(&a), "Control polygon culling is enabled.");
        for (down, far, near) in [(true, 1, 3), (false, 3, 1), (true, 1, 3)] {
            look(&mut a, down);
            assert_eq!(culled(&a, id), row(far), "down: {down}");
            // The rows below and above the equator are at the same place in this view.
            let (cam, p) = (a.scene.views[0].camera, a.control_points(&id));
            let (x, y) = snap::project(&cam, p[5 + near]).unwrap();
            let gone = snap::project(&cam, p[5 + far]).unwrap();
            assert!((x - gone.0).hypot(y - gone.1) < 1e-6);
            let hit = a.grip_at(x, y).expect("a point").1;
            assert_ne!(hit, 5 + far, "down: {down}: the culled point is picked");
            a.click(x, y);
            assert_eq!(a.sel_points, [(id, hit)], "down: {down}: clicked");
            a.sel_points.clear();
            let all: Vec<usize> = (0..45).filter(|k| k % 5 != far).collect();
            assert_eq!(window(&mut a), all, "down: {down}: window");
            a.sel_points.clear();
        }
    }

    /// Acceptance: Disable gives all points back; the stored geometry and the Undo history
    /// are as they were.
    #[test]
    fn disable_restores_all_points_and_nothing_is_recorded() {
        let (mut a, id) = points_on();
        let state = |a: &App| {
            let d = &a.history.authority.as_ref().unwrap().doc;
            let g = d.object(hd::Id(id)).unwrap().geometry.clone();
            (d.undo_count(), d.revision(), g, a.scene.doc.objects.clone())
        };
        let before = state(&a);
        assert_eq!(runs(&a), 14, "9 rows and 5 columns");
        typed(&mut a, "CullControlPolygon\nEnable\n");
        assert_eq!(culled(&a, id), row(1));
        assert_eq!(runs(&a), 13, "the ring of the far points goes");
        typed(&mut a, "CullControlPolygon\nDisable\n");
        assert_eq!(last(&a), "Control polygon culling is disabled.");
        assert!(culled(&a, id).is_empty());
        assert_eq!(runs(&a), 14);
        assert!(state(&a) == before, "the document changed");
    }

    #[test]
    fn enter_toggles_and_esc_keeps() {
        let (mut a, _) = points_on();
        typed(&mut a, "CullControlPolygon\n");
        assert_eq!(
            a.prompt(),
            "Control polygon culling is disabled. New value <Toggle> ( Enable  Disable  Toggle ):"
        );
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Control polygon culling is enabled.");
        typed(&mut a, "CullControlPolygon\nEnable\n");
        assert!(a.cull.on, "enabled again");
        typed(&mut a, "CullControlPolygon\n\u{1b}");
        assert!(a.cull.on, "Esc");
        assert!(a.nzc.is_none());
        typed(&mut a, "CullControlPolygon\nToggle\n");
        assert!(!a.cull.on);
    }

    /// In a perspective view the line of sight goes to each point: from 20 above, the
    /// equator's points lie on the far side too.
    #[test]
    fn a_perspective_view_looks_along_the_ray_to_each_point() {
        let (mut a, id) = points_on();
        typed(&mut a, "CullControlPolygon\nEnable\n");
        let cam = &mut a.scene.views[0].camera;
        (cam.parallel, cam.target, cam.distance) = (false, [0.0; 3], 20.0);
        let eye = cam.eye();
        assert!((eye[2] - 20.0).abs() < 1e-9, "{eye:?}");
        a.sync();
        let p = a.control_points(&id);
        let cam = a.scene.views[0].camera;
        let mut far: Vec<usize> = a.culled_points(&cam, &id, &p).into_iter().collect();
        far.sort_unstable();
        let mut want = [row(1), row(2)].concat();
        want.sort_unstable();
        assert_eq!(far, want);
    }

    /// Points selected before stay selected when they are culled; a curve keeps its points.
    #[test]
    fn selected_points_stay_selected_and_curves_are_not_culled() {
        let (mut a, id) = points_on();
        a.sel_points = vec![(id, 1), (id, 3)];
        typed(&mut a, "CullControlPolygon\nEnable\n");
        assert_eq!(culled(&a, id), row(1));
        assert_eq!(a.sel_points, [(id, 1), (id, 3)]);
        typed(&mut a, "Curve\n0,0,0\n2,2,0\n4,0,0\n6,2,0\n\n");
        let c = a.scene.doc.objects.last().unwrap().id;
        let (cam, p) = (a.scene.views[0].camera, a.control_points(&c));
        assert_eq!(p.len(), 4);
        assert!(a.culled_points(&cam, &c, &p).is_empty());
    }

    /// After an edit the sides are those of the new shape, and during a Gumball drag those of
    /// the shape as it is shown.
    #[test]
    fn a_turned_sphere_shows_its_other_side() {
        let (mut a, id) = points_on();
        typed(&mut a, "CullControlPolygon\nEnable\n");
        assert_eq!(culled(&a, id), row(1));
        a.scene.selected = vec![0];
        if !a.hud.flag("gumball") {
            a.hud.toggle("gumball");
        }
        a.sync();
        let cam = a.scene.views[0].camera;
        let w = a.gumball_widget(0).expect("a Gumball");
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == narwhal_host_gumball::KIND_MOVE && h.axis == 0)
            .unwrap();
        let line = &h.hot[0];
        let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
        a.press_with(x, y, false, false);
        a.cursor(x + 20.0, y);
        // Half a turn about x in place of the move.
        let turned = [
            1., 0., 0., 0., 0., -1., 0., 0., 0., 0., -1., 0., 0., 0., 0., 1.,
        ];
        a.gum.as_mut().expect("dragging").total = turned;
        let p = a.control_points(&id);
        assert!(p[1][2] > 4.0, "the row is up while the drag runs");
        let far = a.culled_points(&cam, &id, &p);
        assert_eq!(far, row(3).into_iter().collect());
        a.gum = None;
        a.scene.selected = vec![0];
        typed(&mut a, "Rotate3D\n0,0,0\n1,0,0\n180\n");
        assert!(a.control_points(&id)[1][2] > 4.0, "{}", last(&a));
        assert_eq!(culled(&a, id), row(3));
    }

    /// A face stored as reversed looks to the other side than its surface.
    #[cfg(feature = "exact")]
    #[test]
    fn a_reversed_face_shows_its_other_side() {
        const HOLED: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[9,0,0],[9,9,0],[0,9,0],[0,0,0]]}],[{"ctype":"circle","center":[4,4,0],"normal":[0,0,1],"xaxis":[1,0,0],"radius":2}]]}"#;
        let mut a = four_views();
        a.scene.active = 0;
        let face = Geometry::Solid(crate::exact::Source::Recipe(HOLED.into()));
        a.history.add(&mut a.scene.doc, face).unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\nCullControlPolygon\nEnable\n");
        let id = a.scene.doc.objects[0].id;
        let up = culled(&a, id);
        a.scene.selected = vec![0];
        typed(&mut a, "Dir\nFlipAll\n\n");
        let down = culled(&a, id);
        assert_eq!((up.len(), down.len()), (0, 4), "{}", last(&a));
    }

    #[test]
    fn a_segment_goes_when_both_its_ends_do() {
        let run = [4, 5, 6, 7, 8, 9];
        let on = |gone: &[usize]| {
            let gone: HashSet<usize> = gone.iter().copied().collect();
            shown_runs(&run, &gone)
                .iter()
                .map(|r| r.to_vec())
                .collect::<Vec<_>>()
        };
        assert_eq!(on(&[]), [run.to_vec()]);
        assert_eq!(on(&[6]), [run.to_vec()]);
        assert_eq!(on(&[6, 7]), [vec![4, 5, 6], vec![7, 8, 9]]);
        assert_eq!(on(&[4, 5, 6]), [vec![6, 7, 8, 9]]);
        assert_eq!(on(&run), Vec::<Vec<usize>>::new());
    }
}
