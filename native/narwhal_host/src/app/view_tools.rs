// SPDX-License-Identifier: GPL-3.0-or-later
//! View and display commands the host runs itself: LockViewport (#1527), DragMode
//! (#1528), RefreshShade (#1529) and ClearAllMeshes (#1530). None changes the document
//! and none is an Undo step.
//!
//! * `LockViewport` -- toggles the active viewport's lock. MEASURED (command help): view
//!   manipulations are disabled in a locked viewport and its title shows "Locked".
//!   OURS: the mouse rotate / pan / zoom / dolly drags and the wheel in a locked pane,
//!   and the view commands in [`LOCK_REFUSED`] while the active pane is locked, are
//!   refused with a message; the title reads "<label> (Locked)"; the lock is per pane
//!   and not saved with the file yet.
//! * `DragMode` -- the plane a control-point drag moves in. MEASURED options: CPlane,
//!   World, View, Next (and ControlPolygon / UVN, which say "not implemented yet").
//!   OURS: World is the world XY plane through the origin; View is the plane through
//!   the view target facing the camera; a session setting.
//! * `RefreshShade` -- the selected objects' display tessellations are dropped and made
//!   again from their exact geometry (on the background exact worker in a live session).
//! * `ClearAllMeshes` -- every exact display tessellation is dropped and every pane not
//!   in Wireframe switches to Wireframe (MEASURED); a shaded mode tessellates again.
use super::{App, Changed};
use crate::camera::Camera;
use crate::render::Mode;
use crate::tess::P3;

pub(super) fn names() -> [&'static str; 4] {
    ["LockViewport", "DragMode", "RefreshShade", "ClearAllMeshes"]
}

/// The view commands a locked active viewport refuses (OURS).
pub(super) const LOCK_REFUSED: [&str; 7] = [
    "Zoom",
    "Plan",
    "UndoView",
    "RedoView",
    "TiltView",
    "PerspectiveAngle",
    "SwapView",
];

/// The plane a control-point drag moves in (DragMode).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum DragPlane {
    #[default]
    CPlane,
    World,
    View,
}

