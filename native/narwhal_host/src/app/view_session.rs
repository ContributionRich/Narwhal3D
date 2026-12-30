// SPDX-License-Identifier: GPL-3.0-or-later
//! View commands the host runs itself: MoveTargetToObjects (#1577), Turntable (#1578)
//! and Shade (#1579). None changes the document and none is an Undo step.
//!
//! * `MoveTargetToObjects` -- MEASURED (command help): the active viewport's target
//!   moves to the centre of the selected objects' bounding box. OURS: the selection
//!   prompt runs first when nothing is selected; the camera move is
//!   [`Camera::move_target_to`](crate::camera::Camera::move_target_to).
//! * `Turntable` -- MEASURED: the view turns continuously around its target; Speed
//!   (positive anticlockwise), Duration (seconds) or Revolutions. OURS: options typed on
//!   the command line (`Turntable Speed=45 Revolutions=1`), no dialog; the turn is about
//!   world Z through the target of the active viewport; Speed is sticky (default
//!   [`TURNTABLE_SPEED`]); 0 for Duration / Revolutions runs until stopped.
//! * `Shade` -- MEASURED: the viewport is shaded until a click in it, Esc or another
//!   command; option DisplayMode (a mode the option does not take, e.g. Wireframe,
//!   cancels). OURS: `Shade DisplayMode=<mode>` on the line (default Shaded); the
//!   DrawCurves / DrawGrid / DrawAxes options say "not implemented yet".
//!
//! Turntable and Shade are a *view session*: Esc, a press in a viewport or the next
//! command ends it (Shade then gives the pane its own mode back).
use super::{App, Changed};
use crate::render::Mode;
use std::time::Instant;

pub(super) fn names() -> [&'static str; 3] {
    ["MoveTargetToObjects", "Turntable", "Shade"]
}

/// OURS: Turntable's default speed in degrees per second.
pub(super) const TURNTABLE_SPEED: f64 = 30.0;

/// A running Turntable or Shade.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum ViewSession {
    Turntable {
        pane: usize,
        /// Degrees per second, positive anticlockwise.
        speed: f64,
        /// When the last tick turned the view (`None` before the first tick).
        last: Option<Instant>,
        /// Seconds run and degrees turned so far.
        elapsed: f64,
        turned: f64,
        /// Stops after this many seconds / degrees (`None` runs until stopped).
        duration: Option<f64>,
        degrees: Option<f64>,
    },
    Shade {
        pane: usize,
        restore: Mode,
    },
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn shown() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

/// `Key=value` words of `rest` (any case), the bare words kept as `(word, None)`.
fn options(rest: &str) -> Vec<(String, Option<String>)> {
    rest.split_whitespace()
        .map(|w| w.trim_start_matches(['_', '-']))
        .filter(|w| !w.eq_ignore_ascii_case("enter"))
        .map(|w| match w.split_once('=') {
            Some((k, v)) => (k.to_ascii_lowercase(), Some(v.to_string())),
            None => (w.to_ascii_lowercase(), None),
        })
        .collect()
}

