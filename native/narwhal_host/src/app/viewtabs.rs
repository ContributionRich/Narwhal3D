// SPDX-License-Identifier: GPL-3.0-or-later
//! The viewport tab strip. MEASURED (help: user_interface/cad_window, "Viewport tabs":
//! "Viewport tabs are located at the bottom of the main viewport frame by default. Each
//! model and layout viewport has a tab. The tabs allow you to switch between viewports
//! especially when a viewport is maximized"; ui.py `viewport_tab_click` /
//! `viewport_tab_wheel`): a click activates that viewport -- while one is maximized it
//! shows that viewport maximized instead -- and the wheel over the strip steps through
//! the tabs. The `+` tab opens the Add Viewport menu ([`ADD_MENU`], MEASURED views.py
//! `TAB_ADD_MENU`): the Split rows run natively; the rest are greyed and say so.
//!
//! OURS: every pane has its own tab (a split copy too), labelled like its title; today's
//! app merges panes that share a label, which would leave one unreachable here.
use super::{App, Changed};
use crate::ui::Marks;
use crate::viewchrome::{tab_order, TAB_ADD};

/// MEASURED views.py `TAB_ADD_MENU` (help: "Click the [+] tab for options: New Layout
/// / Import Layout / New Floating Viewport / Split Horizontal / Split Vertical"):
/// label and command.
pub(super) const ADD_MENU: [(&str, &str); 5] = [
    ("New Layout", "Layout"),
    ("Import Layout", "ImportLayout"),
    ("New Floating Viewport", "NewFloatingViewport"),
    ("Split Horizontal", "SplitViewportHorizontal"),
    ("Split Vertical", "SplitViewportVertical"),
];

/// The Add Viewport commands the native host builds (Layout and the viewport splits).
fn add_runs(command: &str) -> bool {
    command == super::layouts::LAYOUT || command.starts_with("SplitViewport")
}

impl App {
    /// Runs Add Viewport menu row `row` (a split acts on the active pane).
    pub(super) fn tab_add_pick(&mut self, row: usize) -> Changed {
        match ADD_MENU.get(row) {
            Some((_, c)) if *c == super::layouts::LAYOUT => {
                self.layout_command("");
            }
            Some((_, c)) if add_runs(c) => {
                if let Some(Err(msg)) = self.view_command(c) {
                    self.hud.cmd.message(msg);
                }
            }
            Some((l, _)) => self
                .hud
                .cmd
                .message(format!("{l} is not implemented in the native host yet")),
            None => {}
        }
        self.sync_cplane();
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// Fills the strip's tabs (called by `sync`).
    pub(super) fn viewport_tabs(&self, marks: &mut Marks) {
        marks.tab_area = self.scene.area;
        let labels: Vec<&str> = self.scene.views.iter().map(|v| v.camera.label()).collect();
        marks.tabs = tab_order(&labels)
            .into_iter()
            .map(|k| (labels[k].to_string(), Some(k), k == self.scene.active))
            .collect();
        marks.tabs.push((TAB_ADD.to_string(), None, false));
    }

    /// A left press on a tab; `None` when it is not on one.
    pub(super) fn tab_press(&mut self, x: f64, y: f64) -> Option<Changed> {
        let i = self.hud.view_tab_at(x, y)?;
        let (_, view, _) = self.hud.marks.tabs.get(i)?.clone();
        match view {
            Some(k) => self.switch_to_view(k),
            None => {
                // Opens upward from the strip so it stays on screen (OURS).
                let grey = crate::ui::POPUP_GREYED;
                let rows: Vec<String> = ADD_MENU
                    .iter()
                    .map(|(l, c)| {
                        if add_runs(c) {
                            format!("  {l}")
                        } else {
                            format!("{grey}  {l}")
                        }
                    })
                    .collect();
                let tall = crate::ui::choose_rows([0.0, 0.0], &rows, self.hud.chrome_state.scale)
                    .last()
                    .map_or(0.0, |r| r[1] + r[3]);
                let at = crate::ui::choose_fit(
                    [x, y - tall],
                    &rows,
                    self.width,
                    self.height,
                    self.hud.chrome_state.scale,
                );
                self.hud.choose_popup = Some((at, rows));
                self.hud.choose_menu = None;
                self.tab_add_menu = true;
                self.sync();
            }
        }
        Some(Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        })
    }

