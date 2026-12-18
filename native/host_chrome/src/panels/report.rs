// SPDX-License-Identifier: GPL-3.0-or-later
//! The Bug Report panel: category, the report text, the attachment checks and Submit,
//! laid out and hit-tested by ui_core `report_panel` (the Blender host's model). The
//! panel's state ([`ReportPanel`]) is the host's; clicks return [`Action`]s and typed
//! keys go to [`ReportPanel::key`] while the text box has the focus. The host writes
//! the report (ui_core `report_panel::format_report`, `next_number`).
//!
//! OURS: the category is chosen by clicking through the four (the Blender host opens a
//! menu); the caret stays at the end of the text (typing appends, Backspace deletes the
//! last character).

use crate::panels::dialog::DialogKey;
use crate::{rgba, Action, Chrome, ChromeState, Measure, Rect, Target};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::report_panel as rp;

/// Category keys in order, as ui_core names them (`report_panel::category_label`).
pub const CATEGORIES: [&str; 4] = ["bug", "behavior", "idea", "missing"];

/// The attachment checks in ui_core order (`CHECK_SHOT` .. `CHECK_USAGE`), MEASURED
/// labels from `narwhal3d/bugreport.py` CHECKS.
pub const CHECKS: [&str; 5] = [
    "Include screenshot",
    "Include session log",
    "Include AI diagnostics",
    "Include current file",
    "Monitor usage (local)",
];

/// The most characters a report holds (MEASURED bugreport.MAX_CHARS).
pub const MAX_CHARS: usize = 8000;

/// The Bug Report panel's state, owned by the host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReportPanel {
    /// Index into [`CATEGORIES`].
    pub category: usize,
    pub text: String,
    /// The text box has the keyboard.
    pub focused: bool,
    /// Ticked checks, in [`CHECKS`] order.
    pub checks: [bool; 5],
    /// Which checks the host can honour; the others are drawn disabled and say so.
    pub available: [bool; 5],
    /// The last result line ("Saved report #3 ...", or why not).
    pub status: String,
}

impl ReportPanel {
    pub fn category_key(&self) -> &'static str {
        CATEGORIES[self.category % CATEGORIES.len()]
    }

    /// A key while the text box has the focus. Returns true when the panel used it
    /// (Enter adds a line; Esc gives the keyboard back).
    pub fn key(&mut self, key: &DialogKey) -> bool {
        if !self.focused {
            return false;
        }
        match key {
            DialogKey::Escape => self.focused = false,
            DialogKey::Backspace => {
                self.text.pop();
            }
            DialogKey::Enter => self.push('\n'),
            DialogKey::Char(c) => self.push(*c),
            DialogKey::Tab { .. } | DialogKey::Left | DialogKey::Right => {}
        }
        true
    }

    fn push(&mut self, c: char) {
        if self.text.chars().count() < MAX_CHARS {
            self.text.push(c);
            self.status.clear();
        } else {
            self.status = format!("a report is limited to {MAX_CHARS} characters");
        }
    }
}

