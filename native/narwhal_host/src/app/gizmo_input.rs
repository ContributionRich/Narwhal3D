// SPDX-License-Identifier: GPL-3.0-or-later
//! The axis orientation gizmo in every visible pane (see `crate::view_gizmo`).
//!
//! * A press on a gizmo makes its pane active and grabs it; nothing is picked or
//!   placed underneath.
//! * Released within the click slop on an axis end-point, the pane turns to that axis
//!   view (parallel, CPlane aligned, target and distance kept, like the former corner
//!   widget's face click). Clicking the end-point of the view the pane already looks
//!   along turns it to the opposite side (ui_core `target_quat`).
//! * Dragged past the slop, the pane's camera orbits (ui_core `orbit_drag`); only its
//!   rotation changes.
//!
//! The press runs through `press_with`, which settles the view history first, so each
//! snap or whole drag is exactly one UndoView entry, like every other view change.
use super::{App, Changed};
use crate::view_gizmo::{axis_view_name, Gizmo, Grab};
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
        let q = core::target_quat(axis, view.camera.rotation)?;
        view.camera.axis_view(q);
        if let Some(name) = axis_view_name(q) {
            view.name = name.to_string();
        }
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
        let (x, y) = a
            .hud
            .view_gizmos
            .iter()
            .find(|(p, _)| *p == k)
            .unwrap()
            .1
            .endpoint(GizmoAxis::NegX)
            .unwrap();
        a.press_with(x, y, false, false);
        a.release(x, y);
        let left = *a.scene.camera();
        assert_eq!(a.scene.views[k].name, "Left");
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
}