    /// The wheel over the strip: the next / previous viewport tab; `None` off the strip.
    pub(super) fn tab_wheel(&mut self, x: f64, y: f64, notches: f64) -> Option<Changed> {
        if self.hud.view_tab_at(x, y).is_none() {
            // MEASURED (edge hunt mouse wheel_regions 06): a wheel over the empty strip
            // after the tabs changes nothing in today's app -- it neither cycles the
            // tabs nor zooms (or activates) the pane under the strip.
            return self.hud.in_view_tab_strip(x, y).then(Changed::default);
        }
        let views: Vec<usize> = self.hud.marks.tabs.iter().filter_map(|t| t.1).collect();
        let pos = views.iter().position(|&k| k == self.scene.active)?;
        let n = views.len() as i64;
        let step = if notches > 0.0 { 1 } else { -1 };
        let k = views[(pos as i64 + step).rem_euclid(n) as usize];
        self.switch_to_view(k);
        Some(Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        })
    }

    fn switch_to_view(&mut self, k: usize) {
        if k >= self.scene.views.len() {
            return;
        }
        let changed = k != self.scene.active;
        // While maximized every view already fills the area (`layout_views`), so the
        // active one is what shows; the layout under it is kept.
        self.scene.active = k;
        self.mode = self.scene.views[k].mode;
        self.sync_cplane();
        if changed {
            let label = self.scene.views[k].camera.label();
            self.hud
                .cmd
                .message(format!("Activated the {label} viewport"));
        }
        self.sync();
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::four_views;
    use super::*;

    fn tab(a: &App, label: &str) -> (f64, f64) {
        let i = a.hud.marks.tabs.iter().position(|t| t.0 == label).unwrap();
        let r = a.hud.view_tab_boxes()[i];
        ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)
    }

    /// Edge hunt mouse #6: a wheel notch over the empty tab strip after "+" leaves the
    /// active view and every camera alone (native activated and zoomed Front).
    #[test]
    fn wheel_over_the_empty_tab_strip_changes_nothing() {
        let mut a = four_views();
        a.scene.active = 0;
        let plus = a.hud.view_tab_boxes().last().copied().unwrap();
        let (x, y) = (plus[2] + 200.0, (plus[1] + plus[3]) / 2.0);
        assert!(a.hud.view_tab_at(x, y).is_none());
        assert!(
            a.scene.view_at(x, y).is_some(),
            "a pane lies under the strip"
        );
        let cams: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        for n in [-1.0, 1.0] {
            a.cursor(x, y);
            a.wheel(x, y, n, 0);
        }
        assert_eq!(a.scene.active, 0);
        let after: Vec<_> = a.scene.views.iter().map(|v| v.camera).collect();
        assert!(cams == after, "no camera moved");
    }

    #[test]
    fn tabs_switch_panes_and_maximized_views() {
        let mut a = four_views();
        let labels: Vec<&str> = a.hud.marks.tabs.iter().map(|t| t.0.as_str()).collect();
        assert_eq!(labels, ["Perspective", "Top", "Front", "Right", "+"]);
        a.scene.selected = vec![0];
        let front = a
            .scene
            .views
            .iter()
            .position(|v| v.name == "Front")
            .unwrap();
        let (x, y) = tab(&a, "Front");
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert_eq!(a.scene.active, front);
        assert_eq!(a.scene.selected, [0], "a tab click keeps the selection");
        assert!(a.hud.marks.tabs.iter().any(|t| t.0 == "Front" && t.2));
        // Maximized: the strip still lists every view and switches the shown one.
        typed(&mut a, "MaxViewport\n");
        assert!(a.scene.maximized);
        assert_eq!(a.hud.marks.tabs.len(), 5);
        let layout = a.scene.rects.clone();
        let (x, y) = tab(&a, "Right");
        a.press_with(x, y, false, false);
        let right = a
            .scene
            .views
            .iter()
            .position(|v| v.name == "Right")
            .unwrap();
        assert!(a.scene.maximized);
        assert_eq!(a.scene.visible_views(), [right]);
        let c = a.scene.views[right].camera;
        assert_eq!(
            [c.x0, c.y0, c.width, c.height],
            a.scene.area,
            "shown maximized"
        );
        assert_eq!(a.scene.rects, layout, "the layout under it is kept");
        // The wheel over the strip steps through the tabs (Right -> Perspective).
        let persp = a
            .scene
            .views
            .iter()
            .position(|v| v.name == "Perspective")
            .unwrap();
        a.wheel(x, y, 1.0, 0);
        assert_eq!(a.scene.visible_views(), [persp]);
        // The + tab opens the Add Viewport menu (above the strip); Split Vertical
        // splits the active pane, a greyed row says so and changes nothing.
        assert_eq!(a.scene.visible_views(), [persp]);
        typed(&mut a, "MaxViewport\n");
        let (x, y) = tab(&a, "+");
        a.press_with(x, y, false, false);
        let (at, rows) = a.hud.choose_popup.clone().expect("the Add Viewport menu");
        assert_eq!(
            rows,
            [
                "  New Layout",
                "~  Import Layout",
                "~  New Floating Viewport",
                "  Split Horizontal",
                "  Split Vertical"
            ]
        );
        assert!(at[1] + 5.0 * 22.0 <= y, "above the strip");
        a.press_with(1.0, 1.0, false, false);
        assert!(a.hud.choose_popup.is_none(), "a click elsewhere closes it");
        let n = a.scene.views.len();
        let row = |a: &App, k: usize| {
            let r = a.hud.choose_layout().unwrap().1[k];
            (r[0] + 5.0, r[1] + r[3] / 2.0)
        };
        let (x, y) = tab(&a, "+");
        a.press_with(x, y, false, false);
        let (rx, ry) = row(&a, 4);
        a.press_with(rx, ry, false, false);
        assert!(a.hud.choose_popup.is_none());
        assert_eq!(a.scene.views.len(), n + 1, "Split Vertical split the pane");
        let (x, y) = tab(&a, "+");
        a.press_with(x, y, false, false);
        let (rx, ry) = row(&a, 0);
        a.press_with(rx, ry, false, false);
        assert_eq!(a.scene.views.len(), n + 1);
        assert!(super::super::tests::last(&a).contains("Layout name <Page 1>"));
        a.doc_prompt_cancel();
        let (x, y) = tab(&a, "+");
        a.press_with(x, y, false, false);
        let (rx, ry) = row(&a, 1);
        a.press_with(rx, ry, false, false);
        assert!(super::super::tests::last(&a).contains("Import Layout is not implemented"));
    }

    #[test]
    fn the_plus_tab_consumes_its_press() {
        // The strip lies over the bottom panes: a press on "+" must not activate the
        // pane under it before opening the menu.
        let mut a = four_views();
        let (x, y) = tab(&a, "+");
        let under = a.scene.view_at(x, y).expect("a pane under the strip");
        let other = (0..a.scene.views.len()).find(|&k| k != under).unwrap();
        a.scene.active = other;
        a.press_with(x, y, false, false);
        assert!(a.hud.choose_popup.is_some());
        assert_eq!(
            a.scene.active, other,
            "the + tab did not activate the pane under it"
        );
    }

    use super::super::tests::typed;
}
