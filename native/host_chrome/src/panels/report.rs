// SPDX-License-Identifier: GPL-3.0-or-later
//! The Bug Report panel: category, the report text, the attachment checks and Submit,
//! laid out and hit-tested by ui_core `report_panel` (the Blender host's model). The
//! panel's state ([`ReportPanel`]) is the host's; clicks return [`Action`]s and typed
//! keys go to [`ReportPanel::key`] while the text box has the focus. The host writes
//! the report (ui_core `report_panel::format_report`, `next_number`).
//!
//! The category box drops down the four categories (the Python app opens a menu). The caret moves with Left/Right, Home/End (start/end of the line) and Up/Down
//! (the same column on the line above/below; lines are the typed lines, not the
//! wrapped rows); typing inserts at it. There is no selection: Ctrl+C copies the whole
//! text and Ctrl+V pastes at the caret (the host owns the clipboard).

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
    /// The caret, in characters from the start of `text`.
    pub caret: usize,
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
                if self.caret > 0 {
                    self.caret -= 1;
                    self.remove_at(self.caret);
                }
            }
            DialogKey::Delete => self.remove_at(self.caret),
            DialogKey::Enter => self.push('\n'),
            DialogKey::Char(c) => self.push(*c),
            DialogKey::Left => self.caret = self.caret.saturating_sub(1),
            DialogKey::Right => self.caret = (self.caret + 1).min(self.len()),
            DialogKey::Home => self.caret = self.line_start(self.caret),
            DialogKey::End => self.caret = self.line_end(self.caret),
            DialogKey::Up | DialogKey::Down => {
                let start = self.line_start(self.caret);
                let column = self.caret - start;
                let target = if *key == DialogKey::Up {
                    (start > 0).then(|| self.line_start(start - 1))
                } else {
                    let end = self.line_end(self.caret);
                    (end < self.len()).then_some(end + 1)
                };
                if let Some(line) = target {
                    self.caret = (line + column).min(self.line_end(line));
                }
            }
            DialogKey::Tab { .. } => {}
        }
        true
    }

    /// Inserts `text` at the caret (a paste), up to [`MAX_CHARS`].
    pub fn insert(&mut self, text: &str) {
        for c in text.chars().filter(|c| *c == '\n' || !c.is_control()) {
            self.push(c);
        }
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }

    fn byte(&self, k: usize) -> usize {
        self.text
            .char_indices()
            .nth(k)
            .map_or(self.text.len(), |(b, _)| b)
    }

    fn remove_at(&mut self, k: usize) {
        if k < self.len() {
            let b = self.byte(k);
            self.text.remove(b);
            self.status.clear();
        }
    }

    /// The first character of the line holding character `k`.
    fn line_start(&self, k: usize) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = k.min(chars.len());
        while i > 0 && chars[i - 1] != '\n' {
            i -= 1;
        }
        i
    }

    /// The end (the newline or the end of the text) of the line holding `k`.
    fn line_end(&self, k: usize) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = k.min(chars.len());
        while i < chars.len() && chars[i] != '\n' {
            i += 1;
        }
        i
    }

    fn push(&mut self, c: char) {
        if self.len() < MAX_CHARS {
            self.caret = self.caret.min(self.len());
            let b = self.byte(self.caret);
            self.text.insert(b, c);
            self.caret += 1;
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
        self.dropdown_anchor.set(Some(lay.category));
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
        // The caret is drawn as '|' at its character; its row is kept in view.
        let mut shown: String = r.text.clone();
        if r.focused {
            let k = r.caret.min(r.text.chars().count());
            let at = r
                .text
                .char_indices()
                .nth(k)
                .map_or(r.text.len(), |(i, _)| i);
            shown.insert(at, '|');
        }
        let mut lines: Vec<String> = Vec::new();
        let mut caret_line = None;
        let mut seen = 0usize;
        for para in shown.split('\n') {
            let mut cur = String::new();
            for c in para.chars() {
                cur.push(c);
                if measure(&cur, font) > inner {
                    cur.pop();
                    lines.push(std::mem::take(&mut cur));
                    cur.push(c);
                }
                if r.focused && seen == r.caret.min(r.text.chars().count()) && c == '|' {
                    caret_line.get_or_insert(lines.len());
                }
                seen += 1;
            }
            lines.push(cur);
            seen += 1;
        }
        let rows = (((b[3] - b[1]) - 2.0 * rp::BOX_PAD * s) / line_h)
            .floor()
            .max(1.0) as usize;
        let mut first = lines.len().saturating_sub(rows);
        if let Some(c) = caret_line {
            first = first.min(c);
        }
        let lines = &lines[..lines.len().min(first + rows)];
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
            Target::ReportCategory => vec![Action::ToggleDropdown, Action::Redraw],
            Target::ReportText => vec![Action::ReportFocus(true), Action::Redraw],
            Target::ReportCheck(k) => vec![Action::ReportToggle(k), Action::Redraw],
            Target::ReportSubmit => vec![Action::ReportSubmit, Action::Redraw],
            _ => vec![Action::Consumed],
        }
    }
}
