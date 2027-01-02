// SPDX-License-Identifier: GPL-3.0-or-later
//! The axis orientation gizmo in every visible PERSPECTIVE pane (see
//! `crate::view_gizmo`); parallel panes (Top, Front, Right, ...) have none by
//! default, and a pane that changes projection follows at the next sync. On by
//! default; `ViewGizmo`, the View-options item and Options > View > Viewports
//! turn it on or off, saved as the `view_gizmo` preference. OURS #1617: the
//! opt-in `view_gizmo_all_panes` preference (Options > View > Viewports "Axis
//! gizmo in parallel views too", off by default) also shows it in parallel
//! panes, so an orthogonal pane can turn between Top/Front/Right. Changing a
//! pane's projection stays the PERSP/ORTHO chip's and the pane menus' job
//! (`pane_controls`, the title menu's Set View), never the gizmo's.
//!
//! * A press on a gizmo makes its pane active and grabs it; nothing is picked or
//!   placed underneath.
//! * Released within the click slop on an axis end-point, the pane turns to look
//!   along that axis and keeps its projection: a perspective pane stays a
//!   perspective view, an opt-in parallel pane stays parallel (target, distance,
//!   CPlane, name and selection kept). Clicking the end-point of the axis the
//!   pane already looks along turns it to the opposite side (ui_core
//!   `target_quat`).
//! * Dragged past the slop, the pane's camera orbits (ui_core `orbit_drag`); only
//!   its rotation changes (projection, CPlane and grid untouched).
//!
//! The press runs through `press_with`, which settles the view history first, so each
//! snap or whole drag is exactly one UndoView entry, like every other view change.
use super::{App, Changed};
use crate::view_gizmo::{Gizmo, Grab};
use narwhal_ui_core::view_gizmo as core;

impl App {
    /// Rebuilds one gizmo per visible pane from that pane's camera and rectangle.
    pub(super) fn sync_view_gizmos(&mut self) {
        if !self.hud.view_gizmo_enabled {
            self.hud.view_gizmos.clear();
            return;
        }
        let cursor = self.cursor;
        self.hud.view_gizmos = self
            .scene
            .visible_views()
            .into_iter()
            .enumerate()
            // Perspective panes by default; parallel panes only with the opt-in
            // `view_gizmo_all_panes` preference (#1617). A pane that changes
            // projection follows at the next sync either way.
            // The Perspective pane keeps its gizmo in its parallel look too.
            .filter(|&(_, k)| {
                let v = &self.scene.views[k];
                // A layout page has no directions to turn to.
                if v.page().is_some() {
                    return false;
                }
                !v.camera.parallel || v.is_perspective_pane() || self.hud.view_gizmo_all_panes
            })
            .filter_map(|(i, k)| {
                let cam = &self.scene.views[k].camera;
                let mut g = Gizmo::under_title(
                    cam,
                    [self.width, self.height],
                    self.hud.chrome_state.interface_scale(),
                    self.hud.chrome_state.scale,
                )?;
                // As far below the button row as it is from the pane's right edge.
                if let Some(pc) = self.hud.view_chrome(i) {
                    g.below_row(cam, pc.corner[3]);
                }
                g.set_pointer(cursor);
                Some((k, g))
            })
            .collect();
    }

    /// Turns the gizmo on or off (ViewGizmo, the View-options item and the Options
    /// window) and keeps the choice in the preferences file.
    pub(super) fn set_view_gizmo(&mut self, on: bool) {
        self.hud.view_gizmo_enabled = on;
        if let Some(path) = self.prefs_path.clone() {
            if let Err(e) = crate::prefs::save_key(&path, "view_gizmo", on.into()) {
                self.hud.cmd.message(format!("ViewGizmo: {e}"));
            }
        }
        self.sync_view_gizmos();
    }

