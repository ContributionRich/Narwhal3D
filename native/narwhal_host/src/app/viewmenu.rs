// SPDX-License-Identifier: GPL-3.0-or-later
//! The viewport title menu. MEASURED (help: user_interface/rhino_window, "Viewport
//! title"): each viewport is titled at its upper left; clicking the title activates the
//! viewport without deselecting objects, and a right click on the title shows the menu
//! of view management commands. The rows here are the ones the native host implements
//! (OURS: the selection and their order); each runs the same code as its command.
//! A second left press on the same pane's title within [`DOUBLE_CLICK_SECONDS`]
//! maximizes it or restores the layout (MEASURED ui.py `_shell_title_doubleclick`).
//! The title's down arrow opens the same menu and the corner button maximizes /
//! restores (MEASURED ui.py `PTR_PANE_TITLE_ARROW` / `PTR_PANE_CORNER_BUTTON`; geometry in
//! [`crate::viewchrome`]). Not implemented yet: dragging a title to move the viewport.
use super::{App, Changed};

/// MEASURED (ui.py `DOUBLE_CLICK_SECONDS`): the title double-click interval.
pub(super) const DOUBLE_CLICK_SECONDS: f64 = 0.5;

/// The rows of the title menu for a pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    Projection,
    /// A display mode by catalog name (MEASURED ui.py caption menu: the display modes
    /// are listed inline, the current one marked; unbuilt ones refuse by name).
    Display(&'static str),
    Maximize,
    SplitHorizontal,
    SplitVertical,
    Close,
}

pub(super) const ROWS: [Row; 13] = [
    Row::Projection,
    Row::Display("Wireframe"),
    Row::Display("Shaded"),
    Row::Display("Rendered"),
    Row::Display("Ghosted"),
    Row::Display("X-Ray"),
    // NEW natively (not in the Blender app's catalog menu).
    Row::Display("Technical"),
    Row::Display("Pen"),
    Row::Display("Artistic"),
    Row::Maximize,
    Row::SplitHorizontal,
    Row::SplitVertical,
    Row::Close,
];

impl App {
    /// The menu's labels for pane `k`; the pane's current display mode is ticked.
    fn view_menu_rows(&self, k: usize) -> Vec<String> {
        let v = &self.scene.views[k];
        let tick = |on: bool, s: &str| format!("{}{s}", if on { "* " } else { "  " });
        ROWS.iter()
            .map(|r| match r {
                Row::Projection if v.camera.parallel => "Perspective".into(),
                Row::Projection => "Parallel".into(),
                Row::Display(n) => tick(v.mode.name() == *n, n),
                Row::Maximize if self.scene.maximized => "Restore".into(),
                Row::Maximize => "Maximize".into(),
                Row::SplitHorizontal => "Split Horizontal".into(),
                Row::SplitVertical => "Split Vertical".into(),
                Row::Close => "Close Viewport".into(),
            })
            .collect()
    }

    /// A left press on a viewport title: activates that viewport and nothing else.
    pub(super) fn title_press(&mut self, x: f64, y: f64) -> Option<Changed> {
        self.title_press_at(x, y, std::time::Instant::now())
    }

