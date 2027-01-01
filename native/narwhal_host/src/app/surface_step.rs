// SPDX-License-Identifier: GPL-3.0-or-later
//! The transform steps that need a surface's exact plane or normal: Mirror `Object`, Move
//! `Normal` and Rotate3D `SurfaceNormal`. `command_core` runs the steps
//! (`engine::SurfaceStep`); this answers them from the document's exact shapes, never from
//! a display mesh. What cannot answer (a curve, a mesh, a curved surface as a mirror plane)
//! is refused by name and the step asks again.
//!
//! OURS: the normal is taken at the surface point closest to the picked or typed point. On
//! a polysurface or solid that is the closest face; as a mirror plane it is the face
//! clicked, so an object with several faces can't be named by typing.
use super::{App, Changed};
use crate::commands::Step;
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_command_core::engine::{Input, SurfaceStep};
use narwhal_command_core::protocol::Arg;
use narwhal_host_document as hd;
use narwhal_host_select::{Key, PartKind};

fn said(message: String) -> Step {
    Step {
        messages: vec![message],
        effect: None,
    }
}

impl App {
    /// Feeds the running command, answering a surface step from the exact shape.
    pub(super) fn feed_runner(&mut self, input: Input) -> Step {
        match self.runner.surface_step() {
            None => self.runner.feed(input),
            Some(_) if input == Input::Cancel => self.runner.feed(input),
            Some(SurfaceStep::MirrorPlane) => self.feed_mirror_plane(input),
            Some(SurfaceStep::NormalSurface) => {
                let named = self.runner.trial(input).and_then(|s| {
                    match (s.surface_step(), s.protocol().args.get(1)) {
                        (Some(SurfaceStep::NormalPoint(_)), Some(Arg::Text(n))) => Some(n.clone()),
                        _ => None,
                    }
                });
                match named {
                    Some(name) => self.feed_normal_surface(&name),
                    None => self.runner.feed(input), // an option, or Enter with nothing selected
                }
            }
            Some(SurfaceStep::NormalPoint(name)) => {
                let at = self
                    .runner
                    .trial(input)
                    .filter(|s| s.surface_step().is_none());
                let at = at.and_then(|s| {
                    s.protocol().args[1..].iter().find_map(|a| match a {
                        Arg::Point(p) => Some(*p),
                        _ => None,
                    })
                });
                match at {
                    Some(p) => self.feed_normal_point(&name, p),
                    None => self.runner.feed(input), // an option, or text that is no point
                }
            }
        }
    }

    fn surface_command(&self) -> String {
        self.runner.active_name().unwrap_or_default().to_string()
    }

    fn feed_mirror_plane(&mut self, input: Input) -> Step {
        let text = match input {
            Input::Text(t) => {
                if self.runner.trial(input).is_some() {
                    return self.runner.feed(input); // an option
                }
                t.trim().to_string()
            }
            Input::Enter => {
                let used = self.runner.picked_this_command();
                let mut rest = self.selection_names();
                rest.retain(|n| !used.contains(n));
                match rest.as_slice() {
                    [one] => one.clone(),
                    _ => return said("Mirror: click a planar surface or type its name".into()),
                }
            }
            _ => return said("Mirror: click a planar surface or type its name".into()),
        };
        match self.object_named(&text) {
            Some((k, _)) => self.feed_mirror_object(k, None),
            None => said(format!("Mirror: there is no object named {text}")),
        }
    }

    /// The mirror plane is the plane of object `k`'s only face, or of `face` of it.
    fn feed_mirror_object(&mut self, k: u32, face: Option<u32>) -> Step {
        let shown = self.object_display_name(k as usize);
        let plane = self.exact_faces(k).and_then(|(bytes, faces)| {
            let index = match face {
                _ if faces == 1 => 0,
                Some(f) => f,
                None => return Err(format!("{shown} has {faces} faces: click the one to use")),
            };
            crate::exact::face_plane(&crate::exact::Source::Master(bytes), index)?
                .ok_or_else(|| format!("{shown} is not planar there"))
        });
        match plane {
            Ok([origin, _, _, normal]) => self.runner.feed_normal(origin, normal),
            Err(e) => said(format!("Mirror: {e}")),
        }
    }

