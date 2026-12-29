// SPDX-License-Identifier: GPL-3.0-or-later
//! The axis orientation gizmo in every visible PERSPECTIVE pane (see
//! `crate::view_gizmo`); parallel panes (Top, Front, Right, ...) have none, and a pane
//! that changes projection follows at the next sync. On by default; `ViewGizmo`, the
//! View-options item and Options > View > Viewports turn it on or off, saved as the
//! `view_gizmo` preference.
//!
//! * A press on a gizmo makes its pane active and grabs it; nothing is picked or
//!   placed underneath.
//! * Released within the click slop on an axis end-point, the pane turns to look along
//!   that axis and stays a perspective view (target, distance, CPlane and name kept).
//!   Clicking the end-point of the view the pane already looks
//!   along turns it to the opposite side (ui_core `target_quat`).
//! * Dragged past the slop, the pane's camera orbits (ui_core `orbit_drag`); only its
//!   rotation changes.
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
            // Only perspective panes show it; a pane that changes projection follows.
            .filter(|&k| !self.scene.views[k].camera.parallel)
            .filter_map(|k| {
                let mut g = Gizmo::new(
                    &self.scene.views[k].camera,
                    [self.width, self.height],
                    self.hud.chrome_state.scale,
                )?;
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
        let view = self.scene.views.get_mut(grab.pane)?;
        // The pane stays a perspective view looking along the axis (the gizmo shows
        // only in perspective panes); its CPlane and name stay.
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
    use super::super::tests::{app, typed};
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
        assert!(
            !b.hud.view_gizmos.is_empty(),
            "shown again in the perspective pane"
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
}
