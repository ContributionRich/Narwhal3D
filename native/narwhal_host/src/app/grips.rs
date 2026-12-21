// SPDX-License-Identifier: GPL-3.0-or-later
//! Automatic grips and direct grip drags (I-F1, I-F2).
//!
//! MEASURED today's app (`ui.effective_points_on`, `native_grip_visibility`): the
//! control points drawn are the persistent `PointsOn` set UNION the transient grips of
//! an exactly-one-object selection. `PointsOff` with that object selected suppresses its
//! automatic grips until the selection changes. Selected grips whose object is no
//! longer shown are dropped, so a hidden grip can never stay a Gumball/drag target.
//!
//! MEASURED today's app (`ui._cp_drag_begin` / `_cp_drag_update` / `_cp_drag_end`): a
//! press on a drawn grip applies the selection rules to it (plain replaces, Shift adds,
//! Ctrl removes) and, when it is selected, drags the selected grips on the construction
//! plane; the release is ONE Undo record ("Moved N control point(s)"). The object
//! selection is left alone, so the automatic grips stay up while they are dragged.
//! OURS: the native drag previews the moved grips and curves and applies once on
//! release (today's app edits in place inside one open Undo record -- the same single
//! history step); Esc or focus loss abandons the drag with nothing applied.

use super::{App, Changed};
use crate::document::Geometry;
use crate::snap;
use crate::tess::P3;

/// A running direct grip drag.
#[derive(Clone, Debug)]
pub(super) struct GripDrag {
    /// The view the drag runs in (its construction plane is the drag surface).
    pub view: usize,
    pub press: [f64; 2],
    pub start: P3,
    pub now: P3,
    pub moved: bool,
}

impl App {
    /// The one selected object that shows automatic grips, if any: a curve or a
    /// single (possibly trimmed) surface, not already in `PointsOn`, not suppressed by
    /// a `PointsOff` made with this very selection.
    pub(super) fn auto_points_id(&self) -> Option<[u8; 16]> {
        let [k] = self.scene.selected[..] else {
            return None;
        };
        let o = self.scene.doc.objects.get(k as usize)?;
        let eligible = matches!(o.geometry, Geometry::Curve(_))
            || matches!(&o.geometry, Geometry::Brep { faces, edges }
                if crate::authority::surface_object(faces, edges))
            || self.trimmed_surface(&o.id).is_some();
        if !eligible || self.points_on.contains(&o.id) {
            return None;
        }
        // `sync_grips` expires the suppression as soon as the selection changes.
        (!self.auto_points_off.1.contains(&o.id)).then_some(o.id)
    }

    /// Every object whose control points are drawn and pickable right now.
    pub(super) fn shown_points(&self) -> Vec<[u8; 16]> {
        let mut v = self.points_on.clone();
        v.extend(self.auto_points_id());
        v
    }

    /// PointsOff with the selection that shows automatic grips: suppress them until
    /// the selection changes. True when something was suppressed.
    pub(super) fn suppress_auto_points(&mut self) -> bool {
        let Some(id) = self.auto_points_id() else {
            return false;
        };
        self.auto_points_off = (self.scene.selected.clone(), vec![id]);
        self.sel_points.retain(|(p, _)| *p != id);
        true
    }

    /// Housekeeping run by `sync`: suppression expires with its selection, and a
    /// selected grip whose object is no longer shown is dropped.
    pub(super) fn sync_grips(&mut self) {
        if !self.auto_points_off.1.is_empty() && self.auto_points_off.0 != self.scene.selected {
            self.auto_points_off = Default::default();
        }
        if !self.sel_points.is_empty() {
            let shown = self.shown_points();
            self.sel_points.retain(|(id, _)| shown.contains(id));
        }
    }

    /// The drawn grip nearest viewport pixel (x, y) within the pick radius.
    pub(super) fn grip_at(&self, x: f64, y: f64) -> Option<([u8; 16], usize)> {
        let cam = self.scene.views[self.scene.view_at(x, y)?].camera;
        let mut best: Option<(f64, ([u8; 16], usize))> = None;
        for id in self.shown_points() {
            for (k, p) in self.control_points(&id).iter().enumerate() {
                let Some((sx, sy)) = snap::project(&cam, *p) else {
                    continue;
                };
                let d = (sx - x).hypot(sy - y);
                if d <= narwhal_host_select::OBJECT_PICK_PX && best.is_none_or(|b| d < b.0) {
                    best = Some((d, (id, k)));
                }
            }
        }
        best.map(|b| b.1)
    }