    /// Object `k`'s exact shape and how many faces it has; refused unless it is a surface.
    fn exact_faces(&self, k: u32) -> Result<(Vec<u8>, u64), String> {
        let shown = self.object_display_name(k as usize);
        let object = &self.scene.doc.objects[k as usize];
        if !matches!(object.geometry, Geometry::Brep { .. } | Geometry::Solid(_)) {
            return Err(format!("{shown} is not a surface"));
        }
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let note = doc
            .object(hd::Id(object.id))
            .and_then(crate::authority::geometry_note);
        if let Some(note) = note {
            return Err(format!("{shown} is {note}, with no exact surface"));
        }
        let bytes = doc
            .exact_shape_of(hd::Id(object.id))
            .map_err(|e| format!("{shown}: {}", e.message()))?;
        let faces = crate::exact::inspect_brep(&bytes)?.face_count;
        Ok((bytes.to_vec(), faces))
    }

    fn feed_normal_surface(&mut self, name: &str) -> Step {
        let command = self.surface_command();
        let Some((k, _)) = self.object_named(name) else {
            return said(format!("{command}: there is no object named {name}"));
        };
        match self.exact_faces(k) {
            Ok(_) => {
                let id = self.scene.doc.objects[k as usize].id_string();
                self.runner.feed(Input::Text(&id))
            }
            Err(e) => said(format!("{command}: {e}")),
        }
    }

    fn feed_normal_point(&mut self, name: &str, p: P3) -> Step {
        let command = self.surface_command();
        let frame = self
            .object_named(name)
            .ok_or_else(|| format!("there is no object named {name}"))
            .and_then(|(k, _)| self.exact_faces(k))
            .and_then(|(bytes, _)| crate::exact::nearest_face_frame(&bytes, p));
        match frame {
            Ok(Some([at, _, _, n])) => {
                let length = n.iter().map(|c| c * c).sum::<f64>().sqrt();
                if length.is_finite() && length > 1e-12 {
                    self.runner.feed_normal(at, n.map(|c| c / length))
                } else {
                    said(format!(
                        "{command}: the surface has no normal at that point"
                    ))
                }
            }
            Ok(None) => said(format!(
                "{command}: the surface has no normal at that point"
            )),
            Err(e) => said(format!("{command}: {e}")),
        }
    }

    /// Whether a viewport click picks a surface for the running command.
    pub(super) fn picking_surface(&self) -> bool {
        matches!(
            self.runner.surface_step(),
            Some(SurfaceStep::MirrorPlane | SurfaceStep::NormalSurface)
        )
    }

