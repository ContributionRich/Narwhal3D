//! SPDX-License-Identifier: GPL-3.0-or-later
//! SelRectangular, SelCircular, SelFence and Lasso (#1729-#1732): select by a region
//! drawn in the active viewport (`narwhal_host_select::Region`).
//!
//! The region is tested against the same projected display the drag window tests, so a
//! command gives what the mouse gesture gives. `SelectionMode=Window` takes what lies
//! wholly inside, `Crossing` what touches it; a fence takes what it crosses.
//!
//! OURS: what is found is added to the selection, as SelWindow does, and a group comes
//! whole; the wording; a typed circle radius is in model units at the centre's depth.
use super::*;
use narwhal_host_select as hs;

const MODES: [&str; 2] = ["Window", "Crossing"];

#[derive(Clone, Debug, Default)]
pub(super) struct Session {
    /// The points given so far, in model space.
    points: Vec<P3>,
    crossing: bool,
}

impl Session {
    pub(super) fn options(&self, kind: Kind) -> Vec<String> {
        if kind == Kind::SelFence || kind == Kind::ZoomWindow {
            return Vec::new();
        }
        vec![format!(
            "SelectionMode={}",
            MODES[usize::from(self.crossing)]
        )]
    }

    pub(super) fn prompt(&self, kind: Kind) -> &'static str {
        match (kind, self.points.len()) {
            (Kind::SelRectangular, 0) => "First corner of selection rectangle:",
            (Kind::SelRectangular, _) => "Opposite corner:",
            (Kind::ZoomWindow, 0) => "First corner of zoom window:",
            (Kind::ZoomWindow, _) => "Opposite corner of zoom window:",
            (Kind::SelCircular, 0) => "Center of selection circle:",
            (Kind::SelCircular, _) => "Radius:",
            (Kind::SelFence, 0) => "First fence point:",
            (Kind::SelFence, _) => "Next fence point. Press Enter when done:",
            (_, 0) => "First lasso point:",
            _ => "Next lasso point. Press Enter when done:",
        }
    }

    /// What is drawn so far, with the cursor as the next point.
    pub(super) fn wires(&self, kind: Kind, cursor: Option<P3>) -> Vec<Vec<P3>> {
        let mut pts = self.points.clone();
        pts.extend(cursor);
        if kind == Kind::Lasso && pts.len() > 2 {
            pts.push(pts[0]);
        }
        if pts.len() < 2 {
            return Vec::new();
        }
        vec![pts]
    }
}

impl App {
    fn region_session(&mut self) -> (Kind, &mut Session) {
        let r = self.crv_tool.as_mut().expect("running");
        (r.kind, &mut r.select_region)
    }

    /// A typed answer that is no option: a point, a radius, or Enter.
    pub(super) fn select_region_input(&mut self, text: &str) -> Changed {
        let (kind, s) = self.region_session();
        let n = s.points.len();
        if text.is_empty() {
            return match kind {
                Kind::SelFence | Kind::Lasso if n > 0 => self.select_region_run(None),
                _ => self.curve_tool_cancel(),
            };
        }
        if let (Kind::SelCircular, 1, Ok(r)) = (kind, n, text.parse::<f64>()) {
            return self.select_region_run(Some(r));
        }
        match typed_point(text) {
            Some(q) => self.select_region_point(q),
            None => self.curve_tool_say(format!("Unknown answer \"{text}\""), false),
        }
    }

    pub(super) fn select_region_point(&mut self, q: P3) -> Changed {
        let (kind, s) = self.region_session();
        let n = s.points.len();
        if matches!(
            kind,
            Kind::SelRectangular | Kind::SelCircular | Kind::ZoomWindow
        ) && n == 1
        {
            s.points.push(q);
            return self.select_region_run(None);
        }
        s.points.push(q);
        self.sync();
        quiet()
    }

