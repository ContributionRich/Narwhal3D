// SPDX-License-Identifier: GPL-3.0-or-later
//! WalkAbout (#1889): toggles walk navigation in the active perspective viewport. The
//! document is untouched and nothing is an Undo step.
//!
//! MEASURED (command help): the command toggles between WalkAbout mode and normal
//! navigation; the viewport title changes to "WalkAbout"; Up / Down Arrow walk (dolly) the
//! camera forward / backward; Left / Right Arrow walk it side to side.
//!
//! OURS (flagged): a walk moves the camera and its target together in the world XY plane,
//! so the eye height never changes; forward is the view direction with its world Z part
//! dropped (a view looking straight up or down has none and says so); one step is a
//! twentieth of the camera's target distance when the mode starts; a parallel view is
//! refused by name; the arrows walk only while the command line is empty and idle. The
//! mouse actions and the Page Up / Page Down step size are not implemented yet (the
//! start message says so).
use super::{App, Changed};
use crate::tess::P3;
use narwhal_ui_core::routing::Key;

pub(super) const NAME: &str = "WalkAbout";

/// The walking pane (its viewport id) and its step length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Walk {
    pub view: u64,
    pub step: f64,
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

/// `v` without its Z part, made unit; `None` when it has no horizontal part.
fn level(v: P3) -> Option<P3> {
    let n = (v[0] * v[0] + v[1] * v[1]).sqrt();
    (n > 1e-9).then(|| [v[0] / n, v[1] / n, 0.0])
}

impl App {
    /// The viewport `Walk` is in, if it still exists.
    fn walk_pane(&self) -> Option<usize> {
        let w = self.walk?;
        self.scene.views.iter().position(|v| v.id == w.view)
    }

    /// Whether pane `k` is walking (its title reads "WalkAbout").
    pub(super) fn walking(&self, k: usize) -> bool {
        self.walk_pane() == Some(k)
    }

    /// WalkAbout typed: on in the active perspective pane, or off again.
    pub(super) fn walk_about(&mut self) -> Changed {
        let k = self.scene.active;
        let v = &self.scene.views[k];
        let msg = if self.walk_pane() == Some(k) {
            self.walk = None;
            format!("{NAME}: off in {}", v.name)
        } else if v.camera.parallel {
            format!(
                "{NAME}: {} is a parallel view; WalkAbout needs a perspective view",
                v.name
            )
        } else {
            self.walk = Some(Walk {
                view: v.id,
                step: v.camera.distance / 20.0,
            });
            format!(
                "{NAME}: on in {} (arrow keys walk; mouse walking and Page Up / Page Down \
                 step size are not implemented yet)",
                v.name
            )
        };
        self.hud.cmd.message(msg);
        self.sync();
        redraw()
    }

