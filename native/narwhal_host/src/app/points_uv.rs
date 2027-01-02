//! SPDX-License-Identifier: GPL-3.0-or-later
//! PointsFromUV (#1463): points of a surface at typed parameters u and v, evaluated on the
//! exact surface (`narwhal_pure_core::evaluate_uv_pt::point_from_uv`), all of one run as ONE
//! Undo step. It is the way back from `EvaluateUVPt` and uses the same surface: the
//! untrimmed NURBS surface of the face, in its own parameters.
//!
//! An exact (OCCT) surface of one face is evaluated on that exact face
//! (`crate::exact::face_point`) over the face's own parameter box; an exact polysurface's
//! faces are not implemented yet.
//!
//! OURS: a polysurface asks for a place on the face when the pick did not give one; Enter at
//! the u prompt ends the run and adds the points, Esc adds nothing; the wording.
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::evaluate_uv_pt::{denormalize_parameter, point_from_uv, surface_domains};
use narwhal_pure_core::nearest::closest_on_nurbs_surface;
use narwhal_pure_core::nurbs_record::SurfaceRecord;

const NAME: &str = "PointsFromUV";

pub(super) struct Session {
    create: bool,
    normalized: bool,
    /// The surface and its domains in u and v.
    face: Option<(Surf, [[f64; 2]; 2])>,
    u: Option<f64>,
    /// How many points were evaluated, and the ones to add.
    count: usize,
    made: Vec<P3>,
}

/// What the parameters are evaluated on.
pub(super) enum Surf {
    /// The untrimmed NURBS surface of a document face.
    Nurbs(SurfaceRecord),
    /// Face `1` (0-based) of the exact shape `0`.
    Exact(std::sync::Arc<[u8]>, usize),
}

impl Default for Session {
    fn default() -> Self {
        Self {
            create: true,
            normalized: false,
            face: None,
            u: None,
            count: 0,
            made: Vec::new(),
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        [
            ("CreatePoint", self.create),
            ("Normalized", self.normalized),
        ]
        .map(|(name, on)| format!("{name}={}", if on { "Yes" } else { "No" }))
        .into()
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        let flag = match option {
            "CreatePoint" => &mut self.create,
            _ => &mut self.normalized,
        };
        *flag = yes(value, *flag).ok_or(format!("{option} must be Yes or No"))?;
        Ok(())
    }

    /// The parameter to type next: its name and its range.
    fn next(&self) -> Option<(&'static str, [f64; 2])> {
        let (_, domains) = self.face.as_ref()?;
        let d = usize::from(self.u.is_some());
        let range = if self.normalized {
            [0.0, 1.0]
        } else {
            domains[d]
        };
        Some((["u", "v"][d], range))
    }

    pub(super) fn prompt(&self, chosen: bool) -> String {
        match self.next() {
            Some((name, [lo, hi])) => {
                let done = match name {
                    "u" if self.count > 0 => ". Press Enter when done",
                    _ => "",
                };
                let (lo, hi) = (py_format_g(lo), py_format_g(hi));
                format!("Parameter {name}, from {lo} to {hi}{done}:")
            }
            None if chosen => "Pick a face of the polysurface:".into(),
            None => "Select surface or polysurface:".into(),
        }
    }

    pub(super) fn wants_face(&self) -> bool {
        self.face.is_none()
    }

    /// Crosses at the points so far.
    pub(super) fn wires(&self, size: f64) -> Vec<Vec<P3>> {
        let cross = |p: &P3| {
            [0, 1, 2].map(|c| {
                let (mut a, mut b) = (*p, *p);
                a[c] -= size;
                b[c] += size;
                vec![a, b]
            })
        };
        self.made.iter().flat_map(cross).collect()
    }
}

/// Is `(u, v)` inside the trims of the face? A face without any is all inside.
pub(in crate::app) fn inside(face: &crate::document::Face, at: [f64; 2]) -> bool {
    let mut crossings = 0;
    for ring in &face.uv_loops {
        let mut line: Vec<P3> = Vec::new();
        for c in ring {
            let Some(n) = nurbs(c) else { return true };
            let (lo, hi) = n.domain();
            let parts = 16 * (c.cvs.len() / 4);
            let part = |i: usize| lo + (hi - lo) * i as f64 / parts as f64;
            line.extend((0..parts).map(|i| n.point(part(i))));
        }
        for (k, p) in line.iter().enumerate() {
            let q = line[(k + 1) % line.len()];
            if (p[1] > at[1]) != (q[1] > at[1]) {
                let s = (at[1] - p[1]) / (q[1] - p[1]);
                crossings += usize::from(p[0] + s * (q[0] - p[0]) > at[0]);
            }
        }
    }
    face.uv_loops.is_empty() || crossings % 2 == 1
}

impl App {
    /// The faces of the object, or why it has none to evaluate.
    fn points_uv_faces(&self, id: hd::Id) -> Result<Vec<crate::document::Face>, String> {
        match self.geometry_of(id) {
            Some(Geometry::Brep { faces, .. }) if !faces.is_empty() => Ok(faces),
            Some(Geometry::Solid(_)) => {
                Err("is a solid, whose faces this command does not take yet".into())
            }
            None => Err("is gone".into()),
            _ => Err("is not a surface or polysurface".into()),
        }
    }