impl Chrome {
    pub(crate) fn draw_report(
        &self,
        l: &mut DrawList,
        body: Rect,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let r = &state.report;
        let lay = rp::compute_layout(body, s);
        let font = 12.0 * s;
        let mid = |b: Rect| (b[1] + b[3]) / 2.0 - font * 0.35;
        let framed = |l: &mut DrawList, b: Rect, edge: &str, fill: &str| {
            l.rect(b, rgba(t, edge))?;
            l.rect(
                [b[0] + 1.0, b[1] + 1.0, b[2] - 1.0, b[3] - 1.0],
                rgba(t, fill),
            )
        };
        l.text(
            lay.title[0],
            lay.title[1] + 2.0 * s,
            font,
            0,
            rgba(t, "TEXT_STRONG"),
            b"Report a problem",
        )?;
        // Category.
        framed(l, lay.category, "BORDER", "FIELD_BG")?;
        let label = rp::category_label(r.category_key()).unwrap_or("?");
        let cat = format!("Category: {label}");
        l.text(
            lay.category[0] + 8.0 * s,
            mid(lay.category),
            font,
            0,
            rgba(t, "TEXT"),
            cat.as_bytes(),
        )?;
        hits.push((lay.category, Target::ReportCategory));
        // The text box: lines wrapped to its width, the newest kept in view.
        let b = lay.box_rect;
        framed(
            l,
            b,
            if r.focused { "ACCENT" } else { "BORDER" },
            "FIELD_BG",
        )?;
        let line_h = rp::LINE_H * s;
        let inner = (b[2] - b[0] - 2.0 * rp::BOX_PAD * s).max(1.0);
        let mut lines: Vec<String> = Vec::new();
        for para in r.text.split('\n') {
            let mut cur = String::new();
            for c in para.chars() {
                cur.push(c);
                if measure(&cur, font) > inner {
                    cur.pop();
                    lines.push(std::mem::take(&mut cur));
                    cur.push(c);
                }
            }
            lines.push(cur);
        }
        if r.focused {
            if let Some(last) = lines.last_mut() {
                last.push('|');
            }
        }
        let rows = (((b[3] - b[1]) - 2.0 * rp::BOX_PAD * s) / line_h)
            .floor()
            .max(1.0) as usize;
        let first = lines.len().saturating_sub(rows);
        l.clip_push(
            b[0] as i32,
            b[1] as i32,
            (b[2] - b[0]).max(0.0) as i32,
            (b[3] - b[1]).max(0.0) as i32,
        )?;
        if r.text.is_empty() && !r.focused {
            l.text(
                b[0] + rp::BOX_PAD * s,
                b[3] - rp::BOX_PAD * s - line_h + 4.0 * s,
                font,
                0,
                rgba(t, "TEXT_DISABLED"),
                b"Describe the problem",
            )?;
        } else {
            for (k, line) in lines[first..].iter().enumerate() {
                l.text(
                    b[0] + rp::BOX_PAD * s,
                    b[3] - rp::BOX_PAD * s - (k + 1) as f64 * line_h + 4.0 * s,
                    font,
                    0,
                    rgba(t, "TEXT"),
                    line.as_bytes(),
                )?;
            }
        }
        l.clip_pop()?;
        hits.push((b, Target::ReportText));
        // Checks.
        for (k, c) in lay.checks.iter().enumerate() {
            let on = r.checks[k];
            let ok = r.available[k];
            let side = 14.0 * s;
            let cy = (c[1] + c[3]) / 2.0;
            let sq = [c[0], cy - side / 2.0, c[0] + side, cy + side / 2.0];
            framed(
                l,
                sq,
                if ok { "BORDER_STRONG" } else { "BORDER" },
                if on { "ACCENT" } else { "FIELD_BG" },
            )?;
            let text = if ok {
                CHECKS[k].to_string()
            } else {
                format!("{} (not in the native host yet)", CHECKS[k])
            };
            l.clip_push(
                c[0] as i32,
                c[1] as i32,
                (c[2] - c[0]).max(0.0) as i32,
                (c[3] - c[1]).max(0.0) as i32,
            )?;
            l.text(
                sq[2] + 7.0 * s,
                mid(*c),
                11.0 * s,
                0,
                rgba(t, if ok { "TEXT" } else { "TEXT_DISABLED" }),
                text.as_bytes(),
            )?;
            l.clip_pop()?;
            hits.push((*c, Target::ReportCheck(k)));
        }
        // Status and Submit.
        if !r.status.is_empty() {
            l.clip_push(
                lay.status[0] as i32,
                lay.status[1] as i32,
                (lay.status[2] - lay.status[0]).max(0.0) as i32,
                (lay.status[3] - lay.status[1]).max(0.0) as i32,
            )?;
            l.text(
                lay.status[0],
                lay.status[3] - 14.0 * s,
                11.0 * s,
                0,
                rgba(t, "TEXT_MUTED"),
                r.status.as_bytes(),
            )?;
            l.clip_pop()?;
        }
        framed(l, lay.submit, "ACCENT", "ACCENT")?;
        let label = "Submit report";
        let w = measure(label, font);
        l.text(
            (lay.submit[0] + lay.submit[2] - w) / 2.0,
            mid(lay.submit),
            font,
            0,
            [1.0, 1.0, 1.0, 1.0],
            label.as_bytes(),
        )?;
        hits.push((lay.submit, Target::ReportSubmit));
        Ok(())
    }

    pub(crate) fn report_click(target: Target) -> Vec<Action> {
        match target {
            Target::ReportCategory => vec![Action::ReportNextCategory, Action::Redraw],
            Target::ReportText => vec![Action::ReportFocus(true), Action::Redraw],
            Target::ReportCheck(k) => vec![Action::ReportToggle(k), Action::Redraw],
            Target::ReportSubmit => vec![Action::ReportSubmit, Action::Redraw],
            _ => vec![Action::Consumed],
        }
    }
}
