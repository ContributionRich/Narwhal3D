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
//! Typed as one line: `OneView [Enabled=Yes|No] [Angle=<1-44>] [UpdateCPlane=Yes|No]
//! [ReturnCPlaneToTop=Yes|No] [MaximizePerspective=Yes|No]`; a bare `OneView` turns the
//! mode on (OURS: the one-line form of the option prompt).
//!
//! Not implemented yet (refused by name): ViewLabel=Yes, Named CPlanes as snap targets,
//! the Ctrl+Shift+RMB snap toggle. OURS defaults: Angle 10, the rest as the help's first
//! (Yes) entries except ReturnCPlaneToTop (No) and ViewLabel (No, not drawn yet).
use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct OneView {
    pub enabled: bool,
    pub angle: f64,
    pub update_cplane: bool,
    pub return_to_top: bool,
    pub maximize_perspective: bool,
    /// The world plane the CPlane snapped to last (None: not snapped).
    pub snapped: Option<&'static str>,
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
                "angle" => {
                    let n: f64 = v
                        .parse()
                        .map_err(|_| "OneView: Angle is a number from 1 to 44")?;
                    if !(1.0..=44.0).contains(&n) {
                        return Err("OneView: Angle is a number from 1 to 44".into());
                    }
                    s.angle = n;
                }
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
        let was = s.enabled;
        s.enabled = enabled.unwrap_or(was);
        if !s.enabled {
            s.snapped = None;
            self.one_view = s;
            if was && self.scene.maximized {
                self.scene.maximize(false);
            }
            self.hud.cmd.message("OneView: off");
            return Ok(());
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
        Ok(())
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
        typed(&mut a, "OneView\n");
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