    /// OURS (#1617): the opt-in scope -- also show the gizmo in parallel panes
    /// (the Options check box). Off (the default) is perspective panes only.
    pub(super) fn set_view_gizmo_all_panes(&mut self, on: bool) {
        self.hud.view_gizmo_all_panes = on;
        if let Some(path) = self.prefs_path.clone() {
            if let Err(e) = crate::prefs::save_key(&path, "view_gizmo_all_panes", on.into()) {
                self.hud.cmd.message(format!("ViewGizmo: {e}"));
            }
        }
        self.sync_view_gizmos();
    }

    /// Hover feedback for a pointer move; true when any gizmo changed.
    pub(super) fn gizmo_hover(&mut self, x: f64, y: f64) -> bool {
        let mut changed = false;
        for (_, g) in &mut self.hud.view_gizmos {
            changed |= g.set_pointer(Some((x, y)));
        }
        changed
    }

    /// A viewport press: grabs the gizmo under the pointer, if any.
    pub(super) fn gizmo_press(&mut self, x: f64, y: f64) -> Option<Changed> {
        let (pane, axis) = self
            .hud
            .view_gizmos
            .iter()
            .find_map(|(pane, g)| g.inside(x, y).then(|| (*pane, g.hit(x, y))))?;
        let moved = self.scene.active != pane;
        self.scene.active = pane;
        self.gizmo_grab = Some(Grab {
            pane,
            axis,
            press: [x, y],
            last: [x, y],
            dragged: false,
        });
        if moved {
            self.sync();
        }
        Some(Changed {
            redraw: true,
            upload: moved,
            ..Default::default()
        })
    }

