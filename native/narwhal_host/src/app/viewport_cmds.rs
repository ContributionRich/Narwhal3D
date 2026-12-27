// SPDX-License-Identifier: GPL-3.0-or-later
//! Viewport commands the host runs itself: SetActiveViewport (#1491),
//! SetMaximizedViewport (#1492), SwapView (#1493) and PerspectiveAngle (#1494).
//! View-only: the document is never touched and nothing is an Undo step.
//!
//! * `SetActiveViewport` -- type a viewport name (on the same line or at the prompt);
//!   that viewport becomes the active one and its camera is not changed. In a
//!   maximized layout the named viewport is the one shown.
//! * `SetMaximizedViewport` -- the named viewport becomes active and maximized.
//! * `SwapView` -- the active viewport and a second one (clicked, or typed by name)
//!   exchange their views: target, direction, distance, projection, lens, construction
//!   plane and name. Each pane keeps its place, size, display mode and grid.
//!   `UndoView` in either pane takes its own half back.
//! * `PerspectiveAngle` -- half the angle of view across the active perspective
//!   viewport's shorter side, in degrees (0 < angle < 90); eye and target stay and
//!   `UndoView` takes it back. A parallel view is refused by name.
//!
//! OURS: a name matches a pane's name first, then its title (Top, Front, Right,
//! Perspective, Custom), case-insensitively; Enter at a name prompt keeps the current
//! viewport; the prompts and report lines.
use super::{App, Changed};
use narwhal_command_core::text::format_num;

/// The command waiting for its input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Running {
    Active,
    Maximize,
    /// SwapView: the viewport whose view is exchanged.
    Swap(usize),
    Angle,
}

impl Running {
    fn name(self) -> &'static str {
        match self {
            Running::Active => "SetActiveViewport",
            Running::Maximize => "SetMaximizedViewport",
            Running::Swap(_) => "SwapView",
            Running::Angle => "PerspectiveAngle",
        }
    }
}

pub(super) fn names() -> [&'static str; 4] {
    [
        "SetActiveViewport",
        "SetMaximizedViewport",
        "SwapView",
        "PerspectiveAngle",
    ]
}