    /// The object chosen: its one face is the surface; of several one has to be picked.
    pub(super) fn points_uv_objects(&mut self, ids: &[hd::Id]) -> Changed {
        let [id] = *ids else {
            return self.curve_tool_say(format!("{NAME}: select one surface"), false);
        };
        if matches!(self.geometry_of(id), Some(Geometry::Solid(_))) {
            return self.points_uv_exact(id);
        }
        let faces = match self.points_uv_faces(id) {
            Ok(f) => f,
            Err(e) => {
                let name = self.label_of(id);
                return self.curve_tool_say(format!("{NAME}: '{name}' {e}"), false);
            }
        };
        self.scene.selected.clear();
        self.crv_tool.as_mut().expect("running").first = Some(id);
        match &faces[..] {
            [face] => self.points_uv_face(face),
            _ => {
                self.ask_curve_tool();
                quiet()
            }
        }
    }

    fn points_uv_face(&mut self, face: &crate::document::Face) -> Changed {
        let record = Self::surface_record(&face.surface);
        let Some(domains) = surface_domains(&record) else {
            return self.curve_tool_say(format!("{NAME}: that surface has invalid data"), false);
        };
        let s = &mut self.crv_tool.as_mut().expect("running").points_uv;
        s.face = Some((Surf::Nurbs(record), domains));
        self.ask_curve_tool();
        quiet()
    }

    /// An exact (OCCT) object: its one face, evaluated exactly.
    fn points_uv_exact(&mut self, id: hd::Id) -> Changed {
        let name = self.label_of(id);
        let faces = self
            .exact_shape(id)
            .and_then(|b| crate::exact::face_domains(&b).map(|d| (b, d)));
        let (bytes, domains) = match faces {
            Ok((b, d)) if d.len() == 1 => (b, d[0]),
            Ok((_, d)) if d.is_empty() => {
                let e = format!("{NAME}: '{name}' has no surface");
                return self.curve_tool_say(e, false);
            }
            Ok(_) => {
                let e = format!(
                    "{NAME}: '{name}' is an exact polysurface; its faces are not implemented yet"
                );
                return self.curve_tool_say(e, false);
            }
            Err(e) => return self.curve_tool_say(format!("{NAME}: '{name}': {e}"), false),
        };
        if domains.iter().flatten().any(|t| !t.is_finite()) {
            let e = format!("{NAME}: '{name}' has an unbounded parameter domain");
            return self.curve_tool_say(e, false);
        }
        self.scene.selected.clear();
        let r = self.crv_tool.as_mut().expect("running");
        r.first = Some(id);
        r.points_uv.face = Some((Surf::Exact(bytes, 0), domains));
        self.ask_curve_tool();
        quiet()
    }

