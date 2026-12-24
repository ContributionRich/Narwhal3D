// SPDX-License-Identifier: GPL-3.0-or-later
//! Gumball relocate by double-click (I-F3).
//!
//! MEASURED today's app (`ui._gumball_relocate_begin/_motion/_commit/_cancel`,
//! ui_core `gumball_policy`): a double-click on a move arrow, a Move-2D handle or a
//! rotate arc arms a relocation. The widget then FOLLOWS the cursor with no button
//! held -- an arrow slides it along its axis, a Move-2D handle in its plane, an arc
//! turns it about its axis -- and the next click commits it; Esc puts it back. The
//! objects never move. The offset is recomputed from the start every motion, so the
//! widget tracks the cursor absolutely.

use super::{App, Changed};
use crate::tess::P3;
use narwhal_host_gumball as hg;
use narwhal_ui_core::gumball_policy as gp;

/// An armed relocation.
#[derive(Clone, Debug)]
pub(super) struct GumFollow {
    kind: &'static str,
    axis: usize,
    axis_dir: P3,
    origin: P3,
    view: usize,
    offset0: P3,
    axes0: [P3; 3],
    turn0: Option<[P3; 3]>,
    start: Option<P3>,
    angle: f64,
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

impl App {
    /// A click (no drag) on handle `key` of `widget`: true when it completed a
    /// double-click that armed a relocation.
    pub(super) fn gumball_follow_click(
        &mut self,
        view: usize,
        kind: u32,
        handle_axis: i32,
        axis: usize,
        widget: &crate::gumball::Widget,
    ) -> bool {
        let now = std::time::Instant::now();
        let key = (kind, handle_axis);
        let double = self.gum_last_click.is_some_and(|(t, k)| {
            k == key && now.duration_since(t).as_secs_f64() <= gp::DOUBLE_CLICK_SECONDS
        });
        if !double {
            self.gum_last_click = Some((now, key));
            return false;
        }
        // A third rapid click starts a new pair rather than firing twice.
        self.gum_last_click = None;
        let name = match kind {
            hg::KIND_MOVE => "move",
            hg::KIND_PLANE => "plane",
            hg::KIND_ROTATE => "rotate",
            _ => return false,
        };
        let label = format!("{}{}", name, ['x', 'y', 'z'][axis.min(2)]);
        let Some(prompt) = gp::relocate_begin_prompt(name, Some(&label)) else {
            return false;
        };
        let origin = widget.frame.origin;
        let axis_dir = widget.frame.axes[axis.min(2)];
        let cam = self.scene.views[view].camera;
        let start = self
            .cursor
            .and_then(|(x, y)| crate::gumball::plane_hit(&cam, [x, y], origin, axis_dir));
        self.gum_typed = None;
        self.gum_follow = Some(GumFollow {
            kind: name,
            axis,
            axis_dir,
            origin,
            view,
            offset0: self.gum_menu.offset,
            axes0: widget.frame.axes,
            turn0: self.gum_menu.turn,
            start,
            angle: 0.0,
        });
        self.hud.cmd.message(prompt);
        true
    }

    /// Pointer motion while a relocation is armed: the widget follows.
    pub(super) fn gumball_follow_motion(&mut self, x: f64, y: f64) {
        let Some(f) = self.gum_follow.as_mut() else {
            return;
        };
        let cam = self.scene.views[f.view].camera;
        if f.kind == "rotate" {
            let Some(p) = crate::gumball::plane_hit(&cam, [x, y], f.origin, f.axis_dir) else {
                return;
            };
            let Some(s) = f.start else {
                f.start = Some(p);
                return;
            };
            let (a, b) = (sub(s, f.origin), sub(p, f.origin));
            let c = [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ];
            f.angle = dot(c, f.axis_dir).atan2(dot(a, b));
            let m = hg::rotation(f.angle, f.axis_dir, f.origin);
            self.gum_menu.turn = Some(f.axes0.map(|v| super::gumball_menu::turn_dir(&m, v)));
            return;
        }
        let cursor = if f.kind == "plane" {
            crate::gumball::plane_hit(&cam, [x, y], f.origin, f.axis_dir)
        } else {
            crate::snap::plane_point(&cam, x, y)
        };
        let Some(c) = cursor else { return };
        if let Some(d) = gp::relocate_drag_delta(f.kind, Some(f.axis_dir), f.origin, c) {
            let o = f.offset0;
            self.gum_menu.offset = [o[0] + d[0], o[1] + d[1], o[2] + d[2]];
        }
    }

    /// The committing click.
    pub(super) fn gumball_follow_commit(&mut self) -> Changed {
        if let Some(f) = self.gum_follow.take() {
            let msg = gp::relocate_commit_message(
                f.kind,
                Some(f.axis as i64),
                self.gum_menu.offset,
                f.angle,
            );
            self.hud.cmd.message(msg);
        }
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// Esc: the widget goes back where it was. True when one was armed.
    pub(super) fn gumball_follow_cancel(&mut self) -> bool {
        let Some(f) = self.gum_follow.take() else {
            return false;
        };
        self.gum_menu.offset = f.offset0;
        self.gum_menu.turn = f.turn0;
        self.hud.cmd.message("Relocate cancelled");
        true
    }
}