fn view_changed() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// One of [`names`] typed, with its input on the same line or not.
    pub(super) fn vpc_command(&mut self, line: &str) -> Option<Changed> {
        let (word, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let word = word.trim_start_matches(['_', '-', '!', '\'']);
        let name = names().into_iter().find(|n| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        let run = match name {
            "SetActiveViewport" => Running::Active,
            "SetMaximizedViewport" => Running::Maximize,
            "PerspectiveAngle" => {
                if self.scene.camera().parallel {
                    let msg = "PerspectiveAngle: the active view is a parallel view; \
                               the angle applies to perspective views only";
                    self.hud.cmd.message(msg);
                    self.sync();
                    return Some(view_changed());
                }
                Running::Angle
            }
            _ => {
                let s = &self.scene;
                if s.maximized || s.views.len() < 2 {
                    let msg = "SwapView: only one viewport is showing; nothing to swap";
                    self.hud.cmd.message(msg);
                    self.sync();
                    return Some(view_changed());
                }
                Running::Swap(s.active)
            }
        };
        self.vpc = Some(run);
        let rest = rest.trim();
        if rest.is_empty() {
            self.vpc_ask();
            return Some(view_changed());
        }
        Some(self.vpc_input(rest))
    }

    fn vpc_ask(&mut self) {
        let active = self.scene.views[self.scene.active].name.clone();
        let text = match self.vpc {
            Some(Running::Active) => format!("Name of the viewport to make active <{active}>:"),
            Some(Running::Maximize) => format!("Name of the viewport to maximize <{active}>:"),
            Some(Running::Swap(_)) => {
                "Click in the viewport to swap views with, or type its name:".to_string()
            }
            Some(Running::Angle) => format!(
                "Perspective angle in degrees <{}>:",
                format_num(round6(self.scene.camera().half_angle_deg()))
            ),
            None => return,
        };
        self.sync();
        self.hud.cmd.message(text);
    }

    pub(super) fn vpc_cancel(&mut self) -> Changed {
        if let Some(r) = self.vpc.take() {
            self.hud.cmd.message(format!("{} cancelled", r.name()));
        }
        self.sync();
        view_changed()
    }

    /// The viewport a typed name means: a pane name first, then a title.
    fn view_named(&self, name: &str) -> Option<usize> {
        let name = name.trim().trim_matches('"');
        let views = &self.scene.views;
        views
            .iter()
            .position(|v| v.name.eq_ignore_ascii_case(name))
            .or_else(|| {
                views
                    .iter()
                    .position(|v| v.camera.label().eq_ignore_ascii_case(name))
            })
    }

    /// A line typed at the running command's prompt.
    pub(super) fn vpc_input(&mut self, line: &str) -> Changed {
        let Some(run) = self.vpc else {
            return Changed::default();
        };
        let text = line.trim();
        if run == Running::Angle {
            return self.vpc_angle(text);
        }
        let k = if text.is_empty() {
            self.scene.active
        } else {
            match self.view_named(text) {
                Some(k) => k,
                None => {
                    self.hud.cmd.message(format!(
                        "{}: no viewport named {}",
                        run.name(),
                        narwhal_command_core::text::repr(text)
                    ));
                    self.vpc_ask();
                    return view_changed();
                }
            }
        };
        match run {
            Running::Swap(first) if text.is_empty() => {
                let _ = first;
                self.vpc = None;
                self.hud.cmd.message("SwapView: views unchanged");
                self.sync();
                view_changed()
            }
            Running::Swap(first) => self.vpc_swap(first, k),
            _ => {
                self.vpc = None;
                self.scene.active = k;
                let maximize = run == Running::Maximize;
                if maximize {
                    self.scene.maximize(true);
                }
                let v = &self.scene.views[k].name;
                let msg = match run {
                    Running::Maximize => format!("Viewport maximized: {v}"),
                    _ => format!("Active viewport: {v}"),
                };
                self.hud.cmd.message(msg);
                self.sync();
                let mut c = view_changed();
                c.upload = maximize;
                c
            }
        }
    }

    /// SwapView: a press in a viewport while it waits for one. Runs after the press
    /// made that viewport active.
    pub(super) fn vpc_press(&mut self, x: f64, y: f64) -> Option<Changed> {
        let Some(Running::Swap(first)) = self.vpc else {
            return None;
        };
        let k = self.scene.view_at(x, y)?;
        self.hud.cmd.clear();
        Some(self.vpc_swap(first, k))
    }

    fn vpc_swap(&mut self, first: usize, other: usize) -> Changed {
        if first == other {
            self.hud
                .cmd
                .message("SwapView: pick a viewport other than the one being swapped");
            self.vpc_ask();
            return view_changed();
        }
        self.vpc = None;
        let views = &mut self.scene.views;
        let (a, b) = (views[first].camera, views[other].camera);
        let take = |to: &mut crate::camera::Camera, from: &crate::camera::Camera| {
            to.target = from.target;
            to.rotation = from.rotation;
            to.distance = from.distance;
            to.parallel = from.parallel;
            to.lens = from.lens;
            to.cplane = from.cplane;
        };
        take(&mut views[first].camera, &b);
        take(&mut views[other].camera, &a);
        let name = std::mem::take(&mut views[first].name);
        views[first].name = std::mem::replace(&mut views[other].name, name);
        let msg = format!(
            "SwapView: {} and {} swapped",
            views[other].name, views[first].name
        );
        self.scene.refresh_wires();
        self.hud.cmd.message(msg);
        self.sync();
        let mut c = view_changed();
        c.upload = true;
        c
    }

    fn vpc_angle(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            self.vpc = None;
            self.hud.cmd.message("PerspectiveAngle: angle unchanged");
            self.sync();
            return view_changed();
        }
        let degrees = match text.parse::<f64>() {
            Ok(a) if a.is_finite() && a > 0.0 && a < 90.0 => a,
            _ => {
                self.hud.cmd.message(
                    "PerspectiveAngle: type an angle greater than 0 and less than 90 degrees",
                );
                self.vpc_ask();
                return view_changed();
            }
        };
        self.vpc = None;
        self.scene.camera_mut().set_half_angle_deg(degrees);
        self.scene.refresh_wires();
        self.hud.cmd.message(format!(
            "PerspectiveAngle: {} degrees",
            format_num(round6(degrees))
        ));
        self.sync();
        let mut c = view_changed();
        c.upload = true;
        c
    }
}

