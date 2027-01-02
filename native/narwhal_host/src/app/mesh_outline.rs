//! SPDX-License-Identifier: GPL-3.0-or-later
//! MeshOutline (#1556): the outline of the selected meshes, surfaces and polysurfaces, as
//! they are seen in the active PARALLEL view, as closed polylines on its construction plane
//! (`pure_core::planar_union`: all faces put onto the plane along the view and united).
//! Holes are loops of their own. The objects stay. ONE Undo step for all loops.
//!
//! * A mesh is used as it is: its outline is exact.
//! * A surface, polysurface or solid is outlined through a render mesh. That route is named
//!   `approx`, and the largest distance of that mesh from the exact object is reported.
//!
//! OURS: the wording; the render mesh lies within 1/10000 of the object's bounding-box
//! diagonal, or within the model tolerance where that is more; in a view at an angle to the
//! construction plane the distance reported is the one on the plane; a loop that is nowhere
//! wider than the model tolerance (or twice that distance) is left out, as a slit between
//! faces that were meshed apart would be one. No options.
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mesh_reduce::triangles_of;
use narwhal_pure_core::planar_union::outline;

const NAME: &str = "MeshOutline";

/// The way straight down onto a construction plane along a view.
struct Onto {
    plane: [P3; 4],
    along: P3,
    /// How much longer a distance across the view can be on the plane.
    longer: f64,
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

impl Onto {
    fn new(plane: [P3; 4], view: P3) -> Result<Self, String> {
        let steep = dot(view, plane[3]);
        if steep.abs() < 1e-3 {
            return Err(
                "the view looks along the construction plane; turn the view or the \
                        plane"
                    .into(),
            );
        }
        // A plan view: along the normal itself, free of the camera's rounding.
        let plan = steep.abs() > 1.0 - 1e-12;
        Ok(Self {
            plane,
            along: if plan { plane[3] } else { view },
            longer: if plan { 1.0 } else { 1.0 / steep.abs() },
        })
    }

    fn flat(&self, p: P3) -> [f64; 2] {
        let [o, x, y, z] = self.plane;
        let d: P3 = std::array::from_fn(|k| p[k] - o[k]);
        let s = dot(d, z) / dot(self.along, z);
        let q: P3 = std::array::from_fn(|k| d[k] - s * self.along[k]);
        [dot(q, x), dot(q, y)]
    }

    fn lifted(&self, p: [f64; 2]) -> P3 {
        let [o, x, y, _] = self.plane;
        std::array::from_fn(|k| o[k] + x[k] * p[0] + y[k] * p[1])
    }
}

/// The triangles of one object, and how far they may be from it.
struct Faces {
    points: Vec<P3>,
    triangles: Vec<[u32; 3]>,
    away: Option<f64>,
}

impl App {
    pub(super) fn mesh_outline(&mut self, ids: &[hd::Id]) -> Changed {
        match self.mesh_outline_of(ids) {
            Ok((lines, changed)) => {
                let text: Vec<_> = lines.into_iter().map(|l| format!("{NAME}: {l}")).collect();
                self.curve_tool_end(text.join("\n"), changed)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false),
        }
    }

    fn mesh_outline_of(&mut self, ids: &[hd::Id]) -> Result<(Vec<String>, bool), String> {
        let camera = self.scene.camera();
        if !camera.parallel {
            return Err("a perspective view is not implemented yet; use a parallel view".into());
        }
        let view = crate::camera::rotate(camera.rotation, [0.0, 0.0, -1.0]);
        let onto = Onto::new(camera.cplane, view)?;
        self.ensure_authority()?;
        let tolerance = self.model_tolerance();
        let (mut lines, mut points, mut triangles) = (Vec::new(), Vec::new(), Vec::new());
        let mut width = tolerance;
        for &id in ids {
            let name = self.label_of(id);
            let faces = match self.faces_to_outline(id, &name, tolerance) {
                Ok(f) => f,
                Err(e) => {
                    lines.push(format!("'{name}' {e}; left out"));
                    continue;
                }
            };
            if let Some(away) = faces.away {
                let away = away * onto.longer;
                width = width.max(2.0 * away);
                lines.push(format!(
                    "'{name}' is outlined through its render mesh (route approx, within {} of \
                     the exact outline)",
                    py_format_g(away)
                ));
            }
            let base = points.len() as u32;
            points.extend(faces.points.iter().map(|p| onto.flat(*p)));
            let moved = faces.triangles.iter().map(|t| t.map(|i| i + base));
            triangles.extend(moved);
        }
        if triangles.is_empty() {
            lines.push("nothing added".into());
            return Ok((lines, false));
        }
        let loops = outline(&points, &triangles, width).ok_or("a face has no valid corners")?;
        let n = loops.len();
        if n == 0 {
            lines.push("the faces cover no area in this view; nothing added".into());
            return Ok((lines, false));
        }
        let curves = (loops.into_iter())
            .map(|mut l| {
                l.push(l[0]);
                let l: Vec<P3> = l.into_iter().map(|p| onto.lifted(p)).collect();
                Geometry::Curve(crate::geom::polyline(&l))
            })
            .collect();
        self.add_named(NAME, curves, vec![None; n])?;
        let s = if n == 1 { "" } else { "s" };
        lines.push(format!("added {n} closed polyline{s}"));
        Ok((lines, true))
    }

