//! SPDX-License-Identifier: GPL-3.0-or-later
//! TiltView (#1464): turns the active view about its viewing direction (`Camera::tilt`).
//! Eye and target stay, the document is not touched; `UndoView` takes a run back.
//!
//! OURS: a positive angle and `Left` turn the picture anticlockwise; `Left` and `Right` may
//! be given again until Enter, `Angle` ends the command; a bare number is an angle; Esc puts
//! the view back. Tilting by a drag is not implemented and not offered.
use super::*;
use crate::camera::Camera;
use narwhal_pure_core::coords_message::py_format_g;

/// The step of `Left` and `Right`, in degrees.
const STEP: f64 = 5.0;

pub(super) struct Session {
    view: usize,
    start: Camera,
    total: f64,
    asking_angle: bool,
}

pub(super) fn options(r: &Running) -> Vec<String> {
    match &r.tilt {
        Some(s) if !s.asking_angle => ["Angle", "Left", "Right"].map(String::from).into(),
        _ => Vec::new(),
    }
}

pub(super) fn prompt(r: &Running) -> &'static str {
    match &r.tilt {
        Some(s) if s.asking_angle => "Tilt angle in degrees, anticlockwise:",
        _ => "Tilt the view. Press Enter when done:",
    }
}

impl App {
    pub(super) fn tilt_view_start(&self) -> Session {
        let view = self.scene.active;
        Session {
            view,
            start: self.scene.views[view].camera,
            total: 0.0,
            asking_angle: false,
        }
    }

    /// Esc: the view as it was when the command started.
    pub(super) fn tilt_view_restore(&mut self) {
        let Some(s) = self.crv_tool.as_ref().and_then(|r| r.tilt.as_ref()) else {
            return;
        };
        if let Some(v) = self.scene.views.get_mut(s.view) {
            v.camera.target = s.start.target;
            v.camera.rotation = s.start.rotation;
            v.camera.distance = s.start.distance;
        }
    }

