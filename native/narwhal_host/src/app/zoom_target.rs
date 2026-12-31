//! SPDX-License-Identifier: GPL-3.0-or-later
//! ZoomTarget (#1822): Zoom's Target option as its own command.
//!
//! MEASURED (commands/zoom.htm, Target; ZT is its alias): pick a location for the view
//! centre; a rectangular window forms with that point at its centre and defines the zoom;
//! the picked point becomes the view's target, so a rotation afterwards turns about it.
//!
//! Camera only: the viewing direction stays, the target becomes the picked centre and the
//! distance is chosen so the whole window just fits the viewport (`UndoView` takes it
//! back); the document is not touched and no Undo step is recorded. Esc leaves the view as
//! it was.
//!
//! OURS: the window's size is read in the view's own axes, so a corner off the plane
//! through the centre counts by its offset across the screen; a window with no width and
//! no height is refused; the wording.
use super::*;

const NAME: &str = "ZoomTarget";

pub(super) fn prompt(r: &Running) -> &'static str {
    if r.points.is_empty() {
        "Center of the view:"
    } else {
        "Corner of the zoom window:"
    }
}

/// The camera `c` looking at `center` so that a window reaching `corner` just fits; `None`
/// for a window with no size.
pub(super) fn zoomed(
    c: &crate::camera::Camera,
    center: P3,
    corner: P3,
) -> Option<crate::camera::Camera> {
    let [x, y, _] = c.view_axes();
    let d = sub(corner, center);
    let along = |a: P3| (d[0] * a[0] + d[1] * a[1] + d[2] * a[2]).abs();
    let (hx, hy) = (along(x), along(y));
    if hx.max(hy) <= 1e-12 || c.width <= 0.0 || c.height <= 0.0 {
        return None;
    }
    let mut out = *c;
    out.target = center;
    // Units per pixel are proportional to the distance (both projections), so the
    // window's half size over the viewport's half size in units scales it.
    let per = c.units_per_pixel_at(c.distance);
    let (w, h) = (c.width * per / 2.0, c.height * per / 2.0);
    let k = (hx / w).max(hy / h);
    out.distance = c.distance * k;
    (out.distance.is_finite() && out.distance > 0.0).then_some(out)
}

impl App {
    pub(super) fn zoom_target_point(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let Some(&center) = r.points.first() else {
            r.points.push(q);
            self.sync();
            return quiet();
        };
        let pane = self.scene.active;
        match zoomed(&self.scene.views[pane].camera, center, q) {
            Some(c) => {
                self.scene.views[pane].camera = c;
                self.curve_tool_end(String::new(), false)
            }
            None => self.curve_tool_say(format!("{NAME}: the window has no size"), false),
        }
    }

    pub(super) fn zoom_target_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_cancel();
        }
        match typed_point(text) {
            Some(q) => self.zoom_target_point(q),
            None => self.curve_tool_say(format!("Unknown answer \"{text}\""), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use crate::camera::Camera;

    fn camera(a: &App) -> Camera {
        *a.scene.camera()
    }

    fn dot(a: P3, b: P3) -> f64 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    /// The window's larger share of the viewport after the zoom: 1 when it just fits.
    fn share(c: &Camera, center: P3, corner: P3) -> f64 {
        let [x, y, _] = c.view_axes();
        let d = sub(corner, center);
        let per = c.units_per_pixel_at(c.distance);
        (dot(d, x).abs() / (c.width * per / 2.0)).max(dot(d, y).abs() / (c.height * per / 2.0))
    }

    /// A wide and a tall window: each must just fit by its own larger side.
    fn check(setup: fn() -> App) {
        for corner in [[7., -1., 1.], [3.5, 2., 1.]] {
            check_one(setup(), corner);
        }
    }

    fn check_one(mut a: App, corner: P3) {
        let before = camera(&a);
        let steps = |a: &App| a.history.authority.as_ref().map(|h| h.doc.undo_count());
        let n = steps(&a);
        typed(&mut a, "ZoomTarget\n");
        assert_eq!(a.prompt(), "Center of the view:");
        typed(&mut a, "3,-2,1\n");
        assert_eq!(a.prompt(), "Corner of the zoom window:");
        typed(
            &mut a,
            &format!("{},{},{}\n", corner[0], corner[1], corner[2]),
        );
        assert!(a.crv_tool.is_none());
        let c = camera(&a);
        assert_eq!(c.target, [3., -2., 1.], "the picked centre is the target");
        assert_eq!(c.rotation, before.rotation, "the direction stays");
        assert!((share(&c, [3., -2., 1.], corner) - 1.0).abs() < 1e-9);
        assert_eq!(steps(&a), n, "no document Undo step");
        typed(&mut a, "UndoView\n");
        assert_eq!(camera(&a).target, before.target);
    }

    fn parallel() -> App {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        let v = a.scene.active;
        a.scene.views[v].camera.parallel = true;
        a
    }

    #[test]
    fn zoom_target_parallel_view() {
        check(parallel);
    }

    fn perspective() -> App {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        let v = a.scene.active;
        let c = &mut a.scene.views[v].camera;
        c.parallel = false;
        c.orbit(37.0, 21.0);
        a
    }

    #[test]
    fn zoom_target_perspective_view() {
        check(perspective);
    }

    /// MEASURED: Zoom's Target option is the same command.
    #[test]
    fn zoom_target_from_zoom() {
        let mut a = app();
        typed(&mut a, "Zoom Target\n");
        assert_eq!(a.prompt(), "Center of the view:");
    }

    /// Esc after the centre leaves the view as it was; a window with no size is refused.
    #[test]
    fn zoom_target_esc_and_no_size() {
        let mut a = app();
        let before = camera(&a);
        typed(&mut a, "ZoomTarget\n3,-2,1\n3,-2,1\n");
        assert_eq!(
            a.hud.cmd.transcript().last().unwrap(),
            "ZoomTarget: the window has no size"
        );
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        let c = camera(&a);
        assert_eq!(
            (c.target, c.distance, c.rotation),
            (before.target, before.distance, before.rotation)
        );
    }
}