    /// The faces of object `id`: a mesh's own, else those of a render mesh.
    fn faces_to_outline(&self, id: hd::Id, name: &str, tolerance: f64) -> Result<Faces, String> {
        let g = self.geometry_of(id).ok_or("is gone")?;
        match &g {
            Geometry::Mesh { .. } => {
                let doc = &self
                    .history
                    .authority
                    .as_ref()
                    .ok_or("has no document")?
                    .doc;
                let (points, faces) =
                    (doc.mesh_faces(id)).map_err(|e| format!("({})", e.message().trim()))?;
                let triangles = triangles_of(&points, &faces);
                Ok(Faces {
                    points,
                    triangles,
                    away: None,
                })
            }
            Geometry::Brep { .. } | Geometry::Solid(_) => {
                let (lo, hi) = self
                    .mesh_extent(id, &g)
                    .map_err(|e| format!("cannot be meshed ({e})"))?;
                let size = (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>().sqrt();
                let away = tolerance.max(1e-4 * size);
                let (points, triangles) = super::mesh_convert::render_mesh(name, &g, away)
                    .map_err(|e| format!("cannot be meshed ({e})"))?;
                Ok(Faces {
                    points,
                    triangles,
                    away: Some(away),
                })
            }
            _ => Err("is not a mesh, surface or polysurface".into()),
        }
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
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// The active view named `name`.
    fn view(a: &mut App, name: &str) {
        a.scene.active = (a.scene.views.iter().position(|v| v.name == name)).expect(name);
        a.scene.camera_mut().parallel = true;
    }

    fn select_all(a: &mut App) {
        a.scene.selected = (0..a.scene.doc.objects.len() as u32).collect();
    }

    /// The corners of every curve, the first one again at the end.
    fn loops(a: &App) -> Vec<Vec<P3>> {
        (a.scene.doc.objects.iter())
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => {
                    assert_eq!(c.order, 2);
                    let p: Vec<P3> = c.cvs.chunks(4).map(|h| [h[0], h[1], h[2]]).collect();
                    assert_eq!(p[0], p[p.len() - 1], "closed");
                    Some(p)
                }
                _ => None,
            })
            .collect()
    }

    /// Signed area seen from the top.
    fn area(p: &[P3]) -> f64 {
        let two = |w: &[P3]| w[0][0] * w[1][1] - w[1][0] * w[0][1];
        p.windows(2).map(two).sum::<f64>() / 2.0
    }

    fn has(p: &[P3], q: P3) -> bool {
        p.iter()
            .any(|p| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-12))
    }

    #[test]
    fn a_mesh_box_from_the_top_is_one_exact_rectangle() {
        let mut a = app();
        typed(
            &mut a,
            "MeshBox\nXCount=3\nYCount=2\nZCount=2\n1,2,5\n4,8,5\n4\n",
        );
        view(&mut a, "Top");
        select_all(&mut a);
        let n = undos(&a);
        typed(&mut a, "MeshOutline\n");
        assert!(
            said(&a).ends_with("MeshOutline: added 1 closed polyline"),
            "{}",
            said(&a)
        );
        assert!(!said(&a).contains("approx"));
        let got = loops(&a);
        assert_eq!((got.len(), got[0].len()), (1, 5), "{got:?}");
        for q in [[1., 2., 0.], [4., 2., 0.], [4., 8., 0.], [1., 8., 0.]] {
            assert!(has(&got[0], q), "{q:?} in {got:?}");
        }
        assert_eq!(undos(&a), n + 1);
        assert_eq!(a.scene.doc.objects.len(), 2, "the mesh stays");
    }

