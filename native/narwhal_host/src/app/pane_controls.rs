// SPDX-License-Identifier: GPL-3.0-or-later
//! OURS (#1617): a pane's top-right view controls (see `crate::viewchrome`
//! [`crate::viewchrome::PaneControls`], drawn in `ui.rs`): the magnifier frames
//! the pane's objects (Zoom Extents), the `PERSP`/`ORTHO` chip toggles the pane's
//! projection, and the chip's chevron opens this little menu for the pane. Every
//! action changes only its own pane, makes it active, and is one UndoView step
//! (the press settles the view history first, as for every view change). A locked
//! pane refuses by name (`view_locked`), like the typed view commands.
use super::{cplane, App, Changed};
use crate::viewchrome::ControlHit;

/// One row of the little pane menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    Header,
    /// Perspective projection by name.
    Perspective,
    /// Parallel (orthographic) projection by name.
    Parallel,
    /// A standard world view by name.
    View(&'static str),
    ZoomExtents,
    ZoomSelected,
    Grid,
    Separator,
}

/// The standard views the little menu offers, in order.
const MENU_VIEWS: [&str; 4] = ["Top", "Front", "Right", "Perspective"];

impl App {
    /// A press on a pane control: `None` off them (the press continues to the
    /// title chrome and the viewport). Only while the pane chrome is drawn.
    pub(super) fn pane_control_press(&mut self, x: f64, y: f64) -> Option<Changed> {
        self.hud.chrome.as_ref()?;
        let (i, hit) = self.hud.pane_control_at(x, y)?;
        let k = *self.scene.visible_views().get(i)?;
        self.scene.active = k;
        self.mode = self.scene.views[k].mode;
        let changed = match hit {
            ControlHit::Zoom => {
                if self.view_locked(k) {
                    Changed {
                        redraw: true,
                        ..Default::default()
                    }
                } else {
                    let msg = self.zoom_frame(false, false);
                    self.hud.cmd.message(msg);
                    Changed {
                        redraw: true,
                        upload: true,
                        ..Default::default()
                    }
                }
            }
            ControlHit::Projection => {
                if self.view_locked(k) {
                    Changed {
                        redraw: true,
                        ..Default::default()
                    }
                } else {
                    self.toggle_pane_projection(k);
                    Changed {
                        redraw: true,
                        upload: true,
                        ..Default::default()
                    }
                }
            }
            ControlHit::Menu => self.pane_menu_open(k),
        };
        self.sync_cplane();
        self.sync();
        Some(changed)
    }

    /// Toggles pane `k` between perspective and parallel projection, keeping its
    /// rotation, target, distance and CPlane: the parallel scale is the perspective
    /// scale at the target plane, so that plane keeps its size either way. The
    /// pane's name follows the view it now labels.
    pub(super) fn toggle_pane_projection(&mut self, k: usize) {
        let v = &mut self.scene.views[k];
        v.camera.parallel = !v.camera.parallel;
        v.name = v.camera.label().to_string();
    }