impl DragPlane {
    fn name(self) -> &'static str {
        match self {
            DragPlane::CPlane => "CPlane",
            DragPlane::World => "World",
            DragPlane::View => "View",
        }
    }

    fn next(self) -> DragPlane {
        match self {
            DragPlane::CPlane => DragPlane::World,
            DragPlane::World => DragPlane::View,
            DragPlane::View => DragPlane::CPlane,
        }
    }
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Where the cursor ray at `(x, y)` meets the plane through `c` with normal `n`.
fn ray_plane(cam: &Camera, x: f64, y: f64, c: P3, n: P3) -> Option<P3> {
    let (o, d) = cam.ray(x, y);
    let dn = dot(d, n);
    if dn.abs() < 1e-12 {
        return None;
    }
    let t = dot([c[0] - o[0], c[1] - o[1], c[2] - o[2]], n) / dn;
    (t > 0.0).then(|| [0, 1, 2].map(|i| o[i] + d[i] * t))
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// The point a control-point drag in `cam` is at for the cursor `(x, y)`, on the
    /// DragMode plane.
    pub(super) fn drag_point(&self, cam: &Camera, x: f64, y: f64) -> Option<P3> {
        match self.drag_plane {
            DragPlane::CPlane => crate::snap::plane_point(cam, x, y),
            DragPlane::World => ray_plane(cam, x, y, [0.0; 3], [0.0, 0.0, 1.0]),
            DragPlane::View => ray_plane(cam, x, y, cam.target, cam.forward()),
        }
    }

    /// True (and says so) when pane `k` is locked: the caller leaves its view alone.
    pub(super) fn view_locked(&mut self, k: usize) -> bool {
        let Some(v) = self.scene.views.get(k) else {
            return false;
        };
        if !v.locked {
            return false;
        }
        let msg = format!(
            "{}: the viewport is locked (LockViewport unlocks it)",
            v.name
        );
        if self.hud.cmd.transcript().last() != Some(&msg) {
            self.hud.cmd.message(msg);
            self.sync();
        }
        true
    }

    /// One of [`names`] (or a view command refused by a lock) typed, with its option on
    /// the same line or not.
    pub(super) fn view_tools_command(&mut self, line: &str) -> Option<Changed> {
        let (word, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let word = word.trim_start_matches(['_', '-', '!', '\'']);
        if let Some(n) = LOCK_REFUSED.iter().find(|n| n.eq_ignore_ascii_case(word)) {
            let k = self.scene.active;
            if !self.scene.views[k].locked {
                return None;
            }
            self.hud.cmd.set_last(n);
            let v = &self.scene.views[k].name;
            let msg = format!("{n}: the viewport {v} is locked (LockViewport unlocks it)");
            self.hud.cmd.message(msg);
            self.sync();
            return Some(redraw());
        }
        let name = names().into_iter().find(|n| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        Some(match name {
            "LockViewport" => self.lock_viewport(),
            "DragMode" => {
                self.dragmode_wait = true;
                let rest = rest.trim();
                if rest.is_empty() {
                    self.dragmode_ask();
                    redraw()
                } else {
                    self.dragmode_input(rest)
                }
            }
            "RefreshShade" => self.refresh_shade(),
            _ => self.clear_all_meshes(),
        })
    }

    fn lock_viewport(&mut self) -> Changed {
        let k = self.scene.active;
        let v = &mut self.scene.views[k];
        v.locked = !v.locked;
        let msg = format!(
            "Viewport {} {}",
            v.name,
            if v.locked { "locked" } else { "unlocked" }
        );
        self.hud.cmd.message(msg);
        self.sync();
        redraw()
    }

    fn dragmode_ask(&mut self) {
        let text = format!(
            "Drag mode <{}> ( ControlPolygon  CPlane  UVN  View  World  Next ):",
            self.drag_plane.name()
        );
        self.sync();
        self.hud.cmd.message(text);
    }

    pub(super) fn dragmode_cancel(&mut self) -> Changed {
        if std::mem::take(&mut self.dragmode_wait) {
            self.hud.cmd.message("DragMode cancelled");
        }
        self.sync();
        redraw()
    }

    /// A line typed at DragMode's prompt: an option (prefix, any case); Enter keeps it.
    pub(super) fn dragmode_input(&mut self, line: &str) -> Changed {
        let text = line.trim();
        let options = ["ControlPolygon", "CPlane", "UVN", "View", "World", "Next"];
        let picked = if text.is_empty() {
            Some(self.drag_plane.name())
        } else {
            let exact = options.iter().find(|o| o.eq_ignore_ascii_case(text));
            let mut by_prefix = options
                .iter()
                .filter(|o| o.len() >= text.len() && o[..text.len()].eq_ignore_ascii_case(text));
            exact
                .copied()
                .or_else(|| match (by_prefix.next(), by_prefix.next()) {
                    (Some(o), None) => Some(*o),
                    _ => None,
                })
        };
        let mode = match picked {
            Some("CPlane") => DragPlane::CPlane,
            Some("World") => DragPlane::World,
            Some("View") => DragPlane::View,
            Some("Next") => self.drag_plane.next(),
            Some(o) => {
                self.hud
                    .cmd
                    .message(format!("DragMode {o}: not implemented yet"));
                self.dragmode_ask();
                return redraw();
            }
            None => {
                self.hud.cmd.message(format!(
                    "DragMode: unknown option {}",
                    narwhal_command_core::text::repr(text)
                ));
                self.dragmode_ask();
                return redraw();
            }
        };
        self.dragmode_wait = false;
        self.drag_plane = mode;
        self.hud.cmd.message(format!("Drag mode: {}", mode.name()));
        self.sync();
        redraw()
    }

    /// RefreshShade on the selection (the selection prompt runs first when empty).
    fn refresh_shade(&mut self) -> Changed {
        let ids = self.scene.selected_ids();
        if ids.is_empty() {
            self.hud.cmd.message("RefreshShade: nothing selected");
            self.sync();
            return redraw();
        }
        let keep = ids.clone();
        self.scene.exact.forget(&ids);
        self.scene.keep_after_rebuild = keep;
        self.scene.rebuild();
        let n = ids.len();
        let s = if n == 1 { "" } else { "s" };
        self.hud
            .cmd
            .message(format!("Refreshed the shading of {n} object{s}"));
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    fn clear_all_meshes(&mut self) -> Changed {
        let ids: Vec<[u8; 16]> = self.scene.doc.objects.iter().map(|o| o.id).collect();
        let cleared = self.scene.exact.forget(&ids);
        let mut switched = 0;
        for v in &mut self.scene.views {
            if v.mode != Mode::Wireframe {
                v.mode = Mode::Wireframe;
                switched += 1;
            }
        }
        self.mode = Mode::Wireframe;
        // The display comes again from the exact geometry (on the worker when live).
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        self.scene.rebuild();
        let s = if cleared == 1 { "" } else { "es" };
        let v = if switched == 1 { "" } else { "s" };
        self.hud.cmd.message(format!(
            "Cleared {cleared} render mesh{s}; {switched} viewport{v} set to Wireframe"
        ));
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, four_views, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    #[test]
    fn every_name_is_registered_and_has_a_help_line() {
        for n in names() {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            let key = n.to_lowercase();
            assert!(
                crate::app::HOST_DISPATCH_KEYS.contains(&key.as_str()),
                "{n}"
            );
            assert!(crate::help_lines::help_line(n).is_some(), "{n}");
        }
        for n in LOCK_REFUSED {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
        }
    }

    #[test]
    fn a_locked_viewport_refuses_mouse_navigation_and_view_commands() {
        let mut a = four_views();
        let k = a.scene.active;
        typed(&mut a, "LockViewport\n");
        assert!(a.scene.views[k].locked);
        assert!(last(&a).ends_with("locked"), "{}", last(&a));
        let before = a.scene.views[k].camera;
        a.nav_drag(crate::buttons::Button::Right, 40.0, 25.0, 0);
        assert_eq!(a.scene.views[k].camera, before, "a locked pane orbited");
        assert!(last(&a).contains("is locked"), "{}", last(&a));
        let c = &a.scene.views[k].camera;
        let (x, y) = (c.x0 + c.width / 2.0, c.y0 + c.height / 2.0);
        a.wheel(x, y, 2.0, 0);
        assert_eq!(a.scene.views[k].camera, before, "a locked pane zoomed");
        typed(&mut a, "Zoom\n");
        assert_eq!(
            a.scene.views[k].camera, before,
            "Zoom changed a locked pane"
        );
        assert!(last(&a).starts_with("Zoom: the viewport"), "{}", last(&a));
        // The title says so.
        let shown = a
            .scene
            .visible_views()
            .iter()
            .position(|&v| v == k)
            .unwrap();
        assert!(a.hud.marks.views[shown].1.ends_with("(Locked)"));
        // Another pane still navigates.
        let other = (k + 1) % a.scene.views.len();
        let b = a.scene.views[other].camera;
        let c = &a.scene.views[other].camera;
        a.wheel(c.x0 + c.width / 2.0, c.y0 + c.height / 2.0, 2.0, 0);
        assert_ne!(
            a.scene.views[other].camera, b,
            "an unlocked pane did not zoom"
        );
        // Again: unlocked, and it navigates.
        typed(&mut a, "LockViewport\n");
        assert!(!a.scene.views[k].locked);
        a.nav_drag(crate::buttons::Button::Right, 40.0, 25.0, 0);
        assert_ne!(a.scene.views[k].camera, before);
        assert_eq!(a.history.next_step_name(false), None, "no Undo step");
    }

    #[test]
    fn dragmode_options_set_the_drag_plane_and_unbuilt_ones_say_so() {
        let mut a = app();
        assert_eq!(a.drag_plane, DragPlane::CPlane);
        typed(&mut a, "DragMode World\n");
        assert_eq!(a.drag_plane, DragPlane::World);
        typed(&mut a, "DragMode\n");
        assert!(last(&a).contains("<World>"), "{}", last(&a));
        typed(&mut a, "v\n");
        assert_eq!(a.drag_plane, DragPlane::View);
        typed(&mut a, "DragMode Next\n");
        assert_eq!(a.drag_plane, DragPlane::CPlane);
        typed(&mut a, "DragMode UVN\n");
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l == "DragMode UVN: not implemented yet"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.drag_plane, DragPlane::CPlane);
        typed(&mut a, "DragMode\n");
        a.dragmode_cancel();
        assert!(!a.dragmode_wait);
    }

    #[test]
    fn the_drag_plane_decides_where_a_drag_point_is() {
        let mut a = app();
        let cam = a.scene.camera().clone();
        let (x, y) = (cam.x0 + cam.width * 0.3, cam.y0 + cam.height * 0.4);
        // The test camera's CPlane is world XY, so CPlane and World agree; View differs.
        let p = a.drag_point(&cam, x, y).unwrap();
        assert!(p[2].abs() < 1e-9);
        a.drag_plane = DragPlane::View;
        let q = a.drag_point(&cam, x, y).unwrap();
        let f = cam.forward();
        let off = [0, 1, 2].map(|i| q[i] - cam.target[i]);
        assert!(dot(off, f).abs() < 1e-6 * (1.0 + dot(off, off).sqrt()));
        assert!((q[2]).abs() > 1e-6, "View drags on the world plane");
        // World with a CPlane moved up: the point stays on z = 0.
        let mut c2 = cam;
        c2.cplane[0][2] = 5.0;
        a.drag_plane = DragPlane::World;
        assert!(a.drag_point(&c2, x, y).unwrap()[2].abs() < 1e-9);
        a.drag_plane = DragPlane::CPlane;
        assert!((a.drag_point(&c2, x, y).unwrap()[2] - 5.0).abs() < 1e-9);
    }

    #[test]
    fn refresh_shade_prompts_then_reports_and_keeps_the_document() {
        let mut a = app();
        a.scene.doc.objects.push(crate::document::Object {
            id: [7; 16],
            color: [0; 4],
            geometry: crate::document::Geometry::Point([1.0, 2.0, 0.0]),
        });
        a.scene.rebuild();
        let n = a.scene.doc.objects.len();
        a.scene.selected.clear();
        typed(&mut a, "RefreshShade\n");
        assert!(
            a.pick_for_prompt().is_some(),
            "no selection prompt {:?}",
            a.hud.cmd.transcript()
        );
        a.scene.selected = vec![0];
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Refreshed the shading of 1 object");
        assert_eq!(a.scene.doc.objects.len(), n);
        assert_eq!(a.scene.selected, vec![0], "the selection is kept");
    }

    #[test]
    fn clear_all_meshes_sets_every_shaded_pane_to_wireframe() {
        let mut a = four_views();
        a.scene.views[0].mode = Mode::Ghosted;
        a.scene.views[1].mode = Mode::Wireframe;
        typed(&mut a, "ClearAllMeshes\n");
        assert!(a.scene.views.iter().all(|v| v.mode == Mode::Wireframe));
        let s = a.scene.views.len() - 1;
        assert!(
            last(&a).ends_with(&format!("{s} viewports set to Wireframe")),
            "{}",
            last(&a)
        );
        assert_eq!(a.history.next_step_name(false), None, "no Undo step");
    }
}

#[cfg(all(test, feature = "exact"))]
mod exact_tests {
    use crate::document::{Document, Geometry, Object};
    use crate::exact::{self, Source};
    use crate::Scene;

    fn scene() -> Scene {
        let doc = Document {
            objects: [1u8, 2]
                .map(|k| Object {
                    id: [k; 16],
                    color: [0; 4],
                    geometry: Geometry::Solid(Source::Recipe(format!(
                        r#"{{"kind":"cylinder","radius":{},"height":300}}"#,
                        100 * k as u32
                    ))),
                })
                .to_vec(),
            ..Default::default()
        };
        Scene::new(doc, 800.0, 600.0)
    }

    /// Forgetting a solid's display makes the next rebuild tessellate exactly it again,
    /// from the exact source, to the same display.
    #[test]
    fn forget_retessellates_only_the_forgotten_solids() {
        let mut s = scene();
        let before = s.exact.get(&[1; 16]).cloned().expect("tessellated");
        let n = exact::tessellations_on_this_thread();
        s.rebuild();
        assert_eq!(
            exact::tessellations_on_this_thread(),
            n,
            "nothing forgotten"
        );
        assert_eq!(s.exact.forget(&[[1; 16]]), 1);
        assert!(s.exact.get(&[1; 16]).is_none());
        s.rebuild();
        let one = exact::tessellations_on_this_thread() - n;
        assert!(one >= 1, "the forgotten solid was not tessellated again");
        assert_eq!(s.exact.get(&[1; 16]).cloned(), Some(before));
        // Both forgotten: twice the work, so one forgotten solid made only itself again.
        let m = exact::tessellations_on_this_thread();
        assert_eq!(s.exact.forget(&[[1; 16], [2; 16]]), 2);
        s.rebuild();
        assert_eq!(exact::tessellations_on_this_thread() - m, 2 * one);
        assert_eq!(s.exact.forget(&[[9; 16]]), 0);
    }

    /// RefreshShade through the app: the selected solid is tessellated again from its
    /// exact source (and only it).
    #[test]
    fn refresh_shade_retessellates_the_selected_solid() {
        let mut a = super::super::tests::app();
        a.scene = scene();
        a.scene.selected = vec![0];
        let n = exact::tessellations_on_this_thread();
        super::super::tests::typed(&mut a, "RefreshShade\n");
        assert!(
            exact::tessellations_on_this_thread() > n,
            "RefreshShade did not tessellate again: {:?}",
            a.hud.cmd.transcript()
        );
        assert!(a.scene.exact.get(&[1; 16]).is_some());
    }
}
