// SPDX-License-Identifier: GPL-3.0-or-later
//! OURS (#1617): a pane's top-right view controls (see `crate::viewchrome`
//! [`crate::viewchrome::PaneControls`], drawn in `ui.rs`): the magnifier frames
//! the pane's objects (Zoom Extents), the `PERSP`/`ORTHO` chip toggles the pane's
//! Perspective pane's look (a plain toggle, no menu; the chip is only on that
//! pane). Every action changes only its own pane, makes it active, and is one UndoView step
//! (the press settles the view history first, as for every view change). A locked
//! pane refuses by name (`view_locked`), like the typed view commands.
use super::{cplane, App, Changed};
use crate::viewchrome::ControlHit;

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
        };
        self.sync_cplane();
        self.sync();
        Some(changed)
    }

    /// Toggles pane `k` between a perspective and a parallel (orthographic) look,
    /// keeping its rotation, target, distance, CPlane AND name: the parallel scale
    /// is the perspective scale at the target plane, so that plane keeps its size
    /// either way. The chip is only on the Perspective pane, which stays the
    /// Perspective view (title, orbiting drag, gizmo) in both looks.
    pub(super) fn toggle_pane_projection(&mut self, k: usize) {
        let v = &mut self.scene.views[k];
        v.camera.parallel = !v.camera.parallel;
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
            ControlHit::Projection => c.chip,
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
    /// default framing.
    #[test]
    fn magnifier_frames_only_its_pane() {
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
    }

    /// The chip is drawn and hit only on the Perspective pane; every pane keeps
    /// its magnifier.
    #[test]
    fn the_chip_is_only_on_the_perspective_pane() {
        let mut a = chrome_app();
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
        assert_eq!(
            texts.iter().filter(|t| *t == "PERSP").count(),
            1,
            "{texts:?}"
        );
        assert!(!texts.iter().any(|t| t == "ORTHO"), "{texts:?}");
        for i in 0..4 {
            let c = a.hud.pane_controls(i).expect("pane controls");
            assert_eq!(c.chip_shown, i == 1, "pane {i}");
            let (x, y) = centre(&a, i, ControlHit::Projection);
            let hit = c.hit(x, y);
            assert_eq!(hit.is_some(), i == 1, "pane {i}: {hit:?}");
            let (x, y) = centre(&a, i, ControlHit::Zoom);
            assert_eq!(c.hit(x, y), Some(ControlHit::Zoom), "pane {i}");
        }
        // A plain toggle button: no chevron drawn, and a press on the chip's
        // right end toggles instead of opening a menu.
        let c = a.hud.pane_controls(1).unwrap();
        let (x, y) = (c.chip[2] - 2.0, (c.chip[1] + c.chip[3]) / 2.0);
        assert_eq!(c.hit(x, y), Some(ControlHit::Projection));
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert!(a.hud.choose_popup.is_none(), "no menu opens");
        assert!(
            a.scene.views[1].camera.parallel,
            "the chip's right end toggles"
        );
    }

    /// The chip flips only the Perspective pane's look: rotation, target,
    /// distance, CPlane and the name/title all stay; in the parallel look the
    /// pane still orbits on a plain right drag and keeps its gizmo; back again
    /// restores the perspective look. One UndoView step each way.
    #[test]
    fn the_chip_toggles_the_look_keeping_the_perspective_view() {
        let mut a = chrome_app();
        let k = 1; // Perspective
        a.scene.active = 0;
        a.scene.views[k].camera.target = [3.0, 4.0, 5.0];
        a.scene.views[k].camera.distance = 42.0;
        a.sync();
        let before = a.scene.views[k].camera;
        assert!(!before.parallel);
        let (x, y) = centre(&a, 1, ControlHit::Projection);
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert_eq!(a.scene.active, k);
        let c = a.scene.views[k].camera;
        assert!(c.parallel, "PERSP -> ORTHO");
        assert_eq!(
            (c.rotation, c.distance, c.target, c.cplane),
            (
                before.rotation,
                before.distance,
                before.target,
                before.cplane
            )
        );
        assert_eq!(a.scene.views[k].name, "Perspective", "the view is kept");
        a.sync();
        assert_eq!(a.hud.marks.views[1].1, "Perspective", "and its title");
        assert!(
            a.hud.marks.tabs.iter().any(|t| t.0 == "Perspective"),
            "and its tab"
        );
        assert!(
            a.hud.view_gizmos.iter().any(|(p, _)| *p == k),
            "the gizmo stays in the parallel look"
        );
        typed(&mut a, "UndoView\n");
        assert!(!a.scene.views[k].camera.parallel, "one step back");
        typed(&mut a, "RedoView\n");
        assert!(a.scene.views[k].camera.parallel);
        // A plain right drag still orbits (not pans) in the parallel look.
        assert_eq!(
            a.nav_action(crate::buttons::Button::Right, 0),
            camera::Nav::Rotate
        );
        a.nav_drag(crate::buttons::Button::Right, 40.0, 0.0, 0);
        let orbited = a.scene.views[k].camera;
        assert_ne!(orbited.rotation, before.rotation, "it orbits");
        assert!(orbited.parallel, "still the parallel look");
        a.sync();
        assert_eq!(a.hud.marks.views[1].1, "Perspective");
        // And back: the chip reads ORTHO and restores the perspective look.
        a.sync();
        let (x, y) = centre(&a, 1, ControlHit::Projection);
        a.press_with(x, y, false, false);
        a.release(x, y);
        let c = a.scene.views[k].camera;
        assert!(!c.parallel);
        assert_eq!(c.rotation, orbited.rotation, "the same camera");
        assert_eq!(a.scene.views[k].name, "Perspective");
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
