//! SPDX-License-Identifier: GPL-3.0-or-later
//! OneView (#1755): single-window modelling.
//!
//! MEASURED (commands/oneview.htm): "The OneView command sets the active construction
//! plane to the World Top, Bottom, Front, Right, Left, Back planes ... according to the
//! current view direction"; "By default, this mode automatically sets your viewport to a
//! maximized Perspective view"; "As you rotate the view and approach the plan view of the
//! World ... planes ..., the construction plane snaps to the plane." Options: Enabled,
//! Angle (1-44, how close to a plane's normal the view direction must be), UpdateCPlane,
//! ReturnCPlaneToTop, ViewLabel, MaximizePerspective. "Run the OneView command again and
//! set the Enable option to Off to turn off OneView."
//!
//! A bare `OneView` shows the "Command-line options" on the command prompt (MEASURED:
//! the help lists them as command-line options): each may be clicked or typed (Yes/No
//! options toggle, `Angle` asks its number, `Option=Value` sets it) and Enter applies
//! them; Esc changes nothing. OURS: Enabled starts at Yes, so Enter alone turns the mode
//! on; the one-line form `OneView Enabled=No Angle=20 ...` applies at once (macros and
//! menus).
//!
//! Not implemented yet (refused by name): ViewLabel=Yes, Named CPlanes as snap targets,
//! the Ctrl+Shift+RMB snap toggle. OURS defaults: Angle 10, the rest as the help's first
//! (Yes) entries except ReturnCPlaneToTop (No) and ViewLabel (No, not drawn yet).
use super::*;

/// OURS: the wording of the option prompt.
pub(super) const PROMPT: &str = "OneView options. Press Enter when done:";
/// OURS: the wording of the Angle step.
pub(super) const ANGLE_PROMPT: &str = "Snap angle in degrees (1 to 44):";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct OneView {
    pub enabled: bool,
    pub angle: f64,
    pub update_cplane: bool,
    pub return_to_top: bool,
    pub maximize_perspective: bool,
    /// The world plane the CPlane snapped to last (None: not snapped).
    pub snapped: Option<&'static str>,
    /// The option prompt is asking for the Angle.
    pub asking_angle: bool,
}

