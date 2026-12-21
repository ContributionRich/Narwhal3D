// SPDX-License-Identifier: GPL-3.0-or-later
//! The viewport tab strip. MEASURED (help: user_interface/cad_window, "Viewport tabs":
//! "Viewport tabs are located at the bottom of the main viewport frame by default. Each
//! model and layout viewport has a tab. The tabs allow you to switch between viewports
//! especially when a viewport is maximized"; ui.py `viewport_tab_click` /
//! `viewport_tab_wheel`): a click activates that viewport -- while one is maximized it
//! shows that viewport maximized instead -- and the wheel over the strip steps through
//! the tabs. The `+` tab's Add Viewport menu is not built here (today's app lists five
//! rows that each report themselves), so it says so.
//!
//! OURS: every pane has its own tab (a split copy too), labelled like its title; today's
//! app merges panes that share a label, which would leave one unreachable here.
use super::{App, Changed};
use crate::ui::Marks;
use crate::viewchrome::{tab_order, TAB_ADD};

impl App {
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
                self.hud.cmd.message(
                    "Add Viewport menu (New Layout, Import Layout, New Floating Viewport, \
                     Split Horizontal, Split Vertical) is not implemented in the native host \
                     yet; use the title menu's Split rows"
                        .to_string(),
                );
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
        self.hud.view_tab_at(x, y)?;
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
        // The + tab says it is not built.
        let (x, y) = tab(&a, "+");
        a.press_with(x, y, false, false);
        assert!(super::super::tests::last(&a).contains("not implemented in the native host"));
        assert_eq!(a.scene.visible_views(), [persp]);
    }

    use super::super::tests::typed;
}