impl App {
    /// One of [`names`] typed, with its options on the same line.
    pub(super) fn view_session_command(&mut self, line: &str) -> Option<Changed> {
        let (word, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let word = word.trim_start_matches(['_', '-', '!', '\'']);
        let name = names().into_iter().find(|n| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        let c = match name {
            "MoveTargetToObjects" => self.move_target_to_objects(),
            "Turntable" => self.turntable_start(rest),
            _ => self.shade_start(rest),
        };
        self.sync();
        Some(c)
    }

    fn move_target_to_objects(&mut self) -> Changed {
        let rows: Vec<usize> = self.scene.selected.iter().map(|&k| k as usize).collect();
        let Some((lo, hi)) = (!rows.is_empty())
            .then(|| self.view_bounds(&rows))
            .flatten()
        else {
            self.hud
                .cmd
                .message("MoveTargetToObjects: no objects are selected");
            return redraw();
        };
        let c = [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0);
        let k = self.scene.active;
        self.scene.views[k].camera.move_target_to(c);
        let f = narwhal_command_core::text::format_num;
        self.hud.cmd.message(format!(
            "View target moved to {},{},{}",
            f(c[0]),
            f(c[1]),
            f(c[2])
        ));
        self.scene.refresh_wires();
        shown()
    }

    fn turntable_start(&mut self, rest: &str) -> Changed {
        let mut speed = self.turntable_speed;
        let (mut duration, mut revolutions) = (None, None);
        for (k, v) in options(rest) {
            let hit = |o: &str| o.to_ascii_lowercase().starts_with(&k) && !k.is_empty();
            let n = v
                .as_deref()
                .map(|v| v.parse::<f64>().ok().filter(|x| x.is_finite()));
            // 0 unknown, 1 Duration, 2 Revolutions, 3 Speed.
            let target = match (hit("Speed"), hit("Duration"), hit("Revolutions")) {
                (true, false, false) => 3,
                (false, true, false) => 1,
                (false, false, true) => 2,
                _ => 0,
            };
            if target == 0 {
                self.hud.cmd.message(format!(
                    "Turntable: unknown option {}",
                    narwhal_command_core::text::repr(&k)
                ));
                return redraw();
            }
            let Some(Some(x)) = n else {
                self.hud.cmd.message(format!(
                    "Turntable: type Speed=<degrees per second>, Duration=<seconds> or Revolutions=<count>, not {}",
                    narwhal_command_core::text::repr(&k)
                ));
                return redraw();
            };
            match target {
                1 if x >= 0.0 => duration = Some(x),
                2 if x >= 0.0 => revolutions = Some(x),
                1 | 2 => {
                    self.hud
                        .cmd
                        .message("Turntable: Duration and Revolutions cannot be negative");
                    return redraw();
                }
                _ => speed = x,
            }
        }
        if duration.is_some_and(|d| d > 0.0) && revolutions.is_some_and(|r| r > 0.0) {
            self.hud
                .cmd
                .message("Turntable: set Duration or Revolutions, not both");
            return redraw();
        }
        if speed == 0.0 {
            self.hud.cmd.message("Turntable: the speed must not be 0");
            return redraw();
        }
        self.turntable_speed = speed;
        let pane = self.scene.active;
        self.view_session = Some(ViewSession::Turntable {
            pane,
            speed,
            last: None,
            elapsed: 0.0,
            turned: 0.0,
            duration: duration.filter(|d| *d > 0.0),
            degrees: revolutions.filter(|r| *r > 0.0).map(|r| r * 360.0),
        });
        let f = narwhal_command_core::text::format_num;
        self.hud.cmd.message(format!(
            "Turntable: {} turning at {} degrees per second; Esc, a click or another command stops it",
            self.scene.views[pane].name,
            f(speed)
        ));
        redraw()
    }

    fn shade_start(&mut self, rest: &str) -> Changed {
        let mut mode = Mode::Shaded;
        for (k, v) in options(rest) {
            let hit = |o: &str| !k.is_empty() && o.to_ascii_lowercase().starts_with(&k);
            if hit("DisplayMode") {
                let Some(v) = v else {
                    self.hud.cmd.message("Shade: type DisplayMode=<mode>");
                    return redraw();
                };
                match crate::render::parse_mode(&v) {
                    Ok(Mode::Wireframe) => {
                        self.hud.cmd.message("Shade cancelled");
                        return redraw();
                    }
                    Ok(m) => mode = m,
                    Err(e) => {
                        self.hud.cmd.message(format!("Shade: {e}"));
                        return redraw();
                    }
                }
            } else if let Some(o) = ["DrawCurves", "DrawGrid", "DrawAxes"]
                .into_iter()
                .find(|o| hit(o))
            {
                self.hud
                    .cmd
                    .message(format!("Shade {o}: not implemented yet"));
                return redraw();
            } else {
                self.hud.cmd.message(format!(
                    "Shade: unknown option {}",
                    narwhal_command_core::text::repr(&k)
                ));
                return redraw();
            }
        }
        let pane = self.scene.active;
        let restore = self.scene.views[pane].mode;
        self.set_mode(mode);
        self.view_session = Some(ViewSession::Shade { pane, restore });
        self.hud.cmd.message(format!(
            "Shade: {} shown {}; Esc, a click or another command ends it",
            self.scene.views[pane].name,
            mode.name()
        ));
        shown()
    }

    /// Whether a Turntable wants the next tick soon (the event loop wakes at 1/60 s).
    pub fn view_session_animating(&self) -> bool {
        matches!(self.view_session, Some(ViewSession::Turntable { .. }))
    }

    /// A running Turntable turns its view by the time since the last tick, and stops
    /// itself at its Duration or Revolutions.
    pub fn view_session_tick(&mut self, now: Instant) -> Changed {
        let Some(ViewSession::Turntable {
            pane,
            speed,
            last,
            elapsed,
            turned,
            duration,
            degrees,
        }) = self.view_session.as_mut()
        else {
            return Changed::default();
        };
        let Some(prev) = last.replace(now) else {
            return Changed::default();
        };
        let mut dt = now.saturating_duration_since(prev).as_secs_f64();
        if let Some(d) = *duration {
            dt = dt.min(d - *elapsed).max(0.0);
        }
        let mut step = *speed * dt;
        if let Some(total) = *degrees {
            step = step.signum() * step.abs().min(total - *turned).max(0.0);
        }
        *elapsed += dt;
        *turned += step.abs();
        let done = duration.is_some_and(|d| *elapsed >= d - 1e-9)
            || degrees.is_some_and(|t| *turned >= t - 1e-9);
        let k = *pane;
        if let Some(v) = self.scene.views.get_mut(k) {
            v.camera.spin_about_target(step);
        }
        if done {
            self.view_session = None;
            self.hud.cmd.message("Turntable stopped");
            self.sync();
        }
        self.scene.refresh_wires();
        redraw()
    }

    /// Ends a running Turntable or Shade (Esc, a viewport press, the next command).
    /// `None` when none was running.
    pub(super) fn view_session_end(&mut self) -> Option<Changed> {
        let c = match self.view_session.take()? {
            ViewSession::Turntable { .. } => {
                self.hud.cmd.message("Turntable stopped");
                redraw()
            }
            ViewSession::Shade { pane, restore } => {
                if let Some(v) = self.scene.views.get_mut(pane) {
                    v.mode = restore;
                }
                if self.scene.active == pane {
                    self.mode = restore;
                }
                self.hud.cmd.message("Shade ended");
                shown()
            }
        };
        self.sync();
        Some(c)
    }

    /// A press while a view session runs: inside a viewport it only ends the session
    /// (MEASURED for Shade: a click in the viewport cancels; OURS for Turntable).
    pub(super) fn view_session_press(&mut self, x: f64, y: f64) -> Option<Changed> {
        self.view_session.as_ref()?;
        let inside = self.scene.views.iter().any(|v| v.camera.contains(x, y));
        let c = self.view_session_end()?;
        inside.then_some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use super::*;
    use std::time::Duration;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn pane(a: &App, name: &str) -> usize {
        a.scene.views.iter().position(|v| v.name == name).unwrap()
    }

    fn heading(a: &App, k: usize) -> f64 {
        let c = &a.scene.views[k].camera;
        let e = c.eye();
        (e[1] - c.target[1]).atan2(e[0] - c.target[0]).to_degrees()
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
    fn move_target_to_objects_aims_the_perspective_camera_at_the_selection_centre() {
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        typed(&mut a, "Line\n10,20,0\n14,20,6\n");
        typed(&mut a, "SelAll\n");
        let before = a.scene.views[p].camera;
        assert!(!before.parallel);
        let step = a.history.next_step_name(false);
        typed(&mut a, "MoveTargetToObjects\n");
        let c = a.scene.views[p].camera;
        let centre = [12.0, 20.0, 3.0];
        let (eye, eye0) = (c.eye(), before.eye());
        for (i, want) in centre.iter().enumerate() {
            assert!((c.target[i] - want).abs() < 1e-9, "{:?}", c.target);
            assert!((eye[i] - eye0[i]).abs() < 1e-6, "the eye moved");
        }
        assert!(
            last(&a).starts_with("View target moved to 12,20,3"),
            "{}",
            last(&a)
        );
        assert_eq!(
            a.history.next_step_name(false),
            step,
            "a view change is no Undo step"
        );
    }

    #[test]
    fn move_target_to_objects_slides_a_parallel_view_and_asks_for_objects() {
        let mut a = four_views();
        let t = pane(&a, "Top");
        a.scene.active = t;
        typed(&mut a, "Line\n10,20,0\n14,20,6\n");
        typed(&mut a, "SelNone\n");
        typed(&mut a, "MoveTargetToObjects\n");
        assert!(
            a.pick_for.is_some(),
            "nothing selected: the selection prompt runs"
        );
        typed(&mut a, "Line1\n\n");
        let before_rot = a.scene.views[t].camera.rotation;
        let c = a.scene.views[t].camera;
        assert!(c.parallel);
        assert_eq!(c.target, [12.0, 20.0, 3.0]);
        assert_eq!(c.rotation, before_rot);
    }

    #[test]
    fn turntable_turns_by_speed_times_time_and_stops_after_its_revolutions() {
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        let h0 = heading(&a, p);
        let t0 = Instant::now();
        typed(&mut a, "Turntable Speed=90 Revolutions=0.5\n");
        assert!(a.view_session_animating());
        a.view_session_tick(t0);
        a.view_session_tick(t0 + Duration::from_secs(1));
        let turned = heading(&a, p) - h0;
        assert!((turned.rem_euclid(360.0) - 90.0).abs() < 1e-6, "{turned}");
        // 1.5 more seconds would be 135 degrees: the half revolution stops it at 180.
        a.view_session_tick(t0 + Duration::from_millis(2500));
        assert!(!a.view_session_animating(), "Revolutions stops it");
        let turned = heading(&a, p) - h0;
        assert!((turned.rem_euclid(360.0) - 180.0).abs() < 1e-6, "{turned}");
        assert_eq!(last(&a), "Turntable stopped");
        typed(&mut a, "Turntable\n");
        assert!(
            last(&a).contains("at 90 degrees"),
            "Speed is sticky: {}",
            last(&a)
        );
        // The toolbar macro form.
        typed(&mut a, "-_TurnTable _Speed=25 _Revolutions=1 _Enter\n");
        assert!(last(&a).contains("at 25 degrees"), "{}", last(&a));
        assert!(a.view_session_animating());
    }

    #[test]
    fn turntable_negative_speed_turns_clockwise_and_esc_or_a_command_stops_it() {
        let mut a = four_views();
        let p = pane(&a, "Perspective");
        a.scene.active = p;
        let h0 = heading(&a, p);
        let t0 = Instant::now();
        typed(&mut a, "Turntable Speed=-10 Duration=0\n");
        a.view_session_tick(t0);
        a.view_session_tick(t0 + Duration::from_secs(2));
        let turned = (heading(&a, p) - h0).rem_euclid(360.0);
        assert!((turned - 340.0).abs() < 1e-6, "{turned}");
        a.key(crate::app::Key::Esc, 0, "");
        assert!(!a.view_session_animating(), "Esc stops it");
        typed(&mut a, "Turntable Duration=1\n");
        a.view_session_tick(t0);
        a.view_session_tick(t0 + Duration::from_secs(5));
        assert!(!a.view_session_animating(), "Duration stops it");
        let turned = (heading(&a, p) - h0).rem_euclid(360.0);
        assert!((turned - 330.0).abs() < 1e-6, "one second at -10: {turned}");
        typed(&mut a, "Turntable\n");
        typed(&mut a, "Zoom\n");
        assert!(!a.view_session_animating(), "another command stops it");
        typed(&mut a, "Turntable Duration=1 Revolutions=1\n");
        assert!(last(&a).contains("not both"), "{}", last(&a));
        assert!(!a.view_session_animating());
    }

    #[test]
    fn shade_shows_the_pane_shaded_until_esc_a_click_or_a_command() {
        let mut a = four_views();
        let k = a.scene.active;
        a.set_mode(Mode::Wireframe);
        typed(&mut a, "Shade\n");
        assert_eq!(a.scene.views[k].mode, Mode::Shaded);
        a.key(crate::app::Key::Esc, 0, "");
        assert_eq!(a.scene.views[k].mode, Mode::Wireframe, "Esc ends it");
        typed(&mut a, "Shade DisplayMode=Rendered\n");
        assert_eq!(a.scene.views[k].mode, Mode::Rendered);
        let c = a.scene.views[k].camera;
        a.press_with(c.x0 + c.width / 2.0, c.y0 + c.height / 2.0, false, false);
        assert_eq!(a.scene.views[k].mode, Mode::Wireframe, "a click ends it");
        assert!(a.scene.selected.is_empty());
        typed(&mut a, "Shade\n");
        typed(&mut a, "Zoom\n");
        assert_eq!(a.scene.views[k].mode, Mode::Wireframe, "a command ends it");
        typed(&mut a, "Shade DisplayMode=Wireframe\n");
        assert_eq!(last(&a), "Shade cancelled");
        typed(&mut a, "Shade DrawGrid\n");
        assert_eq!(last(&a), "Shade DrawGrid: not implemented yet");
        typed(&mut a, "Shade DisplayMode=Raytraced\n");
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        assert_eq!(a.scene.views[k].mode, Mode::Wireframe);
    }
}