    pub(super) fn tilt_view_input(&mut self, text: &str) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let offered = options(r);
        let s = r.tilt.as_mut().expect("started");
        let (option, value) = match match_option(text, &offered) {
            Some((o, v)) => (o, v),
            None if text.is_empty() && s.asking_angle => {
                s.asking_angle = false;
                self.ask_curve_tool();
                return quiet();
            }
            None if text.is_empty() => {
                let msg = match s.total {
                    0.0 => "TiltView: view unchanged".to_string(),
                    _ => String::new(),
                };
                return self.curve_tool_end(msg, false);
            }
            None => ("Angle".to_string(), Some(text.to_string())),
        };
        let degrees = match (option.as_str(), value) {
            ("Left", _) => STEP,
            ("Right", _) => -STEP,
            (_, None) => {
                s.asking_angle = true;
                self.ask_curve_tool();
                return quiet();
            }
            (_, Some(v)) => match v.parse::<f64>() {
                Ok(a) if a.is_finite() => a,
                _ => {
                    let e = "TiltView: type an angle in degrees";
                    return self.curve_tool_say(e.into(), false);
                }
            },
        };
        s.total += degrees;
        let (view, total) = (s.view, s.total);
        if let Some(v) = self.scene.views.get_mut(view) {
            v.camera.tilt(degrees);
        }
        let side = if total < 0.0 {
            "clockwise"
        } else {
            "anticlockwise"
        };
        let msg = format!(
            "TiltView: view tilted {} degrees {side}",
            py_format_g(total.abs())
        );
        match option.as_str() {
            "Angle" => self.curve_tool_end(msg, false),
            _ => self.curve_tool_say(msg, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use crate::camera::rotate;

    fn camera(a: &App) -> Camera {
        *a.scene.camera()
    }

    fn up(c: &Camera) -> P3 {
        rotate(c.rotation, [0., 1., 0.])
    }

    fn dot(a: P3, b: P3) -> f64 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    fn cross(a: P3, b: P3) -> P3 {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    }

    fn near(a: P3, b: P3) {
        assert!(dist(a, b) < 1e-12, "{a:?} {b:?}");
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap()
    }

    /// A view from the side, neither up nor direction along an axis.
    fn perspective() -> App {
        let mut a = app();
        let v = a.scene.active;
        let c = &mut a.scene.views[v].camera;
        c.target = [3., -2., 1.];
        c.parallel = false;
        c.orbit(37.0, 21.0);
        a
    }

    /// Acceptance 1: 90 degrees about the viewing direction, eye and target where they were,
    /// one step for UndoView and none for the document.
    #[test]
    fn tilt_view_by_an_angle() {
        let mut a = perspective();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        let steps = |a: &App| a.history.authority.as_ref().map(|h| h.doc.undo_count());
        let (c, n) = (camera(&a), steps(&a));
        typed(&mut a, "TiltView\n");
        assert_eq!(
            a.prompt(),
            "Tilt the view. Press Enter when done ( Angle  Left  Right ):"
        );
        typed(&mut a, "Angle\n");
        assert_eq!(a.prompt(), "Tilt angle in degrees, anticlockwise:");
        typed(&mut a, "90\n");
        assert!(a.crv_tool.is_none());
        assert_eq!(last(&a), "TiltView: view tilted 90 degrees anticlockwise");
        let d = camera(&a);
        assert!(dot(up(&c), up(&d)).abs() < 1e-12);
        near(cross(up(&c), up(&d)), c.forward());
        near(c.forward(), d.forward());
        near(c.eye(), d.eye());
        assert_eq!((c.target, c.distance), (d.target, d.distance));
        assert_eq!(steps(&a), n);
        typed(&mut a, "UndoView\n");
        assert_eq!(camera(&a).rotation, c.rotation);
    }

    /// Acceptance 2: there and back.
    #[test]
    fn tilt_view_there_and_back() {
        let mut a = perspective();
        let c = camera(&a);
        typed(&mut a, "TiltView\nAngle=30\n");
        assert!((dot(up(&c), up(&camera(&a))) - 0.75f64.sqrt()).abs() < 1e-12);
        typed(&mut a, "TiltView\n-30\n");
        assert_eq!(last(&a), "TiltView: view tilted 30 degrees clockwise");
        near(up(&c), up(&camera(&a)));
        near(c.eye(), camera(&a).eye());
    }

    /// Acceptance 3: Left turns the picture anticlockwise by 5 degrees and Right takes it
    /// back; both may be given again.
    #[test]
    fn tilt_view_left_and_right() {
        let mut a = perspective();
        let c = camera(&a);
        // A place right of the middle of the picture goes up (y is down in pixels).
        let right = rotate(c.rotation, [1., 0., 0.]);
        let p = [0, 1, 2].map(|k| c.target[k] + right[k]);
        let at = |a: &App| crate::snap::project(&camera(a), p).unwrap();
        let ((x, y), middle) = (at(&a), crate::snap::project(&c, c.target).unwrap());
        assert!(x > middle.0 + 1.0 && (y - middle.1).abs() < 1e-6);
        typed(&mut a, "TiltView\nLeft\n");
        assert!(at(&a).1 < y - 0.05 * (x - middle.0), "{:?} {x} {y}", at(&a));
        let five = 5f64.to_radians().cos();
        assert!((dot(up(&c), up(&camera(&a))) - five).abs() < 1e-12);
        typed(&mut a, "Right\n");
        near(up(&c), up(&camera(&a)));
        typed(&mut a, "R\nR\n");
        assert_eq!(last(&a), "TiltView: view tilted 10 degrees clockwise");
        assert!(at(&a).1 > y);
        // A click does nothing, Enter ends, the tilt stays.
        let tilted = camera(&a).rotation;
        a.click(x, y);
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        assert_eq!(camera(&a).rotation, tilted);
    }

    /// Esc puts the view back; what is no angle is asked again; the other views stay.
    #[test]
    fn tilt_view_esc_and_bad_input() {
        let mut a = perspective();
        let c = camera(&a);
        typed(&mut a, "TiltView\nLeft\nLeft\n");
        assert_ne!(camera(&a).rotation, c.rotation);
        for bad in ["nan", "Angle=x", "inf"] {
            typed(&mut a, &format!("{bad}\n"));
            assert_eq!(last(&a), "TiltView: type an angle in degrees");
            assert!(a.crv_tool.is_some());
        }
        // Enter at the angle goes back to the options.
        typed(&mut a, "Angle\n\n");
        assert!(a.prompt().starts_with("Tilt the view."));
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        assert_eq!(camera(&a).rotation, c.rotation);
        typed(&mut a, "TiltView\n\n");
        assert_eq!(last(&a), "TiltView: view unchanged");
        assert_eq!(camera(&a).rotation, c.rotation);
    }

    /// Only the active view turns.
    #[test]
    fn tilt_view_turns_the_active_view() {
        let mut a = app();
        typed(&mut a, "4View\n");
        let before: Vec<_> = a.scene.views.iter().map(|v| v.camera.rotation).collect();
        assert!(before.len() > 1);
        a.scene.active = 1;
        typed(&mut a, "TiltView\n45\n");
        for (k, v) in a.scene.views.iter().enumerate() {
            assert_eq!(v.camera.rotation != before[k], k == 1, "view {k}");
        }
    }
}