    /// [`App::title_press`] at time `now`: a double click toggles maximize.
    pub(super) fn title_press_at(
        &mut self,
        x: f64,
        y: f64,
        now: std::time::Instant,
    ) -> Option<Changed> {
        let (i, hit) = self.hud.view_chrome_at(x, y)?;
        let k = *self.scene.visible_views().get(i)?;
        match hit {
            crate::viewchrome::Hit::Corner => {
                // set_active_pane + toggle_maximize
                self.last_title = None;
                self.scene.active = k;
                let on = !self.scene.maximized;
                self.scene.maximize(on);
                self.mode = self.scene.views[k].mode;
                self.sync_cplane();
                self.sync();
                return Some(Changed {
                    redraw: true,
                    upload: true,
                    ..Default::default()
                });
            }
            crate::viewchrome::Hit::Arrow => {
                self.last_title = None;
                return self.title_menu(x, y);
            }
            crate::viewchrome::Hit::Chip => {}
        }
        let double = matches!(self.last_title, Some((t, p)) if p == k
            && now.duration_since(t).as_secs_f64() <= DOUBLE_CLICK_SECONDS);
        self.activate_at(x, y);
        if double {
            self.last_title = None;
            self.scene.active = k;
            let on = !self.scene.maximized;
            self.scene.maximize(on);
        } else {
            self.last_title = Some((now, k));
        }
        self.sync();
        Some(Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        })
    }

    /// A right click on a viewport title: activates it and opens its menu.
    pub(super) fn title_menu(&mut self, x: f64, y: f64) -> Option<Changed> {
        let i = self.hud.view_title_at(x, y)?;
        let k = *self.scene.visible_views().get(i)?;
        self.scene.active = k;
        self.sync_cplane();
        self.sync();
        self.hud.choose_popup = Some(([x, y], self.view_menu_rows(k)));
        self.view_menu = Some(k);
        Some(Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        })
    }

    /// Runs title-menu row `row` on pane `k` (made active when the menu opened).
    pub(super) fn view_menu_pick(&mut self, k: usize, row: usize) -> Changed {
        self.scene.active = k;
        let line = match ROWS.get(row) {
            Some(Row::Projection) => {
                let c = &mut self.scene.views[k].camera;
                c.parallel = !c.parallel;
                None
            }
            Some(Row::Display(n)) => {
                match crate::render::parse_mode(n) {
                    Ok(m) => self.set_mode(m),
                    Err(msg) => self.hud.cmd.message(msg),
                }
                None
            }
            Some(Row::Maximize) => Some("MaxViewport"),
            Some(Row::SplitHorizontal) => Some("SplitViewportHorizontal"),
            Some(Row::SplitVertical) => Some("SplitViewportVertical"),
            Some(Row::Close) => Some("CloseViewport"),
            None => None,
        };
        if let Some(Some(Err(msg))) = line.map(|l| self.view_command(l)) {
            self.hud.cmd.message(msg);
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
    use super::super::tests::{four_views, typed};
    use super::*;
    use crate::render::Mode;
    use narwhal_ui_core::layer_popup::menu_row;

    /// A point just inside pane `i`'s title chip's top-left corner (keeps the menus
    /// these tests open clear of the pane divider: a press there goes to the divider
    /// before an open popup -- V01's precedence residual, not this file's).
    fn title(a: &App, i: usize) -> (f64, f64) {
        let c = a.hud.view_chrome(i).unwrap().chip;
        (c[0] + 4.0, c[1] + 1.0)
    }

    fn pick(a: &mut App, row: Row) {
        let (at, rows) = a.hud.choose_popup.clone().expect("the title menu");
        assert_eq!(rows.len(), ROWS.len());
        let k = ROWS.iter().position(|r| *r == row).unwrap();
        let r = menu_row(at, k);
        a.press_with(r[0] + 5.0, r[1] + r[3] / 2.0, false, false);
    }

    fn open(a: &mut App, i: usize) {
        let (x, y) = title(a, i);
        a.cursor(x, y);
        a.right_click();
    }

    #[test]
    fn title_menu_sets_the_panes_mode_projection_and_layout() {
        let mut a = four_views();
        a.scene.selected = vec![0];
        // A click on a title activates its viewport and keeps the selection.
        let (x, y) = title(&a, 2);
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert_eq!(a.scene.active, 2);
        assert_eq!(a.scene.selected, [0]);
        assert!(a.hud.choose_popup.is_none());
        // Right click on Top's title: the menu, Top active.
        open(&mut a, 0);
        assert_eq!(a.scene.active, 0);
        let rows = a.hud.choose_popup.clone().unwrap().1;
        assert_eq!(
            rows[0], "Perspective",
            "Top is parallel: offers Perspective"
        );
        assert_eq!(rows[2], "* Shaded");
        pick(&mut a, Row::Display("Wireframe"));
        assert!(a.hud.choose_popup.is_none());
        let modes: Vec<Mode> = a.scene.views.iter().map(|v| v.mode).collect();
        use Mode::{Shaded as S, Wireframe as W};
        assert_eq!(modes, [W, S, S, S], "only Top changed");
        assert_eq!(a.mode, W, "the app follows the active pane");
        // Activating another pane: the app's mode follows it.
        let (x, y) = title(&a, 1);
        a.press_with(x, y, false, false);
        assert_eq!(a.mode, S);
        // SetDisplayMode changes only the active pane.
        typed(&mut a, "SetDisplayMode Wireframe\n");
        assert_eq!(a.scene.views[1].mode, W);
        assert_eq!(a.scene.views[2].mode, S);
        // Projection toggles.
        open(&mut a, 0);
        pick(&mut a, Row::Projection);
        assert!(!a.scene.views[0].camera.parallel);
        // Split copies the pane, mode included; Maximize / Restore; Close.
        open(&mut a, 0);
        pick(&mut a, Row::SplitVertical);
        assert_eq!(a.scene.views.len(), 5);
        assert_eq!(a.scene.views[4].mode, W);
        let i = a
            .scene
            .visible_views()
            .iter()
            .position(|&k| k == 4)
            .unwrap();
        open(&mut a, i);
        pick(&mut a, Row::Maximize);
        assert!(a.scene.maximized);
        open(&mut a, 0);
        let maximize = ROWS.iter().position(|r| *r == Row::Maximize).unwrap();
        assert_eq!(a.hud.choose_popup.clone().unwrap().1[maximize], "Restore");
        pick(&mut a, Row::Maximize);
        assert!(!a.scene.maximized);
        open(&mut a, 0);
        pick(&mut a, Row::SplitHorizontal);
        assert_eq!(a.scene.views.len(), 6);
        open(&mut a, 0);
        pick(&mut a, Row::Close);
        assert_eq!(a.scene.views.len(), 5);
        // A click outside the menu closes it and changes nothing.
        open(&mut a, 0);
        let json = a.scene.layout_json();
        a.press_with(1.0, a.height as f64 - 1.0, false, false);
        assert!(a.hud.choose_popup.is_none());
        assert_eq!(a.scene.layout_json(), json);
        assert!(json.contains("\"mode\":\"wireframe\""));
    }

    /// Double-clicking a title maximizes that pane to the whole area; double-clicking
    /// it again restores the layout exactly (rects, cameras, CPlanes, active pane).
    /// Slow clicks, or clicks on two different titles, do not.
    #[test]
    fn double_clicking_a_title_maximizes_and_restores() {
        use std::time::{Duration, Instant};
        let mut a = four_views();
        let before = a.scene.layout_json();
        let t0 = Instant::now();
        let (x, y) = title(&a, 2);
        a.title_press_at(x, y, t0).unwrap();
        a.title_press_at(x, y, t0 + Duration::from_millis(600))
            .unwrap();
        assert!(
            !a.scene.maximized,
            "a slow second click is not a double click"
        );
        let (x1, y1) = title(&a, 1);
        a.title_press_at(x1, y1, t0 + Duration::from_millis(700))
            .unwrap();
        a.title_press_at(x, y, t0 + Duration::from_millis(800))
            .unwrap();
        assert!(
            !a.scene.maximized,
            "two different titles are not a double click"
        );
        a.title_press_at(x, y, t0 + Duration::from_millis(1000))
            .unwrap();
        assert!(a.scene.maximized);
        assert_eq!(a.scene.active, 2);
        assert_eq!(a.scene.visible_views(), [2]);
        let c = a.scene.views[2].camera;
        assert_eq!(
            [c.x0, c.y0, c.width, c.height],
            a.scene.area,
            "fills the area"
        );
        a.sync();
        let (x, y) = title(&a, 0);
        a.title_press_at(x, y, t0 + Duration::from_millis(2000))
            .unwrap();
        a.title_press_at(x, y, t0 + Duration::from_millis(2300))
            .unwrap();
        assert!(!a.scene.maximized);
        assert_eq!(a.scene.active, 2);
        a.scene.active = 1;
        assert_eq!(a.scene.layout_json(), before, "the layout returns exactly");
    }

    /// The corner button maximizes its pane and restores the layout; the title arrow
    /// opens the title menu; both through the real left-press path, at the drawn
    /// geometry, keeping the selection.
    #[test]
    fn corner_button_and_title_arrow() {
        let mut a = four_views();
        a.scene.selected = vec![0];
        let before = a.scene.layout_json();
        let centre = |r: [f64; 4]| ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
        let (x, y) = centre(a.hud.view_chrome(2).unwrap().corner);
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert!(a.scene.maximized);
        assert_eq!(a.scene.active, 2);
        assert_eq!(a.scene.visible_views(), [2]);
        assert!(a.hud.marks.maximized, "the button now shows Restore");
        assert_eq!(a.hud.view_chrome(0).unwrap().glyph.len(), 6);
        let (x, y) = centre(a.hud.view_chrome(0).unwrap().corner);
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert!(!a.scene.maximized);
        assert_eq!(a.scene.active, 2, "restore keeps the pane active");
        assert_eq!(a.scene.selected, [0]);
        a.scene.active = 1;
        assert_eq!(a.scene.layout_json(), before);
        // The arrow: the title menu for that pane, nothing else changes.
        let (x, y) = centre(a.hud.view_chrome(3).unwrap().arrow);
        a.press_with(x, y, false, false);
        assert_eq!(a.scene.active, 3);
        assert_eq!(a.view_menu, Some(3));
        assert_eq!(a.hud.choose_popup.clone().unwrap().1.len(), ROWS.len());
        assert!(!a.scene.maximized);
    }

    /// Off a title, a right click is still Enter (repeats the last command).
    #[test]
    fn right_click_off_a_title_is_enter() {
        let mut a = four_views();
        let c = a.scene.views[0].camera;
        a.cursor(c.x0 + c.width / 2.0, c.y0 + c.height / 2.0);
        a.right_click();
        assert!(a.hud.choose_popup.is_none());
    }

    /// The title menu lists the Blender app's five catalog display modes (MEASURED ui.py
    /// caption menu over views.DISPLAY_MODES), ticks the pane's, sets an implemented one
    /// and sets the natively built X-Ray (NEW; the Blender app refuses it).
    #[test]
    fn title_menu_lists_every_catalog_display_mode() {
        let mut a = four_views();
        open(&mut a, 0);
        let rows = a.hud.choose_popup.clone().unwrap().1;
        assert_eq!(
            rows[1..6],
            [
                "  Wireframe",
                "* Shaded",
                "  Rendered",
                "  Ghosted",
                "  X-Ray"
            ]
        );
        pick(&mut a, Row::Display("Ghosted"));
        assert_eq!(a.scene.views[0].mode, Mode::Ghosted);
        // The Display panel lists the implemented ones (ui.py `_draw_display_panel`).
        assert_eq!(
            a.hud.chrome_state.display.modes,
            [
                "Wireframe",
                "Shaded",
                "Rendered",
                "Ghosted",
                "X-Ray",
                "Technical",
                "Pen",
                "Artistic"
            ]
        );
        assert_eq!(a.hud.chrome_state.display.viewports[0].1, "Ghosted");
        open(&mut a, 0);
        pick(&mut a, Row::Display("Rendered"));
        assert_eq!(a.scene.views[0].mode, Mode::Rendered);
        open(&mut a, 0);
        // NEW natively: X-Ray (the Blender app refuses it).
        pick(&mut a, Row::Display("X-Ray"));
        assert_eq!(a.scene.views[0].mode, Mode::XRay);
        for (n, m) in [
            ("Technical", Mode::Technical),
            ("Pen", Mode::Pen),
            ("Artistic", Mode::Artistic),
        ] {
            open(&mut a, 0);
            pick(&mut a, Row::Display(n));
            assert_eq!(a.scene.views[0].mode, m);
        }
    }
}
