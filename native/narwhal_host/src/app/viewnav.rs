// SPDX-License-Identifier: GPL-3.0-or-later
//! Mouse view navigation in the active viewport, as today's app does it (MEASURED
//! navigate.py + ui.py `_start_drag` / `apply_navigation_preferences`):
//!
//! * a right-button drag ROTATES a perspective view and PANS a parallel one
//!   (Ctrl+Shift forces a parallel view to rotate); Shift pans, Ctrl zooms, Alt dollies;
//! * Shift+Alt (tilt), Ctrl+Alt (rotate camera) and Ctrl+Shift+Alt (lens) are not built
//!   -- today's app says "View <action>: not implemented yet", and so does this;
//! * the wheel zooms about the cursor (`ZOOM_TO_MOUSE = True`), Alt+wheel dollies;
//! * with "Rotate View Around Gumball" on and the Gumball showing, a rotate drag turns
//!   the view around the Gumball origin (`_resolve_rotate_pivot`).
use super::{App, Changed};
use crate::buttons::Button;
use crate::camera::{rmb_action, scroll_action, Nav};

impl App {
    /// The action a drag of `button` performs in the active view with `mods`.
    pub fn nav_action(&self, button: Button, mods: u32) -> Nav {
        // A Perspective pane orbits on an unmodified drag in either look.
        let perspective = !self.scene.camera().parallel
            || self.scene.views[self.scene.active].is_perspective_pane();
        match button {
            Button::Right => rmb_action(perspective, mods),
            Button::Middle => crate::buttons::middle_action(mods),
        }
    }