    pub(super) fn select_region_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let (_, s) = self.region_session();
        match value {
            None => s.crossing = !s.crossing,
            Some(v) => match MODES.iter().position(|m| m.eq_ignore_ascii_case(&v)) {
                Some(k) => s.crossing = k == 1,
                None => {
                    let all = MODES.join(", ");
                    return self.curve_tool_say(format!("{opt} must be one of {all}"), false);
                }
            },
        }
        self.sync();
        quiet()
    }

    /// The region is complete (`radius`: a typed circle radius in model units).
    fn select_region_run(&mut self, radius: Option<f64>) -> Changed {
        let (kind, s) = self.region_session();
        let (points, crossing) = (s.points.clone(), s.crossing);
        let name = kind.name();
        let cam = self.scene.views[self.scene.active].camera;
        let px: Vec<[f64; 2]> = points
            .iter()
            .filter_map(|&p| crate::snap::project(&cam, p).map(|(x, y)| [x, y]))
            .collect();
        if px.len() != points.len() {
            return self.curve_tool_say(format!("{name}: a point is behind the view"), false);
        }
        let same = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-9;
        if kind == Kind::ZoomWindow {
            return self.zoom_window_run(px[0], px[1]);
        }
        let view = crate::mouse::view(&cam);
        let scene = self.select_scene(crate::mouse::Gesture::Whole);
        let hits = match kind {
            Kind::SelRectangular => {
                let (a, b) = (px[0], px[1]);
                if same(a, b) || a[0] == b[0] || a[1] == b[1] {
                    self.region_session().1.points.truncate(1);
                    return self.curve_tool_say(
                        format!("{name}: the rectangle has no area; nothing selected"),
                        false,
                    );
                }
                let mode = if crossing {
                    hs::DragMode::Crossing
                } else {
                    hs::DragMode::Window
                };
                scene.rectangle(&view, a, b, mode)
            }
            Kind::SelCircular => {
                let c = px[0];
                let r = match radius {
                    Some(r) if r.is_finite() && r > 0.0 => {
                        let [x, _, _] = cam.view_axes();
                        let p = points[0];
                        let edge = [p[0] + x[0] * r, p[1] + x[1] * r, p[2] + x[2] * r];
                        crate::snap::project(&cam, edge)
                            .map_or(0.0, |(ex, ey)| (ex - c[0]).hypot(ey - c[1]))
                    }
                    Some(_) => 0.0,
                    None => (px[1][0] - c[0]).hypot(px[1][1] - c[1]),
                };
                if r.is_nan() || r <= 0.0 {
                    let (_, s) = self.region_session();
                    s.points.truncate(1);
                    return self
                        .curve_tool_say(format!("{name}: the radius must be above zero"), false);
                }
                scene.region(&view, &hs::Region::Circle(c, r), !crossing)
            }
            Kind::SelFence => {
                if px.len() < 2 {
                    return self.curve_tool_end(
                        format!("{name}: a fence needs two points; nothing selected"),
                        false,
                    );
                }
                scene.region(&view, &hs::Region::Fence(px), false)
            }
            _ => {
                if px.len() < 3 {
                    return self.curve_tool_end(
                        format!("{name}: a lasso needs three points; nothing selected"),
                        false,
                    );
                }
                scene.region(&view, &hs::Region::Polygon(px), !crossing)
            }
        };
        let before = self.scene.selected.len();
        for h in hits {
            let k = h as u32;
            if !self.scene.selected.contains(&k) {
                self.scene.selected.push(k);
            }
        }
        self.scene.selected.sort_unstable();
        let added = self.scene.selected.len() - before;
        let plural = if added == 1 { "" } else { "s" };
        self.curve_tool_end(format!("{added} object{plural} added to selection."), false);
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }
}

#[cfg(test)]
#[path = "select_region_tests.rs"]
mod tests;

impl App {
    /// ZoomWindow (#1821): the window between window pixels `a` and `b` of the active view
    /// fills the view. The point of the target plane under the window's centre becomes the
    /// target, and the distance shrinks by the window's larger share of the view, so the
    /// view keeps its direction (and a perspective view its lens). Camera only: no Undo.
    fn zoom_window_run(&mut self, a: [f64; 2], b: [f64; 2]) -> Changed {
        let pane = self.scene.active;
        let cam = self.scene.views[pane].camera;
        let (w, h) = ((a[0] - b[0]).abs(), (a[1] - b[1]).abs());
        if w < 1e-9 || h < 1e-9 || cam.width <= 0.0 || cam.height <= 0.0 {
            self.region_session().1.points.truncate(1);
            return self.curve_tool_say(
                "ZoomWindow: the window has no area; the view is unchanged".into(),
                false,
            );
        }
        match zoomed_to_window(&cam, a, b) {
            Some(c) => self.scene.views[pane].camera = c,
            None => {
                return self.curve_tool_end(
                    "ZoomWindow: the window centre does not meet the target plane".into(),
                    false,
                )
            }
        }
        let mut changed = self.curve_tool_end("ZoomWindow".into(), false);
        changed.redraw = true;
        changed
    }
}

/// The camera `cam` zoomed so the pixel window `a`..`b` fills it (None when the ray
/// through the window centre misses the target plane).
pub(super) fn zoomed_to_window(
    cam: &crate::camera::Camera,
    a: [f64; 2],
    b: [f64; 2],
) -> Option<crate::camera::Camera> {
    let (w, h) = ((a[0] - b[0]).abs(), (a[1] - b[1]).abs());
    let k = (w / cam.width).max(h / cam.height);
    let (o, d) = cam.ray((a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0);
    let n = cam.forward();
    let denom: f64 = (0..3).map(|i| d[i] * n[i]).sum();
    if !denom.is_finite() || denom.abs() < 1e-12 || !(k.is_finite() && k > 0.0) {
        return None;
    }
    let t: f64 = (0..3).map(|i| (cam.target[i] - o[i]) * n[i]).sum::<f64>() / denom;
    let mut c = *cam;
    c.target = [0, 1, 2].map(|i| o[i] + d[i] * t);
    c.distance *= k;
    Some(c)
}