    /// A place on the face to use: of the faces that have it inside their trims the nearest.
    pub(super) fn points_uv_place(&mut self, id: hd::Id, q: P3) -> Changed {
        let faces = match self.points_uv_faces(id) {
            Ok(f) => f,
            Err(e) => return self.curve_tool_end(format!("{NAME}: {e}"), false),
        };
        let tolerance = self.model_tolerance();
        let nearest = faces
            .iter()
            .filter_map(|f| {
                let s = &f.surface;
                let knots = s.knots.clone();
                let c = closest_on_nurbs_surface(
                    s.order, s.count, knots, &s.cvs, s.rational, q, tolerance,
                );
                let c = c.ok()?;
                Some((!inside(f, [c.u, c.v]), c.distance, f))
            })
            .min_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        match nearest {
            Some((_, _, face)) => self.points_uv_face(face),
            None => self.curve_tool_say(format!("{NAME}: no face is there"), false),
        }
    }

    /// A click: on the surface, or on the face of a polysurface.
    pub(super) fn points_uv_click(&mut self, x: f64, y: f64) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        if !r.points_uv.wants_face() {
            return quiet();
        }
        let chosen = r.first;
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        let id = hd::Id(self.scene.doc.objects[k as usize].id);
        if chosen.is_none() {
            let c = self.points_uv_objects(&[id]);
            let r = self.crv_tool.as_ref().expect("running");
            if r.first.is_none() || !r.points_uv.wants_face() {
                return c;
            }
        } else if chosen != Some(id) {
            return quiet();
        }
        let Some(cam) = self.view_camera(x, y).copied() else {
            return Changed::default();
        };
        // An edge has no one face: the prompt asks again.
        match crate::pick::pick_face(&cam, &self.scene.shaded, x, y) {
            Some((owner, far)) if owner == k => {
                let (o, d) = cam.ray(x, y);
                self.points_uv_place(id, std::array::from_fn(|c| o[c] + far * d[c]))
            }
            _ => quiet(),
        }
    }

    /// A typed parameter, or Enter, which ends the run and adds the points.
    pub(super) fn points_uv_input(&mut self, text: &str) -> Changed {
        let s = &mut self.crv_tool.as_mut().expect("running").points_uv;
        let (name, [lo, hi]) = s.next().expect("surface chosen");
        if text.is_empty() {
            return match (s.u, s.count) {
                (Some(_), _) => self.curve_tool_say(format!("{NAME}: type v (Esc cancels)"), false),
                (None, 0) => self.curve_tool_cancel(),
                _ => self.points_uv_finish(),
            };
        }
        let (record, domains) = s.face.as_ref().expect("surface chosen");
        let [from, to] = domains[usize::from(s.u.is_some())];
        let typed = text.parse::<f64>().ok().filter(|t| (lo..=hi).contains(t));
        let value = typed.and_then(|t| match s.normalized {
            true => denormalize_parameter(t, from, to),
            false => Some(t),
        });
        let Some(value) = value else {
            let (lo, hi) = (py_format_g(lo), py_format_g(hi));
            let e = format!("{NAME}: {name} is a number from {lo} to {hi}");
            return self.curve_tool_say(e, false);
        };
        let Some(u) = s.u.take() else {
            s.u = Some(value);
            self.ask_curve_tool();
            return quiet();
        };
        let p = match record {
            Surf::Nurbs(record) => point_from_uv(record, u, value),
            Surf::Exact(bytes, face) => crate::exact::face_point(bytes, *face, u, value).ok(),
        };
        let Some(p) = p else {
            return self.curve_tool_say(format!("{NAME}: the surface has no point there"), false);
        };
        s.count += 1;
        if s.create {
            s.made.push(p);
        }
        let at = p.map(py_format_g).join(", ");
        let (u, v) = (py_format_g(u), py_format_g(value));
        self.curve_tool_say(format!("{NAME}: u = {u}, v = {v}: point {at}"), false)
    }

