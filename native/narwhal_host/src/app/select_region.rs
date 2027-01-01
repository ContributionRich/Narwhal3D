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

/// Help MEASURED (selection_commands): InvertWindow "Selects objects completely outside",
/// InvertCrossing "completely or partially outside" the region.
const MODES: [&str; 4] = ["Window", "Crossing", "InvertWindow", "InvertCrossing"];

#[derive(Clone, Debug, Default)]
pub(super) struct Session {
    /// The points given so far, in model space.
    points: Vec<P3>,
    /// An index into [`MODES`].
    mode: usize,
    /// SelFence `Curve` (MEASURED "Select an existing curve as the selector"): the next
    /// click picks the curve.
    curve: bool,
    /// The fence curve, which is not selected by itself.
    exclude: Option<u32>,
    /// SelRectangular `SelectThroughObjects=No` (MEASURED selection_commands.htm
    /// "whether the objects or sub-objects occluded (not visible) behind others can be
    /// selected"). OURS: Yes first, as the drag window selects.
    not_through: bool,
}

impl Session {
    pub(super) fn options(&self, kind: Kind) -> Vec<String> {
        if kind == Kind::ZoomWindow {
            return Vec::new();
        }
        if kind == Kind::SelFence {
            // MEASURED (selection_commands.htm#SelFence): Curve.
            return if self.points.is_empty() && !self.curve {
                vec!["Curve".into()]
            } else {
                Vec::new()
            };
        }
        let mut o = vec![format!("SelectionMode={}", MODES[self.mode])];
        if kind == Kind::SelRectangular {
            let yes = if self.not_through { "No" } else { "Yes" };
            o.push(format!("SelectThroughObjects={yes}"));
        }
        if kind == Kind::Lasso && !self.points.is_empty() {
            // MEASURED (#Lasso): "Undo: Removes the last point of the lasso path."
            o.push("Undo".into());
        }
        o
    }

    pub(super) fn prompt(&self, kind: Kind) -> &'static str {
        match (kind, self.points.len()) {
            (Kind::SelRectangular, 0) => "First corner of selection rectangle:",
            (Kind::SelRectangular, _) => "Opposite corner:",
            (Kind::ZoomWindow, 0) => "First corner of zoom window:",
            (Kind::ZoomWindow, _) => "Opposite corner of zoom window:",
            (Kind::SelCircular, 0) => "Center of selection circle:",
            (Kind::SelCircular, _) => "Radius:",
            (Kind::SelFence, 0) if self.curve => "Select a curve as the fence:",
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
        let (kind, s) = self.region_session();
        if opt == "Undo" && kind == Kind::Lasso {
            s.points.pop();
            self.sync();
            return quiet();
        }
        if opt.eq_ignore_ascii_case("SelectThroughObjects") && kind == Kind::SelRectangular {
            match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                None => s.not_through = !s.not_through,
                Some("yes") => s.not_through = false,
                Some("no") => s.not_through = true,
                Some(_) => {
                    let m = format!("{opt} must be Yes or No");
                    return self.curve_tool_say(m, false);
                }
            }
            self.sync();
            return quiet();
        }
        if opt == "Curve" && kind == Kind::SelFence {
            s.curve = true;
            self.ask_curve_tool();
            return quiet();
        }
        match value {
            None => s.mode = (s.mode + 1) % MODES.len(),
            Some(v) => match MODES.iter().position(|m| m.eq_ignore_ascii_case(&v)) {
                Some(k) => s.mode = k,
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
        let (points, mode, not_through) = (s.points.clone(), s.mode, s.not_through);
        // An inverted mode is the complement of the other plain mode: outside completely =
        // not touching; outside partly or completely = not wholly inside.
        let invert = mode >= 2;
        let crossing = matches!(mode, 1 | 2);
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
                scene.region(&view, &hs::Region::Fence(px.clone()), false)
            }
            _ => {
                if px.len() < 3 {
                    return self.curve_tool_end(
                        format!("{name}: a lasso needs three points; nothing selected"),
                        false,
                    );
                }
                scene.region(&view, &hs::Region::Polygon(px.clone()), !crossing)
            }
        };
        let hits: Vec<u128> = if invert && kind != Kind::SelFence {
            scene
                .objects
                .iter()
                .filter(|o| !o.hidden && !o.locked && !hits.contains(&o.id))
                .map(|o| o.id)
                .collect()
        } else {
            hits
        };
        // SelectThroughObjects=No: in a shaded view an object counts only where some of
        // what it draws inside the rectangle is in sight (OURS: its vertices, segment
        // middles and triangle centres; its own faces do not hide it).
        let hits: Vec<u128> = match (not_through, self.mode.opaque()) {
            (true, true) => {
                let (lo, hi) = (
                    [px[0][0].min(px[1][0]), px[0][1].min(px[1][1])],
                    [px[0][0].max(px[1][0]), px[0][1].max(px[1][1])],
                );
                let shaded = &*self.scene.shaded;
                let seen = |id: u128, p: P3| {
                    crate::snap::project(&cam, p).is_some_and(|(x, y)| {
                        (lo[0]..=hi[0]).contains(&x) && (lo[1]..=hi[1]).contains(&y)
                    }) && crate::snap::snap_visible(&cam, Some(shaded), p, Some(id as u32))
                };
                let mid = |a: P3, b: P3| {
                    [
                        (a[0] + b[0]) / 2.0,
                        (a[1] + b[1]) / 2.0,
                        (a[2] + b[2]) / 2.0,
                    ]
                };
                hits.into_iter()
                    .filter(|&id| {
                        scene.objects.iter().find(|o| o.id == id).is_some_and(|o| {
                            let d = &o.display;
                            d.points.iter().any(|&p| seen(id, p))
                                || d.polylines.iter().any(|l| {
                                    l.iter().any(|&p| seen(id, p))
                                        || l.windows(2).any(|w| seen(id, mid(w[0], w[1])))
                                })
                                || d.triangles.iter().any(|t| {
                                    let c = [0, 1, 2].map(|i| (t[0][i] + t[1][i] + t[2][i]) / 3.0);
                                    seen(id, c) || t.iter().any(|&p| seen(id, p))
                                })
                        })
                    })
                    .collect()
            }
            _ => hits,
        };
        let exclude = self.region_session().1.exclude;
        let before = self.scene.selected.len();
        for h in hits {
            let k = h as u32;
            if Some(k) != exclude && !self.scene.selected.contains(&k) {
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
    /// Whether SelFence waits for its curve.
    pub(super) fn sel_fence_wants_curve(&self) -> bool {
        self.crv_tool
            .as_ref()
            .is_some_and(|r| r.kind == Kind::SelFence && r.select_region.curve)
    }

    /// SelFence `Curve`: the picked curve, followed from its exact form within the
    /// document tolerance, is the fence (OURS: the curve itself is left out).
    pub(super) fn sel_fence_curve_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(k) = self.pick_object(x, y) else {
            return quiet();
        };
        let Some(Geometry::Curve(c)) = self
            .scene
            .doc
            .objects
            .get(k as usize)
            .map(|o| o.geometry.clone())
        else {
            return self.curve_tool_say("SelFence: the fence must be a curve".into(), false);
        };
        let tol = self.model_tolerance().max(1e-6);
        let Some(points) = crate::app::sel_boundary::follow(&c, tol / 4.0) else {
            return self.curve_tool_say("SelFence: the curve cannot be read".into(), false);
        };
        let (_, s) = self.region_session();
        s.points = points;
        s.curve = false;
        s.exclude = Some(k);
        self.select_region_run(None)
    }
}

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