    /// An idle-viewport press on a drawn grip: select it by the modifier rules and
    /// begin dragging the selected grips. True when a grip took the press.
    pub(super) fn grip_press(&mut self, x: f64, y: f64, shift: bool, ctrl: bool) -> bool {
        let Some(hit) = self.grip_at(x, y) else {
            return false;
        };
        let action = narwhal_ui_core::selection_gesture::modifier_action(shift, ctrl);
        self.sel_points = narwhal_host_select::apply(&self.sel_points, &[hit], action);
        if !self.sel_points.contains(&hit) {
            return true;
        }
        let Some(view) = self.scene.view_at(x, y) else {
            return true;
        };
        let cam = self.scene.views[view].camera;
        if let Some(start) = snap::plane_point(&cam, x, y) {
            self.grip_drag = Some(GripDrag {
                view,
                press: [x, y],
                start,
                now: start,
                moved: false,
            });
        }
        true
    }

    /// Pointer motion during a grip drag (on the drag view's construction plane;
    /// a snap under the cursor in that view wins).
    pub(super) fn grip_motion(&mut self, x: f64, y: f64) {
        let snapped = self
            .snapped(x, y)
            .filter(|_| self.scene.view_at(x, y) == self.grip_drag.as_ref().map(|g| g.view))
            .map(|s| s.point);
        let Some(g) = self.grip_drag.as_mut() else {
            return;
        };
        let cam = self.scene.views[g.view].camera;
        if let Some(p) = snapped.or_else(|| snap::plane_point(&cam, x, y)) {
            g.now = p;
        }
        if !narwhal_ui_core::selection_gesture::is_click(g.press[0], g.press[1], x, y) {
            g.moved = true;
        }
    }

    /// The release: one Undo record moving the selected grips by the drag.
    pub(super) fn grip_release(&mut self, x: f64, y: f64) -> Changed {
        self.grip_motion(x, y);
        let g = self.grip_drag.take().expect("checked");
        let d = [0, 1, 2].map(|i| g.now[i] - g.start[i]);
        let mut changed = Changed {
            redraw: true,
            ..Default::default()
        };
        if g.moved && d.iter().any(|v| *v != 0.0) {
            let mut m = [0.0; 16];
            for i in 0..4 {
                m[i * 5] = 1.0;
            }
            (m[3], m[7], m[11]) = (d[0], d[1], d[2]);
            let (keep, grips) = (self.scene.selected.clone(), self.sel_points.clone());
            let moved = self.move_points(&m);
            // The edit re-lists the display; the dragged object and grips stay picked.
            self.scene.selected = keep;
            self.sel_points = grips;
            match moved {
                Ok(_) => {
                    let n = self.sel_points.len();
                    let s = if n == 1 { "" } else { "s" };
                    self.hud.cmd.message(format!("Moved {n} control point{s}"));
                    changed.upload = true;
                }
                Err(e) => self.hud.cmd.message(format!("Drag control point: {e}")),
            }
        }
        self.sync();
        changed
    }

    /// Esc / focus loss / Undo during a grip drag: nothing applied.
    pub(super) fn grip_cancel(&mut self) -> bool {
        if self.grip_drag.take().is_none() {
            return false;
        }
        self.hud.cmd.message("Drag control point cancelled");
        true
    }

    /// The live drag offset applied to the selected grips (display only).
    pub(super) fn grip_offset(&self, id: &[u8; 16], k: usize) -> Option<P3> {
        let g = self.grip_drag.as_ref().filter(|g| g.moved)?;
        self.sel_points
            .contains(&(*id, k))
            .then(|| [0, 1, 2].map(|i| g.now[i] - g.start[i]))
    }

