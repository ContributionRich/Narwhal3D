// SPDX-License-Identifier: GPL-3.0-or-later
//! View commands the host runs itself (#1303, parity V11/V12): Zoom and Plan.
//!
//! Ported from `narwhal3d/commands.py` (`ZoomCmd`, `PlanCmd`): the same options, the
//! same report lines, view-only (no Undo record, no document change).
//!
//! * `Zoom` -- a bare Zoom frames everything (Extents). Typed options on the same line:
//!   `Extents`, `Selected`, `All` (then Extents / Selected / 1to1 for every viewport),
//!   `1to1` (parallel views at the assumed 96 DPI, model units through the document
//!   unit). The frame is the union of the objects' EXACT bounds (host_document
//!   `exact_bounds`; a curve's tight box, a point, a mesh's vertices), never a display
//!   mesh. `Dynamic` is the interactive drag zoom (`ZoomCmd._begin_dynamic`): hold the
//!   left button in a viewport and drag up/down (pure_core `dynamic_zoom_step`, the
//!   function today's app calls); release or Enter ends it, Esc restores the start view.
//!   A press in another viewport restarts from that viewport. `In` / `Out` zoom the
//!   active view one wheel step; `Factor <n>` divides its distance by `n` (help Zoom).
//! * `Plan` -- the active view looks straight down its CPlane Z in parallel
//!   projection, screen X along CPlane X (pure_core `cplane_plan_quaternion`), target at
//!   the CPlane origin, the zoom distance kept.
use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;

/// A running Zoom Dynamic session (`ZoomCmd._dynamic_state`).
#[derive(Clone, Copy, Debug)]
pub(super) struct ZoomDyn {
    pane: usize,
    start: crate::camera::Camera,
    drag_y: Option<f64>,
    moved: bool,
    /// DollyZoom (#1800): the drag changes the lens and the distance together.
    dolly: bool,
}

impl ZoomDyn {
    pub(super) fn dragging(&self) -> bool {
        self.drag_y.is_some()
    }
}

const DYN_PROMPT: &str = "Zoom Dynamic (hold left mouse button and drag up/down, Esc to cancel):";
const DOLLY_PROMPT: &str =
    "DollyZoom (hold left mouse button and drag up/down to change the lens, Esc to cancel):";

fn format_lens(lens: f64) -> String {
    narwhal_command_core::text::format_num((lens * 1000.0).round() / 1000.0)
}

/// `views.ASSUMED_SCREEN_DPI` (OURS #64: assumed, not monitor-calibrated).
const ASSUMED_DPI: f64 = 96.0;

#[cfg(test)]
pub(super) fn names() -> Vec<&'static str> {
    vec!["Zoom", "Plan"]
}

fn view_changed() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

/// The exact box of one displayed object's geometry, when the document cannot give one.
pub(super) fn geometry_bounds(g: &Geometry) -> Option<[f64; 6]> {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut grow = |p: P3| {
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    };
    match g {
        Geometry::Point(p) => grow(*p),
        Geometry::Curve(c) => {
            let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
            let b = narwhal_pure_core::bounding_box::nurbs_curve_bounding_box(&n)?;
            grow([b[0], b[1], b[2]]);
            grow([b[3], b[4], b[5]]);
        }
        Geometry::Mesh { vertices, .. } => vertices.iter().for_each(|v| grow(*v)),
        _ => return None,
    }
    lo[0]
        .is_finite()
        .then_some([lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]])
}

impl App {
    /// The union of the exact bounds of `rows` (indices into the displayed objects).
    pub(super) fn view_bounds(&self, rows: &[usize]) -> Option<(P3, P3)> {
        let doc = self.history.authority.as_ref().map(|a| &a.doc);
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for &k in rows {
            let Some(o) = self.scene.doc.objects.get(k) else {
                continue;
            };
            let b = geometry_bounds(&o.geometry)
                .or_else(|| doc.and_then(|d| d.exact_bounds(hd::Id(o.id)).ok()));
            if let Some(b) = b {
                for i in 0..3 {
                    lo[i] = lo[i].min(b[i]);
                    hi[i] = hi[i].max(b[i + 3]);
                }
            }
        }
        lo[0].is_finite().then_some((lo, hi))
    }

