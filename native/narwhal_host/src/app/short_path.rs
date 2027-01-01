// SPDX-License-Identifier: GPL-3.0-or-later
//! ShortPath (#91): the shortest curve on a surface between two picked points.
//!
//! Select one surface, polysurface or solid, then the start point and the end point. Each is
//! moved onto the exact surface; the face nearest to the start is the one the path is on. The
//! command adds ONE curve, one Undo step, and leaves nothing selected. The search is
//! `narwhal_pure_core::short_path`.
//!
//! APPROX (named, deviation reported): the curve is fitted to the path within the model
//! tolerance; on a plane it is the exact line.
//!
//! OURS (flagged): an end on another face, and a path that would leave the face or go over a
//! hole in it, are refused by name and the end is asked again; meshes and curves are refused;
//! there is no preview; the object name base `Curve` and the wording.
use super::*;
use crate::app::apply_crv::curve_net;
use crate::document::Face;
use narwhal_pure_core::fit_to_surface::Surface;
use narwhal_pure_core::mapped_fit::Net;
use narwhal_pure_core::short_path::{shortest, Refusal};
use std::rc::Rc;

const NAME: &str = "ShortPath";

#[derive(Default)]
pub(super) struct Session {
    /// The faces of the chosen object (empty: at the object step).
    faces: Vec<Rc<Surface>>,
    /// The face of the start, and the start on it.
    start: Option<(usize, P3)>,
}

impl Session {
    pub(super) fn wants_object(&self) -> bool {
        self.faces.is_empty()
    }

    pub(super) fn prompt(&self) -> &'static str {
        match (self.faces.is_empty(), self.start) {
            (true, _) => "Select surface:",
            (_, None) => "Start of shortest path:",
            _ => "End of shortest path:",
        }
    }

    /// The face nearest to `q`, the distance, and the point of it. `first` wins a tie within
    /// `near`.
    fn on_face(&self, q: P3, first: Option<usize>, near: f64) -> Option<(usize, P3)> {
        let all: Vec<(usize, f64, P3)> = (self.faces.iter().enumerate())
            .filter_map(|(k, f)| f.nearest(q).map(|(p, d)| (k, d, p)))
            .collect();
        let best = all.iter().min_by(|a, b| a.1.total_cmp(&b.1))?;
        let own = all.iter().find(|f| Some(f.0) == first);
        let (k, _, p) = own.filter(|f| f.1 <= best.1 + near).unwrap_or(best);
        Some((*k, *p))
    }
}

fn exact(face: &Face) -> Option<Surface> {
    let s = &face.surface;
    let net = Net {
        order: s.order,
        count: s.count,
        knots: s.knots.clone(),
        cvs: s.cvs.clone(),
    };
    let loops = face.uv_loops.iter();
    let loops: Vec<Vec<Net>> = loops.map(|l| l.iter().map(curve_net).collect()).collect();
    Surface::new(&net)?.trimmed(&loops)
}

impl App {
    fn short_path(&mut self) -> &mut Session {
        &mut self.crv_tool.as_mut().expect("running").short_path
    }

    /// The object step: one surface, polysurface or solid.
    pub(super) fn short_path_objects(&mut self, ids: &[hd::Id]) -> Changed {
        let [id] = *ids else {
            return self.curve_tool_say(format!("{NAME}: select one surface"), false);
        };
        let faces = match self.short_path_faces(id) {
            Ok(f) => f,
            Err(e) => {
                let name = self.label_of(id);
                return self.curve_tool_say(format!("{NAME}: '{name}' {e}"), false);
            }
        };
        self.scene.selected.clear();
        let r = self.crv_tool.as_mut().expect("running");
        r.first = Some(id);
        r.short_path.faces = faces;
        self.ask_curve_tool();
        quiet()
    }

    /// The object's exact faces, as the document has them, with their trims.
    fn short_path_faces(&self, id: hd::Id) -> Result<Vec<Rc<Surface>>, String> {
        let no = || "is not a surface, polysurface or solid".to_string();
        if !matches!(
            self.geometry_of(id),
            Some(Geometry::Brep { .. } | Geometry::Solid(_))
        ) {
            return Err(no());
        }
        let d = &self
            .history
            .authority
            .as_ref()
            .ok_or("has no document")?
            .doc;
        if d.object(id)
            .is_some_and(|o| o.geometry.user_string(hd::DOCUMENT_FORM_KEY) == Some("triangulated"))
        {
            return Err("has no exact form in this build; its triangles are not used".into());
        }
        let shown = d.display(id).map_err(|e| e.message().to_string())?;
        let Some(Geometry::Brep { faces, .. }) = crate::authority::from_display(shown) else {
            return Err(no());
        };
        let faces: Option<Vec<_>> = faces.iter().map(|f| exact(f).map(Rc::new)).collect();
        faces
            .filter(|f| !f.is_empty())
            .ok_or_else(|| "has invalid data".into())
    }