    /// The dragged curves as they would be after the release (display only).
    pub(super) fn grip_ghost_wires(&self) -> Vec<Vec<P3>> {
        if self.grip_drag.as_ref().is_none_or(|g| !g.moved) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for o in &self.scene.doc.objects {
            let Geometry::Curve(c) = &o.geometry else {
                continue;
            };
            if !self.sel_points.iter().any(|(id, _)| *id == o.id) {
                continue;
            }
            let mut c = c.clone();
            for (k, h) in c.cvs.chunks_exact_mut(4).enumerate() {
                if let Some(d) = self.grip_offset(&o.id, k) {
                    for i in 0..3 {
                        h[i] += d[i] * h[3];
                    }
                }
            }
            out.push(crate::tess::sample_curve(&c, 0.0));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use super::*;

    fn top_line() -> App {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        // Gumball off isolates the grip gestures from its handles.
        if a.hud.flag("gumball") {
            a.hud.toggle("gumball");
        }
        a
    }

    fn at(a: &App, p: P3) -> (f64, f64) {
        snap::project(&a.scene.views[0].camera, p).unwrap()
    }

    fn end_x(a: &App) -> f64 {
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!()
        };
        c.cvs[4] / c.cvs[7]
    }

    fn grips_drawn(a: &App) -> usize {
        a.hud.marks.points.len()
    }

    /// I-F1: selecting one curve draws its grips; deselecting or a two-object
    /// selection hides them; PointsOff suppresses them until the selection changes;
    /// explicit PointsOn survives deselection.
    #[test]
    fn one_selected_curve_shows_automatic_grips() {
        let mut a = top_line();
        typed(&mut a, "Line\n0,2,0\n4,2,0\n");
        a.scene.selected.clear();
        a.sync();
        let none = grips_drawn(&a);
        let (x, y) = at(&a, [2.0, 0.0, 0.0]);
        a.click(x, y);
        assert_eq!(a.scene.selected, vec![0]);
        assert_eq!(grips_drawn(&a), none + 8, "2 grips x 4 views");
        // Two objects selected: no automatic grips.
        let (x2, y2) = at(&a, [2.0, 2.0, 0.0]);
        a.click_with(x2, y2, true, false);
        assert_eq!(
            a.scene.selected.len(),
            2,
            "{:?} {:?}",
            a.scene.selected,
            a.hud.cmd.transcript()
        );
        assert_eq!(grips_drawn(&a), none);
        // PointsOff with the one curve selected hides them until the selection changes.
        a.click(x, y);
        typed(&mut a, "PointsOff\n");
        assert_eq!(grips_drawn(&a), none, "suppressed");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        a.click(x, y);
        assert_eq!(grips_drawn(&a), none + 8, "selection changed: back");
        // Explicit PointsOn stays after deselection.
        typed(&mut a, "PointsOn\n");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert!(a.scene.selected.is_empty());
        assert_eq!(grips_drawn(&a), none + 8);
        // ... and the next command still runs.
        typed(&mut a, "Line\n0,5,0\n1,5,0\n");
        assert_eq!(a.scene.doc.objects.len(), 3);
    }

    /// I-F2: a press on an automatic grip drags it; the release is one Undo record;
    /// the curve stays selected and no object pick or rectangle happens.
    #[test]
    fn direct_grip_drag_moves_one_point_as_one_undo() {
        let mut a = top_line();
        let (x, y) = at(&a, [2.0, 0.0, 0.0]);
        a.click(x, y);
        let id = a.scene.doc.objects[0].id;
        assert_eq!(a.scene.selected, vec![0], "{:?}", a.hud.cmd.transcript());
        assert_eq!(a.shown_points(), vec![id]);
        let (px, py) = at(&a, [4.0, 0.0, 0.0]);
        a.press_with(px, py, false, false);
        assert_eq!(a.sel_points, vec![(id, 1)]);
        let (mx, my) = at(&a, [5.0, 0.0, 0.0]);
        a.cursor(mx, my);
        assert!(
            !a.hud.marks.preview.is_empty(),
            "the dragged curve is ghosted"
        );
        let (qx, qy) = at(&a, [6.0, 0.0, 0.0]);
        a.cursor(qx, qy);
        a.release(qx, qy);
        assert!((end_x(&a) - 6.0).abs() < 1e-6, "{}", end_x(&a));
        assert_eq!(a.scene.selected, vec![0], "the curve stays selected");
        assert!(a.hud.sel_rect.is_none());
        assert!(a.hud.marks.preview.is_empty());
        typed(&mut a, "Undo\n");
        assert!((end_x(&a) - 4.0).abs() < 1e-9, "one Undo restores it");
        typed(&mut a, "Line\n0,5,0\n1,5,0\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "next command runs");
    }

    /// Esc during a grip drag abandons it: nothing moves, nothing recorded.
    #[test]
    fn esc_abandons_a_grip_drag() {
        let mut a = top_line();
        let (x, y) = at(&a, [2.0, 0.0, 0.0]);
        a.click(x, y);
        let (px, py) = at(&a, [4.0, 0.0, 0.0]);
        a.press_with(px, py, false, false);
        let (qx, qy) = at(&a, [6.0, 0.0, 0.0]);
        a.cursor(qx, qy);
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        a.release(qx, qy);
        assert!((end_x(&a) - 4.0).abs() < 1e-9);
        typed(&mut a, "Line\n0,5,0\n1,5,0\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }
}