    #[test]
    fn a_mesh_torus_from_the_top_is_an_outer_loop_and_a_hole() {
        let mut a = app();
        typed(&mut a, "MeshTorus\n0,0,0\n5\n1\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", said(&a));
        view(&mut a, "Top");
        select_all(&mut a);
        typed(&mut a, "MeshOutline\n");
        let mut got: Vec<f64> = loops(&a).iter().map(|l| area(l)).collect();
        got.sort_by(f64::total_cmp);
        assert_eq!(got.len(), 2, "{}", said(&a));
        // Polygons in the circles of radius 4 and 6.
        let pi = std::f64::consts::PI;
        assert!(
            got[0] < -0.8 * 16.0 * pi && got[0] > -1.01 * 16.0 * pi,
            "{got:?}"
        );
        assert!(got[1] > 0.8 * 36.0 * pi && got[1] < 36.0 * pi, "{got:?}");
    }

    #[test]
    fn overlapping_boxes_are_one_outline_and_one_undo() {
        let mut a = app();
        typed(
            &mut a,
            "MeshBox\nXCount=2\nYCount=2\nZCount=2\n0,0,0\n4,4,0\n1\n",
        );
        typed(
            &mut a,
            "MeshBox\nXCount=1\nYCount=1\nZCount=1\n3,1,7\n6,9,7\n2\n",
        );
        typed(
            &mut a,
            "MeshBox\nXCount=1\nYCount=1\nZCount=1\n20,0,0\n21,1,0\n2\n",
        );
        view(&mut a, "Top");
        select_all(&mut a);
        let n = undos(&a);
        typed(&mut a, "MeshOutline\n");
        let mut got = loops(&a);
        got.sort_by_key(Vec::len);
        assert_eq!(got.iter().map(Vec::len).collect::<Vec<_>>(), [5, 9]);
        assert!(has(&got[1], [4., 1., 0.]) && has(&got[1], [3., 4., 0.]));
        assert!((area(&got[1]).abs() - (16.0 + 24.0 - 3.0)).abs() < 1e-12);
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert!(loops(&a).is_empty());
        assert_eq!(a.scene.doc.objects.len(), 3);
    }