    /// A pointer move while a gizmo is grabbed: past the click slop it orbits the pane.
    pub(super) fn gizmo_move(&mut self, x: f64, y: f64) -> Option<Changed> {
        let mut grab = self.gizmo_grab?;
        self.cursor = Some((x, y));
        if !grab.dragged && core::release_is_click(grab.press, [x, y]) != Some(false) {
            return Some(Changed::default());
        }
        grab.dragged = true;
        // ui_core's region pixels are y up; the host's pointer is y down.
        let (dx, dy) = (x - grab.last[0], grab.last[1] - y);
        grab.last = [x, y];
        self.gizmo_grab = Some(grab);
        let cam = &mut self.scene.views.get_mut(grab.pane)?.camera;
        let q = core::orbit_drag(cam.rotation, dx, dy, core::GIZMO_ORBIT_SENSITIVITY)?;
        cam.rotation = q;
        self.sync();
        Some(Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        })
    }

    /// The release that ends a gizmo grab: a click on an end-point snaps the pane.
    pub(super) fn gizmo_release(&mut self, x: f64, y: f64) -> Option<Changed> {
        let grab = self.gizmo_grab.take()?;
        if grab.dragged || core::release_is_click(grab.press, [x, y]) != Some(true) {
            return Some(Changed {
                redraw: true,
                ..Default::default()
            });
        }
        let Some(axis) = grab.axis else {
            return Some(Changed::default());
        };
        if self.view_locked(grab.pane) {
            return Some(Changed {
                redraw: true,
                ..Default::default()
            });
        }
        let view = self.scene.views.get_mut(grab.pane)?;
        // The pane turns to look along the axis and keeps its projection, its
        // CPlane and its name (#1617 review: changing projection belongs to the
        // chip and the pane menus, never the gizmo). Target, distance and
        // selection are kept.
        let q = core::target_quat(axis, view.camera.rotation)?;
        view.camera.rotation = q;
        self.sync();
        Some(Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, four_views, typed};
    use crate::camera;
    use narwhal_ui_core::view_gizmo::GizmoAxis;

    /// A gizmo snap is an ordinary view: NamedView saves it and restores it later.
    #[test]
    fn a_gizmo_snap_saves_and_restores_as_a_named_view() {
        let mut a = app();
        typed(&mut a, "ViewGizmo\n");
        a.sync();
        let k = a.scene.active;
        assert!(!a.scene.views[k].camera.parallel);
        let (x, y) = a
            .hud
            .view_gizmos
            .iter()
            .find(|(p, _)| *p == k)
            .unwrap()
            .1
            .endpoint(GizmoAxis::NegX)
            .unwrap();
        let start = a.scene.views[k].camera.rotation;
        a.press_with(x, y, false, false);
        a.release(x, y);
        let left = *a.scene.camera();
        assert_ne!(left.rotation, start, "the click snapped");
        typed(&mut a, "-NamedView\nSave\nGizmo left\n");
        a.scene.camera_mut().set_named("Top");
        typed(&mut a, "-NamedView\nRestore\nGizmo left\n");
        let c = a.scene.camera();
        assert_eq!(c.parallel, left.parallel);
        for axis in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
            let (p, q) = (
                camera::rotate(c.rotation, axis),
                camera::rotate(left.rotation, axis),
            );
            assert!((0..3).all(|i| (p[i] - q[i]).abs() < 1e-9), "{p:?} {q:?}");
        }
    }

    fn saved(path: &std::path::Path) -> Option<bool> {
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        v["view_gizmo"].as_bool()
    }

    /// The `view_gizmo` preference: on when absent, read at start, written by the
    /// ViewGizmo command and by the Options window's check box, which shows the same
    /// state; a restart keeps it.
    #[test]
    fn the_gizmo_setting_persists_and_matches_the_command_and_the_options_window() {
        use narwhal_host_chrome::panels::options_dialog::OptionsHit;
        use narwhal_host_chrome::Dialog;
        let dir = std::env::temp_dir().join(format!("nw-gizmo-pref-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = dir.join("prefs.json");
        std::fs::write(&prefs, r#"{"theme":"dark"}"#).unwrap();
        let mut a = app();
        a.load_prefs(prefs.clone());
        assert!(a.hud.view_gizmo_enabled, "on when the preference is absent");
        // The command turns it off and saves that, keeping other keys.
        typed(&mut a, "ViewGizmo\n");
        assert!(!a.hud.view_gizmo_enabled && a.hud.view_gizmos.is_empty());
        assert_eq!(saved(&prefs), Some(false));
        assert!(std::fs::read_to_string(&prefs).unwrap().contains("dark"));
        // A restart reads it.
        let mut b = app();
        b.hud.view_gizmo_enabled = true;
        b.load_prefs(prefs.clone());
        assert!(!b.hud.view_gizmo_enabled, "a restart keeps it off");
        // The Options window shows the same state; its check box turns it on.
        b.enable_chrome().unwrap();
        typed(&mut b, "Options\n");
        let (bx, h) = match &b.hud.dialog {
            Some(Dialog::Options(o)) => {
                assert!(!o.gizmo, "the window matches the command");
                (
                    o.rect_of(OptionsHit::Gizmo).expect("painted check box"),
                    b.height as f64,
                )
            }
            other => panic!("{other:?}"),
        };
        b.click((bx[0] + bx[2]) / 2.0, h - (bx[1] + bx[3]) / 2.0);
        assert!(matches!(&b.hud.dialog, Some(Dialog::Options(o)) if o.gizmo));
        typed(&mut b, "\n");
        assert!(b.hud.dialog.is_none());
        assert!(b.hud.view_gizmo_enabled);
        assert_eq!(saved(&prefs), Some(true));
        assert_eq!(
            b.hud.view_gizmos.len(),
            b.scene.visible_views().len(),
            "shown again in the (perspective) pane"
        );
        // Cancel changes nothing.
        typed(&mut b, "Options\n");
        let bx = match &b.hud.dialog {
            Some(Dialog::Options(o)) => o.rect_of(OptionsHit::Gizmo).unwrap(),
            _ => unreachable!(),
        };
        b.click((bx[0] + bx[2]) / 2.0, h - (bx[1] + bx[3]) / 2.0);
        typed(&mut b, "\u{1b}");
        assert!(b.hud.view_gizmo_enabled);
        assert_eq!(saved(&prefs), Some(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Owner review: the gizmo sits as far below its pane's button row as it is
    /// from the pane's right edge (the right gap kept as placed).
    #[test]
    fn the_gizmo_is_as_far_below_the_buttons_as_from_the_right_edge() {
        let mut a = four_views();
        a.resize(1280, 800);
        a.enable_chrome().unwrap();
        typed(&mut a, "ViewGizmo\n");
        a.sync();
        let (i, g) = a.hud.view_gizmos[0].clone();
        let k = a.scene.visible_views()[i];
        let cam = a.scene.views[k].camera;
        let row = a.hud.view_chrome(i).unwrap().corner[3];
        let b = g.window_box();
        let right = cam.x0 + cam.width - b[2];
        let below = b[1] - row;
        assert!(
            right > 0.0 && (right - below).abs() < 1e-9,
            "{right} vs {below}"
        );
    }

    /// #1617 review policy: by default only perspective panes have a gizmo; the
    /// opt-in `view_gizmo_all_panes` preference adds parallel panes, and a click
    /// there still never changes the pane's projection, name or CPlane.
    #[test]
    fn parallel_panes_have_no_gizmo_by_default_but_do_with_the_opt_in() {
        let mut a = four_views();
        typed(&mut a, "ViewGizmo\n");
        a.sync();
        assert!(!a.hud.view_gizmo_all_panes, "opt-in off by default");
        let panes: Vec<usize> = a.hud.view_gizmos.iter().map(|(p, _)| *p).collect();
        assert_eq!(panes, [1], "default: the Perspective pane only");
        a.set_view_gizmo_all_panes(true);
        let panes: Vec<usize> = a.hud.view_gizmos.iter().map(|(p, _)| *p).collect();
        assert_eq!(panes, [0, 1, 2, 3], "opt-in: every visible pane");
        // A click in the parallel Top pane turns it along the axis but keeps it
        // parallel, named Top, on its CPlane (projection is the chip's job).
        let k = 0;
        let before = a.scene.views[k].camera;
        let (x, y) = a
            .hud
            .view_gizmos
            .iter()
            .find(|(p, _)| *p == k)
            .unwrap()
            .1
            .endpoint(GizmoAxis::NegY)
            .unwrap();
        a.press_with(x, y, false, false);
        a.release(x, y);
        let c = a.scene.views[k].camera;
        assert!(c.parallel, "the gizmo click keeps the projection");
        assert_eq!(a.scene.views[k].name, "Top");
        assert_eq!(c.cplane, before.cplane);
        assert_ne!(c.rotation, before.rotation, "the pane turned");
        let back = camera::rotate(c.rotation, [0.0, 0.0, 1.0]);
        assert!((back[1] + 1.0).abs() < 1e-9, "{back:?}");
        // Back off: parallel panes lose their gizmo again at the next sync.
        a.set_view_gizmo_all_panes(false);
        assert!(a.hud.view_gizmos.iter().all(|(p, _)| *p != k));
    }

    /// The opt-in preference: off when absent, saved by the setter, read back at
    /// start (a restart keeps it) without disturbing other keys.
    #[test]
    fn the_all_panes_opt_in_defaults_off_persists_and_restarts_on() {
        let dir = std::env::temp_dir().join(format!("nw-gizmo-all-pref-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = dir.join("prefs.json");
        std::fs::write(&prefs, r#"{"theme":"dark"}"#).unwrap();
        assert!(!crate::prefs::view_gizmo_all_panes(&prefs));
        let mut a = app();
        a.load_prefs(prefs.clone());
        assert!(!a.hud.view_gizmo_all_panes);
        a.set_view_gizmo_all_panes(true);
        assert!(crate::prefs::view_gizmo_all_panes(&prefs));
        assert!(std::fs::read_to_string(&prefs).unwrap().contains("dark"));
        let mut b = app();
        b.load_prefs(prefs.clone());
        assert!(b.hud.view_gizmo_all_panes, "a restart keeps the opt-in");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