    /// The start, then the end: the path is added and the command ends.
    pub(super) fn short_path_point(&mut self, q: P3) -> Changed {
        let tolerance = self.model_tolerance();
        let s = self.short_path();
        let first = s.start.map(|f| f.0);
        let Some((k, p)) = s.on_face(q, first, tolerance) else {
            return self.curve_tool_say(format!("{NAME}: no surface is there"), false);
        };
        let Some((face, start)) = s.start else {
            s.start = Some((k, p));
            self.ask_curve_tool();
            return quiet();
        };
        if k != face {
            let e = "that point is on another face; a path across faces is not supported";
            return self.curve_tool_say(format!("{NAME}: {e}"), false);
        }
        let surface = s.faces[face].clone();
        let path = match shortest(&surface, start, p, tolerance) {
            Ok(path) => path,
            Err(e) => {
                let e = match e {
                    Refusal::Invalid => "the surface has invalid data",
                    Refusal::Same => "the two points are the same",
                    Refusal::Leaves => {
                        "the shortest path would leave the face or go over a hole in it"
                    }
                    Refusal::Unsettled => "no shortest path was found within the tolerance",
                    Refusal::TooFine => "the tolerance would need too many control points",
                };
                return self.curve_tool_say(format!("{NAME}: {e}; pick another end"), false);
            }
        };
        let [knots, _] = path.curve.knots;
        let curve = NurbsCurve {
            order: path.curve.order[0],
            knots,
            cvs: path.curve.cvs,
            rational: false,
        };
        if let Err(e) = self.add_named("Curve", vec![Geometry::Curve(curve)], vec![None]) {
            return self.curve_tool_end(format!("{NAME}: {e}"), false);
        }
        let how = if path.deviation == 0.0 {
            "exact line".to_string()
        } else {
            approx_deviation(path.deviation)
        };
        let tie = if path.tie {
            "; another way is just as short"
        } else {
            ""
        };
        let length = narwhal_pure_core::coords_message::py_format_g(path.length);
        let msg = format!("{NAME}: curve added, length {length} ({how}){tie}");
        self.curve_tool_end(msg, true)
    }