    fn points_uv_finish(&mut self) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let made = std::mem::take(&mut r.points_uv.made);
        let n = made.len();
        if n == 0 {
            return self.curve_tool_end(String::new(), false);
        }
        let made = made.into_iter().map(Geometry::Point).collect();
        if let Err(e) = self.add_named("Point", made, vec![None; n]) {
            return self.curve_tool_end(format!("{NAME}: {e}"), false);
        }
        let s = if n == 1 { "" } else { "s" };
        self.curve_tool_end(format!("{NAME}: {n} point{s} added"), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use crate::document::{Face, NurbsSurface};

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn face(surface: NurbsSurface) -> Face {
        Face {
            surface,
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }
    }

    /// The parallelogram at `o` with the sides `a` and `b`, over 0..`u` by 0..`v`.
    fn sheet(o: P3, a: P3, b: P3, u: f64, v: f64) -> Face {
        let at = |s: f64, t: f64| [0, 1, 2].map(|c| o[c] + s * a[c] + t * b[c]);
        face(NurbsSurface {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0., u], vec![0., v]],
            cvs: [[0., 0.], [0., 1.], [1., 0.], [1., 1.]]
                .iter()
                .flat_map(|[s, t]| {
                    let p = at(*s, *t);
                    [p[0], p[1], p[2], 1.0]
                })
                .collect(),
            rational: false,
        })
    }

    fn plane() -> Face {
        sheet([0.; 3], [10., 0., 0.], [0., 5., 0.], 10., 5.)
    }

    /// An object that only the display holds, as an opened file would show it.
    fn show(a: &mut App, faces: Vec<Face>) {
        a.scene.doc.objects.push(crate::document::Object {
            id: [7; 16],
            color: crate::edit::DEFAULT_COLOR,
            geometry: Geometry::Brep {
                faces,
                edges: Vec::new(),
            },
        });
        a.scene.rebuild();
        a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
    }

    fn points(a: &App) -> Vec<P3> {
        (a.scene.doc.objects.iter())
            .filter_map(|o| match &o.geometry {
                Geometry::Point(p) => Some(*p),
                _ => None,
            })
            .collect()
    }

    fn near(p: &[P3], want: &[P3]) {
        assert_eq!(p.len(), want.len(), "{p:?}");
        for (p, q) in p.iter().zip(want) {
            assert!(dist(*p, *q) < 1e-12, "{p:?} {q:?}");
        }
    }

    /// Acceptance 1 and 2: a plane 10 by 5, real and normalized parameters; one Undo step
    /// for all points of the run.
    #[test]
    fn points_uv_of_a_plane_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Brep {
                    faces: vec![plane()],
                    edges: Vec::new(),
                },
            )
            .unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(&mut a, "PointsFromUV\n");
        assert_eq!(
            a.prompt(),
            "Parameter u, from 0 to 10 ( CreatePoint=Yes  Normalized=No ):"
        );
        typed(&mut a, "2\n");
        assert_eq!(
            a.prompt(),
            "Parameter v, from 0 to 5 ( CreatePoint=Yes  Normalized=No ):"
        );
        typed(&mut a, "3\n");
        assert!(said(&a).ends_with("PointsFromUV: u = 2, v = 3: point 2, 3, 0"));
        typed(&mut a, "Normalized=Yes\n");
        assert_eq!(
            a.prompt(),
            "Parameter u, from 0 to 1. Press Enter when done ( CreatePoint=Yes  Normalized=Yes ):"
        );
        assert_eq!((points(&a).len(), undos(&a)), (0, n));
        assert_eq!(a.curve_tool_wires(None).len(), 3);
        typed(&mut a, "0.5\n0.5\n\n");
        assert!(a.crv_tool.is_none());
        near(&points(&a), &[[2., 3., 0.], [5., 2.5, 0.]]);
        assert!(said(&a).ends_with("PointsFromUV: 2 points added"));
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert!(points(&a).is_empty());
    }

    /// Acceptance 3: a point of a sphere is at its radius.
    #[test]
    fn points_uv_of_a_sphere_are_on_it() {
        let h = 0.5f64.sqrt();
        // A half circle from pole to pole turned about z.
        let arc = [
            [0., -1., 1.],
            [1., -1., h],
            [1., 0., 1.],
            [1., 1., h],
            [0., 1., 1.],
        ];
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
            .flat_map(|r| {
                arc.iter().flat_map(move |a| {
                    let w = r[2] * a[2];
                    [r[0] * a[0] * w, r[1] * a[0] * w, a[1] * w, w]
                })
            })
            .collect();
        let sphere = face(NurbsSurface {
            order: [3, 3],
            count: [9, 5],
            knots: [
                vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.],
                vec![0., 0., 1., 1., 2., 2.],
            ],
            cvs,
            rational: true,
        });
        let mut a = app();
        show(&mut a, vec![sphere]);
        typed(&mut a, "PointsFromUV\n0.3\n0.4\n3.7\n1.9\n2\n0\n4\n1\n\n");
        let p = points(&a);
        assert_eq!(p.len(), 4, "{}", said(&a));
        for q in &p {
            assert!((dist(*q, [0.; 3]) - 1.0).abs() < 1e-12, "{q:?}");
        }
        near(&p[2..], &[[0., 0., -1.], [1., 0., 0.]]);
        assert!(p[0][0] > 0.0 && p[0][1] > 0.0 && p[0][2] < 0.0);
    }

    /// Acceptance 4: outside the domain the parameter is asked for again, nothing is added.
    #[test]
    fn points_uv_outside_the_domain_is_asked_again() {
        let mut a = app();
        show(&mut a, vec![plane()]);
        typed(&mut a, "PointsFromUV\n");
        for bad in ["10.5", "-0.001", "nan", "two"] {
            typed(&mut a, &format!("{bad}\n"));
            assert!(said(&a).ends_with("PointsFromUV: u is a number from 0 to 10"));
            assert!(a.prompt().starts_with("Parameter u"), "{bad}");
        }
        typed(&mut a, "10\n6\n");
        assert!(said(&a).ends_with("PointsFromUV: v is a number from 0 to 5"));
        typed(&mut a, "\n");
        assert!(said(&a).ends_with("PointsFromUV: type v (Esc cancels)"));
        typed(&mut a, "Normalized=Yes\n2\n");
        assert!(said(&a).ends_with("PointsFromUV: v is a number from 0 to 1"));
        assert!(points(&a).is_empty());
        typed(&mut a, "1\n");
        // Esc: nothing of the run is added.
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none() && points(&a).is_empty());
        // CreatePoint=No only says where the point is.
        a.scene.selected = vec![0];
        typed(
            &mut a,
            "PointsFromUV\nCreatePoint=No\n10\n5\nCreatePoint=Maybe\n",
        );
        assert!(said(&a).contains("u = 10, v = 5: point 10, 5, 0"));
        assert!(said(&a).ends_with("CreatePoint must be Yes or No"));
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none() && points(&a).is_empty());
        // Enter before any point.
        a.scene.selected = vec![0];
        typed(&mut a, "PointsFromUV\n\n");
        assert!(said(&a).ends_with("Cancelled"));
    }

    fn uv_ring(p: &[[f64; 2]]) -> Vec<NurbsCurve> {
        let at = |k: usize| [p[k % p.len()][0], p[k % p.len()][1], 0.0];
        (0..p.len())
            .map(|k| crate::geom::polyline(&[at(k), at(k + 1)]))
            .collect()
    }

    /// A polysurface: the face at the pick, by its trims and not by the surface below.
    #[test]
    fn points_uv_takes_the_face_at_the_pick() {
        // A floor trimmed to x below 4 whose surface goes on, a step just above the rest of
        // it, and a sheet at the height 3 with a hole.
        let mut floor = plane();
        floor.uv_loops = vec![uv_ring(&[[0., 0.], [4., 0.], [4., 5.], [0., 5.]])];
        let step = sheet([4., 0., 0.01], [6., 0., 0.], [0., 5., 0.], 1., 1.);
        let mut holed = sheet([0., 0., 3.], [10., 0., 0.], [0., 5., 0.], 2., 2.);
        holed.uv_loops = vec![
            uv_ring(&[[0., 0.], [2., 0.], [2., 2.], [0., 2.]]),
            uv_ring(&[[0.5, 0.5], [0.5, 1.5], [1.5, 1.5], [1.5, 0.5]]),
        ];
        let mut a = app();
        show(&mut a, vec![floor, step, holed]);
        let range = |a: &mut App, place: &str| {
            a.scene.selected = vec![0];
            typed(a, "PointsFromUV\n");
            assert!(a.prompt().starts_with("Pick a face of the polysurface"));
            typed(a, &format!("{place}\n"));
            let p = a.prompt();
            a.key(crate::app::Key::Esc, 0, "");
            p[..p.find(" (").unwrap()].to_string()
        };
        assert_eq!(range(&mut a, "1,1,0"), "Parameter u, from 0 to 10");
        // On the floor's surface, but the floor is not there.
        assert_eq!(range(&mut a, "7,1,0"), "Parameter u, from 0 to 1");
        assert_eq!(range(&mut a, "1,1,3"), "Parameter u, from 0 to 2");
        // In the hole of the upper face: the step below.
        assert_eq!(range(&mut a, "6,2.5,3"), "Parameter u, from 0 to 1");
        // A click takes the object and the face at once.
        a.scene.selected.clear();
        typed(&mut a, "PointsFromUV\n");
        assert!(a.prompt().starts_with("Select surface or polysurface"));
        let (x, y) = crate::snap::project(a.scene.camera(), [1.5, 0.7, 3.0]).unwrap();
        a.click(x, y);
        assert!(
            a.prompt().starts_with("Parameter u, from 0 to 2"),
            "{}",
            a.prompt()
        );
    }

    /// What has no surface is refused by name.
    #[test]
    fn points_uv_refuses_by_name() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        show(&mut a, vec![plane()]);
        for (ids, why) in [
            (&[0u32][..], "' is not a surface or polysurface"),
            (&[0, 1], "PointsFromUV: select one surface"),
        ] {
            a.scene.selected = ids.to_vec();
            typed(&mut a, "PointsFromUV\n");
            assert!(said(&a).ends_with(why), "{}", said(&a));
            assert!(a.prompt().starts_with("Select surface or polysurface"));
            a.key(crate::app::Key::Esc, 0, "");
        }
    }
}