    /// An arrow key in a walking pane: one step forward, back or to a side.
    pub(super) fn walk_key(&mut self, key: Key, mods: u32) -> Option<Changed> {
        let k = self.walk_pane()?;
        let step = self.walk?.step;
        let typing = !self.hud.cmd.text().is_empty() || !self.hud.cmd.preedit().is_empty();
        if typing || mods != 0 || self.busy().is_some() {
            return None;
        }
        let cam = &self.scene.views[k].camera;
        let [right, _, _] = cam.view_axes();
        let (axis, sign) = match key {
            Key::Up => (cam.forward(), 1.0),
            Key::Down => (cam.forward(), -1.0),
            Key::Right => (right, 1.0),
            Key::Left => (right, -1.0),
            _ => return None,
        };
        if self.view_locked(k) {
            return Some(redraw());
        }
        let Some(d) = level(axis) else {
            self.hud.cmd.message(format!(
                "{NAME}: the view looks straight up or down; no level direction to walk"
            ));
            self.sync();
            return Some(redraw());
        };
        let cam = &mut self.scene.views[k].camera;
        for (t, d) in cam.target.iter_mut().zip(d) {
            *t += d * step * sign;
        }
        Some(redraw())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn eye(a: &App) -> P3 {
        a.scene.views[a.scene.active].camera.eye()
    }

    fn near(a: P3, b: P3) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-9)
    }

    /// The Perspective pane active, walking.
    fn walking() -> App {
        let mut a = app();
        let k = a
            .scene
            .views
            .iter()
            .position(|v| !v.camera.parallel)
            .expect("a perspective pane");
        a.scene.active = k;
        typed(&mut a, "WalkAbout\n");
        assert!(a.walking(k), "{}", last(&a));
        a
    }

    /// Up / Down walk forward and back along the level view direction, Left / Right to
    /// the sides; the eye height never changes and the document is untouched.
    #[test]
    fn arrows_walk_at_a_constant_eye_height() {
        let mut a = walking();
        let k = a.scene.active;
        let undo = a.history.authority.as_ref().map(|h| h.doc.undo_count());
        let step = a.walk.unwrap().step;
        assert!(step > 0.0);
        let cam = a.scene.views[k].camera;
        let f = level(cam.forward()).unwrap();
        let r = level(cam.view_axes()[0]).unwrap();
        let e0 = eye(&a);
        let rotation = cam.rotation;
        a.key_event(Key::Up, 0, "");
        let e1 = eye(&a);
        assert!(near(e1, [0, 1, 2].map(|i| e0[i] + f[i] * step)), "{e1:?}");
        assert_eq!(e1[2], e0[2], "eye height");
        a.key_event(Key::Down, 0, "");
        a.key_event(Key::Down, 0, "");
        assert!(near(eye(&a), [0, 1, 2].map(|i| e0[i] - f[i] * step)));
        a.key_event(Key::Up, 0, "");
        a.key_event(Key::Right, 0, "");
        assert!(near(eye(&a), [0, 1, 2].map(|i| e0[i] + r[i] * step)));
        a.key_event(Key::Left, 0, "");
        assert!(near(eye(&a), e0));
        assert_eq!(eye(&a)[2], e0[2]);
        let now = &a.scene.views[k].camera;
        assert_eq!(now.rotation, rotation, "walking does not turn");
        assert_eq!(now.distance, cam.distance);
        assert_eq!(
            a.history.authority.as_ref().map(|h| h.doc.undo_count()),
            undo
        );
        // Typing on the command line keeps the arrows; WalkAbout again turns it off.
        typed(&mut a, "WalkAbout\n");
        assert!(!a.walking(k));
        assert_eq!(
            last(&a),
            format!("WalkAbout: off in {}", a.scene.views[k].name)
        );
        let before = eye(&a);
        a.key_event(Key::Up, 0, "");
        assert!(near(eye(&a), before), "off: the arrows do not walk");
    }

    /// The viewport title reads WalkAbout while walking.
    #[test]
    fn the_title_reads_walkabout() {
        let mut a = walking();
        let k = a.scene.active;
        let pos = a
            .scene
            .visible_views()
            .iter()
            .position(|&v| v == k)
            .unwrap();
        a.sync();
        assert_eq!(a.hud.marks.views[pos].1, "WalkAbout");
        typed(&mut a, "WalkAbout\n");
        a.sync();
        assert_eq!(a.hud.marks.views[pos].1, "Perspective");
    }

    /// A parallel view is refused by name and nothing starts.
    #[test]
    fn a_parallel_view_is_refused() {
        let mut a = app();
        let k = a
            .scene
            .views
            .iter()
            .position(|v| v.camera.parallel)
            .expect("a parallel pane");
        a.scene.active = k;
        typed(&mut a, "WalkAbout\n");
        assert!(a.walk.is_none());
        assert_eq!(
            last(&a),
            format!(
                "WalkAbout: {} is a parallel view; WalkAbout needs a perspective view",
                a.scene.views[k].name
            )
        );
    }
}