    /// A click: the object at the object step, else the point of the surface under it.
    pub(super) fn short_path_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        let id = hd::Id(self.scene.doc.objects[k as usize].id);
        let r = self.crv_tool.as_ref().expect("running");
        if r.short_path.wants_object() {
            return self.short_path_objects(&[id]);
        }
        if let Some(s) = self.snapped(x, y).filter(|s| s.kind.is_some()) {
            return self.short_path_point(s.point);
        }
        let Some(cam) = self.view_camera(x, y).copied() else {
            return Changed::default();
        };
        match crate::pick::pick_face(&cam, &self.scene.shaded, x, y) {
            Some((owner, far)) if owner == k && r.first == Some(id) => {
                let (o, d) = cam.ray(x, y);
                self.short_path_point(std::array::from_fn(|c| o[c] + far * d[c]))
            }
            _ => self.curve_tool_say(format!("{NAME}: pick a point on the surface"), false),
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
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn curves(a: &App) -> Vec<NurbsCurve> {
        (a.scene.doc.objects.iter())
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    fn face(order: [usize; 2], knots: [Vec<f64>; 2], cvs: Vec<f64>, rational: bool) -> Face {
        Face {
            surface: crate::document::NurbsSurface {
                order,
                count: [0, 1].map(|d| knots[d].len() + 2 - order[d]),
                knots,
                cvs,
                rational,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }
    }

    /// Radius 2 about the z axis, z from 0 to 6, its seam at y = 0, x > 0.
    fn tube() -> Face {
        let h = 0.5f64.sqrt();
        let ring = [
            [1., 0., 1.],
            [1., 1., h],
            [0., 1., 1.],
            [-1., 1., h],
            [-1., 0., 1.],
            [-1., -1., h],
            [0., -1., 1.],
            [1., -1., h],
            [1., 0., 1.],
        ];
        let cvs = ring
            .iter()
            .flat_map(|[x, y, w]| [0.0, 6.0].map(|z| [2. * x * w, 2. * y * w, z * w, *w]));
        let around = vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];
        face(
            [3, 2],
            [around, vec![0., 1.]],
            cvs.flatten().collect(),
            true,
        )
    }

    /// The flat square from `(x, 0, 0)` to `(x + 10, 10, 0)`.
    fn flat(x: f64) -> Face {
        let p = [[x, 0.], [x, 10.], [x + 10., 0.], [x + 10., 10.]];
        let cvs = p.iter().flat_map(|p| [p[0], p[1], 0., 1.]).collect();
        face([2, 2], [vec![0., 10.], vec![0., 10.]], cvs, false)
    }

    fn add(a: &mut App, faces: Vec<Face>) {
        let edges = Vec::new();
        let g = Geometry::Brep { faces, edges };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
    }

    fn ends(c: &NurbsCurve) -> [P3; 2] {
        let n = nurbs(c).unwrap();
        let (a, b) = n.domain();
        [n.point(a), n.point(b)]
    }

    /// The prompts in order; the path goes over the seam the short way, lies on the surface,
    /// starts and ends in the picks moved onto it, and is one Undo step.
    #[test]
    fn it_draws_the_helix_over_the_seam_in_one_undo_step() {
        let mut a = app();
        add(&mut a, vec![tube()]);
        let n = undos(&a);
        typed(&mut a, "ShortPath\n");
        assert_eq!(a.prompt(), "Select surface:");
        a.scene.selected = vec![0];
        typed(&mut a, "\n");
        assert_eq!(a.prompt(), "Start of shortest path:");
        assert!(a.scene.selected.is_empty());
        // 3 and 4 along x and y: a point 5 from the axis, moved onto radius 2.
        typed(&mut a, "4,3,1\n");
        assert_eq!(a.prompt(), "End of shortest path:");
        assert!(a.crv_tool.is_some() && curves(&a).is_empty());
        typed(&mut a, "4,-3,5\n");
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        let c = curves(&a);
        assert_eq!(c.len(), 1, "{}", said(&a));
        let [p, q] = ends(&c[0]);
        assert!(dist(p, [1.6, 1.2, 1.]) < 1e-9 && dist(q, [1.6, -1.2, 5.]) < 1e-9);
        let turn = 2.0 * 0.75f64.atan();
        let long = ((2.0 * turn) * (2.0 * turn) + 16.0).sqrt();
        let tol = a.model_tolerance();
        let curve = nurbs(&c[0]).unwrap();
        let (t0, t1) = curve.domain();
        let way: Vec<P3> = (0..=4000)
            .map(|i| curve.point(t0 + (t1 - t0) * f64::from(i) / 4000.0))
            .collect();
        for p in &way {
            assert!(((p[0] * p[0] + p[1] * p[1]).sqrt() - 2.0).abs() <= tol);
        }
        let got: f64 = way.windows(2).map(|w| dist(w[0], w[1])).sum();
        assert!((got - long).abs() < tol, "{got} {long}");
        let want = format!(
            "ShortPath: curve added, length {} (approximate: largest deviation ",
            narwhal_pure_core::coords_message::py_format_g(long)
        );
        assert!(said(&a).contains(&want), "{}", said(&a));
        assert!(!said(&a).contains("just as short"));
        assert!(a.scene.selected.is_empty());
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert!(curves(&a).is_empty());
        typed(&mut a, "Redo\n");
        assert_eq!(curves(&a), c);
    }

    #[test]
    fn a_plane_gives_the_exact_line_and_opposite_points_are_said_to_tie() {
        let mut a = app();
        add(&mut a, vec![flat(0.)]);
        a.scene.selected = vec![0];
        typed(&mut a, "ShortPath\n1,1,3\n4,5,0\n");
        let end = "ShortPath: curve added, length 5 (exact line)";
        assert!(said(&a).ends_with(end), "{}", said(&a));
        let c = curves(&a);
        assert_eq!((c[0].order, c[0].cvs.len()), (2, 8));
        let [p, q] = ends(&c[0]);
        assert!(dist(p, [1., 1., 0.]) < 1e-12 && dist(q, [4., 5., 0.]) < 1e-12);
        let mut a = app();
        add(&mut a, vec![tube()]);
        a.scene.selected = vec![0];
        typed(&mut a, "ShortPath\n2,0,3\n-2,0,3\n");
        assert!(
            said(&a).ends_with("; another way is just as short"),
            "{}",
            said(&a)
        );
        assert_eq!(curves(&a).len(), 1);
    }

    /// Every refusal keeps the command and the document as they are; the end is asked again.
    #[test]
    fn what_has_no_path_is_refused_by_name_and_the_end_asked_again() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        add(&mut a, vec![flat(20.)]);
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "ShortPath\n");
        let no = "'Line1' is not a surface, polysurface or solid";
        assert!(said(&a).ends_with(no), "{}", said(&a));
        a.scene.selected = vec![0, 1];
        typed(&mut a, "\n");
        assert!(
            said(&a).ends_with("ShortPath: select one surface"),
            "{}",
            said(&a)
        );
        a.scene.selected = vec![1];
        typed(&mut a, "\n22,2,0\n22,2,0\n");
        let no = "the two points are the same; pick another end";
        assert!(said(&a).ends_with(no), "{}", said(&a));
        assert_eq!(a.prompt(), "End of shortest path:");
        assert_eq!((curves(&a).len(), undos(&a)), (1, n));
        typed(&mut a, "30,8,0\n");
        let [p, q] = ends(&curves(&a)[1]);
        assert!(dist(p, [22., 2., 0.]) < 1e-9 && dist(q, [30., 8., 0.]) < 1e-9);
        a.scene.selected = vec![1];
        typed(&mut a, "ShortPath\n22,2,0\n");
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        assert_eq!((curves(&a).len(), undos(&a)), (2, n + 1));
    }