    /// Sets pane `k` to the standard world view `name` (#1605, as `SetView World`
    /// has always done for the active pane): rotation and projection from the
    /// named view, target and distance kept, and the CPlane takes that world
    /// view's axes -- MEASURED help SetView World: "The named view options control
    /// if the view's projection and construction plane will be reset" (Options >
    /// View > Named views set CPlane / set projection), and for Perspective "the
    /// construction plane always stays as it is"; only the CPlane ORIENTATION
    /// changes, its origin is kept, so with the origin at (10,0,10) a typed 1,2,3
    /// after SetView World Top lands relative to (10,0,10). Returns false for a
    /// name that is no standard view (nothing changes).
    pub(super) fn set_pane_world_view(&mut self, k: usize, name: &str) -> bool {
        let Some(v) = crate::camera::NAMED_VIEWS
            .iter()
            .chain(crate::camera::OPPOSITE_VIEWS.iter())
            .find(|v| v.name.eq_ignore_ascii_case(name))
        else {
            return false;
        };
        let view = &mut self.scene.views[k];
        let cplane = view.camera.cplane;
        view.camera.set_named(v.name);
        view.camera.cplane = cplane::WORLD
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(v.name))
            .map_or(cplane, |(_, p)| [cplane[0], p[1], p[2], p[3]]);
        view.name = v.name.to_string();
        true
    }

    /// Opens pane `k`'s little menu below its controls, on the choose popup.
    fn pane_menu_open(&mut self, k: usize) -> Changed {
        let view = &self.scene.views[k];
        let parallel = view.camera.parallel;
        let label = view.camera.label();
        let grey = crate::ui::POPUP_GREYED;
        let lab = |on: bool, s: &str| format!("{} {s}", if on { "*" } else { " " });
        let mut rows: Vec<Row> = vec![Row::Header, Row::Perspective, Row::Parallel, Row::Separator];
        rows.extend(MENU_VIEWS.iter().map(|n| Row::View(n)));
        rows.push(Row::Separator);
        rows.push(Row::ZoomExtents);
        rows.push(Row::ZoomSelected);
        rows.push(Row::Separator);
        rows.push(Row::Grid);
        let labels: Vec<String> = rows
            .iter()
            .map(|r| match *r {
                Row::Header => format!("{}{label}", crate::ui::POPUP_HEADER),
                Row::Perspective => lab(!parallel, "Perspective"),
                Row::Parallel => lab(parallel, "Parallel"),
                Row::View(n) => lab(label == n, n),
                Row::ZoomExtents => lab(false, "Zoom Extents"),
                Row::ZoomSelected => {
                    if self.scene.selected.is_empty() {
                        format!("{grey}  Zoom Selected")
                    } else {
                        lab(false, "Zoom Selected")
                    }
                }
                Row::Grid => lab(view.grid.show_grid, "Grid"),
                Row::Separator => crate::ui::POPUP_SEPARATOR.to_string(),
            })
            .collect();
        let s = self.hud.chrome_state.scale;
        // Anchor at the controls' left edge, just below the chip (as the title
        // menu anchors below its chip), kept on screen.
        let i = self
            .scene
            .visible_views()
            .iter()
            .position(|&p| p == k)
            .unwrap_or(0);
        let anchor = self
            .hud
            .pane_controls(i)
            .map_or([0.0, 0.0], |c| [c.chip[0], c.chip[3] + (3.0 * s).round()]);
        let at = crate::ui::choose_fit(anchor, &labels, self.width, self.height, s);
        self.hud.choose_popup = Some((at, labels));
        self.hud.choose_menu = None;
        self.pane_menu_rows = rows;
        self.pane_menu = Some(k);
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// Runs little-menu row `row` on pane `k` (made active when the menu opened).
    pub(super) fn pane_menu_pick(&mut self, k: usize, row: usize) -> Changed {
        self.scene.active = k;
        match self.pane_menu_rows.get(row).copied() {
            Some(Row::Perspective)
            | Some(Row::Parallel)
            | Some(Row::View(_))
            | Some(Row::ZoomExtents)
            | Some(Row::ZoomSelected) => {
                if self.view_locked(k) {
                    return Changed {
                        redraw: true,
                        ..Default::default()
                    };
                }
                match self.pane_menu_rows[row] {
                    Row::Perspective => {
                        let v = &mut self.scene.views[k];
                        v.camera.parallel = false;
                        v.name = v.camera.label().to_string();
                    }
                    Row::Parallel => {
                        let v = &mut self.scene.views[k];
                        v.camera.parallel = true;
                        v.name = v.camera.label().to_string();
                    }
                    Row::View(n) => {
                        self.set_pane_world_view(k, n);
                    }
                    Row::ZoomExtents => {
                        let msg = self.zoom_frame(false, false);
                        self.hud.cmd.message(msg);
                    }
                    _ => {
                        let msg = self.zoom_frame(true, false);
                        self.hud.cmd.message(msg);
                    }
                }
            }
            Some(Row::Grid) => {
                // The panes' grids live in the document (Undo / reload), so the toggle is
                // one "Grid" transaction, as the Grid command's.
                let mut grids: Vec<_> = self.scene.views.iter().map(|v| v.grid).collect();
                grids[k].show_grid = !grids[k].show_grid;
                let on = grids[k].show_grid;
                let json = Self::grids_json(&grids);
                let msg = match self.history.authority.as_mut() {
                    None => {
                        self.scene.views[k].grid.show_grid = on;
                        format!("Grid {}", if on { "on" } else { "off" })
                    }
                    Some(a) => {
                        let mut tx = a.doc.begin("Grid");
                        match tx.set_viewport_grids(&json) {
                            Ok(()) => {
                                tx.commit();
                                self.sync_history_grids();
                                format!("Grid {}", if on { "on" } else { "off" })
                            }
                            Err(e) => format!("Grid: {}", e.message()),
                        }
                    }
                };
                self.hud.cmd.message(msg);
            }
            _ => {}
        }
        self.sync_cplane();
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, last, typed};
    use super::super::App;
    use crate::camera;
    use crate::viewchrome::ControlHit;

    /// The controls of visible pane `i`, centre of `hit`'s rect, at the drawn
    /// geometry (chrome on, as the controls are only drawn then).
    fn centre(a: &App, i: usize, hit: ControlHit) -> (f64, f64) {
        let c = a.hud.pane_controls(i).expect("pane controls");
        let r = match hit {
            ControlHit::Zoom => c.zoom,
            ControlHit::Projection => [c.chip[0], c.chip[1], c.menu[0], c.chip[3]],
            ControlHit::Menu => c.menu,
        };
        ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)
    }

    fn chrome_app() -> App {
        let mut a = four_views();
        // The 640x400 test window's panes are too narrow for the controls beside
        // their titles (the same fit rule as the real panes).
        a.resize(1280, 800);
        a.enable_chrome().unwrap();
        typed(&mut a, "ViewGizmo\n");
        a.sync();
        a
    }

    /// Two point objects with bounds [0,0,0]..[10,20,30] to frame, seeded
    /// directly (as other host tests seed display objects): Zoom reads the
    /// displayed geometry's exact bounds either way.
    fn two_points(a: &mut App) {
        for (id, p) in [(1u8, [0.0, 0.0, 0.0]), (2u8, [10.0, 20.0, 30.0])] {
            a.scene.doc.objects.push(crate::document::Object {
                id: [id; 16],
                color: [0, 0, 0, 255],
                geometry: crate::document::Geometry::Point(p),
            });
        }
        a.scene.rebuild();
        a.sync();
    }

    /// The magnifier frames only its own pane (sending it active), with the
    /// twodefault framing; through the menu, Zoom Selected frames the selection
    /// and is greyed with none.
    #[test]
    fn magnifier_and_menu_zoom_frame_only_their_pane() {
        let mut a = chrome_app();
        a.scene.active = 0;
        // Points in the document so Extents has something to frame.
        two_points(&mut a);
        let before: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        let (x, y) = centre(&a, 1, ControlHit::Zoom); // Perspective pane (visible 1)
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert_eq!(a.scene.active, 1, "the pressed pane becomes active");
        let framed = a.scene.views[1].camera;
        assert_eq!(framed.target, [5.0, 10.0, 15.0]);
        assert_ne!(framed.distance, before[1].distance);
        for (k, c) in before.iter().enumerate() {
            if k != 1 {
                assert_eq!(a.scene.views[k].camera, *c, "pane {k} untouched");
            }
        }
        // Zoom Selected is greyed with nothing selected; the pick still refuses
        // with the Zoom message and changes nothing.
        let (x, y) = centre(&a, 1, ControlHit::Menu);
        a.press_with(x, y, false, false);
        let rows = a.hud.choose_popup.clone().expect("the little menu").1;
        let pick = rows
            .iter()
            .position(|r| r.contains("Zoom Selected"))
            .unwrap();
        assert!(rows[pick].starts_with('~'), "greyed: {}", rows[pick]);
        let layout = a.scene.layout_json();
        let r = a.hud.choose_layout().unwrap().1[pick];
        a.press_with(r[0] + 3.0, r[1] + r[3] / 2.0, false, false);
        assert_eq!(
            a.scene.layout_json(),
            layout,
            "nothing selected, nothing framed"
        );
        assert!(last(&a).contains("Unable to zoom"), "{}", last(&a));
        // With a selection the same row frames just it, in this pane only.
        a.scene.selected = vec![0, 1];
        a.scene.views[1].camera.distance = 500.0;
        let other = a.scene.views[0].camera;
        let (x, y) = centre(&a, 1, ControlHit::Menu);
        a.press_with(x, y, false, false);
        let rows = a.hud.choose_popup.clone().unwrap().1;
        let r = a.hud.choose_layout().unwrap().1[rows
            .iter()
            .position(|r| r.contains("Zoom Selected"))
            .unwrap()];
        a.press_with(r[0] + 3.0, r[1] + r[3] / 2.0, false, false);
        assert_eq!(a.scene.views[1].camera.target, [5.0, 10.0, 15.0]);
        assert_eq!(a.scene.views[0].camera, other);
    }

    /// The chip toggles only its pane's projection, keeping rotation, target,
    /// distance and CPlane, and the title follows; back again restores it. One
    /// UndoView step each way.
    #[test]
    fn the_chip_toggles_projection_keeping_the_frame() {
        let mut a = chrome_app();
        // The chips are drawn: PERSP on the perspective pane, ORTHO on the rest.
        let bytes = a
            .hud
            .encode(a.width, a.height, &mut |s, _| s.len() as f64 * 7.0)
            .unwrap();
        let texts: Vec<String> = narwhal_ui_paint_wgpu::decode_v4(&bytes)
            .unwrap()
            .ops
            .iter()
            .filter_map(|o| match o {
                narwhal_ui_paint_wgpu::PaintOp::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "PERSP"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "ORTHO"), "{texts:?}");
        let k = 2; // Front, parallel by default
        a.scene.active = k;
        a.scene.views[k].camera.target = [3.0, 4.0, 5.0];
        a.scene.views[k].camera.distance = 42.0;
        a.sync();
        let (restart, dist, cplane) = {
            let c = a.scene.views[k].camera;
            (c.rotation, c.distance, c.cplane)
        };
        assert!(a.scene.views[k].camera.parallel);
        let (x, y) = centre(&a, 2, ControlHit::Projection);
        a.press_with(x, y, false, false);
        a.release(x, y);
        let c = a.scene.views[k].camera;
        assert!(!c.parallel, "ORTHO -> PERSP");
        assert_eq!(
            (c.rotation, c.distance, c.target, c.cplane),
            (restart, dist, [3.0, 4.0, 5.0], cplane)
        );
        assert_eq!(a.scene.views[k].name, "Perspective", "the title follows");
        typed(&mut a, "UndoView\n");
        assert!(a.scene.views[k].camera.parallel, "one step back");
        typed(&mut a, "RedoView\n");
        assert!(!a.scene.views[k].camera.parallel);
        // And back: the chip now reads PERSP and returns the pane to parallel.
        let (x, y) = centre(&a, 2, ControlHit::Projection);
        a.press_with(x, y, false, false);
        a.release(x, y);
        let c = a.scene.views[k].camera;
        assert!(c.parallel);
        assert_eq!(c.rotation, restart);
        assert_eq!(a.scene.views[k].name, "Front");
    }

    /// The little menu: header, ticked projection and view, Zoom Extents, and the
    /// Grid toggle for its pane only; a standard-view row is SetView World.
    #[test]
    fn the_little_menu_drives_its_pane() {
        let mut a = chrome_app();
        let k = 1; // Perspective by default
        a.scene.active = 0;
        a.sync();
        let (x, y) = centre(&a, 1, ControlHit::Menu);
        a.press_with(x, y, false, false);
        assert_eq!(a.scene.active, k);
        let rows = a.hud.choose_popup.clone().expect("the little menu").1;
        assert_eq!(rows[0], "^Perspective");
        assert_eq!(rows[1], "* Perspective");
        assert_eq!(rows[2], "  Parallel");
        assert!(rows.contains(&"* Perspective".to_string()));
        let pick = |a: &mut App, text: &str| {
            let rows = a.hud.choose_popup.clone().unwrap().1;
            let row = rows
                .iter()
                .position(|r| r.trim_start_matches(['~', '*', ' ']) == text)
                .unwrap();
            let r = a.hud.choose_layout().unwrap().1[row];
            a.press_with(r[0] + 3.0, r[1] + r[3] / 2.0, false, false);
        };
        // Parallel from the menu: perspective off, rotation kept.
        let rot = a.scene.views[k].camera.rotation;
        pick(&mut a, "Parallel");
        assert!(a.scene.views[k].camera.parallel);
        assert_eq!(a.scene.views[k].camera.rotation, rot);
        // Front: parallel Front view with the Front CPlane (kept origin).
        a.scene.views[k].camera.cplane[0] = [10.0, 0.0, 10.0];
        a.sync();
        let (x, y) = centre(&a, 1, ControlHit::Menu);
        a.press_with(x, y, false, false);
        pick(&mut a, "Front");
        let c = a.scene.views[k].camera;
        assert!(c.parallel);
        assert_eq!(a.scene.views[k].name, "Front");
        assert_eq!(c.cplane[0], [10.0, 0.0, 10.0], "the CPlane origin is kept");
        assert_eq!(&c.cplane[1..], &camera::CPLANE_FRONT[1..]);
        // Grid toggles only this pane.
        assert!(a.scene.views[k].grid.show_grid);
        let (x, y) = centre(&a, 1, ControlHit::Menu);
        a.press_with(x, y, false, false);
        let rows = a.hud.choose_popup.clone().unwrap().1;
        assert!(rows.iter().any(|r| r == "* Grid"), "{rows:?}");
        pick(&mut a, "Grid");
        assert!(!a.scene.views[k].grid.show_grid);
        assert!(
            a.scene.views[0].grid.show_grid,
            "other panes keep their grid"
        );
        assert!(last(&a).contains("Grid off"), "{}", last(&a));
    }

    /// A locked pane refuses the magnifier, the chip and the menu's view rows by
    /// name, changing nothing.
    #[test]
    fn a_locked_pane_refuses_the_controls() {
        let mut a = chrome_app();
        let k = 1;
        two_points(&mut a);
        a.scene.active = k;
        typed(&mut a, "LockViewport\n");
        assert!(a.scene.views[k].locked);
        let before = a.scene.views[k].camera;
        for hit in [ControlHit::Zoom, ControlHit::Projection] {
            let (x, y) = centre(&a, 1, hit);
            a.press_with(x, y, false, false);
            a.release(x, y);
            assert_eq!(a.scene.views[k].camera, before, "{hit:?} refused");
            assert!(last(&a).contains("locked"), "{}", last(&a));
        }
    }

    /// Off the controls a press is an ordinary viewport press (no menu, no frame
    /// change beyond activating the pane).
    #[test]
    fn a_press_off_the_controls_is_ordinary() {
        let mut a = chrome_app();
        let c = a.scene.views[1].camera;
        let (x, y) = (c.x0 + c.width / 2.0, c.y0 + c.height / 2.0);
        let before = a.scene.views[1].camera;
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert!(a.hud.choose_popup.is_none());
        assert_eq!(a.scene.views[1].camera, before);
        assert_eq!(a.scene.active, 1);
    }
}