fn word(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

impl OneView {
    /// The command-line options, in the help's order (none while the Angle is asked).
    pub(super) fn options(&self) -> Vec<String> {
        if self.asking_angle {
            return Vec::new();
        }
        vec![
            format!("Enabled={}", word(self.enabled)),
            format!(
                "Angle={}",
                narwhal_pure_core::coords_message::py_format_g(self.angle)
            ),
            format!("UpdateCPlane={}", word(self.update_cplane)),
            format!("ReturnCPlaneToTop={}", word(self.return_to_top)),
            "ViewLabel=No".to_string(),
            format!("MaximizePerspective={}", word(self.maximize_perspective)),
        ]
    }

    /// One option set from the prompt (`value` None: a Yes/No option toggles).
    fn set(&mut self, opt: &str, value: Option<&str>) -> Result<(), String> {
        let flag = |now: bool| match value {
            None => Ok(!now),
            Some(v) => yes_no(v).ok_or(format!("OneView: {opt} must be Yes or No")),
        };
        match opt.to_ascii_lowercase().as_str() {
            "enabled" | "enable" => self.enabled = flag(self.enabled)?,
            "angle" => match value {
                None => self.asking_angle = true,
                Some(v) => self.angle = angle(v)?,
            },
            "updatecplane" => self.update_cplane = flag(self.update_cplane)?,
            "returncplanetotop" => self.return_to_top = flag(self.return_to_top)?,
            "maximizeperspective" => self.maximize_perspective = flag(self.maximize_perspective)?,
            "viewlabel" => {
                if flag(false)? {
                    return Err("OneView: ViewLabel is not implemented yet".into());
                }
            }
            _ => return Err(format!("OneView: unknown option \"{opt}\"")),
        }
        Ok(())
    }
}

fn angle(v: &str) -> Result<f64, String> {
    match v.trim().parse::<f64>() {
        Ok(n) if (1.0..=44.0).contains(&n) => Ok(n),
        _ => Err("OneView: Angle is a number from 1 to 44".into()),
    }
}

impl Default for OneView {
    fn default() -> Self {
        Self {
            enabled: false,
            angle: 10.0,
            update_cplane: true,
            return_to_top: false,
            maximize_perspective: true,
            snapped: None,
            asking_angle: false,
        }
    }
}

fn yes_no(v: &str) -> Option<bool> {
    narwhal_pure_core::options_coerce::parse_bool(v)
}

/// The world plane whose normal the view direction `forward` looks down within `angle`
/// degrees (looking down -normal at the plane's front), if any.
pub(super) fn plane_for(forward: P3, angle: f64) -> Option<(&'static str, [P3; 4])> {
    let len = forward.iter().map(|v| v * v).sum::<f64>().sqrt();
    if len == 0.0 {
        return None;
    }
    let cos_limit = angle.to_radians().cos();
    super::cplane::WORLD.iter().copied().find(|(_, p)| {
        let n = p[3];
        let c = -(0..3).map(|i| forward[i] * n[i]).sum::<f64>() / len;
        c >= cos_limit
    })
}

impl App {
    /// `OneView ...` (the whole typed line).
    pub(super) fn one_view_command(&mut self, args: &[&str]) -> Result<(), String> {
        let mut s = self.one_view;
        let mut enabled = Some(true);
        for a in args {
            let (k, v) = a.split_once('=').unwrap_or((a, ""));
            let k = k.to_ascii_lowercase();
            let flag = || yes_no(v).ok_or(format!("OneView: {k} must be Yes or No"));
            match k.as_str() {
                "enabled" | "enable" => enabled = Some(flag()?),
                "angle" => s.angle = angle(v)?,
                "updatecplane" => s.update_cplane = flag()?,
                "returncplanetotop" => s.return_to_top = flag()?,
                "maximizeperspective" => s.maximize_perspective = flag()?,
                "viewlabel" => {
                    if flag()? {
                        return Err("OneView: ViewLabel is not implemented yet".into());
                    }
                }
                _ => return Err(format!("OneView: unknown option \"{a}\"")),
            }
        }
        s.enabled = enabled.unwrap_or(self.one_view.enabled);
        self.one_view_apply(s);
        Ok(())
    }

    /// The option prompt's starting values: the current ones, Enabled=Yes.
    pub(super) fn one_view_start(&self) -> OneView {
        OneView {
            enabled: true,
            asking_angle: false,
            ..self.one_view
        }
    }

    /// A line typed (or an option clicked) at the option prompt; Enter applies.
    pub(super) fn one_view_input(&mut self, text: &str) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let s = r.one_view.as_mut().expect("started");
        if s.asking_angle {
            if !text.is_empty() {
                match angle(text) {
                    Ok(n) => s.angle = n,
                    Err(e) => return self.curve_tool_say(e, false),
                }
            }
            s.asking_angle = false;
            self.ask_curve_tool();
            return Changed::default();
        }
        if text.is_empty() {
            let s = *s;
            self.curve_tool_end(String::new(), false);
            self.one_view_apply(s);
            return Changed {
                redraw: true,
                ..Changed::default()
            };
        }
        let offered = s.options();
        let Some((opt, value)) = super::curves1::match_option(text, &offered) else {
            return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
        };
        let mut next = *s;
        if let Err(e) = next.set(&opt, value.as_deref()) {
            return self.curve_tool_say(e, false);
        }
        *s = next;
        self.ask_curve_tool();
        Changed::default()
    }

    /// Makes `s` the mode's settings: on maximizes the Perspective view (when asked)
    /// and snaps the CPlane; off brings the layout back.
    fn one_view_apply(&mut self, mut s: OneView) {
        s.asking_angle = false;
        let was = self.one_view.enabled;
        if !s.enabled {
            s.snapped = None;
            self.one_view = s;
            if was && self.scene.maximized {
                self.scene.maximize(false);
            }
            self.hud.cmd.message("OneView: off");
            return;
        }
        self.one_view = s;
        if s.maximize_perspective {
            if let Some(i) = self.scene.views.iter().position(|v| !v.camera.parallel) {
                self.scene.active = i;
                self.scene.maximize(true);
            }
        }
        self.one_view_update();
        let at = self.one_view.snapped.unwrap_or("none");
        self.hud
            .cmd
            .message(format!("OneView: on (Angle={}, CPlane: {at})", s.angle));
    }

    /// After the active view turns: snap its CPlane to the world plane it looks down.
    pub(super) fn one_view_update(&mut self) {
        let s = self.one_view;
        if !(s.enabled && s.update_cplane) {
            return;
        }
        let cam = self.scene.camera_mut();
        let origin = cam.cplane[0];
        match plane_for(cam.forward(), s.angle) {
            Some((name, p)) => {
                // MEASURED (SetView, app.rs): only the orientation changes, the origin stays.
                cam.cplane = [origin, p[1], p[2], p[3]];
                self.one_view.snapped = Some(name);
            }
            None => {
                if s.return_to_top && self.one_view.snapped.is_some_and(|n| n != "Top") {
                    cam.cplane = [
                        origin,
                        crate::camera::CPLANE_TOP[1],
                        crate::camera::CPLANE_TOP[2],
                        crate::camera::CPLANE_TOP[3],
                    ];
                }
                self.one_view.snapped = None;
            }
        }
        self.sync_cplane();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use crate::buttons::Button;

    #[test]
    fn one_view_snaps_the_cplane_to_the_world_plane_the_view_looks_down() {
        let mut a = app();
        typed(&mut a, "OneView\n\n");
        assert!(a.one_view.enabled, "{:?}", a.hud.cmd.transcript());
        assert!(
            !a.scene.camera().parallel,
            "the Perspective view is current"
        );
        assert!(a.scene.maximized);
        // Look straight down: the Top plane.
        let cam = a.scene.camera_mut();
        cam.rotation = crate::camera::VIEW_TOP;
        a.one_view_update();
        assert_eq!(a.one_view.snapped, Some("Top"));
        assert_eq!(a.scene.camera().cplane[3], [0.0, 0.0, 1.0]);
        // Look along +y (at the Front plane's front, normal -y): Front.
        let front = crate::camera::Camera::named("Front", 100.0, 100.0)
            .unwrap()
            .rotation;
        a.scene.camera_mut().rotation = front;
        a.one_view_update();
        assert_eq!(a.one_view.snapped, Some("Front"));
        assert_eq!(a.scene.camera().cplane, crate::camera::CPLANE_FRONT);
        // Turned 30 degrees off Front: outside Angle=10, the CPlane stays.
        a.scene.camera_mut().orbit(30.0, 0.0);
        let f = a.scene.camera().forward();
        if plane_for(f, 10.0).is_none() {
            a.one_view_update();
            assert_eq!(a.one_view.snapped, None);
            assert_eq!(a.scene.camera().cplane, crate::camera::CPLANE_FRONT);
        }
        // ReturnCPlaneToTop: leaving a snap goes back to Top.
        typed(&mut a, "OneView ReturnCPlaneToTop=Yes\n");
        a.scene.camera_mut().rotation = front;
        a.one_view_update();
        assert_eq!(a.one_view.snapped, Some("Front"));
        a.scene.camera_mut().rotation = [0.9238795, 0.3826834, 0.0, 0.0];
        assert!(plane_for(a.scene.camera().forward(), 10.0).is_none());
        a.one_view_update();
        assert_eq!(a.scene.camera().cplane[3], [0.0, 0.0, 1.0]);
        // A right-drag turn runs the snap (viewnav): back near Front, it snaps there.
        a.scene.camera_mut().rotation = front;
        a.one_view.snapped = None;
        a.nav_drag(Button::Right, 1.0, 0.0, 0);
        assert_eq!(a.one_view.snapped, Some("Front"), "the drag snapped");
        // Off: no more snapping, the layout comes back.
        typed(&mut a, "OneView Enabled=No\n");
        assert!(!a.one_view.enabled && !a.scene.maximized);
        a.scene.camera_mut().rotation = crate::camera::VIEW_TOP;
        let held = a.scene.camera().cplane;
        a.one_view_update();
        assert_eq!(a.scene.camera().cplane, held, "off: unchanged");
    }

    /// A bare OneView shows the options on the prompt; clicking a Yes/No option toggles
    /// it, Angle asks its number, nothing applies before Enter, and Esc changes nothing.
    #[test]
    fn one_view_prompt_shows_the_options_and_enter_applies() {
        let mut a = app();
        let (layout, active) = (a.scene.maximized, a.scene.active);
        typed(&mut a, "OneView\n");
        assert_eq!(
            a.prompt(),
            "OneView options. Press Enter when done ( Enabled=Yes  Angle=10  \
             UpdateCPlane=Yes  ReturnCPlaneToTop=No  ViewLabel=No  MaximizePerspective=Yes ):"
        );
        assert!(!a.one_view.enabled, "nothing applies before Enter");
        typed(&mut a, "ReturnCPlaneToTop\n");
        assert!(
            a.prompt().contains("ReturnCPlaneToTop=Yes"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "Angle\n");
        assert_eq!(a.prompt(), "Snap angle in degrees (1 to 44):");
        typed(&mut a, "60\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .join("\n")
            .contains("Angle is a number from 1 to 44"));
        typed(&mut a, "25\n");
        assert!(a.prompt().contains("Angle=25"), "{}", a.prompt());
        typed(&mut a, "MaximizePerspective=No\n");
        assert!(
            a.prompt().contains("MaximizePerspective=No"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "ViewLabel\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .join("\n")
            .contains("ViewLabel is not implemented yet"));
        assert!(!a.one_view.enabled && a.one_view.angle == 10.0);
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        assert!(a.one_view.enabled);
        assert_eq!(a.one_view.angle, 25.0);
        assert!(a.one_view.return_to_top && !a.one_view.maximize_perspective);
        assert_eq!(
            (a.scene.maximized, a.scene.active),
            (layout, active),
            "MaximizePerspective=No: the layout stays"
        );
        // Again: Enabled toggled off at the prompt turns the mode off on Enter.
        typed(&mut a, "OneView\n");
        assert!(
            a.prompt().contains("Angle=25"),
            "the current values: {}",
            a.prompt()
        );
        typed(&mut a, "Enabled\n\n");
        assert!(!a.one_view.enabled);
        // Esc: nothing changes.
        typed(&mut a, "OneView\nAngle=5\n");
        a.curve_tool_escape();
        assert!(!a.one_view.enabled && a.one_view.angle == 25.0);
    }

    #[test]
    fn one_view_options_are_checked() {
        let mut a = app();
        typed(&mut a, "OneView Angle=50\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("Angle is a number from 1 to 44"), "{t}");
        assert!(!a.one_view.enabled);
        typed(&mut a, "OneView ViewLabel=Yes\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("ViewLabel is not implemented yet"), "{t}");
        typed(&mut a, "OneView Angle=44 UpdateCPlane=No\n");
        assert!(a.one_view.enabled);
        assert_eq!(a.one_view.angle, 44.0);
        a.scene.camera_mut().rotation = crate::camera::Camera::named("Front", 100.0, 100.0)
            .unwrap()
            .rotation;
        a.one_view_update();
        assert_eq!(a.one_view.snapped, None, "UpdateCPlane=No: no snapping");
    }
}