#[cfg(all(test, feature = "exact"))]
mod exact_tests {
    use crate::app::tests::{app, typed};
    use crate::document::Geometry;
    use crate::tess::P3;

    fn points(a: &crate::app::App) -> Vec<P3> {
        (a.scene.doc.objects.iter())
            .filter_map(|o| match &o.geometry {
                Geometry::Point(p) => Some(*p),
                _ => None,
            })
            .collect()
    }

    /// B56: an exact surface (SrfControlPtGrid in the exact build is an OCCT face) is
    /// evaluated on that exact face: the corners, and the middle of a curved biquadratic
    /// at z = 4 B1(1/2)^2 = 1.
    #[test]
    fn points_uv_of_an_exact_surface() {
        let mut a = app();
        typed(
            &mut a,
            "SrfControlPtGrid\n2\n2\n0,0,0\n10,0,0\n0,10,0\n10,10,0\n",
        );
        assert!(matches!(
            a.scene.doc.objects[0].geometry,
            Geometry::Solid(_)
        ));
        a.scene.selected = vec![0];
        typed(&mut a, "PointsFromUV\nNormalized=Yes\n0.5\n0.5\n0\n0\n\n");
        let p = points(&a);
        let said = a.hud.cmd.transcript().join("\n");
        assert_eq!(p.len(), 2, "{said}");
        let want = [[5.0, 5.0, 0.0], [0.0, 0.0, 0.0]];
        for (p, q) in p.iter().zip(want) {
            assert!((0..3).all(|c| (p[c] - q[c]).abs() < 1e-9), "{p:?} {q:?}");
        }
        let mut a = app();
        let grid = "0,0,0\n5,0,0\n10,0,0\n0,5,0\n5,5,4\n10,5,0\n0,10,0\n5,10,0\n10,10,0\n";
        typed(&mut a, &format!("SrfControlPtGrid\n3\n3\n{grid}"));
        a.scene.selected = vec![0];
        typed(&mut a, "PointsFromUV\nNormalized=Yes\n0.5\n0.5\n\n");
        let p = points(&a);
        assert_eq!(p.len(), 1, "{}", a.hud.cmd.transcript().join("\n"));
        assert!(
            (p[0][0] - 5.0).abs() < 1e-9 && (p[0][1] - 5.0).abs() < 1e-9,
            "{p:?}"
        );
        assert!((p[0][2] - 1.0).abs() < 1e-9, "on the exact surface: {p:?}");
    }
}
