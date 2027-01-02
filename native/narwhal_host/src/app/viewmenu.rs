// SPDX-License-Identifier: GPL-3.0-or-later
//! The viewport title menu. MEASURED (help: user interface, main window, "Viewport
//! title"): each viewport is titled at its upper left; clicking the title activates the
//! viewport without deselecting objects, and a right click on the title shows the menu
//! of view management commands. The rows are today's app's caption menu (V15, see
//! [`ROWS`]); a row the host cannot run is greyed and reports "not implemented yet".
//! A second left press on the same pane's title within [`DOUBLE_CLICK_SECONDS`]
//! maximizes it or restores the layout (MEASURED ui.py `_shell_title_doubleclick`).
//! The title's down arrow opens the same menu and the corner button maximizes /
//! restores (MEASURED ui.py `PTR_PANE_TITLE_ARROW` / `PTR_PANE_CORNER_BUTTON`; geometry in
//! [`crate::viewchrome`]). Not implemented yet: dragging a title to move the viewport.
use super::{App, Changed};

/// MEASURED (ui.py `DOUBLE_CLICK_SECONDS`): the title double-click interval.
pub(super) const DOUBLE_CLICK_SECONDS: f64 = 0.5;

/// One row of the title menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    /// The header: the view's name (MEASURED today's caption menu, first row).
    Header,
    /// Maximize / Restore the pane.
    Maximize,
    /// A display mode by name (MEASURED ui.py `_caption_popup_rows`: the catalog modes
    /// are listed inline, the current one ticked). Greyed when the host cannot draw it.
    Display(&'static str),
    /// A row that runs a command line as if typed; greyed while the host refuses it.
    Command(&'static str, &'static str),
    /// The "Pan, Zoom, and Rotate" popup (its rows: [`SUB_ROWS`]).
    PanZoomRotate,
    /// The "Set View" popup (its rows: [`SET_VIEW_ROWS`]): the standard world
    /// views, so a pane can be turned from Top to Perspective (or back) here.
    SetView,
    /// One row of the Set View popup: a standard world view by name, run as
    /// `SetView World <name>` on the menu's pane (`set_pane_world_view`).
    SetWorldView(&'static str),
    /// Close the pane: greyed as in today's menu (typed CloseViewport closes it).
    Close,
    /// A row today's app also lists greyed: reports "not implemented yet" by name.
    Todo(&'static str),
    /// "Locked": runs LockViewport on the menu's pane (ticked while it is locked).
    Locked,
    Separator,
}

/// MEASURED narwhal3d/viewport_menu_data.py `MENUS["Viewport"]` (today's app), in its
/// order and with its separators; `display_modes_don't_localize` expands to the
/// display-mode catalog (views.DISPLAY_MODES). Routing is views.CAPTION_ACTIONS plus
/// the modes and Close Viewport the native host builds (NEW). Split Horizontal /
/// Split Vertical live in the "+" tab's menu, as in today's app (views.TAB_ADD_MENU).
pub(super) const ROWS: &[Row] = &[
    Row::Header,
    Row::Maximize,
    Row::Todo("Restore Named View"),
    Row::Separator,
    Row::Display("Wireframe"),
    Row::Display("Shaded"),
    Row::Display("Rendered"),
    Row::Display("Ghosted"),
    Row::Display("X-Ray"),
    Row::Display("Technical"),
    Row::Display("Artistic"),
    Row::Display("Pen"),
    Row::Display("Arctic"),
    Row::Display("Raytraced"),
    // OURS (#65): the newest of the built modes, after the measured rows.
    Row::Display("Monochrome"),
    Row::Separator,
    Row::Todo("Print Preview"),
    Row::Command("Flat Shade", "FlatShade"),
    Row::Todo("SubD Display Toggle"),
    Row::Command("Shade Selected Objects Only", "ShadeSelected"),
    Row::Locked,
    Row::Separator,
    Row::PanZoomRotate,
    Row::Separator,
    Row::SetView,
    Row::Command("Set CPlane", "CPlane"),
    Row::Todo("Set Camera"),
    Row::Separator,
    Row::Todo("Active Viewport"),
    Row::Todo("Viewport Layout"),
    Row::Separator,
    Row::Todo("Background Bitmap"),
    Row::Command("Grid Options...", "Grid"),
    Row::Todo("Capture"),
    Row::Separator,
];

/// The rows after [`ROWS`] (split so the array stays readable).
pub(super) const TAIL: &[Row] = &[
    Row::Close,
    Row::Separator,
    Row::Todo("Clipping plane"),
    Row::Todo("Refresh Shade"),
    Row::Todo("Display Options..."),
    Row::Command("Viewport Properties...", "ViewportProperties"),
];

/// MEASURED viewport_menu_data.py: "Pan, Zoom, and Rotate" holds one row.
pub(super) const SUB_ROWS: &[Row] = &[Row::Command("Zoom", "Zoom")];

/// The Set View popup's standard world views, in the order the `SetView World`
/// prompt offers them (MEASURED `viewport_cmds`: "Top Bottom Left Right Front
/// Back Perspective"). Picking one is `SetView World <name>` on this pane.
pub(super) const SET_VIEW_ROWS: &[Row] = &[
    Row::SetWorldView("Top"),
    Row::SetWorldView("Bottom"),
    Row::SetWorldView("Left"),
    Row::SetWorldView("Right"),
    Row::SetWorldView("Front"),
    Row::SetWorldView("Back"),
    Row::SetWorldView("Perspective"),
];

/// Which title-menu submenu is open, if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sub {
    PanZoomRotate,
    SetView,
}

/// Every top-level row, in order.
pub(super) fn all_rows() -> Vec<Row> {
    ROWS.iter().chain(TAIL.iter()).copied().collect()
}

/// Whether the native host runs `line`'s command (not on the refused list).
fn runs(line: &str) -> bool {
    let key = line
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    crate::commands::refusal(&key).is_none()
}

/// Where the title menu's frame opens: MEASURED (mouse_qa views/viewport_menus 01/02,
/// 2560x1348 at scale 1.3) today's menu border sits on the title chip's left edge and
/// 4 px (3 at scale 1) below its bottom, wherever on the chip or arrow the click was.
/// Without a drawn chip it opens at the pointer.
pub(crate) fn title_menu_anchor(chip: Option<[f64; 4]>, at: [f64; 2], s: f64) -> [f64; 2] {
    match chip {
        Some(c) => [c[0], c[3] + (3.0 * s).round()],
        None => at,
    }
}

impl App {
    /// The rows of the open title menu (the submenu while it is open).
    fn view_menu_list(&self) -> Vec<Row> {
        match self.view_menu_sub {
            Some(Sub::PanZoomRotate) => SUB_ROWS.to_vec(),
            Some(Sub::SetView) => SET_VIEW_ROWS.to_vec(),
            None => all_rows(),
        }
    }

    /// Opens a title-menu submenu beside its row (OURS: to the right,
    /// top-aligned), like the Pan, Zoom, and Rotate popup always did.
    fn view_submenu_open(
        &mut self,
        k: usize,
        row: usize,
        at: [f64; 2],
        rows: &[Row],
        sub: Sub,
    ) -> Changed {
        let all = self.view_menu_rows(k, &all_rows());
        let r = crate::ui::choose_rows(at, &all, self.hud.chrome_state.scale)[row];
        self.view_menu_sub = Some(sub);
        let labels = self.view_menu_rows(k, rows);
        let at = crate::ui::choose_fit(
            [r[0] + r[2], r[1]],
            &labels,
            self.width,
            self.height,
            self.hud.chrome_state.scale,
        );
        self.hud.choose_popup = Some((at, labels));
        self.hud.choose_menu = None;
        self.view_menu = Some(k);
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The popup labels for `rows` on pane `k`. Conventions of the choose popup
    /// ([`crate::ui::POPUP_SEPARATOR`], [`crate::ui::POPUP_GREYED`]): ticked rows
    /// start with "* ", greyed rows with the greyed mark.
    fn view_menu_rows(&self, k: usize, rows: &[Row]) -> Vec<String> {
        let v = &self.scene.views[k];
        let grey = crate::ui::POPUP_GREYED;
        let lab = |on: bool, enabled: bool, s: &str| {
            let tick = if on { "* " } else { "  " };
            if enabled {
                format!("{tick}{s}")
            } else {
                format!("{grey}{tick}{s}")
            }
        };
        rows.iter()
            .map(|r| match *r {
                Row::Header => format!("{}{}", crate::ui::POPUP_HEADER, v.camera.label()),
                Row::Maximize if self.scene.maximized => lab(false, true, "Restore"),
                Row::Maximize => lab(false, true, "Maximize"),
                Row::Display(n) => lab(v.mode.name() == n, crate::render::parse_mode(n).is_ok(), n),
                Row::Command(l, c) => lab(false, runs(c), l),
                Row::PanZoomRotate => lab(false, true, "Pan, Zoom, and Rotate  >"),
                Row::SetView => lab(false, true, "Set View  >"),
                Row::SetWorldView(n) => lab(v.camera.label() == n, true, n),
                // MEASURED today's caption menu greys Close Viewport; the typed
                // CloseViewport command still closes the pane.
                Row::Close => lab(false, false, "Close Viewport"),
                Row::Todo(l) => lab(false, false, l),
                Row::Locked => lab(v.locked, true, "Locked"),
                Row::Separator => crate::ui::POPUP_SEPARATOR.to_string(),
            })
            .collect()
    }

    /// The title double-click / corner button: maximize or restore, with today's
    /// console line (MEASURED ui.py `maximize_pane` / `restore_panes`).
    fn toggle_maximize_logged(&mut self) {
        let on = !self.scene.maximized;
        self.scene.maximize(on);
        if !on && self.scene.views.len() == 4 {
            // Today's restore re-splits the maximized area; the original area keeps the
            // bottom-left part and stays active, so the bottom-left pane (Front in the
            // default layout) is active afterwards (MEASURED run7 viewport_menus 09,
            // ui.py `_maximize_step` restore).
            let r = &self.scene.rects;
            if let Some(k) = (0..4).min_by(|&a, &b| {
                let (ra, rb) = (r.get(a), r.get(b));
                let key = |q: Option<&[f64; 4]>| q.map_or((0.0, 0.0), |q| (q[0], -q[1]));
                key(ra)
                    .partial_cmp(&key(rb))
                    .unwrap_or(std::cmp::Ordering::Equal)
            }) {
                self.scene.active = k;
            }
        }
        self.hud.cmd.message(if on {
            "Viewport maximized (double-click the title to restore)"
        } else {
            "Viewport layout restored"
        });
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
                self.toggle_maximize_logged();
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
            self.toggle_maximize_logged();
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
        self.view_menu_sub = None;
        let rows = self.view_menu_rows(k, &all_rows());
        let at = crate::ui::choose_fit(
            title_menu_anchor(
                self.hud.view_chrome(i).map(|c| c.chip),
                [x, y],
                self.hud.chrome_state.scale,
            ),
            &rows,
            self.width,
            self.height,
            self.hud.chrome_state.scale,
        );
        self.hud.choose_popup = Some((at, rows));
        self.hud.choose_menu = None;
        self.view_menu = Some(k);
        Some(Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        })
    }

    /// Runs title-menu row `row` on pane `k` (made active when the menu opened).
    pub(super) fn view_menu_pick(&mut self, k: usize, row: usize, at: [f64; 2]) -> Changed {
        self.scene.active = k;
        let rows = self.view_menu_list();
        self.view_menu_sub = None;
        let line = match rows.get(row).copied() {
            Some(Row::Display(n)) => {
                match crate::render::parse_mode(n) {
                    Ok(m) => self.set_mode(m),
                    Err(_) => self.hud.cmd.message(format!("{n} is not implemented yet")),
                }
                None
            }
            Some(Row::Maximize) => Some("MaxViewport"),
            // Greyed as in today's menu: picking it closes nothing (typed CloseViewport does).
            Some(Row::Close) => None,
            Some(Row::PanZoomRotate) => {
                return self.view_submenu_open(k, row, at, SUB_ROWS, Sub::PanZoomRotate);
            }
            Some(Row::SetView) => {
                return self.view_submenu_open(k, row, at, SET_VIEW_ROWS, Sub::SetView);
            }
            Some(Row::SetWorldView(n)) => {
                // `SetView World <n>` on this pane only (the menu made it active):
                // direction and projection from the named view, target and CPlane
                // origin kept, one UndoView step like every view change; a locked
                // pane refuses by name (`view_locked` posts the message).
                if !self.view_locked(k) {
                    self.set_pane_world_view(k, n);
                }
                None
            }
            Some(Row::Command(label, cmd)) => {
                if !runs(cmd) {
                    self.hud
                        .cmd
                        .message(format!("{label} is not implemented yet"));
                    None
                } else {
                    self.sync();
                    let actions = vec![super::ctxmenu::Action::Run(cmd.into())];
                    return self.popup_pick(actions, 0);
                }
            }
            Some(Row::Locked) => {
                // The same toggle as typed LockViewport, on this (now active) pane.
                self.sync();
                let actions = vec![super::ctxmenu::Action::Run("LockViewport".into())];
                return self.popup_pick(actions, 0);
            }
            Some(Row::Todo(label)) => {
                self.hud
                    .cmd
                    .message(format!("{label} is not implemented yet"));
                None
            }
            Some(Row::Separator) | Some(Row::Header) | None => None,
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
    use super::super::tests::{four_views, last, typed};
    use super::*;
    use crate::render::Mode;

    /// A point just inside pane `i`'s title chip's top-left corner.
    fn title(a: &App, i: usize) -> (f64, f64) {
        let c = a.hud.view_chrome(i).unwrap().chip;
        (c[0] + 4.0, c[1] + 1.0)
    }

    fn pick(a: &mut App, row: Row) {
        let (_, rows) = a.hud.choose_popup.clone().expect("the title menu");
        let list = if rows.len() == SUB_ROWS.len() {
            SUB_ROWS.to_vec()
        } else if rows.len() == SET_VIEW_ROWS.len() {
            SET_VIEW_ROWS.to_vec()
        } else {
            all_rows()
        };
        assert_eq!(rows.len(), list.len());
        let k = list.iter().position(|r| *r == row).unwrap();
        let r = a.hud.choose_layout().unwrap().1[k];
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
        assert_eq!(rows[0], "^Top", "the header names the view");
        assert_eq!(rows[1], "  Maximize");
        assert_eq!(rows[5], "* Shaded");
        pick(&mut a, Row::Display("Wireframe"));
        assert!(a.hud.choose_popup.is_none());
        let modes: Vec<Mode> = a.scene.views.iter().map(|v| v.mode).collect();
        use Mode::{Shaded as S, Wireframe as W};
        assert_eq!(modes, [W, S, S, S], "only Top changed");
        assert_eq!(a.mode, W, "the app follows the active pane");
        let (x, y) = title(&a, 1);
        a.press_with(x, y, false, false);
        assert_eq!(a.mode, S);
        typed(&mut a, "SetDisplayMode Wireframe\n");
        assert_eq!(a.scene.views[1].mode, W);
        assert_eq!(a.scene.views[2].mode, S);
        // Maximize / Restore; Close.
        open(&mut a, 0);
        pick(&mut a, Row::Maximize);
        assert!(a.scene.maximized);
        open(&mut a, 0);
        assert_eq!(a.hud.choose_popup.clone().unwrap().1[1], "  Restore");
        pick(&mut a, Row::Maximize);
        assert!(!a.scene.maximized);
        open(&mut a, 0);
        let rows = a.hud.choose_popup.clone().unwrap().1;
        let k = all_rows().iter().position(|r| *r == Row::Close).unwrap();
        assert_eq!(rows[k], "~  Close Viewport", "greyed as in today's menu");
        pick(&mut a, Row::Close);
        assert_eq!(a.scene.views.len(), 4, "a greyed row closes nothing");
        a.hud.choose_popup = None;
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
        assert_eq!(
            last(&a),
            "Viewport maximized (double-click the title to restore)",
            "today's console line"
        );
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
        assert_eq!(last(&a), "Viewport layout restored");
        let r = a.scene.rects.clone();
        let bottom_left = (0..4)
            .find(|&k| {
                (0..4).all(|j| r[k][0] <= r[j][0] && (r[j][0] > r[k][0] || r[k][1] >= r[j][1]))
            })
            .unwrap();
        assert_eq!(
            a.scene.active, bottom_left,
            "today: the bottom-left pane is active after restore"
        );
        assert_eq!(a.scene.views[bottom_left].name, "Front");
        a.scene.active = 1;
        assert_eq!(a.scene.layout_json(), before, "the layout returns exactly");
    }

    /// MEASURED run7 viewport_menus 09: maximizing Top and restoring leaves the
    /// bottom-left pane (Front) active, as today's re-split does.
    #[test]
    fn restoring_a_maximized_top_makes_front_active() {
        use std::time::{Duration, Instant};
        let mut a = four_views();
        let top = (0..4).find(|&k| a.scene.views[k].name == "Top").unwrap();
        let t0 = Instant::now();
        let (x, y) = title(&a, top);
        a.title_press_at(x, y, t0).unwrap();
        a.title_press_at(x, y, t0 + Duration::from_millis(200))
            .unwrap();
        assert!(a.scene.maximized);
        a.sync();
        let (x, y) = title(&a, 0);
        a.title_press_at(x, y, t0 + Duration::from_millis(1500))
            .unwrap();
        a.title_press_at(x, y, t0 + Duration::from_millis(1700))
            .unwrap();
        assert!(!a.scene.maximized);
        assert_eq!(a.scene.views[a.scene.active].name, "Front");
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
        assert_eq!(
            a.hud.choose_popup.clone().unwrap().1.len(),
            all_rows().len()
        );
        // MEASURED today: the menu opens on the chip's left edge just below it, not
        // at the arrow the click was on.
        let chip = a.hud.view_chrome(3).unwrap().chip;
        let s = a.hud.chrome_state.scale;
        let (at, rows) = a.hud.choose_popup.clone().unwrap();
        let fit = crate::ui::choose_fit(
            [chip[0], chip[3] + (3.0 * s).round()],
            &rows,
            a.width,
            a.height,
            s,
        );
        assert_eq!(at, fit, "kept on screen from below the chip's left edge");
        assert_eq!(at[0], chip[0]);
        assert!(!a.scene.maximized);
    }

    /// The anchor at the parity screen's scale: 4 px below the chip (MEASURED 1.3).
    #[test]
    fn title_menu_anchor_is_below_the_chip_left() {
        let chip = Some([1190.0, 233.0, 1320.0, 275.0]);
        assert_eq!(
            title_menu_anchor(chip, [1322.0, 260.0], 1.3),
            [1190.0, 279.0]
        );
        assert_eq!(
            title_menu_anchor(chip, [1322.0, 260.0], 1.0),
            [1190.0, 278.0]
        );
        assert_eq!(title_menu_anchor(None, [5.0, 6.0], 1.3), [5.0, 6.0]);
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
            rows[4..15],
            [
                "  Wireframe",
                "* Shaded",
                "  Rendered",
                "  Ghosted",
                "  X-Ray",
                "  Technical",
                "  Artistic",
                "  Pen",
                "~  Arctic",
                "~  Raytraced",
                "  Monochrome",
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
                "Artistic",
                "Monochrome"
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
            ("Monochrome", Mode::Monochrome),
        ] {
            open(&mut a, 0);
            pick(&mut a, Row::Display(n));
            assert_eq!(a.scene.views[0].mode, m);
        }
    }

    /// V15: the menu is today's caption menu (viewport_menu_data.py MENUS["Viewport"]):
    /// same labels, order and separators; rows the host cannot run are greyed and
    /// report "not implemented yet" by name; Set CPlane runs CPlane; the "Pan, Zoom,
    /// and Rotate" row opens its submenu.
    #[test]
    fn title_menu_is_todays_caption_menu() {
        let mut a = four_views();
        open(&mut a, 0);
        let rows = a.hud.choose_popup.clone().unwrap().1;
        let plain: Vec<String> = rows
            .iter()
            .map(|r| {
                r.trim_start_matches('~')
                    .trim_start_matches(['*', ' '])
                    .to_string()
            })
            .collect();
        let today = [
            "^Top",
            "Maximize",
            "Restore Named View",
            "-",
            "Wireframe",
            "Shaded",
            "Rendered",
            "Ghosted",
            "X-Ray",
            "Technical",
            "Artistic",
            "Pen",
            "Arctic",
            "Raytraced",
            "Monochrome",
            "-",
            "Print Preview",
            "Flat Shade",
            "SubD Display Toggle",
            "Shade Selected Objects Only",
            "Locked",
            "-",
            "Pan, Zoom, and Rotate  >",
            "-",
            "Set View  >",
            "Set CPlane",
            "Set Camera",
            "-",
            "Active Viewport",
            "Viewport Layout",
            "-",
            "Background Bitmap",
            "Grid Options...",
            "Capture",
            "-",
            "Close Viewport",
            "-",
            "Clipping plane",
            "Refresh Shade",
            "Display Options...",
            "Viewport Properties...",
        ];
        assert_eq!(plain, today);
        assert!(rows[2].starts_with('~'), "Restore Named View is greyed");
        assert!(!rows[24].starts_with('~'), "Set View opens its submenu");
        assert!(!rows[25].starts_with('~'), "Set CPlane runs");
        assert_eq!(
            rows[32].starts_with('~'),
            crate::commands::refusal("grid").is_some()
        );
        // A greyed row reports by name and changes nothing.
        let json = a.scene.layout_json();
        pick(&mut a, Row::Todo("Set Camera"));
        assert!(a.hud.choose_popup.is_none());
        assert_eq!(a.scene.layout_json(), json);
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l.contains("Set Camera is not implemented yet")));
        // The header picks nothing.
        open(&mut a, 0);
        let n = a.hud.cmd.transcript().len();
        pick(&mut a, Row::Header);
        assert_eq!(a.scene.layout_json(), json);
        assert_eq!(a.hud.cmd.transcript().len(), n, "the header runs nothing");
        // A separator does nothing.
        open(&mut a, 0);
        pick(&mut a, Row::Separator);
        assert!(a.hud.choose_popup.is_none());
        assert_eq!(a.scene.layout_json(), json);
        // The submenu, beside its row, holds Zoom.
        open(&mut a, 0);
        let at = a.hud.choose_popup.clone().unwrap().0;
        pick(&mut a, Row::PanZoomRotate);
        let (sub_at, sub) = a.hud.choose_popup.clone().expect("the submenu");
        assert_eq!(sub.len(), 1);
        assert!(sub[0].ends_with("Zoom"));
        assert!(sub_at[0] > at[0]);
        pick(&mut a, Row::Command("Zoom", "Zoom"));
        assert!(a.hud.choose_popup.is_none());
        assert!(!a.scene.maximized, "the submenu row is Zoom, not Maximize");
        if crate::commands::refusal("zoom").is_some() {
            let said = |s: &str| a.hud.cmd.transcript().iter().any(|l| l.contains(s));
            assert!(said("Zoom is not implemented yet"));
        }
        // Set CPlane starts CPlane, as typing it does.
        open(&mut a, 0);
        pick(&mut a, Row::Command("Set CPlane", "CPlane"));
        assert!(a.cplaning.is_some(), "CPlane is running");
    }

    /// The hamburger (title) menu's Set View submenu turns its own pane from
    /// Top to Perspective and back -- the switch the greyed row refused -- as
    /// `SetView World` does (target kept, CPlane origin kept, other panes
    /// untouched), one UndoView step; the current view is ticked.
    #[test]
    fn set_view_submenu_turns_top_to_perspective_and_back() {
        let mut a = four_views();
        let others: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        a.scene.views[0].camera.target = [3.0, 4.0, 5.0];
        a.sync();
        open(&mut a, 0); // Top pane's title menu
        pick(&mut a, Row::SetView);
        let (sub_at, sub) = a.hud.choose_popup.clone().expect("the Set View submenu");
        assert_eq!(sub.len(), SET_VIEW_ROWS.len());
        assert!(sub_at[0] > 0.0, "beside its row: {sub_at:?}");
        assert_eq!(
            sub.iter().find(|r| r.contains("Top")).unwrap(),
            &"* Top",
            "the current view is ticked: {sub:?}"
        );
        pick(&mut a, Row::SetWorldView("Perspective"));
        assert!(a.hud.choose_popup.is_none(), "the menu closes");
        let c = a.scene.views[0].camera;
        assert!(!c.parallel, "Top -> Perspective through the hamburger menu");
        assert_eq!(a.scene.views[0].name, "Perspective");
        assert_eq!(c.target, [3.0, 4.0, 5.0], "the target is kept");
        for (k, cam) in others.iter().enumerate().skip(1) {
            assert_eq!(a.scene.views[k].camera, *cam, "pane {k} untouched");
        }
        typed(&mut a, "UndoView\n");
        assert!(a.scene.views[0].camera.parallel, "one UndoView step back");
        // View history carries the camera (the pane name is not part of it, as
        // for every view change); the camera labels Top again.
        assert_eq!(a.scene.views[0].camera.label(), "Top");
        typed(&mut a, "RedoView\n");
        assert!(!a.scene.views[0].camera.parallel);
        // And back: Perspective -> Top through its own pane's menu.
        open(&mut a, 0);
        pick(&mut a, Row::SetView);
        pick(&mut a, Row::SetWorldView("Top"));
        assert!(a.scene.views[0].camera.parallel);
        assert_eq!(a.scene.views[0].name, "Top");
        // A locked pane refuses by name and keeps its view.
        typed(&mut a, "LockViewport\n");
        assert!(a.scene.views[0].locked);
        let before = a.scene.views[0].camera;
        open(&mut a, 0);
        pick(&mut a, Row::SetView);
        pick(&mut a, Row::SetWorldView("Perspective"));
        assert_eq!(a.scene.views[0].camera, before, "locked: nothing changed");
        assert!(last(&a).contains("locked"), "{}", last(&a));
    }

    /// The title menu's "Locked" row is LockViewport on its pane: it locks the
    /// pane (title "(Locked)", row ticked) and picking it again unlocks.
    #[test]
    fn locked_row_toggles_lock_viewport() {
        let mut a = four_views();
        open(&mut a, 1);
        let rows = a.hud.choose_popup.clone().unwrap().1;
        let k = all_rows().iter().position(|r| *r == Row::Locked).unwrap();
        assert!(
            !rows[k].starts_with('~'),
            "Locked is not greyed: {}",
            rows[k]
        );
        pick(&mut a, Row::Locked);
        assert!(a.scene.views[1].locked, "the menu's pane is locked");
        assert!(!a.scene.views[0].locked);
        open(&mut a, 1);
        let rows = a.hud.choose_popup.clone().unwrap().1;
        assert!(rows[k].contains("* Locked"), "ticked: {}", rows[k]);
        pick(&mut a, Row::Locked);
        assert!(!a.scene.views[1].locked, "picked again: unlocked");
    }

    /// HiDPI: at interface scale 2 the corner button is 40 px and a real press near
    /// its far edge (outside the 20 px scale-1 button) still maximizes; the title tab
    /// strip is 36 px tall.
    #[test]
    fn chrome_hits_follow_the_interface_scale() {
        let mut a = four_views();
        let one = a.hud.view_chrome(2).unwrap();
        a.hud.chrome_state.scale = 2.0;
        a.sync();
        let two = a.hud.view_chrome(2).unwrap();
        assert_eq!(two.corner[2] - two.corner[0], 40.0);
        assert_eq!(two.chip[3] - two.chip[1], 2.0 * (one.chip[3] - one.chip[1]));
        let tabs = a.hud.view_tab_boxes();
        assert_eq!(tabs[0][3] - tabs[0][1], 36.0);
        // Inside the scaled button, left of where the scale-1 button begins.
        let (x, y) = (one.corner[0] - 4.0, two.corner[1] + 30.0);
        assert!(x > two.corner[0] && y < two.corner[3]);
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert!(a.scene.maximized);
        assert_eq!(a.scene.active, 2);
    }

    /// V17: `SetDisplayMode` with `Viewport=All` sets every pane; `Viewport=Active`
    /// (the default) only the active one; a trailing word it does not know is
    /// refused by name and changes nothing.
    #[test]
    fn set_display_mode_scope_and_unknown_options() {
        let mut a = four_views();
        a.scene.active = 1;
        typed(&mut a, "SetDisplayMode Ghosted Viewport=All\n");
        assert!(a.scene.views.iter().all(|v| v.mode == Mode::Ghosted));
        typed(&mut a, "SetDisplayMode Viewport=Active Mode=Wireframe\n");
        let modes: Vec<Mode> = a.scene.views.iter().map(|v| v.mode).collect();
        use Mode::{Ghosted as G, Wireframe as W};
        assert_eq!(modes, [G, W, G, G]);
        typed(&mut a, "SetDisplayMode Shaded Bogus\n");
        assert_eq!(
            a.scene.views.iter().map(|v| v.mode).collect::<Vec<_>>(),
            modes
        );
        assert!(super::super::tests::last(&a).contains("unknown option \"Bogus\""));
        typed(&mut a, "SetDisplayMode Shaded Viewport=Some\n");
        assert_eq!(
            a.scene.views.iter().map(|v| v.mode).collect::<Vec<_>>(),
            modes
        );
        assert!(super::super::tests::last(&a).contains("Active or All"));
    }

    /// V18 (policy recorded in docs/VIEW_GIZMO.md): a gizmo end-point click and SetView
    /// both keep the camera target and distance and the selection; the gizmo keeps the
    /// pane's projection with its CPlane and name, and SetView World sets that world
    /// view's CPlane (#1605). The opt-in gizmo-in-parallel-panes preference (#1617)
    /// changes only where the gizmo is drawn, never what its click does.
    #[test]
    fn view_gizmo_and_set_view_keep_target_scale_and_selection() {
        let mut a = four_views();
        typed(&mut a, "ViewGizmo\n");
        assert!(a.hud.view_gizmo_enabled);
        a.scene.selected = vec![0];
        let k = 1; // Perspective
        {
            let c = &mut a.scene.views[k].camera;
            c.target = [3.0, 4.0, 5.0];
            c.distance = 42.0;
            c.cplane = crate::camera::CPLANE_RIGHT;
            // Looking straight down; the -Y end-point turns it to look from the front.
            c.rotation = crate::camera::VIEW_TOP;
            c.parallel = false;
        }
        a.scene.active = k;
        a.sync();
        let gizmo = &a.hud.view_gizmos.iter().find(|(p, _)| *p == k).unwrap().1;
        let (x, y) = gizmo
            .endpoint(narwhal_ui_core::view_gizmo::GizmoAxis::NegY)
            .unwrap();
        a.press_with(x, y, false, false);
        a.release(x, y);
        let c = a.scene.views[k].camera;
        assert_eq!((c.target, c.distance), ([3.0, 4.0, 5.0], 42.0));
        assert!(
            !c.parallel,
            "the gizmo keeps the pane perspective (#1617 review: projection is \
             the chip's and the menus' job, never the gizmo's)"
        );
        let back = crate::camera::rotate(c.rotation, [0.0, 0.0, 1.0]);
        assert!((back[1] + 1.0).abs() < 1e-9, "{back:?}");
        assert_eq!(
            c.cplane,
            crate::camera::CPLANE_RIGHT,
            "the gizmo keeps the CPlane"
        );
        assert_eq!(a.scene.views[k].name, "Perspective");
        assert_eq!(a.scene.selected, [0], "the gizmo keeps the selection");
        typed(&mut a, "SetView World Front\n");
        let c = a.scene.views[k].camera;
        assert_eq!((c.target, c.distance), ([3.0, 4.0, 5.0], 42.0));
        assert_eq!(
            c.cplane,
            crate::camera::CPLANE_FRONT,
            "SetView World Front sets the Front CPlane (#1605)"
        );
        assert_eq!(a.scene.views[k].name, "Front");
        assert_eq!(a.scene.selected, [0], "SetView keeps the selection");
        // Now parallel, the pane has no gizmo (the opt-in preference is off).
        assert!(a.scene.views[k].camera.parallel);
        assert!(a.hud.view_gizmos.iter().all(|(p, _)| *p != k));
    }

    /// The title menu opened from a low pane is moved up to fit the window; its
    /// separators are 9 px (ui_core popup.rs), its width fits its longest label.
    #[test]
    fn title_menu_fits_the_window() {
        let mut a = four_views();
        a.resize(1280, 800);
        let (x, y) = title(&a, 3);
        a.cursor(x, y);
        a.right_click();
        let (at, rows) = a.hud.choose_popup.clone().expect("the menu");
        // Taller than 80 % of the window (MEASURED today's ~741 px menu): the frame
        // fits at 640 px and the rows scroll inside it.
        let (f, boxes, _) = a.hud.choose_layout().unwrap();
        assert!(at[1] >= 4.0 && f[1] + f[3] <= 796.0, "{at:?} {f:?}");
        assert!(f[3] <= 0.8 * 800.0);
        assert!(at[1] < y, "moved up to fit");
        let sep = rows
            .iter()
            .position(|r| r == crate::ui::POPUP_SEPARATOR)
            .unwrap();
        assert_eq!(boxes[sep][3], 9.0);
        let longest = "~  Shade Selected Objects Only".len() as f64;
        assert!(f[2] >= longest * 0.6 * crate::ui::FONT_PX);
    }
}