    /// DollyZoom (#1800): in the active perspective viewport the lens changes and the
    /// camera moves along its view direction so the target plane keeps its size. A
    /// drag up/down sets it (as Zoom Dynamic; Enter or release ends, Esc restores);
    /// `Lens=<mm>` on the line sets the lens at once (OURS). Camera only: no Undo step.
    pub(super) fn dolly_zoom_command(&mut self, rest: &str) -> Changed {
        self.hud.cmd.set_last("DollyZoom");
        let pane = self.scene.active;
        if self.scene.views[pane].camera.parallel {
            self.hud.cmd.message(
                "DollyZoom: the active viewport is parallel; it needs a perspective viewport",
            );
            self.sync();
            return view_changed();
        }
        let rest = rest.trim();
        if !rest.is_empty() {
            let lens = rest
                .split_once('=')
                .filter(|(k, _)| k.trim().eq_ignore_ascii_case("Lens"))
                .and_then(|(_, v)| v.trim().parse::<f64>().ok())
                .filter(|l| (crate::camera::LENS_MIN_MM..=crate::camera::LENS_MAX_MM).contains(l));
            let msg = match lens {
                Some(l) if l == self.scene.views[pane].camera.lens => {
                    "DollyZoom: view unchanged".to_string()
                }
                Some(l) => {
                    self.scene.views[pane].camera.dolly_zoom(l);
                    self.scene.refresh_wires();
                    format!("DollyZoom: lens {} mm", format_lens(l))
                }
                None => format!(
                    "DollyZoom: unknown option {} (Lens=<mm> from {} to {})",
                    narwhal_command_core::text::repr(rest),
                    crate::camera::LENS_MIN_MM,
                    crate::camera::LENS_MAX_MM
                ),
            };
            self.hud.cmd.message(msg);
            self.sync();
            return view_changed();
        }
        self.zoomdyn = Some(ZoomDyn {
            pane,
            start: self.scene.views[pane].camera,
            drag_y: None,
            moved: false,
            dolly: true,
        });
        self.hud.cmd.message(DOLLY_PROMPT);
        self.sync();
        view_changed()
    }