    /// A camera that looks straight down but for its rounding leaves the corners as they are.
    #[test]
    fn a_plan_view_adds_no_rounding_of_the_camera() {
        let world = [[0.; 3], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        let onto = Onto::new(world, [1e-7, 0., -1.]).unwrap();
        assert_eq!(onto.flat([1., 2., 1000.]), [1., 2.]);
        let turned = Onto::new(world, [0.6, 0., -0.8]).unwrap();
        let [x, y] = turned.flat([1., 2., 4.]);
        assert!((x - 4.).abs() < 1e-12 && y == 2., "{x} {y}");
    }

    /// The route is named, and its bound holds against the exact circle.
    #[test]
    fn a_sphere_is_named_approximate_and_lies_within_its_bound() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "Sphere\n3,-2,1\n5\n");
        view(&mut a, "Top");
        select_all(&mut a);
        typed(&mut a, "MeshOutline\n");
        let text = said(&a);
        let bound = text.split("(route approx, within ").nth(1).expect(&text);
        let bound: f64 = bound.split(' ').next().unwrap().parse().unwrap();
        assert_eq!(bound, a.model_tolerance(), "{text}");
        let got = loops(&a);
        assert_eq!(got.len(), 1, "{text}");
        for w in got[0].windows(2) {
            for t in [0.0, 0.5] {
                let p: P3 = std::array::from_fn(|k| w[0][k] + t * (w[1][k] - w[0][k]));
                let away = ((p[0] - 3.0).hypot(p[1] + 2.0) - 5.0).abs();
                assert!(away <= bound, "{away} > {bound}");
                assert_eq!(p[2], 0.0);
            }
        }
        assert!(area(&got[0]) > 0.99 * 25.0 * std::f64::consts::PI);
    }

    /// An untrimmed surface that no exact kernel is needed for goes the same way.
    #[test]
    fn a_flat_surface_is_outlined_through_its_render_mesh() {
        let mut a = app();
        let cv = [[0., 0., 3.], [0., 5., 3.], [2., 0., 3.], [2., 5., 3.]].concat();
        let s = hd::build::nurbs_surface(false, [2, 2], [2, 2], &cv, &[0., 1.], &[0., 1.]).unwrap();
        a.ensure_authority().unwrap();
        let authority = a.history.authority.as_mut().unwrap();
        let layer = authority.layer().unwrap();
        let object = authority.doc.new_object(s, layer).unwrap();
        authority.step("Add", |t| t.add_object(object)).unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        view(&mut a, "Top");
        select_all(&mut a);
        typed(&mut a, "MeshOutline\n");
        assert!(said(&a).contains("route approx"), "{}", said(&a));
        let got = loops(&a);
        assert_eq!((got.len(), got[0].len()), (1, 5), "{got:?}");
        assert!((area(&got[0]).abs() - 10.0).abs() < 1e-12);
    }

    /// Along the view, not along the plane's normal, and onto the plane of the view.
    #[test]
    fn a_turned_view_is_put_onto_its_own_plane_along_the_view() {
        let mut a = app();
        typed(
            &mut a,
            "MeshBox\nXCount=1\nYCount=1\nZCount=1\n1,2,5\n4,8,5\n4\n",
        );
        view(&mut a, "Front");
        let plane = a.scene.camera().cplane;
        select_all(&mut a);
        typed(&mut a, "MeshOutline\n");
        let got = loops(&a);
        assert_eq!(got.len(), 1, "{}", said(&a));
        for q in [[1., 0., 5.], [4., 0., 5.], [4., 0., 9.], [1., 0., 9.]] {
            assert!(has(&got[0], q), "{q:?} in {got:?} on {plane:?}");
        }
        typed(&mut a, "Undo\n");
        // The top view turned: a corner lands where its line of sight meets the plane.
        view(&mut a, "Top");
        a.scene.camera_mut().orbit(150.0, 100.0);
        a.scene.camera_mut().parallel = true;
        let d = crate::camera::rotate(a.scene.camera().rotation, [0.0, 0.0, -1.0]);
        assert!(d[2].abs() < 0.99, "turned: {d:?}");
        select_all(&mut a);
        typed(&mut a, "MeshOutline\n");
        let got = loops(&a);
        assert_eq!(
            (got.len(), got[0].len()),
            (1, 7),
            "six corners of a box: {got:?}"
        );
        let corners = (0..8).map(|k| {
            let p = [[1., 4.][k & 1], [2., 8.][k >> 1 & 1], [5., 9.][k >> 2]];
            let s = p[2] / d[2];
            [p[0] - s * d[0], p[1] - s * d[1], 0.0]
        });
        let near = |q: P3| {
            got[0]
                .iter()
                .any(|p| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-9))
        };
        assert_eq!(corners.filter(|q| near(*q)).count(), 6);
    }

    #[test]
    fn what_has_no_outline_is_named_and_changes_nothing() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        view(&mut a, "Top");
        let n = undos(&a);
        select_all(&mut a);
        typed(&mut a, "MeshOutline\n");
        assert!(said(&a).contains("is not a mesh, surface or polysurface; left out"));
        assert!(said(&a).ends_with("MeshOutline: nothing added"));
        typed(
            &mut a,
            "MeshBox\nXCount=1\nYCount=1\nZCount=1\n1,2,5\n4,8,5\n4\n",
        );
        select_all(&mut a);
        a.scene.camera_mut().parallel = false;
        let before = a.scene.doc.objects.len();
        typed(&mut a, "MeshOutline\n");
        assert!(said(&a).contains("a perspective view is not implemented yet"));
        // The plane seen from its edge.
        view(&mut a, "Top");
        a.scene.camera_mut().cplane = crate::camera::CPLANE_FRONT;
        select_all(&mut a);
        typed(&mut a, "MeshOutline\n");
        assert!(
            said(&a).ends_with("turn the view or the plane; nothing added"),
            "{}",
            said(&a)
        );
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (before, n + 1));
        // Picked after the command; Esc ends it.
        a.scene.selected.clear();
        typed(&mut a, "MeshOutline\n");
        assert_eq!(
            a.prompt(),
            "Select meshes, surfaces or polysurfaces to outline:"
        );
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
    }
}