    /// Takes the clicked surface; the selection stays as it was.
    pub(super) fn surface_step_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        let shown = self.object_display_name(k as usize);
        self.hud.cmd.message(format!("> {shown}"));
        let step = if self.runner.surface_step() == Some(SurfaceStep::MirrorPlane) {
            let face = self.face_under(k, x, y);
            self.feed_mirror_object(k, face)
        } else {
            let id = self.scene.doc.objects[k as usize].id_string();
            self.feed_normal_surface(&id)
        };
        let mut c = self.log(step);
        c.upload = true;
        c
    }

    /// The face of object `k` under the cursor, by its exact index.
    fn face_under(&self, k: u32, x: f64, y: f64) -> Option<u32> {
        let mut scene = crate::mouse::scene(&self.scene, false, &[]);
        for o in &mut scene.objects {
            o.parts.retain(|p| p.kind == PartKind::Face);
        }
        let view = crate::mouse::view(self.view_camera(x, y)?);
        scene
            .candidates(&view, [x, y], true)
            .iter()
            .find_map(|c| match c.key {
                Key::Part(id, PartKind::Face, index) if id as u32 == k => Some(index),
                _ => None,
            })
    }

    /// Where a click meets the surface whose normal is asked for; `Some(None)` when it
    /// misses it, `None` at any other step. An object snap is used as it is.
    pub(super) fn surface_point_click(&self, x: f64, y: f64) -> Option<Option<P3>> {
        let Some(SurfaceStep::NormalPoint(name)) = self.runner.surface_step() else {
            return None;
        };
        let snapped = self
            .snapped(x, y)
            .filter(|s| matches!(s.kind, Some(crate::snap::SnapKind::Osnap(_))));
        if let Some(s) = snapped {
            return Some(Some(s.point));
        }
        let hit = || {
            let (k, _) = self.object_named(&name)?;
            let cam = self.view_camera(x, y)?;
            let (o, d) = cam.ray(x, y);
            let (owner, t) = crate::pick::pick_face(cam, &self.scene.shaded, x, y)?;
            (owner == k).then(|| [0, 1, 2].map(|i| o[i] + t * d[i]))
        };
        Some(hit())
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

    fn draw(a: &mut App, keys: &str) -> String {
        typed(a, keys);
        a.scene.selected.clear();
        a.scene.doc.objects.last().unwrap().id_string()
    }

    fn at(a: &App, id: &str) -> P3 {
        let (k, _) = a.object_named(id).unwrap();
        match a.scene.doc.objects[k as usize].geometry {
            Geometry::Point(p) => p,
            ref g => panic!("{g:?}"),
        }
    }

    #[track_caller]
    fn near(a: P3, b: P3) {
        assert!((0..3).all(|i| (a[i] - b[i]).abs() < 1e-9), "{a:?} {b:?}");
    }

    /// The same centre answers every later Rotate, each one Undo step.
    #[test]
    fn rotate_uses_the_last_center_again_and_again() {
        let mut a = app();
        let p = draw(&mut a, "Point\n5,2,0\n");
        let q = draw(&mut a, "Point\n3,6,1\n");
        typed(&mut a, &format!("Rotate\n{p}\n\nUseLastCenter\n"));
        assert!(said(&a).ends_with("Rotate: there is no previous center of rotation yet"));
        // A cancelled rotation is not remembered.
        typed(&mut a, "9,9,0\n\u{1b}\u{1b}");
        typed(&mut a, &format!("Rotate\n{p}\n\nUseLastCenter\n"));
        assert!(said(&a).ends_with("Rotate: there is no previous center of rotation yet"));
        typed(&mut a, "3,2,0\n90\n");
        near(at(&a, &p), [3., 4., 0.]);
        let n = undos(&a);
        a.scene.selected.clear();
        typed(&mut a, &format!("Rotate\n{q}\n\nUseLastCenter\n"));
        assert!(
            a.prompt().starts_with("Angle or first reference point ("),
            "{}",
            a.prompt()
        );
        typed(&mut a, "90\n");
        near(at(&a, &q), [-1., 2., 1.]);
        a.scene.selected.clear();
        typed(&mut a, &format!("Rotate\n{q}\n\nu\n180\n"));
        near(at(&a, &q), [7., 2., 1.]);
        assert_eq!(undos(&a), n + 2);
        typed(&mut a, "Undo\n");
        near(at(&a, &q), [-1., 2., 1.]);
    }

    /// A turn of 120 degrees about the line x = y = z takes (x, y, z) to (z, x, y).
    #[test]
    fn rotate3d_uses_the_last_axis_and_not_rotates_center() {
        let mut a = app();
        let p = draw(&mut a, "Point\n5,2,1\n");
        let q = draw(&mut a, "Point\n3,6,4\n");
        typed(&mut a, &format!("Rotate\n{p}\n\n5,2,0\n90\n"));
        a.scene.selected.clear();
        typed(&mut a, &format!("Rotate3D\n{p}\n\nUseLastAxis\n"));
        assert!(said(&a).ends_with("Rotate3D: there is no previous rotation axis yet"));
        typed(&mut a, "0,0,0\n1,1,1\n120\n");
        near(at(&a, &p), [1., 5., 2.]);
        let n = undos(&a);
        for want in [[4., 3., 6.], [6., 4., 3.]] {
            a.scene.selected.clear();
            typed(&mut a, &format!("Rotate3D\n{q}\n\nUseLastAxis\n120\n"));
            near(at(&a, &q), want);
        }
        assert_eq!(undos(&a), n + 2);
        // Rotate still has its own centre.
        a.scene.selected.clear();
        typed(&mut a, &format!("Rotate\n{p}\n\nUseLastCenter\n180\n"));
        near(at(&a, &p), [9., -1., 2.]);
    }

    /// A copying Rotate keeps several turns in one step and is remembered too.
    #[test]
    fn a_copying_rotate_is_remembered() {
        let mut a = app();
        let p = draw(&mut a, "Point\n5,2,0\n");
        typed(
            &mut a,
            &format!("Rotate\n{p}\n\nCopy=Yes\n3,2,0\n90\n180\n\n"),
        );
        assert_eq!(a.scene.doc.objects.len(), 3, "{}", said(&a));
        a.scene.selected.clear();
        typed(
            &mut a,
            &format!("Rotate\n{p}\n\nCopy=No\nUseLastCenter\n180\n"),
        );
        near(at(&a, &p), [1., 2., 0.]);
    }

    /// What is no surface is refused by name, and the step asks again.
    #[test]
    fn what_is_no_surface_is_refused() {
        let mut a = app();
        let p = draw(&mut a, "Point\n5,2,0\n");
        let line = draw(&mut a, "Line\n0,0,0\n4,0,0\n");
        let n = undos(&a);
        for (command, option) in [
            ("Move", "Normal"),
            ("Rotate3D", "SurfaceNormal"),
            ("Mirror", "Object"),
        ] {
            a.scene.selected.clear();
            typed(&mut a, &format!("{command}\n{p}\n\n{option}\n"));
            let prompt = a.prompt();
            assert!(prompt.starts_with("Select "), "{prompt}");
            typed(&mut a, &format!("{line}\n"));
            assert!(
                said(&a).ends_with(&format!("{command}: Line1 is not a surface")),
                "{}",
                said(&a)
            );
            typed(&mut a, "Nowhere\n");
            assert!(
                said(&a).ends_with(&format!("{command}: there is no object named Nowhere")),
                "{}",
                said(&a)
            );
            assert_eq!(a.prompt(), prompt);
            typed(&mut a, "\u{1b}\u{1b}");
            assert!(a.runner.active_name().is_none());
        }
        assert_eq!(undos(&a), n);
        near(at(&a, &p), [5., 2., 0.]);
    }

    #[cfg(feature = "exact")]
    mod exact {
        use super::*;

        fn click(a: &mut App, p: P3) {
            let cam = *a.view_camera(400., 300.).expect("a view");
            let (x, y) = crate::snap::project(&cam, p).unwrap();
            a.click(x, y);
        }

        /// The upright cylinder of radius 2 about the Z axis, 5 high.
        fn cylinder(a: &mut App) -> String {
            draw(a, "Cylinder\n0,0,0\n2\n5\n")
        }

        /// The square 4 by 4 in the plane y = 0 turned 30 degrees about Z, and its normal.
        fn wall(a: &mut App) -> (String, P3) {
            typed(a, "CPlane World Front\n");
            let id = draw(a, "Plane\n0,0\n4,4\n");
            typed(a, "CPlane World Top\n");
            typed(a, &format!("Rotate\n{id}\n\n0,0,0\n30\n"));
            a.scene.selected.clear();
            (id, [-0.5, 0.75f64.sqrt(), 0.])
        }

        fn mirrored(p: P3, n: P3) -> P3 {
            let d: f64 = (0..3).map(|i| p[i] * n[i]).sum();
            [0, 1, 2].map(|i| p[i] - 2. * d * n[i])
        }

        /// The axis is the radius at the point, and UseLastAxis turns about it again.
        #[test]
        fn rotate3d_turns_about_a_surface_normal() {
            let mut a = app();
            let c = cylinder(&mut a);
            let p = draw(&mut a, "Point\n3,5,2.5\n");
            typed(&mut a, &format!("Rotate3D\n{p}\n\nSurfaceNormal\n"));
            assert!(
                a.prompt().starts_with("Select surface for rotation axis ("),
                "{}",
                a.prompt()
            );
            typed(&mut a, &format!("{c}\n"));
            let plane = a.runner.cplane;
            a.runner.feed_normal([2., 0., 1.], [1., 0., 0.]);
            assert_eq!(a.runner.cplane, plane, "only that answer uses the normal");
            typed(&mut a, "\u{1b}\u{1b}");
            a.scene.selected.clear();
            typed(&mut a, &format!("Rotate3D\n{p}\n\nSurfaceNormal\n{c}\n"));
            assert!(
                a.prompt()
                    .starts_with("Point on surface for rotation axis ("),
                "{}",
                a.prompt()
            );
            let n = undos(&a);
            typed(&mut a, "0,9,2.5\n90\n");
            near(at(&a, &p), [0., 5., -0.5]);
            assert_eq!(undos(&a), n + 1);
            a.scene.selected.clear();
            typed(&mut a, &format!("Rotate3D\n{p}\n\nUseLastAxis\n90\n"));
            near(at(&a, &p), [-3., 5., 2.5]);
        }

        /// UseLastAxis still answers after SurfaceNormal was chosen, and two reference
        /// points give the angle about a normal.
        #[test]
        fn surface_normal_leaves_the_other_ways_open() {
            let mut a = app();
            let c = cylinder(&mut a);
            let p = draw(&mut a, "Point\n5,2,1\n");
            typed(&mut a, &format!("Rotate3D\n{p}\n\n0,0,0\n1,1,1\n120\n"));
            a.scene.selected.clear();
            typed(
                &mut a,
                &format!("Rotate3D\n{p}\n\nSurfaceNormal\nUseLastAxis\n120\n"),
            );
            near(at(&a, &p), [2., 1., 5.]);
            a.scene.selected.clear();
            typed(
                &mut a,
                &format!("Rotate3D\n{p}\n\nSurfaceNormal\n{c}\n1,0.5,9\n2,0.5,0\n1,2,0\n"),
            );
            near(at(&a, &p), [0.5, 1.5, 5.]);
        }

        /// A solid turns about the normal of its own face.
        #[test]
        fn a_solid_turns_about_its_own_normal() {
            let mut a = app();
            let b = draw(&mut a, "Box\n0,0,0\n4,2,0\n1\n");
            typed(
                &mut a,
                &format!("Rotate3D\n{b}\n\nSurfaceNormal\n{b}\n1,1,1\n90\n"),
            );
            let doc = &a.history.authority.as_ref().unwrap().doc;
            let (_, id) = a.object_named(&b).unwrap();
            let got = doc.exact_bounds(id).unwrap();
            let want = [0., 0., 0., 2., 4., 1.];
            assert!(
                (0..6).all(|i| (got[i] - want[i]).abs() < 1e-6),
                "{got:?} {}",
                said(&a)
            );
        }

        /// A triangulated stand-in has only facets, so it gives no plane and no normal.
        #[test]
        fn a_faceted_stand_in_is_refused() {
            let mut a = app();
            let p = draw(&mut a, "Point\n7,1,2\n");
            let bytes =
                crate::exact::replay(r#"{"kind":"cylinder","radius":2,"height":4}"#).unwrap();
            let doc = &mut a.history.authority.as_mut().unwrap().doc;
            let mut o = hd::testing::object_from_master_triangulated(
                doc,
                hd::Master::measure(bytes.into()).unwrap(),
                doc.current_layer(),
                None,
            )
            .unwrap();
            o.master = None;
            let id = o.id.to_uuid_string();
            let mut t = doc.begin("legacy");
            t.add_object(o).unwrap();
            t.commit();
            a.history.refresh_all(&mut a.scene.doc).unwrap();
            a.scene.rebuild();
            for (command, option) in [
                ("Move", "Normal"),
                ("Rotate3D", "SurfaceNormal"),
                ("Mirror", "Object"),
            ] {
                a.scene.selected.clear();
                typed(&mut a, &format!("{command}\n{p}\n\n{option}\n{id}\n"));
                let s = said(&a);
                assert!(
                    s.ends_with("is faceted legacy geometry, with no exact surface"),
                    "{s}"
                );
                typed(&mut a, "\u{1b}\u{1b}");
            }
            near(at(&a, &p), [7., 1., 2.]);
        }

        /// Move Normal goes along the surface's normal, by a distance or as far as a point.
        #[test]
        fn move_normal_follows_the_surface() {
            let mut a = app();
            let c = cylinder(&mut a);
            let p = draw(&mut a, "Point\n7,1,2\n");
            let n = undos(&a);
            typed(&mut a, &format!("Move\n{p}\n\nNormal\n{c}\n3,4,2\n5\n"));
            near(at(&a, &p), [10., 5., 2.]);
            assert_eq!(undos(&a), n + 1);
            // From (1.2, 1.6, 2) to (11.2, 1.6, 2): 10 along x is 6 along the normal.
            a.scene.selected.clear();
            typed(
                &mut a,
                &format!("Move\n{p}\n\nNormal\n{c}\n3,4,2\n11.2,1.6,2\n"),
            );
            near(at(&a, &p), [13.6, 9.8, 2.]);
        }

        /// The clicked place on the surface counts, not the construction plane behind it.
        #[test]
        fn move_normal_takes_clicks() {
            let mut a = app();
            cylinder(&mut a);
            let p = draw(&mut a, "Point\n7,1,2\n");
            let eye = a.scene.camera().eye();
            let r = eye[0].hypot(eye[1]);
            let u = [eye[0] / r, eye[1] / r, 0.];
            typed(&mut a, &format!("SelNone\nMove\n{p}\n\nNormal\n"));
            click(&mut a, [2. * u[0], 2. * u[1], 3.]);
            assert!(
                a.prompt().starts_with("Point on surface for normal"),
                "{} {}",
                a.prompt(),
                said(&a)
            );
            let prompt = a.prompt();
            click(&mut a, [-9., 9., 0.]);
            assert!(said(&a).ends_with("Click on the surface, or type a point"));
            assert_eq!(a.prompt(), prompt);
            click(&mut a, [2. * u[0], 2. * u[1], 3.]);
            typed(&mut a, "5\n");
            let (got, want) = (at(&a, &p), [7. + 5. * u[0], 1. + 5. * u[1], 2.]);
            assert!(
                (0..3).all(|i| (got[i] - want[i]).abs() < 1e-3),
                "{got:?} {want:?}"
            );
        }

        /// Typed, clicked or already selected, a wall mirrors across its own plane.
        #[test]
        fn mirror_object_takes_a_planar_surface() {
            let mut a = app();
            let (w, normal) = wall(&mut a);
            let p = draw(&mut a, "Point\n5,1,2\n");
            let (from, n) = (at(&a, &p), undos(&a));
            typed(&mut a, &format!("Mirror\n{p}\n\nCopy=No\nObject\n{w}\n"));
            let want = mirrored(from, normal);
            near(at(&a, &p), want);
            assert_eq!(undos(&a), n + 1);
            a.scene.selected.clear();
            typed(&mut a, &format!("Mirror\n{p}\n\nCopy=No\nObject\n"));
            click(&mut a, [2. * normal[1], 1., 2.]);
            near(at(&a, &p), from);
            a.scene.selected.clear();
            typed(&mut a, &format!("Mirror\n{p}\n\nCopy=No\nObject\n"));
            // The point to mirror, still selected, is not taken for the plane.
            a.scene.selected = [&p, &w].map(|n| a.object_named(n).unwrap().0).to_vec();
            typed(&mut a, "\n");
            near(at(&a, &p), want);
            assert_eq!(undos(&a), n + 3);
            // A copy leaves the original.
            a.scene.selected.clear();
            typed(&mut a, &format!("Mirror\n{p}\n\nCopy=Yes\nObject\n{w}\n"));
            near(at(&a, &p), want);
            let copy = a.scene.doc.objects.last().unwrap().id_string();
            near(at(&a, &copy), from);
        }

        /// A curved surface has no mirror plane; of a solid, the clicked face has one.
        #[test]
        fn mirror_object_refuses_a_curved_surface_and_takes_a_face() {
            let mut a = app();
            let c = cylinder(&mut a);
            let p = draw(&mut a, "Point\n5,1,2\n");
            let (from, n) = (at(&a, &p), undos(&a));
            typed(
                &mut a,
                &format!("SelNone\nMirror\n{p}\n\nCopy=No\nObject\n{c}\n"),
            );
            assert!(
                said(&a).ends_with("Mirror: Cylinder1 has 3 faces: click the one to use"),
                "{}",
                said(&a)
            );
            let eye = a.scene.camera().eye();
            let r = eye[0].hypot(eye[1]);
            click(&mut a, [2. * eye[0] / r, 2. * eye[1] / r, 3.]);
            assert!(
                said(&a).ends_with("Mirror: Cylinder1 is not planar there"),
                "{}",
                said(&a)
            );
            assert_eq!((at(&a, &p), undos(&a)), (from, n));
            click(&mut a, [0., 0., 5.]);
            near(at(&a, &p), [5., 1., 8.]);
            // One curved face alone, named by typing.
            typed(&mut a, "SelNone\n");
            let s = draw(&mut a, "Sphere\n9,9,0\n1\n");
            let (from, n) = (at(&a, &p), undos(&a));
            typed(&mut a, &format!("Mirror\n{p}\n\nCopy=No\nObject\n{s}\n"));
            assert!(
                said(&a).ends_with("Mirror: Sphere1 is not planar there"),
                "{}",
                said(&a)
            );
            typed(&mut a, "\u{1b}\u{1b}");
            assert_eq!((at(&a, &p), undos(&a)), (from, n));
        }
    }
}
