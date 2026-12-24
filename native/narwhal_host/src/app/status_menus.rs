// SPDX-License-Identifier: GPL-3.0-or-later
//! The status bar's Units and Absolute Tolerance menus (ui.py `NARWHAL_MT_status_units`,
//! `NARWHAL_MT_status_tolerance`): a click on the pane opens the menu at the pointer;
//! a row feeds `-Units` exactly as today's host glue does (`choose_status_units`,
//! `choose_status_tolerance`), so the command's own prompts (scale geometry?) follow.

use super::ctxmenu::Action;
use super::{App, Changed};
use narwhal_ui_core::statusbar::{
    decide_choose_tolerance, decide_choose_units, format_g, STATUS_TOLERANCES, STATUS_UNIT_OPTIONS,
};
use serde_json::json;

/// MEASURED ui.py: ticked rows carry Blender's CHECKMARK icon, the rest BLANK1 (the
/// menu look draws the icon in its check column).
fn ticked(on: bool, label: &str) -> String {
    if on {
        format!("{}{label}", crate::ui::POPUP_CHECK)
    } else {
        label.to_string()
    }
}

impl App {
    pub(super) fn status_menu(&mut self, name: &str, at: [f64; 2]) -> Changed {
        let (code, tol) = self
            .history
            .authority
            .as_ref()
            .map_or((2, 0.01), |a| a.doc.units());
        let rows: Vec<(String, Action)> = match name {
            "NARWHAL_MT_status_units" => {
                let current = super::units_typed::code_name(code);
                STATUS_UNIT_OPTIONS
                    .iter()
                    .map(|u| (ticked(*u == current, u), Action::StatusUnits(u.to_string())))
                    .collect()
            }
            "NARWHAL_MT_status_tolerance" => {
                // MEASURED: `sorted(set(STATUS_TOLERANCES + (current,)))`, `.12g`,
                // a separator, then "Custom…".
                let mut values: Vec<f64> = STATUS_TOLERANCES.to_vec();
                if !values.contains(&tol) {
                    values.push(tol);
                }
                values.sort_by(f64::total_cmp);
                let mut rows: Vec<(String, Action)> = values
                    .iter()
                    .map(|v| {
                        let text = format_g(*v, 12);
                        (ticked(*v == tol, &text), Action::StatusTolerance(text))
                    })
                    .collect();
                rows.push((crate::ui::POPUP_SEPARATOR.into(), Action::Disabled));
                rows.push(("Custom\u{2026}".into(), Action::StatusToleranceCustom));
                rows
            }
            other => {
                self.hud
                    .cmd
                    .message(format!("{other}: not implemented in the native host yet"));
                self.sync();
                return Changed {
                    redraw: true,
                    ..Default::default()
                };
            }
        };
        let (labels, actions): (Vec<String>, Vec<Action>) = rows.into_iter().unzip();
        // Opens upward from the pane, inside the window (MEASURED today, see
        // `HostUi::status_popup_at`): never below the status bar. A pulldown is at least
        // its cell wide (MEASURED today: Tolerance 273 px = its cell at 1.3; Units
        // widens past its 126 px cell to fit its labels), not the 200 px popup minimum.
        let min_w = self.hud.status_pane_span(at[0]).map(|(a, b)| b - a);
        // Today's pulldowns are Blender menus: their row metrics, check column and
        // mnemonics, and the pane draws pressed while open.
        let look = crate::ui::MenuLook {
            pane: self
                .hud
                .status_pane_at(at[0], at[1], self.width, self.height),
            ..Default::default()
        };
        let at =
            self.hud
                .status_popup_at_m(at[0], &labels, self.width, self.height, min_w, Some(&look));
        self.hud.choose_popup = Some((at, labels));
        self.hud.choose_min_w = min_w.map(|w| (at, w));
        self.hud.choose_menu = Some((at, look));
        self.popup_actions = Some(actions);
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// A Units row: `choose_status_units`.
    pub(super) fn status_units_pick(&mut self, unit: &str) -> Changed {
        let current = self
            .history
            .authority
            .as_ref()
            .map(|a| super::units_typed::code_name(a.doc.units().0).to_string());
        let d = decide_choose_units(unit, self.busy().is_some(), current.as_deref());
        if d["action"] != "feed_units" {
            return self.status_decision(&d, String::new);
        }
        // MEASURED ui.py `choose_status_units`: feed "-Units", the unit, then log
        // "Document units: <unit>" (any scale prompt stays on the command line).
        let unit = d["unit"].as_str().unwrap_or(unit).to_string();
        self.hud.cmd.clear();
        let c = self.type_text(&format!("-Units\n{unit}\n"));
        if let Some(code) = self.history.authority.as_ref().map(|a| a.doc.units().0) {
            let now = super::units_typed::code_name(code);
            self.hud.cmd.message(format!("Document units: {now}"));
        }
        self.sync();
        c
    }

    /// A tolerance row: `choose_status_tolerance` (`-Units`, `AbsoluteTolerance=v`, Enter).
    pub(super) fn status_tolerance_pick(&mut self, value: &str) -> Changed {
        let d = decide_choose_tolerance(Some(&json!(value)), self.busy().is_some());
        if d["action"] != "feed_tolerance" {
            return self.status_decision(&d, String::new);
        }
        // MEASURED ui.py `choose_status_tolerance`: feed "-Units", the
        // `AbsoluteTolerance=v` option, then "" (keep the unit), and log the result.
        let arg = d["command_arg"].as_str().unwrap_or("").to_string();
        self.hud.cmd.clear();
        let mut c = self.type_text(&format!("-Units\n{arg}\n"));
        if self.doc_prompt.is_some() {
            c = self.key(narwhal_ui_core::routing::Key::Ret, 0, "");
        }
        if let Some(tol) = self.history.authority.as_ref().map(|a| a.doc.units().1) {
            if let Ok(f) = narwhal_ui_core::statusbar::format_tolerance_readout(tol) {
                self.hud
                    .cmd
                    .message(f["log"].as_str().unwrap_or("").to_string());
            }
        }
        self.sync();
        c
    }

    /// Custom…: ui.py `NARWHAL_OT_status_tolerance.invoke` -- a 280 px dialog headed
    /// "Absolute Tolerance", "In <units>", a "Tolerance" field holding the current value.
    pub(super) fn status_tolerance_custom(&mut self) -> Changed {
        let (code, tol) = self
            .history
            .authority
            .as_ref()
            .map_or((2, 0.01), |a| a.doc.units());
        let unit = super::units_typed::code_name(code).to_lowercase();
        self.open_dialog(
            narwhal_host_chrome::Dialog::value(
                "Absolute Tolerance",
                &format!("In {unit}"),
                "Tolerance",
                &format_g(tol, 12),
            ),
            super::dialogs::Purpose::StatusTolerance,
        );
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    fn status_decision(&mut self, d: &serde_json::Value, line: impl FnOnce() -> String) -> Changed {
        match d["action"].as_str().unwrap_or("none") {
            "message" => {
                if let Some(m) = d["message"].as_str() {
                    self.hud.cmd.message(m.to_string());
                }
                self.sync();
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            "none" => Changed {
                redraw: true,
                ..Default::default()
            },
            _ => {
                self.hud.cmd.clear();
                self.hud.cmd.paste(&line());
                self.key(narwhal_ui_core::routing::Key::Ret, 0, "")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::app::App;
    use crate::document::Document;
    use crate::render::Mode;
    use crate::Scene;

    /// A chrome app at `w` x `h` and interface scale `s` (the maximized window sizes).
    fn app(w: u32, h: u32, s: f64) -> App {
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.hud.follow_interface_scale = false;
        a.hud.chrome_state.scale = s;
        a
    }

    /// The window x of the middle of status pane `id`, and the status bar's middle y.
    fn pane(a: &App, id: &str) -> (f64, f64) {
        let y = a.height as f64 - a.hud.bands(a.width, a.height).status_h / 2.0;
        let xs: Vec<f64> = (0..a.width)
            .map(f64::from)
            .filter(|&x| a.hud.status_pane_at(x, y, a.width, a.height).as_deref() == Some(id))
            .collect();
        assert!(!xs.is_empty(), "{id} pane drawn");
        ((xs[0] + xs[xs.len() - 1]) / 2.0, y)
    }

    /// Clicks pane `id` and returns the open popup's frame `[x, y, w, h]`.
    fn open(a: &mut App, id: &str) -> [f64; 4] {
        let (x, y) = pane(a, id);
        a.press_with(x, y, false, false);
        a.release(x, y);
        let (f, _, _) = a.hud.choose_layout().expect("the status menu opened");
        f
    }

    fn inside(a: &App, f: [f64; 4]) {
        let (w, h) = (a.width as f64, a.height as f64);
        assert!(
            f[0] >= 0.0 && f[1] >= 0.0 && f[0] + f[2] <= w && f[1] + f[3] <= h,
            "{f:?} inside {w}x{h}"
        );
        let status_top = h - a.hud.bands(a.width, a.height).status_h;
        assert!(
            f[1] + f[3] <= status_top + 12.0 * a.hud.chrome_state.scale,
            "{f:?} above the bar"
        );
    }

    /// MEASURED today, maximized at 2560x1348 / 1.3 (status_popups.qa run0): the Units
    /// menu's frame starts at x 390 and its bottom border is row 1312 (bottom edge 1313,
    /// on the chip's top outline); Tolerance starts at x 1840, bottom edge 1313.
    #[test]
    fn status_menus_open_upward_inside_a_maximized_2560_window() {
        let mut a = app(2560, 1348, 1.3);
        let f = open(&mut a, "units");
        inside(&a, f);
        assert_eq!((f[0], f[1] + f[3]), (390.0, 1313.0), "{f:?}");
        // MEASURED today 153 px: wider than its 126 px cell (its labels set the width),
        // far narrower than the 260 px (200 x 1.3) standard popup minimum. The native
        // Blender-menu label estimate gives 148 (no font metrics at layout time).
        assert_eq!(f[2], 148.0, "{f:?}");
        a.close_popups();
        let f = open(&mut a, "tolerance");
        inside(&a, f);
        // MEASURED today: the Tolerance frame is x 1840..2112 (273 px, its cell's
        // width), bottom edge 1313.
        assert_eq!((f[0], f[1] + f[3], f[2]), (1840.0, 1313.0, 273.0), "{f:?}");
    }

    /// MEASURED today (status_popups pair, 2560x1348 / 1.3): the pulldowns are Blender
    /// menus -- six Units rows 159 px tall, Tolerance's five values, a separator and
    /// "Custom…" 167 px; the current row ticked with the check icon (not '*'); the
    /// letters Blender underlines; the pane a pressed chip while its menu is open.
    #[test]
    fn status_menus_look_like_todays_blender_menus() {
        use crate::ui::{menu_accels, menu_label, POPUP_CHECK, POPUP_SEPARATOR};
        let mut a = app(2560, 1348, 1.3);
        let f = open(&mut a, "units");
        assert!((f[3] - 159.0).abs() <= 1.0, "{f:?}");
        let rows = a.hud.choose_popup.clone().unwrap().1;
        assert_eq!(rows[1], format!("{POPUP_CHECK}Millimeters"));
        assert!(rows.iter().all(|r| !r.contains('*')));
        let under: Vec<char> = menu_accels(&rows)
            .iter()
            .zip(&rows)
            .map(|(i, r)| menu_label(r).chars().nth(i.unwrap()).unwrap())
            .collect();
        assert_eq!(under, ['M', 'l', 'C', 'e', 'I', 'F']);
        let open_cell = |a: &App| {
            a.hud
                .cells()
                .iter()
                .filter(|c| c["open"].as_bool() == Some(true))
                .map(|c| c["id"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(open_cell(&a), ["units"]);
        // Its mnemonic picks a row: "e" is Meters.
        let c = a.key(narwhal_ui_core::routing::Key::Other, 0, "e");
        assert!(c.redraw);
        assert!(
            a.hud.choose_popup.is_none(),
            "the row ran and closed the menu"
        );
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.units().0,
            4,
            "meters"
        );
        assert!(open_cell(&a).is_empty(), "closed: the chip is not pressed");
        let f = open(&mut a, "tolerance");
        assert!((f[3] - 167.0).abs() <= 1.0, "{f:?}");
        let rows = a.hud.choose_popup.clone().unwrap().1;
        let n = rows.len();
        assert_eq!(rows[n - 2], POPUP_SEPARATOR);
        assert_eq!(rows[n - 1], "Custom\u{2026}");
        assert_eq!(rows[2], format!("{POPUP_CHECK}0.01"));
        assert_eq!(open_cell(&a), ["tolerance"]);
    }

    /// 1920x1048 at 1.0: same rule (chip top = status top + 8 px), still inside.
    #[test]
    fn status_menus_open_upward_inside_a_1920_window_at_scale_1() {
        let mut a = app(1920, 1048, 1.0);
        let status_top = 1048.0 - a.hud.bands(1920, 1048).status_h;
        for id in ["units", "tolerance"] {
            let f = open(&mut a, id);
            inside(&a, f);
            let span = a.hud.status_pane_span(pane(&a, id).0).unwrap();
            assert_eq!(
                (f[0], f[1] + f[3]),
                (span.0, status_top + 9.0),
                "{id} {f:?}"
            );
            // A pulldown is its cell's width unless its labels need more; never the
            // 200 px popup minimum (Tolerance: its 218 px cell; Units: 114 px of labels
            // past its 100 px cell, the Blender-menu label estimate).
            let want = if id == "tolerance" {
                span.1 - span.0
            } else {
                114.0
            };
            assert_eq!(f[2], want, "{id} {f:?} cell {span:?}");
            a.close_popups();
        }
        // The Gumball pane's right-click menu opens upward and inside too.
        let (x, y) = pane(&a, "gumball");
        a.cursor = Some((x, y));
        assert!(a.status_gumball_menu().is_some());
        let (f, _, _) = a.hud.choose_layout().unwrap();
        inside(&a, f);
        assert_eq!(f[1] + f[3], status_top + 9.0);
    }
}