    /// Zoom / Plan typed on the command line (options on the same line).
    pub(super) fn zoom_plan_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.split_whitespace();
        let word = words.next()?.trim_start_matches(['_', '-', '!']);
        if word.eq_ignore_ascii_case("Plan") {
            self.hud.cmd.set_last("Plan");
            let msg = self.plan_view();
            self.hud.cmd.message(msg);
            self.sync();
            return Some(view_changed());
        }
        if !word.eq_ignore_ascii_case("Zoom") {
            return None;
        }
        self.hud.cmd.set_last("Zoom");
        let options = [
            "Extents", "Selected", "All", "1to1", "Dynamic", "Factor", "In", "Out", "Target",
        ];
        let mut every = false;
        let mut msg = None;
        while let Some(w) = words.next() {
            let w = w.trim_start_matches('_');
            let hits: Vec<&str> = options
                .iter()
                .copied()
                .filter(|o| o.to_ascii_lowercase().starts_with(&w.to_ascii_lowercase()))
                .collect();
            let option = match hits.as_slice() {
                [one] => *one,
                _ => {
                    msg = Some(format!(
                        "Zoom: unknown option {}",
                        narwhal_command_core::text::repr(w)
                    ));
                    break;
                }
            };
            match option {
                "All" => every = true,
                // MEASURED (help Zoom, Target): the same as ZoomTarget.
                "Target" => return self.curve_tool_command("ZoomTarget"),
                "Extents" => {
                    msg = Some(self.zoom_frame(false, every));
                    break;
                }
                "Selected" => {
                    msg = Some(self.zoom_frame(true, every));
                    break;
                }
                "1to1" => {
                    msg = Some(self.zoom_1to1(every));
                    break;
                }
                // Help Zoom: In / Out zoom the active view one step (the wheel's step,
                // OURS: View Options' scale factor is not modelled); Factor > 1 zooms
                // in, between 0 and 1 out, by that amount.
                "In" | "Out" => {
                    let k = if option == "In" { 1.0 } else { -1.0 };
                    let pane = self.scene.active;
                    self.scene.views[pane].camera.zoom(k);
                    msg = Some(format!("Zoom {option}"));
                    break;
                }
                "Factor" => {
                    let f = words.next().and_then(|t| t.parse::<f64>().ok());
                    msg = Some(match f {
                        Some(f) if f.is_finite() && f > 0.0 => {
                            let pane = self.scene.active;
                            self.scene.views[pane].camera.distance /= f;
                            format!("Zoom Factor {f}")
                        }
                        _ => "Zoom Factor: type a factor greater than 0 on the line \
                              (Zoom Factor 2); the factor prompt is not implemented yet"
                            .into(),
                    });
                    break;
                }
                _ => {
                    let pane = self.scene.active;
                    self.zoomdyn = Some(ZoomDyn {
                        pane,
                        start: self.scene.views[pane].camera,
                        drag_y: None,
                        moved: false,
                        dolly: false,
                    });
                    self.hud.cmd.message(
                        "Zoom Dynamic: hold left mouse button and drag up/down to zoom (Esc to cancel)",
                    );
                    self.hud.cmd.message(DYN_PROMPT);
                    self.sync();
                    return Some(view_changed());
                }
            }
        }
        // A bare Zoom (or `Zoom All` alone) does Extents, the default behaviour.
        let msg = msg.unwrap_or_else(|| self.zoom_frame(false, every));
        self.hud.cmd.message(msg);
        self.sync();
        Some(view_changed())
    }

    /// Zoom Dynamic press at window pixel (x, y): `None` when no session runs.
    pub(super) fn zoom_dynamic_press(&mut self, x: f64, y: f64) -> Option<Changed> {
        let z = self.zoomdyn.as_mut()?;
        let Some(k) = self.scene.view_at(x, y) else {
            return Some(Changed::default());
        };
        if z.dolly && self.scene.views[k].camera.parallel {
            self.hud
                .cmd
                .message("DollyZoom: this viewport is parallel; it needs a perspective viewport");
            return Some(view_changed());
        }
        if k != z.pane {
            // `on_dynamic_press` with another area: that pane's state is captured.
            z.pane = k;
            z.start = self.scene.views[k].camera;
            z.moved = false;
        }
        z.drag_y = Some(y);
        Some(Changed::default())
    }

    /// One drag update: the distance from the start by pointer-y (pure_core).
    pub(super) fn zoom_dynamic_drag(&mut self, y: f64) -> Option<Changed> {
        let z = self.zoomdyn.as_mut()?;
        let y0 = z.drag_y?;
        let step = narwhal_pure_core::zoom_dynamic::dynamic_zoom_step(
            z.start.distance,
            z.start.target,
            y - y0,
        )?;
        z.moved = true;
        let cam = &mut self.scene.views[z.pane].camera;
        if z.dolly {
            // Up the drag lengthens the lens as Zoom Dynamic moves closer.
            let lens = z.start.lens * z.start.distance / step.new_distance;
            *cam = z.start;
            cam.dolly_zoom(lens);
        } else {
            cam.distance = step.new_distance;
        }
        Some(view_changed())
    }

    /// Release (or Enter): the session ends with today's report line.
    pub(super) fn zoom_dynamic_release(&mut self) -> Option<Changed> {
        let z = self.zoomdyn.take()?;
        if z.dolly {
            let lens = self.scene.views[z.pane].camera.lens;
            self.hud.cmd.message(match z.moved {
                true => format!("DollyZoom: lens {} mm", format_lens(lens)),
                false => "DollyZoom: view unchanged".to_string(),
            });
            self.sync();
            return Some(view_changed());
        }
        self.hud.cmd.message(if z.moved {
            "Zoom Dynamic complete (view Undo is not implemented yet)"
        } else {
            "Zoom Dynamic: view unchanged"
        });
        self.sync();
        Some(view_changed())
    }

    /// Esc: the starting view comes back.
    pub(super) fn zoom_dynamic_cancel(&mut self) -> Changed {
        let mut dolly = false;
        if let Some(z) = self.zoomdyn.take() {
            self.scene.views[z.pane].camera = z.start;
            dolly = z.dolly;
        }
        self.hud.cmd.message(if dolly {
            "DollyZoom cancelled"
        } else {
            "Zoom cancelled"
        });
        self.sync();
        view_changed()
    }

    pub(super) fn zoom_frame(&mut self, selected: bool, every: bool) -> String {
        let rows: Vec<usize> = if selected {
            self.scene.selected.iter().map(|&k| k as usize).collect()
        } else {
            (0..self.scene.doc.objects.len()).collect()
        };
        let some = if every { "some views" } else { "" };
        let unable = |what: &str| {
            if every {
                format!("Unable to zoom {some} - no objects are {what}.")
            } else {
                format!("Unable to zoom - no objects are {what}.")
            }
        };
        if rows.is_empty() {
            return unable(if selected { "selected" } else { "visible" });
        }
        let Some((lo, hi)) = self.view_bounds(&rows) else {
            return unable(if selected { "selected" } else { "visible" });
        };
        let panes: Vec<usize> = if every {
            (0..self.scene.views.len()).collect()
        } else {
            vec![self.scene.active]
        };
        for p in panes {
            self.scene.views[p].camera.view_all(lo, hi);
        }
        let what = if selected { "selection" } else { "extents" };
        if every {
            format!("Zoomed all viewports to {what}")
        } else {
            format!("Zoomed to {what}")
        }
    }

    fn zoom_1to1(&mut self, every: bool) -> String {
        let code = self
            .history
            .authority
            .as_ref()
            .map_or(0, |a| a.doc.units().0);
        let mm = super::measure::meters_per_unit(code) * 1000.0;
        if !(mm.is_finite() && mm > 0.0) {
            return "Zoom 1to1: model unit scale is unavailable; view unchanged".into();
        }
        // Pixels per model unit at 1:1 on an assumed 96 DPI screen.
        let target = ASSUMED_DPI / 25.4 * mm;
        let panes: Vec<usize> = if every {
            (0..self.scene.views.len()).collect()
        } else {
            vec![self.scene.active]
        };
        let (mut scaled, mut perspective) = (0, 0);
        for p in panes {
            let cam = &mut self.scene.views[p].camera;
            if !cam.parallel {
                perspective += 1;
                continue;
            }
            cam.distance *= cam.pixels_per_unit() / target;
            scaled += 1;
        }
        if scaled == 0 {
            if !every && perspective > 0 {
                return "Zoom 1to1: active view is perspective; 1:1 scale applies to parallel \
                        views only"
                    .into();
            }
            return "Unable to zoom 1to1 - no usable parallel viewport found".into();
        }
        let what = if every {
            "Zoomed all parallel viewports to 1:1"
        } else {
            "Zoomed to 1:1"
        };
        format!("{what} (assumed 96 DPI; not monitor-calibrated)")
    }

    fn plan_view(&mut self) -> String {
        let cam = self.scene.camera_mut();
        let [origin, x, y, _] = cam.cplane;
        match narwhal_pure_core::cplane_ops::cplane_plan_quaternion(x, y) {
            Ok(q) => {
                cam.rotation = q;
                cam.target = origin;
                cam.parallel = true;
                "Plan view aligned to active CPlane".into()
            }
            Err(_) => "Plan: the active CPlane is degenerate; view unchanged".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    #[test]
    fn every_command_is_host_run_and_not_refused() {
        for n in names() {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            assert!(crate::commands::refusal(&n.to_lowercase()).is_none(), "{n}");
        }
    }

    #[test]
    fn zoom_extents_selected_all_and_1to1() {
        let mut a = app();
        typed(&mut a, "Zoom\n");
        assert_eq!(last(&a), "Unable to zoom - no objects are visible.");
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n100,100,0\n104,100,0\n");
        let before = a.scene.views.iter().map(|v| v.camera).collect::<Vec<_>>();
        a.scene.selected = vec![0];
        typed(&mut a, "Zoom Selected\n");
        assert_eq!(last(&a), "Zoomed to selection");
        let c = a.scene.camera();
        assert!(
            narwhal_command_core::text::dist(c.target, [2.0, 0.0, 0.0]) < 1e-9,
            "{:?}",
            c.target
        );
        let other = (0..a.scene.views.len())
            .find(|&i| i != a.scene.active)
            .unwrap();
        assert_eq!(
            a.scene.views[other].camera, before[other],
            "only the active view moves"
        );
        assert_eq!(a.scene.selected, vec![0], "selection kept");
        typed(&mut a, "Zoom All Extents\n");
        assert_eq!(last(&a), "Zoomed all viewports to extents");
        for v in &a.scene.views {
            assert!(narwhal_command_core::text::dist(v.camera.target, [52.0, 50.0, 0.0]) < 1e-9);
            // today's Blender view_all distance (Camera::view_all): largest side 104.
            let (w, h) = v.camera.region_size();
            let want = 104.0 / 2.0 * 1.4 / 0.72 * (w / h).max(h / w);
            assert!(
                (v.camera.distance - want).abs() < 1e-9,
                "{}",
                v.camera.distance
            );
        }
        a.scene.selected.clear();
        typed(&mut a, "Zoom Selected\n");
        assert_eq!(last(&a), "Unable to zoom - no objects are selected.");
        // 1to1 on the parallel Top view: 96 px per inch, 1 mm units.
        a.scene.active = a
            .scene
            .views
            .iter()
            .position(|v| v.camera.parallel)
            .unwrap();
        typed(&mut a, "Zoom 1to1\n");
        assert!(last(&a).starts_with("Zoomed to 1:1"), "{}", last(&a));
        let ppu = a.scene.camera().pixels_per_unit();
        assert!((ppu - 96.0 / 25.4).abs() < 1e-9, "{ppu}");
        assert_eq!(a.scene.doc.objects.len(), 2, "view only");
    }

    /// Zoom In / Out: one wheel step on the active view; Factor 2 halves the distance,
    /// 0.5 doubles it; a missing or non-positive factor changes nothing.
    #[test]
    fn zoom_in_out_and_factor() {
        let mut a = app();
        let d0 = a.scene.camera().distance;
        let other = (0..a.scene.views.len())
            .find(|&i| i != a.scene.active)
            .unwrap();
        let o0 = a.scene.views[other].camera;
        typed(&mut a, "Zoom In\n");
        assert_eq!(last(&a), "Zoom In");
        let d1 = a.scene.camera().distance;
        assert!(d1 < d0, "{d1} < {d0}");
        typed(&mut a, "Zoom Out\n");
        assert!((a.scene.camera().distance - d0).abs() < 1e-9 * d0);
        typed(&mut a, "Zoom Factor 2\n");
        assert_eq!(last(&a), "Zoom Factor 2");
        assert!((a.scene.camera().distance - d0 / 2.0).abs() < 1e-9 * d0);
        typed(&mut a, "Zoom Factor 0.5\n");
        assert!((a.scene.camera().distance - d0).abs() < 1e-9 * d0);
        for bad in ["Zoom Factor\n", "Zoom Factor 0\n", "Zoom Factor -3\n"] {
            typed(&mut a, bad);
            assert!(last(&a).contains("greater than 0"), "{bad}: {}", last(&a));
            assert!((a.scene.camera().distance - d0).abs() < 1e-9 * d0, "{bad}");
        }
        assert_eq!(a.scene.views[other].camera, o0, "only the active view");
    }

    /// Zoom Dynamic: a left drag in the pane scales its distance by pure_core's step;
    /// release reports; Esc restores the start view; a press elsewhere restarts there.
    #[test]
    fn zoom_dynamic_drags_the_distance_and_esc_restores() {
        let mut a = app();
        let k = a.scene.active;
        let c0 = a.scene.views[k].camera;
        let (cx, cy) = (c0.x0 + c0.width / 2.0, c0.y0 + c0.height / 2.0);
        typed(&mut a, "Zoom Dynamic\n");
        assert_eq!(last(&a), DYN_PROMPT);
        a.press_with(cx, cy, false, false);
        a.cursor(cx, cy - 40.0);
        let want =
            narwhal_pure_core::zoom_dynamic::dynamic_zoom_step(c0.distance, c0.target, -40.0)
                .unwrap()
                .new_distance;
        assert_ne!(want, c0.distance);
        assert_eq!(a.scene.views[k].camera.distance, want);
        a.release(cx, cy - 40.0);
        assert_eq!(
            last(&a),
            "Zoom Dynamic complete (view Undo is not implemented yet)"
        );
        assert!(a.zoomdyn.is_none());
        assert_eq!(a.scene.views[k].camera.distance, want, "kept");
        // Esc mid-drag restores the starting view.
        typed(&mut a, "Zoom Dynamic\n");
        a.press_with(cx, cy, false, false);
        a.cursor(cx, cy + 90.0);
        assert_ne!(a.scene.views[k].camera.distance, want);
        typed(&mut a, "\u{1b}");
        assert_eq!(a.scene.views[k].camera.distance, want);
        // Enter without a drag: view unchanged.
        typed(&mut a, "Zoom Dynamic\n\n");
        assert_eq!(last(&a), "Zoom Dynamic: view unchanged");
        assert!(a.zoomdyn.is_none());
    }

    #[test]
    fn plan_looks_down_the_cplane() {
        let mut a = app();
        let p = a
            .scene
            .views
            .iter()
            .position(|v| !v.camera.parallel)
            .unwrap();
        a.scene.active = p;
        let distance = a.scene.camera().distance;
        typed(&mut a, "Plan\n");
        assert_eq!(last(&a), "Plan view aligned to active CPlane");
        let c = *a.scene.camera();
        assert!(c.parallel);
        assert_eq!(c.distance, distance, "zoom kept");
        // The world Top CPlane: the same orientation as the Top view.
        let top = crate::camera::Camera::named("Top", c.width, c.height).unwrap();
        let same = (0..4).all(|i| (c.rotation[i] - top.rotation[i]).abs() < 1e-12)
            || (0..4).all(|i| (c.rotation[i] + top.rotation[i]).abs() < 1e-12);
        assert!(same, "{:?} vs {:?}", c.rotation, top.rotation);
        // Screen X follows CPlane X on a rotated CPlane.
        let mut front = crate::camera::CPLANE_FRONT;
        front[0] = [5.0, 0.0, 3.0];
        a.scene.camera_mut().cplane = front;
        typed(&mut a, "Plan\n");
        let c = *a.scene.camera();
        let fwd = c.forward();
        assert_eq!(c.target, [5.0, 0.0, 3.0], "target at the CPlane origin");
        assert!(
            narwhal_command_core::text::dist(fwd, [0.0, 1.0, 0.0]) < 1e-12,
            "looks down -z of Front: {fwd:?}"
        );
    }
}
