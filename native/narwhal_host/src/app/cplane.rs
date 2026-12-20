// SPDX-License-Identifier: GPL-3.0-or-later
//! CPlane command glue. MEASURED: commands.py CPlaneCmd; frame math in pure_core.
//! Object extends the existing planar-object path to an exact solid's picked face.
use super::{App, Changed};
use crate::{camera, document::Geometry, tess::P3};
use narwhal_host_select::{Key, PartKind};
use narwhal_pure_core::cplane_ops::cplane_3point;

pub(super) struct Pending {
    viewport: usize,
    mode: Mode,
    points: Vec<P3>,
}
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Origin,
    Three,
    Object,
    World,
}

fn changed() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

impl App {
    pub(super) fn cplane_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.split_whitespace();
        if !words
            .next()?
            .trim_start_matches(['_', '-', '!'])
            .eq_ignore_ascii_case("CPlane")
        {
            return None;
        }
        self.hud.cmd.set_last(line.trim());
        self.cplaning = Some(Pending {
            viewport: self.scene.active,
            mode: Mode::Origin,
            points: Vec::new(),
        });
        let args: Vec<_> = words.collect();
        if args.is_empty() {
            self.cplane_prompt();
        }
        for word in args {
            self.cplane_input(word);
        }
        self.sync();
        Some(changed())
    }

    fn cplane_prompt(&mut self) {
        let Some(p) = &self.cplaning else {
            return;
        };
        self.hud.cmd.message(match p.mode {
            Mode::Origin => "CPlane origin (World 3Point Origin Object View Undo):",
            Mode::World => "Choose world CPlane (Top Front Right):",
            Mode::Object => "CPlane: pick a planar face of an exact solid",
            Mode::Three => match p.points.len() {
                0 => "CPlane origin:",
                1 => "Point on CPlane X axis:",
                _ => "Point on CPlane Y axis:",
            },
        });
    }

    pub(super) fn cplane_cancel(&mut self) -> Changed {
        self.cplaning = None;
        self.hud.cmd.message("Cancelled");
        self.sync();
        changed()
    }

    /// Every producer submits its final frame to the ONE document history (#1252):
    /// one CPlane change is one Undo step, shared with objects and properties.
    fn cplane_apply(&mut self, frame: [P3; 4]) -> Changed {
        let Some(p) = self.cplaning.take() else {
            return changed();
        };
        match self.set_viewport_cplane(p.viewport, frame) {
            Ok(_) => {
                self.scene.refresh_wires();
                self.hud.cmd.message("CPlane: construction plane set");
            }
            Err(e) => self.hud.cmd.message(e),
        }
        self.sync();
        changed()
    }

    /// `CPlane Undo`: the shared history's latest step, only when it is a CPlane change
    /// of THIS viewport; anything else is refused by name, never undone silently.
    fn cplane_undo(&mut self, pane: usize) -> Changed {
        let doc_top = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.undo_name().map(str::to_string));
        let before: Vec<_> = self.scene.views.iter().map(|v| v.camera.cplane).collect();
        let msg = if doc_top.as_deref() != Some("CPlane") {
            "CPlane: the last Undo step is not a construction plane change"
        } else if !self.history.undo(&mut self.scene.doc) {
            "CPlane: nothing to Undo"
        } else {
            self.sync_history_cplanes();
            let moved = |k: usize| self.scene.views[k].camera.cplane != before[k];
            if moved(pane) {
                "CPlane: restored previous construction plane"
            } else {
                // Another viewport's change: put it back and refuse.
                self.history.redo(&mut self.scene.doc);
                self.sync_history_cplanes();
                "CPlane: the last construction plane change belongs to another viewport"
            }
        };
        self.scene.refresh_wires();
        self.hud.cmd.message(msg);
        self.sync();
        changed()
    }

    pub(super) fn cplane_input(&mut self, line: &str) -> Changed {
        let Some(p) = &mut self.cplaning else {
            return changed();
        };
        let word = line.trim().trim_start_matches('_').to_ascii_lowercase();
        let k = p.viewport;
        if p.mode == Mode::World {
            let frame = match word.as_str() {
                "top" => camera::CPLANE_TOP,
                "front" => camera::CPLANE_FRONT,
                "right" => camera::CPLANE_RIGHT,
                _ => {
                    self.cplane_prompt();
                    return changed();
                }
            };
            return self.cplane_apply(frame);
        }
        match word.as_str() {
            "world" => {
                p.mode = Mode::World;
                p.points.clear();
            }
            "3point" => {
                p.mode = Mode::Three;
                p.points.clear();
            }
            "origin" => {
                p.mode = Mode::Origin;
                p.points.clear();
            }
            "object" => {
                p.mode = Mode::Object;
                p.points.clear();
                if let [(id, PartKind::Face, face)] = self.sel_parts.as_slice() {
                    return self.cplane_face(*id, *face);
                }
            }
            "view" => {
                let cam = &self.scene.views[k].camera;
                let x = camera::rotate(cam.rotation, [1.0, 0.0, 0.0]);
                let y = camera::rotate(cam.rotation, [0.0, 1.0, 0.0]);
                let origin = cam.cplane[0];
                // Use the shared solver to normalize the stored camera quaternion's axes.
                return self.cplane_three(origin, add(origin, x), add(origin, y));
            }
            "undo" => {
                self.cplaning = None;
                return self.cplane_undo(k);
            }
            _ if p.mode == Mode::Object => {
                self.hud
                    .cmd
                    .message("CPlane Object: pick a planar face of an exact solid");
                return changed();
            }
            _ => {
                let [origin, x, y, z] = self.scene.views[k].camera.cplane;
                let plane = narwhal_command_core::protocol::CPlane { origin, x, y, z };
                match narwhal_command_core::text::parse_point(
                    line,
                    &plane,
                    p.points.last().copied(),
                    "mm",
                ) {
                    Ok(q) => return self.cplane_point(q),
                    Err(e) => {
                        self.hud.cmd.message(format!("CPlane: {e}"));
                        return changed();
                    }
                }
            }
        }
        self.cplane_prompt();
        changed()
    }

    fn cplane_three(&mut self, a: P3, b: P3, c: P3) -> Changed {
        match cplane_3point(a, b, c) {
            Ok(f) => {
                let z = narwhal_pure_core::cplane::cross(f.xaxis, f.yaxis).expect("finite frame");
                self.cplane_apply([f.origin, f.xaxis, f.yaxis, z])
            }
            Err(_) => {
                // Keep the first two points so a degenerate third pick can be retried.
                if let Some(p) = &mut self.cplaning {
                    p.points.truncate(2);
                }
                self.hud
                    .cmd
                    .message("CPlane: coincident or collinear points cannot define a plane");
                changed()
            }
        }
    }

    fn cplane_point(&mut self, q: P3) -> Changed {
        let Some(p) = &mut self.cplaning else {
            return changed();
        };
        if p.mode == Mode::Origin {
            let mut frame = self.scene.views[p.viewport].camera.cplane;
            frame[0] = q;
            return self.cplane_apply(frame);
        }
        p.points.push(q);
        if p.points.len() == 3 {
            let [a, b, c] = [p.points[0], p.points[1], p.points[2]];
            return self.cplane_three(a, b, c);
        }
        self.cplane_prompt();
        changed()
    }

    fn cplane_face(&mut self, id: u128, index: u32) -> Changed {
        let result = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| u128::from_le_bytes(o.id) == id)
            .ok_or_else(|| "picked object is gone".to_string())
            .and_then(|o| match &o.geometry {
                Geometry::Solid(s) => crate::exact::face_plane(s, index),
                _ => Err("pick a face of an exact solid; display meshes are not planes".into()),
            });
        match result {
            Ok(Some(frame)) => self.cplane_apply(frame),
            Ok(None) => {
                self.hud
                    .cmd
                    .message("CPlane Object: selected face is not planar");
                changed()
            }
            Err(e) => {
                self.hud.cmd.message(format!("CPlane Object: {e}"));
                changed()
            }
        }
    }

    pub(super) fn cplane_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(p) = &self.cplaning else {
            return changed();
        };
        if self.scene.active != p.viewport {
            self.hud
                .cmd
                .message("CPlane: pick in the viewport where the command started");
            return changed();
        }
        if p.mode == Mode::Object {
            let mut sc = crate::mouse::scene(&self.scene, false, &[]);
            for o in &mut sc.objects {
                o.parts.retain(|p| p.kind == PartKind::Face);
            }
            let view = crate::mouse::view(self.scene.camera());
            if let Some(hit) = sc.candidates(&view, [x, y], true).first() {
                if let Key::Part(id, PartKind::Face, index) = hit.key {
                    if let Some(o) = self.scene.doc.objects.get(id as usize) {
                        return self.cplane_face(u128::from_le_bytes(o.id), index);
                    }
                }
            }
        } else if p.mode != Mode::World {
            if let Some(q) = self.snapped(x, y).map(|s| s.point) {
                return self.cplane_point(q);
            }
        }
        changed()
    }
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    fn close(a: P3, b: P3) {
        for i in 0..3 {
            assert!((a[i] - b[i]).abs() < 1e-12, "{a:?} != {b:?}");
        }
    }

    #[test]
    fn b5_three_picked_points_orthonormal_and_degenerate_retry() {
        let mut a = app();
        typed(&mut a, "CPlane 3Point\n");
        // Exact world picks, including an off-plane third point (e.g. an object snap).
        a.cplane_point([1.0, 2.0, 3.0]);
        a.cplane_point([3.0, 4.0, 3.0]);
        a.cplane_point([5.0, 6.0, 3.0]);
        assert!(a.cplaning.is_some(), "collinear pick must not finish");
        a.cplane_point([1.0, 2.0, 5.0]);
        let f = a.scene.camera().cplane;
        let h = std::f64::consts::FRAC_1_SQRT_2;
        close(f[0], [1.0, 2.0, 3.0]);
        close(f[1], [h, h, 0.0]);
        close(f[2], [0.0, 0.0, 1.0]);
        close(f[3], [h, -h, 0.0]);
        for i in 1..4 {
            for j in 1..4 {
                let dot: f64 = f[i].iter().zip(f[j]).map(|(a, b)| a * b).sum();
                assert!((dot - if i == j { 1.0 } else { 0.0 }).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn b5_three_mouse_picks_use_exact_object_snaps() {
        let mut a = app();
        if !a.hud.flag("osnap") {
            a.hud.toggle("osnap");
        }
        let points = [[1.0, 2.0, 3.0], [3.0, 4.0, 3.0], [1.0, 2.0, 5.0]];
        for p in points {
            a.history.add(&mut a.scene.doc, Geometry::Point(p)).unwrap();
        }
        a.scene.rebuild();
        typed(&mut a, "CPlane 3Point\n");
        for p in points {
            let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
            a.click(x, y);
        }
        assert!(a.cplaning.is_none(), "{:?}", a.hud.cmd.transcript());
        let f = a.scene.camera().cplane;
        let h = std::f64::consts::FRAC_1_SQRT_2;
        close(f[0], points[0]);
        close(f[1], [h, h, 0.0]);
        close(f[2], [0.0, 0.0, 1.0]);
        close(f[3], [h, -h, 0.0]);
    }

    #[test]
    fn b5_viewports_are_independent() {
        let mut a = app();
        let before = a.scene.views.clone();
        typed(&mut a, "CPlane World Right\n");
        for (i, v) in a.scene.views.iter().enumerate() {
            assert_eq!(
                v.camera.cplane,
                if i == a.scene.active {
                    camera::CPLANE_RIGHT
                } else {
                    before[i].camera.cplane
                }
            );
        }
        a.scene.active = 2;
        typed(&mut a, "CPlane Origin w3,4,5\n");
        assert_eq!(a.scene.views[2].camera.cplane[0], [3.0, 4.0, 5.0]);
        assert_eq!(a.scene.views[1].camera.cplane, camera::CPLANE_RIGHT);
        typed(&mut a, "CPlane Undo\n");
        assert_eq!(a.scene.views[2].camera.cplane, before[2].camera.cplane);
        assert_eq!(a.scene.views[1].camera.cplane, camera::CPLANE_RIGHT);
    }

    #[test]
    fn b5_ten_changes_ten_undos_and_cancel() {
        let mut a = app();
        let original = a.scene.camera().cplane;
        for i in 1..=10 {
            typed(&mut a, &format!("CPlane Origin w{i},2,3\n"));
        }
        for _ in 0..10 {
            typed(&mut a, "CPlane Undo\n");
        }
        assert_eq!(a.scene.camera().cplane, original);
        typed(&mut a, "CPlane Undo\n");
        assert_eq!(
            a.scene.camera().cplane,
            original,
            "an eleventh CPlane Undo is refused"
        );
        typed(&mut a, "CPlane 3Point\n1,2,3\n\u{1b}");
        assert!(a.cplaning.is_none());
        assert_eq!(a.scene.camera().cplane, original);
    }

    #[test]
    fn b5_line_after_rotated_cplane_uses_plane_coordinates() {
        let mut a = app();
        typed(
            &mut a,
            "CPlane 3Point\nw1,2,3\nw3,4,3\nw1,2,5\nLine\n0,0,0\n2,0,0\n",
        );
        let Geometry::Curve(c) = &a.scene.doc.objects.last().expect("Line committed").geometry
        else {
            panic!("curve");
        };
        let h = std::f64::consts::SQRT_2;
        close([c.cvs[0], c.cvs[1], c.cvs[2]], [1.0, 2.0, 3.0]);
        close([c.cvs[4], c.cvs[5], c.cvs[6]], [1.0 + h, 2.0 + h, 3.0]);
    }

    #[test]
    fn b5_view_keeps_origin_and_world_interactive() {
        let mut a = app();
        typed(&mut a, "CPlane Origin w3,4,5\nCPlane View\n");
        close(a.scene.camera().cplane[0], [3.0, 4.0, 5.0]);
        let x = camera::rotate(a.scene.camera().rotation, [1.0, 0.0, 0.0]);
        close(
            a.scene.camera().cplane[1],
            narwhal_pure_core::cplane::normalize(x).unwrap(),
        );
        typed(&mut a, "CPlane World\nFront\n");
        assert_eq!(a.scene.camera().cplane, camera::CPLANE_FRONT);
    }

    #[cfg(feature = "exact")]
    #[test]
    fn b5_object_picks_exact_box_top_not_display_triangles() {
        let mut a = app();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(
                    r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#.into(),
                )),
            )
            .unwrap();
        a.scene.rebuild();
        a.scene.camera_mut().set_named("Top");
        let original = a.scene.doc.objects[0].clone();
        typed(&mut a, "CPlane Object\n");
        let (x, y) = crate::snap::project(a.scene.camera(), [2.0, 2.0, 4.0]).unwrap();
        a.click(x, y);
        assert!(a.cplaning.is_none(), "{:?}", a.hud.cmd.transcript());
        let f = a.scene.camera().cplane;
        close(f[0], [0.0, 0.0, 4.0]);
        close(f[1], [1.0, 0.0, 0.0]);
        close(f[2], [0.0, 1.0, 0.0]);
        close(f[3], [0.0, 0.0, 1.0]);
        // Destroy all display triangles: the same topology query must still be exact.
        a.scene.shaded.triangles.clear();
        let id = u128::from_le_bytes(original.id);
        let Geometry::Solid(s) = &original.geometry else {
            panic!("solid");
        };
        let index = (0..6)
            .find(|i| crate::exact::face_plane(s, *i).unwrap().unwrap()[0][2] == 4.0)
            .unwrap();
        typed(&mut a, "CPlane World Top\nCPlane Object\n");
        a.cplane_face(id, index);
        close(a.scene.camera().cplane[0], [0.0, 0.0, 4.0]);
        assert_eq!(a.scene.doc.objects[0].id, original.id);
    }

    #[test]
    fn b5_cplane_is_one_step_of_the_shared_document_history() {
        use narwhal_ui_core::routing::{Key, CTRL};
        let mut a = app();
        let original = a.scene.camera().cplane;
        let steps = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "Line\n0,0,0\n2,0,0\n");
        let n = steps(&a);
        typed(&mut a, "CPlane 3Point\nw1,2,3\nw3,4,3\nw1,2,5\n");
        let rotated = a.scene.camera().cplane;
        assert_ne!(rotated, original);
        assert_eq!(
            steps(&a),
            n + 1,
            "one CPlane change is exactly one Undo step"
        );
        typed(&mut a, "Line\n0,0,0\n2,0,0\n");
        // Ctrl+Z walks the same history: Line, then the CPlane, then the first Line.
        a.key(Key::Z, CTRL, "z");
        assert_eq!(a.scene.camera().cplane, rotated);
        assert_eq!(a.scene.doc.objects.len(), 1);
        a.key(Key::Z, CTRL, "z");
        assert_eq!(a.scene.camera().cplane, original);
        assert_eq!(a.scene.doc.objects.len(), 1);
        a.key(Key::Y, CTRL, "y");
        assert_eq!(a.scene.camera().cplane, rotated, "Redo restores the CPlane");
        // CPlane Undo refuses a non-CPlane step instead of undoing geometry.
        typed(&mut a, "Line\n0,0,0\n2,0,0\n");
        typed(&mut a, "CPlane Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(a.scene.camera().cplane, rotated);
    }
}