fn round6(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn pane(a: &App, name: &str) -> usize {
        a.scene
            .views
            .iter()
            .position(|v| v.name == name)
            .expect("pane")
    }

    fn centre(a: &App, k: usize) -> (f64, f64) {
        let c = &a.scene.views[k].camera;
        (c.x0 + c.width / 2.0, c.y0 + c.height / 2.0)
    }

    fn doc_state(a: &App) -> (Option<String>, usize) {
        (a.history.next_step_name(false), a.scene.doc.objects.len())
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
    }

    #[test]
    fn set_active_viewport_by_name_keeps_every_camera() {
        let mut a = four_views();
        let before: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        let doc = doc_state(&a);
        typed(&mut a, "SetActiveViewport front\n");
        assert_eq!(a.scene.active, pane(&a, "Front"));
        assert_eq!(last(&a), "Active viewport: Front");
        typed(&mut a, "SetActiveViewport\n");
        assert_eq!(last(&a), "Name of the viewport to make active <Front>:");
        typed(&mut a, "Right\n");
        assert_eq!(a.scene.active, pane(&a, "Right"));
        assert!(!a.scene.maximized);
        let after: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        assert_eq!(before, after);
        assert_eq!(doc_state(&a), doc);
    }

    #[test]
    fn set_active_viewport_refuses_an_unknown_name_and_asks_again() {
        let mut a = four_views();
        let k = a.scene.active;
        typed(&mut a, "SetActiveViewport\nNowhere\n");
        let t = a.hud.cmd.transcript();
        assert!(t
            .iter()
            .any(|l| l == "SetActiveViewport: no viewport named 'Nowhere'"));
        assert!(last(&a).starts_with("Name of the viewport to make active"));
        assert_eq!(a.scene.active, k);
        typed(&mut a, "\n");
        assert!(a.vpc.is_none());
        assert_eq!(a.scene.active, k);
    }

    #[test]
    fn set_active_viewport_matches_a_title_after_the_name() {
        let mut a = four_views();
        let top = pane(&a, "Top");
        a.scene.views[top].name = "Plan A".into();
        typed(&mut a, "SetActiveViewport top\n");
        assert_eq!(a.scene.active, top);
    }

    #[test]
    fn set_maximized_viewport_maximizes_the_named_one() {
        let mut a = four_views();
        typed(&mut a, "SetMaximizedViewport Right\n");
        let r = pane(&a, "Right");
        assert!(a.scene.maximized);
        assert_eq!(a.scene.active, r);
        assert_eq!(last(&a), "Viewport maximized: Right");
        let area = a.scene.area;
        let c = &a.scene.views[r].camera;
        assert_eq!([c.x0, c.y0, c.width, c.height], area);
        // Already maximized: SetActiveViewport changes which one is shown (every pane
        // fills the area in a maximized layout; only the active one is drawn).
        typed(&mut a, "SetActiveViewport Top\n");
        let t = pane(&a, "Top");
        assert!(a.scene.maximized);
        assert_eq!(a.scene.active, t);
        let c = &a.scene.views[t].camera;
        assert_eq!([c.x0, c.y0, c.width, c.height], area);
    }

    #[test]
    fn swap_view_by_click_exchanges_views_and_keeps_panes() {
        let mut a = four_views();
        let (top, persp) = (pane(&a, "Top"), pane(&a, "Perspective"));
        a.scene.active = top;
        a.scene.views[persp].camera.set_half_angle_deg(30.0);
        a.scene.views[persp].camera.cplane = crate::camera::CPLANE_FRONT;
        let (ct, cp) = (a.scene.views[top].camera, a.scene.views[persp].camera);
        let modes = (a.scene.views[top].mode, a.scene.views[persp].mode);
        let doc = doc_state(&a);
        typed(&mut a, "SwapView\n");
        assert_eq!(
            last(&a),
            "Click in the viewport to swap views with, or type its name:"
        );
        let (x, y) = centre(&a, persp);
        a.press_with(x, y, false, false);
        assert!(a.vpc.is_none());
        let (nt, np) = (a.scene.views[top].camera, a.scene.views[persp].camera);
        // The views moved...
        assert_eq!(
            (nt.rotation, nt.parallel, nt.lens),
            (cp.rotation, cp.parallel, cp.lens)
        );
        assert_eq!(
            (np.rotation, np.parallel, np.lens),
            (ct.rotation, ct.parallel, ct.lens)
        );
        assert_eq!(
            (nt.target, nt.distance, nt.cplane),
            (cp.target, cp.distance, cp.cplane)
        );
        assert_eq!(
            (np.target, np.distance, np.cplane),
            (ct.target, ct.distance, ct.cplane)
        );
        assert_eq!(a.scene.views[top].name, "Perspective");
        assert_eq!(a.scene.views[persp].name, "Top");
        // ...the panes did not.
        assert_eq!(
            [nt.x0, nt.y0, nt.width, nt.height],
            [ct.x0, ct.y0, ct.width, ct.height]
        );
        assert_eq!(
            [np.x0, np.y0, np.width, np.height],
            [cp.x0, cp.y0, cp.width, cp.height]
        );
        assert_eq!((a.scene.views[top].mode, a.scene.views[persp].mode), modes);
        assert_eq!(doc_state(&a), doc);
        assert_eq!(last(&a), "SwapView: Top and Perspective swapped");
    }

    #[test]
    fn swap_view_by_name_and_refusals() {
        let mut a = four_views();
        let (top, front) = (pane(&a, "Top"), pane(&a, "Front"));
        a.scene.active = top;
        typed(&mut a, "SwapView\nTop\n");
        assert!(last(&a).starts_with("Click in the viewport"));
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l == "SwapView: pick a viewport other than the one being swapped"));
        let rt = a.scene.views[front].camera.rotation;
        typed(&mut a, "Front\n");
        assert_eq!(a.scene.views[top].camera.rotation, rt);
        assert_eq!(a.scene.views[top].name, "Front");
        typed(&mut a, "MaxViewport\n");
        assert!(a.scene.maximized);
        typed(&mut a, "SwapView\n");
        assert_eq!(
            last(&a),
            "SwapView: only one viewport is showing; nothing to swap"
        );
        assert!(a.vpc.is_none());
    }

    #[test]
    fn swap_view_esc_changes_nothing() {
        let mut a = four_views();
        let before: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        typed(&mut a, "SwapView\n");
        assert!(a.vpc.is_some());
        a.vpc_cancel();
        assert!(a.vpc.is_none());
        assert_eq!(last(&a), "SwapView cancelled");
        let after: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        assert_eq!(before, after);
    }

    #[test]
    fn perspective_angle_sets_half_the_short_side_angle() {
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        let before = a.scene.views[p].camera;
        let doc = doc_state(&a);
        typed(&mut a, "PerspectiveAngle\n");
        let shown = before.half_angle_deg();
        assert_eq!(
            last(&a),
            format!(
                "Perspective angle in degrees <{}>:",
                format_num(round6(shown))
            )
        );
        typed(&mut a, "30\n");
        assert_eq!(last(&a), "PerspectiveAngle: 30 degrees");
        let c = a.scene.views[p].camera;
        assert!((c.half_angle_deg() - 30.0).abs() < 1e-9);
        // Eye and target stay.
        assert_eq!(
            (c.target, c.rotation, c.distance),
            (before.target, before.rotation, before.distance)
        );
        // The projection really changed: the shorter side spans tan(30) at unit depth.
        let (w, h) = c.region_size();
        let half_short = c.units_per_pixel_at(1.0) * w.min(h) / 2.0;
        assert!(
            (half_short - 30f64.to_radians().tan()).abs() < 1e-9,
            "{half_short}"
        );
        assert_eq!(doc_state(&a), doc);
        // UndoView takes it back.
        typed(&mut a, "UndoView\n");
        assert_eq!(a.scene.views[p].camera.lens, before.lens);
    }

    #[test]
    fn perspective_angle_refuses_bad_angles_and_parallel_views() {
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        let lens = a.scene.views[p].camera.lens;
        for bad in ["0", "90", "-5", "abc"] {
            typed(&mut a, &format!("PerspectiveAngle {bad}\n"));
            let t = a.hud.cmd.transcript();
            let n = t.len();
            assert_eq!(
                t[n - 2],
                "PerspectiveAngle: type an angle greater than 0 and less than 90 degrees"
            );
            assert_eq!(a.scene.views[p].camera.lens, lens);
            a.vpc_cancel();
        }
        typed(&mut a, "PerspectiveAngle\n\n");
        assert_eq!(last(&a), "PerspectiveAngle: angle unchanged");
        a.scene.active = pane(&a, "Top");
        typed(&mut a, "PerspectiveAngle 20\n");
        assert!(last(&a).starts_with("PerspectiveAngle: the active view is a parallel view"));
        assert!(a.vpc.is_none());
    }
}