    /// One step `(dx, dy)` (pixels, y down) of a navigation drag of `button`.
    pub fn nav_drag(&mut self, button: Button, dx: f64, dy: f64, mods: u32) -> Changed {
        if self.view_locked(self.scene.active) {
            return Changed::default();
        }
        if let Some(c) = self.page_drag(dx, dy, mods) {
            return c;
        }
        let nav = self.nav_action(button, mods);
        let pivot = match nav {
            Nav::Rotate => self.rotate_pivot(),
            _ => None,
        };
        // DERIVED (Blender's turntable `viewrotate_apply`, which today's RMB rotate runs
        // via `view3d.rotate`; source not on disk): the angle per pixel is the
        // sensitivity divided by the UI scale, so a drag turns the view the same amount
        // on a 2x screen as on a 1x one. Our pointer deltas are physical pixels.
        let scale = self.hud.chrome_state.interface_scale().max(1e-6);
        let cam = self.scene.camera_mut();
        match nav {
            Nav::Rotate => match pivot {
                Some(p) => cam.orbit_about(p, dx / scale, dy / scale),
                None => cam.orbit(dx / scale, dy / scale),
            },
            Nav::Pan => cam.pan(dx, dy),
            Nav::Zoom => cam.zoom(-dy / 40.0),
            Nav::Dolly => cam.dolly(-dy / 40.0),
            Nav::Tilt | Nav::Lens | Nav::RotateCamera | Nav::Other => {
                return self.nav_refuse(nav);
            }
        }
        if nav == Nav::Rotate {
            // OneView (#1755): the CPlane follows the turned view.
            self.one_view_update();
        }
        // AutoAlignCPlane: the plane turns with the view, in the same frame.
        self.sync_history_cplanes();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The wheel at window pixel `(x, y)`: zooms the view under it (never activating it)
    /// about the cursor (or dollies with Alt). `notches > 0` is toward the screen.
    pub fn wheel(&mut self, x: f64, y: f64, notches: f64, mods: u32) -> Changed {
        self.settle_views_for_wheel();
        // MEASURED today (run9 mouse/wheel_regions 07): a wheel event clears Blender's
        // tooltip like a press does, so the status-pane tip does not show while wheeling.
        let tip = self.pointer_pressed();
        let mut c = self.wheel_inner(x, y, notches, mods);
        c.redraw |= tip.redraw;
        c
    }

    fn wheel_inner(&mut self, x: f64, y: f64, notches: f64, mods: u32) -> Changed {
        if let Some(narwhal_host_chrome::Dialog::Keyboard(k)) = self.hud.dialog.as_mut() {
            k.wheel((-3.0 * notches).round() as i64);
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        // A popup taller than the window allows scrolls under the wheel (MEASURED ui_core
        // popup.rs), and a wheel over any open popup never reaches the camera.
        if self.hud.choose_wheel(x, y, notches) {
            let mut c = self.cursor(x, y);
            c.redraw = true;
            return c;
        }
        if let Some(c) = self.tab_wheel(x, y, notches) {
            return c;
        }
        // UI-06: a wheel over the category strip scrolls it, not the camera.
        if notches != 0.0 {
            let wheel = narwhal_host_chrome::Input::Wheel {
                x,
                y,
                down: notches < 0.0,
            };
            if let Some(c) = self.chrome_input(wheel) {
                return c;
            }
        }
        let Some(k) = self.scene.pane_at(x, y) else {
            return Changed::default();
        };
        // MEASURED today (QA run6 views/viewport_menus 03, mouse/buttons_nav 05-07,
        // wheel over an inactive pane's title): the wheel zooms the pane under the
        // cursor -- its title chip included -- and never makes it the active pane.
        if self.view_locked(k) {
            return Changed::default();
        }
        if self.page_wheel(k, x, y, notches) {
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let cam = &mut self.scene.views[k].camera;
        match scroll_action(mods) {
            Nav::Zoom => cam.zoom_at(x, y, notches),
            Nav::Dolly => cam.dolly(notches),
            other => return self.nav_refuse(other),
        }
        let mut c = self.cursor(x, y);
        c.redraw = true;
        c
    }

    /// Rule 4: an action we have not built says so (once per drag), never does
    /// something else.
    fn nav_refuse(&mut self, nav: Nav) -> Changed {
        if self.nav_refused == Some(nav) {
            return Changed::default();
        }
        self.nav_refused = Some(nav);
        self.hud
            .cmd
            .message(format!("View {}: not implemented yet", nav.name()));
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The Gumball origin when "Rotate View Around Gumball" is on and the Gumball shows
    /// in the active view.
    fn rotate_pivot(&self) -> Option<crate::camera::P3> {
        self.orbit_pivot()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, last, typed};
    use super::*;
    use crate::buttons::Buttons;
    use crate::camera::{MOD_ALT, MOD_CTRL, MOD_SHIFT};
    use crate::snap;
    use narwhal_host_chrome::PointerButton;

    /// Parity views/viewport_menus 09: a right-button press (a hold, before any release)
    /// on Top makes Top active at once and asks for the redraw that shows it.
    #[test]
    fn a_right_press_on_another_pane_activates_it_and_redraws() {
        let mut a = four_views();
        // With the real chrome on, as the window has it.
        a.width = 2560;
        a.hud.chrome_state.scale = 1.3;
        a.enable_chrome().unwrap();
        a.resize(2560, 1348);
        a.hud
            .encode(2560, 1348, &mut crate::app::tests::mono)
            .unwrap();
        let p = a
            .scene
            .views
            .iter()
            .position(|v| v.name == "Perspective")
            .unwrap();
        let t = a.scene.views.iter().position(|v| v.name == "Top").unwrap();
        a.scene.active = p;
        let c = a.scene.views[t].camera;
        let (x, y) = (c.x0 + c.width / 2.0, c.y0 + c.height / 2.0);
        let got = a.nav_press_changed(x, y, PointerButton::Right);
        assert_eq!(a.scene.active, t);
        assert!(matches!(got, Ok(c) if c.redraw), "{got:?}");
        let shown = a.scene.visible_views()[a.hud.marks.active_view.unwrap()];
        assert_eq!(shown, t, "the Top title chip shows active");
        // Pressing the already active pane again needs no redraw.
        let again = a.nav_press_changed(x, y, PointerButton::Right);
        assert!(matches!(again, Ok(c) if !c.redraw), "{again:?}");
    }

    /// MEASURED today: a wheel over another pane's title chip zooms that pane without
    /// making it active; so does the same wheel in the pane's body.
    #[test]
    fn a_wheel_over_a_viewport_title_zooms_it_without_activating_it() {
        let mut a = four_views();
        a.width = 2560;
        a.hud.chrome_state.scale = 1.3;
        a.enable_chrome().unwrap();
        a.resize(2560, 1348);
        a.hud
            .encode(2560, 1348, &mut crate::app::tests::mono)
            .unwrap();
        let p = a
            .scene
            .views
            .iter()
            .position(|v| v.name == "Perspective")
            .unwrap();
        let t = a.scene.views.iter().position(|v| v.name == "Top").unwrap();
        a.scene.active = p;
        let c = a.scene.views[t].camera;
        let (x0, y0, w) = (c.x0 as i32, c.y0 as i32, c.width as i32);
        let (x, y) = (x0..x0 + w)
            .flat_map(|x| (y0..y0 + 80).map(move |y| (f64::from(x), f64::from(y))))
            .find(|&(x, y)| a.hud.view_title_at(x, y).is_some() && a.scene.view_at(x, y) == Some(t))
            .expect("the Top title chip");
        let before = a.scene.views[t].camera.distance;
        let persp = format!("{:?}", a.scene.views[p].camera);
        a.wheel(x, y, 1.0, 0);
        assert_eq!(a.scene.active, p, "the title wheel left Perspective active");
        let after = a.scene.views[t].camera.distance;
        assert!(
            after < before,
            "the title wheel zoomed Top in: {before} -> {after}"
        );
        assert_eq!(
            format!("{:?}", a.scene.views[p].camera),
            persp,
            "Perspective untouched"
        );
        let (bx, by) = (c.x0 + c.width / 2.0, c.y0 + c.height / 2.0);
        a.wheel(bx, by, 1.0, 0);
        assert_eq!(
            a.scene.active, p,
            "the body wheel leaves Perspective active too"
        );
        assert!(a.scene.views[t].camera.distance < after, "and zooms Top");
    }

    /// The window glue's event path (main.rs): press (chrome first, activates the
    /// pane), the click/drag tracker, a drag step per motion, release.
    fn rmb_drag(a: &mut App, from: (f64, f64), to: (f64, f64), mods: u32) {
        let mut b = Buttons::default();
        assert!(a.nav_press(from.0, from.1, PointerButton::Right).is_none());
        b.press(Button::Right, from.0, from.1, 0.0);
        for k in 1..=4 {
            let t = k as f64 / 4.0;
            let (x, y) = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            for (btn, dx, dy) in b.motion(x, y) {
                a.nav_drag(btn, dx, dy, mods);
            }
            a.cursor(x, y);
        }
        b.release(Button::Right, 10.0);
    }

    /// Today's app (Blender turntable, and ui.py `_step_pivot_orbit` with Blender's
    /// y-up deltas): dragging right turns the scene WITH the pointer -- a point on the
    /// near side of the target moves right -- and dragging down tips the far side up
    /// toward the viewer, so the view looks more from above.
    #[test]
    fn perspective_rotate_drag_turns_the_scene_with_the_pointer() {
        let mut a = four_views();
        let (k, at) = pane(&a, "Perspective");
        let cam = a.scene.views[k].camera;
        let eye = cam.eye();
        let near = [eye[0] * 0.3, eye[1] * 0.3, 0.0];
        let x0 = snap::project(&cam, near).unwrap().0;
        let fwd0 = cam.forward();
        rmb_drag(&mut a, at, (at.0 + 40.0, at.1), 0);
        let cam = a.scene.views[k].camera;
        assert!(
            snap::project(&cam, near).unwrap().0 > x0 + 5.0,
            "near side follows right"
        );
        rmb_drag(&mut a, at, (at.0, at.1 + 40.0), 0);
        let fwd1 = a.scene.views[k].camera.forward();
        assert!(
            fwd1[2] < fwd0[2] - 0.05,
            "dragging down looks more from above: {fwd0:?} {fwd1:?}"
        );
    }

    /// The same drag in physical pixels turns half as far at UI scale 2 (DERIVED from
    /// Blender's turntable: sensitivity / UI scale).
    #[test]
    fn rotate_drag_angle_is_divided_by_the_ui_scale() {
        let turn = |scale: f64, text: f64| {
            let mut a = four_views();
            a.hud.chrome_state.scale = scale * text;
            a.hud.chrome_state.text_size = text;
            let (k, at) = pane(&a, "Perspective");
            let f0 = a.scene.views[k].camera.forward();
            rmb_drag(&mut a, at, (at.0 + 60.0, at.1), 0);
            let f1 = a.scene.views[k].camera.forward();
            (f0[0] * f1[0] + f0[1] * f1[1] + f0[2] * f1[2])
                .clamp(-1.0, 1.0)
                .acos()
        };
        let (one, two) = (turn(1.0, 1.0), turn(2.0, 1.0));
        assert_eq!(one, turn(1.0, 2.0), "the text size is not the UI scale");
        assert!((one / two - 2.0).abs() < 0.05, "{one} vs {two}");
        // ~0.4 degree per pixel at scale 1, as Blender's default turntable.
        assert!((one - 60.0 * 0.007).abs() < 0.12, "{one}");
    }

    /// The centre of the pane showing view `name`, made the four-view layout's pane.
    fn pane(a: &App, name: &str) -> (usize, (f64, f64)) {
        let k = a
            .scene
            .visible_views()
            .into_iter()
            .find(|&k| a.scene.views[k].name == name)
            .expect("pane");
        let c = &a.scene.views[k].camera;
        (k, (c.x0 + c.width / 2.0, c.y0 + c.height / 2.0))
    }

    #[test]
    fn rmb_pans_a_parallel_view_and_orbits_a_perspective_one() {
        let mut a = four_views();
        let (top, at) = pane(&a, "Top");
        let before = a.scene.views[top].camera;
        rmb_drag(&mut a, at, (at.0 + 40.0, at.1 + 10.0), 0);
        let after = a.scene.views[top].camera;
        assert_eq!(a.scene.active, top);
        assert_eq!(
            after.rotation, before.rotation,
            "a parallel drag must not rotate"
        );
        assert_eq!(after.cplane, before.cplane);
        assert_ne!(after.target, before.target, "a parallel drag pans");
        // The scene follows the pointer: the old target moved right by the drag.
        let (x, _) = snap::project(&after, before.target).unwrap();
        let (x0, _) = snap::project(&before, before.target).unwrap();
        assert!((x - x0 - 40.0).abs() < 1.0, "{x} vs {x0}");

        // Ctrl+Shift forces the parallel view to rotate -- and its title, which
        // follows the camera as today's app's does, is no longer "Top".
        let i = a
            .scene
            .visible_views()
            .iter()
            .position(|&k| k == top)
            .unwrap();
        a.sync();
        assert_eq!(a.hud.marks.views[i].1, "Top");
        rmb_drag(&mut a, at, (at.0 + 40.0, at.1), MOD_CTRL | MOD_SHIFT);
        assert_ne!(a.scene.views[top].camera.rotation, after.rotation);
        a.sync();
        assert_eq!(a.hud.marks.views[i].1, "Custom");
        typed(&mut a, "SetView World Front\n");
        a.sync();
        assert_eq!(a.hud.marks.views[i].1, "Front");

        let (persp, at) = pane(&a, "Perspective");
        let before = a.scene.views[persp].camera;
        rmb_drag(&mut a, at, (at.0 + 40.0, at.1), 0);
        let after = a.scene.views[persp].camera;
        assert_ne!(after.rotation, before.rotation, "a perspective drag orbits");
        assert_eq!(after.target, before.target);
    }

    #[test]
    fn modifier_drags_zoom_dolly_and_refuse_unbuilt_actions() {
        let mut a = four_views();
        let (persp, at) = pane(&a, "Perspective");
        let before = a.scene.views[persp].camera;
        // Ctrl: zoom (distance changes, target kept).
        rmb_drag(&mut a, at, (at.0, at.1 - 40.0), MOD_CTRL);
        let z = a.scene.views[persp].camera;
        assert!(z.distance < before.distance);
        assert_eq!(z.target, before.target);
        // Alt: dolly (camera and target move together, distance kept).
        rmb_drag(&mut a, at, (at.0, at.1 - 40.0), MOD_ALT);
        let d = a.scene.views[persp].camera;
        assert!(
            (d.distance - z.distance).abs() < 1e-12,
            "dolly keeps the distance"
        );
        assert_ne!(d.target, z.target);
        // Shift+Alt: tilt is not built -- said once, view unchanged.
        let n = a.hud.cmd.transcript().len();
        rmb_drag(&mut a, at, (at.0 + 30.0, at.1), MOD_SHIFT | MOD_ALT);
        assert_eq!(a.scene.views[persp].camera, d);
        assert_eq!(last(&a), "View tilt: not implemented yet");
        assert_eq!(a.hud.cmd.transcript().len(), n + 1, "once per drag");
    }

    fn under(c: &crate::camera::Camera, x: f64, y: f64) -> crate::camera::P3 {
        let (o, d) = c.ray(x, y);
        let n = crate::camera::rotate(c.rotation, [0.0, 0.0, 1.0]);
        let t = (0..3).map(|i| (c.target[i] - o[i]) * n[i]).sum::<f64>()
            / (0..3).map(|i| d[i] * n[i]).sum::<f64>();
        [0, 1, 2].map(|i| o[i] + d[i] * t)
    }

    #[test]
    fn the_wheel_zooms_about_the_cursor_in_both_projections() {
        for name in ["Top", "Perspective"] {
            let mut a = four_views();
            let (k, c) = pane(&a, name);
            // Off-centre, in a pane that is itself off the window's origin.
            let (x, y) = (c.0 + 70.0, c.1 - 35.0);
            let p = under(&a.scene.views[k].camera, x, y);
            let d0 = a.scene.views[k].camera.distance;
            let active = a.scene.active;
            a.wheel(x, y, 2.0, 0);
            // MEASURED today (QA run6 viewport_menus 03): the wheel does not activate.
            assert_eq!(a.scene.active, active);
            let cam = a.scene.views[k].camera;
            assert!(cam.distance < d0, "wheel up zooms in");
            let (px, py) = snap::project(&cam, p).unwrap();
            assert!(
                (px - x).abs() < 0.1 && (py - y).abs() < 0.1,
                "{name}: ({px},{py}) vs ({x},{y})"
            );
            a.wheel(x, y, -2.0, 0);
            assert!((a.scene.views[k].camera.distance - d0).abs() < 1e-9);
        }
    }

    /// #1603: the world point under the cursor stays under it EXACTLY (sub-pixel) across
    /// many wheel steps, whole and fractional (a trackpad's pixel deltas), in and out, in
    /// perspective and parallel views -- no accumulated drift.
    #[test]
    fn repeated_wheel_steps_keep_the_cursor_point_fixed() {
        for name in ["Top", "Front", "Perspective"] {
            let mut a = four_views();
            let (k, c) = pane(&a, name);
            let (x, y) = (c.0 + 83.0, c.1 - 41.0);
            let p = under(&a.scene.views[k].camera, x, y);
            let steps = [
                1.0, 1.0, 0.37, 2.0, 0.125, 3.0, -0.5, 1.0, -2.0, 0.9, 1.0, 1.0,
            ];
            for round in 0..6 {
                for s in steps {
                    a.wheel(x, y, s, 0);
                    let cam = a.scene.views[k].camera;
                    let (px, py) = snap::project(&cam, p).unwrap();
                    assert!(
                        (px - x).abs() < 1e-3 && (py - y).abs() < 1e-3,
                        "{name} round {round}: ({px},{py}) vs ({x},{y})"
                    );
                }
            }
        }
    }

    #[test]
    fn alt_wheel_dollies() {
        let mut a = four_views();
        let (k, c) = pane(&a, "Perspective");
        let before = a.scene.views[k].camera;
        a.wheel(c.0, c.1, 1.0, MOD_ALT);
        let after = a.scene.views[k].camera;
        assert_eq!(after.distance, before.distance);
        let fwd = crate::camera::rotate(before.rotation, [0.0, 0.0, -1.0]);
        let moved: f64 = (0..3)
            .map(|i| (after.target[i] - before.target[i]) * fwd[i])
            .sum();
        assert!(moved > 0.0, "Alt+wheel up moves the camera forward");
    }

    #[test]
    fn rotate_view_around_gumball_keeps_the_gumball_still() {
        let mut a = four_views();
        let (k, c) = pane(&a, "Perspective");
        a.scene.active = k;
        typed(&mut a, "Line\n20,0,0\n24,0,0\n");
        a.scene.selected = vec![0];
        a.sync();
        let origin = a.gumball_widget(k).expect("gumball").frame.origin;
        let p0 = snap::project(&a.scene.views[k].camera, origin).unwrap();
        // Off (the default): the view turns around its target, the Gumball moves.
        let saved = a.scene.views[k].camera;
        rmb_drag(&mut a, c, (c.0 + 60.0, c.1 + 20.0), 0);
        let p1 = snap::project(&a.scene.views[k].camera, origin).unwrap();
        assert!((p1.0 - p0.0).abs() + (p1.1 - p0.1).abs() > 5.0);
        a.scene.views[k].camera = saved;
        a.gum_menu.rotate_view_around = true;
        rmb_drag(&mut a, c, (c.0 + 60.0, c.1 + 20.0), 0);
        let cam = a.scene.views[k].camera;
        assert_ne!(cam.rotation, saved.rotation);
        let p2 = snap::project(&cam, origin).unwrap();
        assert!(
            (p2.0 - p0.0).abs() < 1e-6 && (p2.1 - p0.1).abs() < 1e-6,
            "{p2:?} {p0:?}"
        );
    }
}

/// The camera-drag freeze: with a solid selected, every pointer move during a camera
/// drag rebuilt the Properties selection rows, asking the exact kernel for each
/// selected solid's summary (~70 ms a move for one box, MEASURED 2026-12-21), so a drag
/// queued seconds of work and the window looked frozen. Camera frames must only redraw.
#[cfg(test)]
mod drag_frame_budget {
    use super::super::tests::{app, mono, typed, H, W};
    use crate::buttons::{Button, Buttons};
    use narwhal_host_chrome::PointerButton;

    /// OURS: a pointer move during a camera drag (nav step + hover + HUD encode) stays
    /// well inside one 60 Hz frame. Measured after the fix: ~0.1 ms.
    const STEP_BUDGET_S: f64 = 0.008;

    fn drag_step_seconds(boxes: usize) -> f64 {
        let mut a = app();
        for i in 0..boxes {
            let (x, y) = ((i % 10) as f64 * 5.0, (i / 10) as f64 * 5.0);
            typed(
                &mut a,
                &format!("Box\n{x},{y},0\n{},{},0\n3\n", x + 3.0, y + 3.0),
            );
        }
        assert_eq!(a.scene.doc.objects.len(), boxes);
        a.scene.selected = (0..boxes as u32).collect();
        a.sync();
        assert_eq!(
            a.hud.chrome_state.selection.len(),
            boxes,
            "rows built for the selection"
        );
        let c = *a.scene.camera();
        let (cx, cy) = (c.x0 + c.width / 2.0, c.y0 + c.height / 2.0);
        let before = a.scene.camera().rotation;
        // main.rs: RMB press -> Buttons tracker; each CursorMoved -> nav_drag + cursor;
        // each redraw re-encodes the HUD.
        let mut b = Buttons::default();
        assert!(a.nav_press(cx, cy, PointerButton::Right).is_none());
        b.press(Button::Right, cx, cy, 0.0);
        let mut steps = Vec::new();
        for k in 1..=30 {
            let (x, y) = (cx + k as f64 * 3.0, cy + k as f64);
            let t = std::time::Instant::now();
            for (btn, dx, dy) in b.motion(x, y) {
                a.nav_drag(btn, dx, dy, 0);
            }
            a.cursor(x, y);
            a.scene.refresh_wires();
            a.hud.encode(W, H, &mut mono).unwrap();
            steps.push(t.elapsed().as_secs_f64());
        }
        b.release(Button::Right, 10.0);
        assert_ne!(
            a.scene.camera().rotation,
            before,
            "the drag rotated the view"
        );
        assert_eq!(a.hud.chrome_state.selection.len(), boxes, "rows kept");
        // A window selection drag from an empty corner (left button) in the same scene.
        let (x0, y0) = (c.x0 + 4.0, c.y0 + 4.0);
        a.press_with(x0, y0, false, false);
        for k in 1..=30 {
            let (x, y) = (x0 + k as f64 * 6.0, y0 + k as f64 * 4.0);
            let t = std::time::Instant::now();
            a.cursor(x, y);
            a.hud.encode(W, H, &mut mono).unwrap();
            steps.push(t.elapsed().as_secs_f64());
        }
        assert!(a.hud.sel_rect.is_some(), "the window rectangle shows");
        a.release(x0 + 180.0, y0 + 120.0);
        steps.sort_by(f64::total_cmp);
        steps[steps.len() / 2]
    }

    #[test]
    fn camera_drag_with_selected_solids_stays_inside_a_frame() {
        for n in [1, 10] {
            let s = drag_step_seconds(n);
            assert!(
                s < STEP_BUDGET_S,
                "{n} selected solids: median drag step {s:.4} s"
            );
        }
    }
}

/// perf-kk (owner report 2026-12-24): after a large exact solid was placed from the
/// Library, a right-drag orbit ran an object-snap search on every pointer move -- twice
/// (`sync`: the Picture ghost, and the command marks) -- with no command asking for a
/// point. MEASURED on the "kk" asset: ~30 ms a move, so a 60 Hz drag queued its moves
/// and presented 0-7 frames out of 60. Snap searches belong to point-wanting states only.
#[cfg(test)]
mod idle_motion_does_not_snap {
    use super::super::tests::{app, typed};
    use crate::buttons::{Button, Buttons};
    use narwhal_host_chrome::PointerButton;

    #[test]
    fn an_orbit_and_hover_with_no_command_run_no_snap_search() {
        let mut a = app();
        // A curve and a solid under the pointer: a snap search would find End/Mid/Near.
        typed(&mut a, "Line\n-20,0,0\n20,0,0\n");
        typed(&mut a, "Box\n-5,-5,0\n5,5,0\n5\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        let c = *a.scene.camera();
        let (cx, cy) = (c.x0 + c.width / 2.0, c.y0 + c.height / 2.0);
        a.snap_searches.set(0);
        // Hover.
        for k in 0..10 {
            a.cursor(cx + k as f64, cy);
        }
        // A right-drag orbit, as main.rs delivers it.
        let before = a.scene.camera().rotation;
        let mut b = Buttons::default();
        assert!(a.nav_press(cx, cy, PointerButton::Right).is_none());
        b.press(Button::Right, cx, cy, 0.0);
        for k in 1..=30 {
            let (x, y) = (cx + k as f64 * 3.0, cy + k as f64);
            for (btn, dx, dy) in b.motion(x, y) {
                a.nav_drag(btn, dx, dy, 0);
            }
            a.cursor(x, y);
        }
        b.release(Button::Right, 10.0);
        assert_ne!(a.scene.camera().rotation, before, "the drag orbited");
        assert_eq!(
            a.snap_searches.get(),
            0,
            "no command wants a point: hover and orbit must not search snaps"
        );
        // The counter is live: a command asking for a point snaps under the cursor.
        typed(&mut a, "Line\n");
        a.cursor(cx, cy);
        assert!(a.snap_searches.get() > 0, "a point prompt snaps");
    }
}