    /// The command line's own objects: a trimmed plane with a hole.
    #[cfg(feature = "exact")]
    #[test]
    fn a_hole_in_the_way_is_refused_and_a_solid_has_its_faces() {
        let mut a = app();
        typed(&mut a, "Rectangle\n0,0,0\n10,10,0\nCircle\n5,5,0\n2\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "PlanarSrf\n");
        let k = a.scene.doc.objects.len() - 1;
        let before = curves(&a).len();
        a.scene.selected = vec![k as u32];
        typed(&mut a, "ShortPath\n1,5,0\n9,5,0\n");
        let no = "the shortest path would leave the face or go over a hole in it; pick another end";
        assert!(said(&a).ends_with(no), "{}", said(&a));
        assert_eq!(curves(&a).len(), before);
        typed(&mut a, "1,9,0\n");
        assert_eq!(curves(&a).len(), before + 1, "{}", said(&a));
        // A box: the end on another face is refused, one on the shared edge is not.
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n10,10,0\n10\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ShortPath\n2,2,10\n10,2,5\n");
        let no = "that point is on another face; a path across faces is not supported";
        assert!(said(&a).ends_with(no), "{}", said(&a));
        assert!(curves(&a).is_empty());
        typed(&mut a, "10,8,10\n");
        assert!(said(&a).ends_with("length 10 (exact line)"), "{}", said(&a));
        let mut a = app();
        typed(&mut a, "Sphere\n0,0,0\n5\n");
        assert!(
            matches!(a.scene.doc.objects[0].geometry, Geometry::Solid(_)),
            "{}",
            said(&a)
        );
        a.scene.selected = vec![0];
        typed(&mut a, "ShortPath\n5,0,0\n0,3,4\n");
        let want =
            narwhal_pure_core::coords_message::py_format_g(5.0 * std::f64::consts::FRAC_PI_2);
        assert!(
            said(&a).contains(&format!("length {want} (approx")),
            "{}",
            said(&a)
        );
    }

    /// Clicks: the object, then the points of the surface under them.
    #[test]
    fn clicks_pick_the_surface_and_points_on_it() {
        let mut a = app();
        add(&mut a, vec![flat(-5.)]);
        typed(&mut a, "ShortPath\n");
        let cam = *a.scene.camera();
        let at = |p| crate::snap::project(&cam, p).unwrap();
        let (x, y) = at([0., 2., 0.]);
        a.short_path_click(x, y);
        assert_eq!(a.prompt(), "Start of shortest path:", "{}", said(&a));
        a.short_path_click(x, y);
        let (x, y) = at([2., 6., 0.]);
        a.short_path_click(x, y);
        let [p, q] = ends(&curves(&a)[0]);
        assert!(
            dist(p, [0., 2., 0.]) < 1e-6 && dist(q, [2., 6., 0.]) < 1e-6,
            "{p:?} {q:?}"
        );
    }

    #[test]
    fn it_has_a_help_line_and_an_enabled_menu_row() {
        use narwhal_host_chrome::content::MenuRow;
        fn row(rows: &[MenuRow]) -> Option<bool> {
            rows.iter().find_map(|r| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    ..
                } if c == "shortpath" => Some(*enabled),
                MenuRow::Submenu { rows, .. } => row(rows),
                _ => None,
            })
        }
        assert!(crate::help_lines::help_line(NAME).is_some());
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&NAME));
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        assert_eq!(menus.iter().find_map(|(_, r)| row(r)), Some(true));
    }
}
