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

/// MEASURED ui.py: ticked rows carry Blender's CHECKMARK icon, the rest BLANK1; the
/// host's choose popup marks them the way the Gumball menu does.
fn ticked(on: bool, label: &str) -> String {
    format!("{}{label}", if on { "* " } else { "  " })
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
                rows.push(("  Custom\u{2026}".into(), Action::StatusToleranceCustom));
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
        self.hud.choose_popup = Some((at, labels));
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
