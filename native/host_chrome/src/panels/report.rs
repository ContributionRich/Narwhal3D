// SPDX-License-Identifier: GPL-3.0-or-later
//! The Bug Report panel: category, the report text, the attachment checks and Submit,
//! laid out and hit-tested by ui_core `report_panel` (the Blender host's model). The
//! panel's state ([`ReportPanel`]) is the host's; clicks return [`Action`]s and typed
//! keys go to [`ReportPanel::key`] while the text box has the focus. The host writes
//! the report (ui_core `report_panel::format_report`, `next_number`).
//!
//! The category box drops down the four categories (the Python app opens a menu). The caret moves with Left/Right, Home/End (start/end of the line) and Up/Down
//! (the same column on the line above/below; lines are the typed lines, not the
//! wrapped rows); typing inserts at it. Shift with those keys selects; typing, Delete
//! and paste replace the selection; a press in the box puts the caret under the
//! pointer (P-F5). The host owns the clipboard (Ctrl+A/C/X/V).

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

/// The notice under the checks while no result line replaces it (MEASURED ui.py
/// `_draw_bug_report`).
pub const NOTICE: &str =
    "Saved locally. Review on GitHub before submitting. Attachments are not uploaded.";

/// What an attachment check the host cannot honour adds to its label, longest first:
/// the first that fits the panel is drawn (the label alone, greyed, when none does).
pub const NOT_YET: [&str; 2] = [" (not in the native host yet)", " (not yet)"];

/// The Bug Report panel's state, owned by the host.
#[derive(Clone, Debug, PartialEq)]
pub struct ReportPanel {
    /// Index into [`CATEGORIES`].
    pub category: usize,
    pub text: String,
    /// The caret, in characters from the start of `text`.
    pub caret: usize,
    /// The selection's other end (None: no selection).
    pub anchor: Option<usize>,
    /// The text box has the keyboard.
    pub focused: bool,
    /// Ticked checks, in [`CHECKS`] order.
    pub checks: [bool; 5],
    /// Which checks the host can honour; the others are drawn disabled and say so.
    pub available: [bool; 5],
    /// The last result line ("Saved report #3 ...", or why not).
    pub status: String,
}

/// MEASURED bugreport.ReportState: "Include screenshot" starts ticked, the rest not.
impl Default for ReportPanel {
    fn default() -> Self {
        Self {
            category: 0,
            text: String::new(),
            caret: 0,
            anchor: None,
            focused: false,
            checks: [true, false, false, false, false],
            available: [false; 5],
            status: String::new(),
        }
    }
}

/// Words of `text` wrapped to `width` (a word wider than the line keeps its own line).
fn wrap(text: &str, width: f64, px: f64, measure: &mut Measure) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let next = if cur.is_empty() {
            word.to_string()
        } else {
            format!("{cur} {word}")
        };
        if !cur.is_empty() && measure(&next, px) > width {
            lines.push(std::mem::replace(&mut cur, word.to_string()));
        } else {
            cur = next;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

impl ReportPanel {
    pub fn category_key(&self) -> &'static str {
        CATEGORIES[self.category % CATEGORIES.len()]
    }

    /// A key while the text box has the focus. Returns true when the panel used it
    /// (Enter adds a line; Esc gives the keyboard back).
    pub fn key(&mut self, key: &DialogKey) -> bool {
        self.key_shift(key, false)
    }

    /// The selected character range.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let a = self.anchor?;
        let c = self.caret.min(self.len());
        (a != c).then(|| (a.min(c), a.max(c)))
    }

    /// The selected text ("" when nothing is selected).
    pub fn selected_text(&self) -> String {
        self.selection()
            .map(|(a, z)| self.text.chars().skip(a).take(z - a).collect())
            .unwrap_or_default()
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.caret = self.len();
    }

    /// Removes the selection; true if there was one.
    pub fn delete_selection(&mut self) -> bool {
        let Some((a, z)) = self.selection() else {
            self.anchor = None;
            return false;
        };
        let (ba, bz) = (self.byte(a), self.byte(z));
        self.text.replace_range(ba..bz, "");
        self.caret = a;
        self.anchor = None;
        self.status.clear();
        true
    }

    /// Puts the caret at character `k`; `shift` extends the selection.
    pub fn place(&mut self, k: usize, shift: bool) {
        let k = k.min(self.len());
        if shift {
            self.anchor.get_or_insert(self.caret);
        } else {
            self.anchor = None;
        }
        self.caret = k;
    }

    /// [`Self::key`] with Shift held: caret keys extend the selection.
    pub fn key_shift(&mut self, key: &DialogKey, shift: bool) -> bool {
        if !self.focused {
            return false;
        }
        let moving = matches!(
            key,
            DialogKey::Left
                | DialogKey::Right
                | DialogKey::Home
                | DialogKey::End
                | DialogKey::Up
                | DialogKey::Down
        );
        if moving {
            if shift {
                self.anchor.get_or_insert(self.caret);
            } else if let Some((a, z)) = self.selection() {
                // Left/Right without Shift collapse to the selection's edge.
                self.anchor = None;
                match key {
                    DialogKey::Left => {
                        self.caret = a;
                        return true;
                    }
                    DialogKey::Right => {
                        self.caret = z;
                        return true;
                    }
                    _ => {}
                }
            } else {
                self.anchor = None;
            }
        }
        match key {
            DialogKey::Escape => self.focused = false,
            DialogKey::Backspace => {
                if !self.delete_selection() && self.caret > 0 {
                    self.caret -= 1;
                    self.remove_at(self.caret);
                }
            }
            DialogKey::Delete => {
                if !self.delete_selection() {
                    self.remove_at(self.caret)
                }
            }
            DialogKey::Enter => {
                self.delete_selection();
                self.push('\n')
            }
            DialogKey::Char(c) => {
                self.delete_selection();
                self.push(*c)
            }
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

    /// Inserts `text` at the caret (a paste, replacing the selection), up to
    /// [`MAX_CHARS`].
    pub fn insert(&mut self, text: &str) {
        self.delete_selection();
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
            rgba(t, "TEXT_MUTED"),
            b"Bug Report",
        )?;
        // Category.
        framed(l, lay.category, "BORDER", "FIELD_BG")?;
        let label = rp::category_label(r.category_key()).unwrap_or("?");
        // MEASURED today: the category's label alone, a down mark 17 px from the right
        // (the bundled font has no U+25BE: a small triangle, as the Library draws).
        l.text(
            lay.category[0] + 8.0 * s,
            mid(lay.category),
            font,
            0,
            rgba(t, "TEXT"),
            label.as_bytes(),
        )?;
        {
            let x = (lay.category[2] - 17.0 * s + 0.3 * font) as f32;
            let top = (mid(lay.category) + 0.42 * font) as f32;
            let (hw, hh) = ((0.18 * font) as f32, (0.27 * font) as f32);
            l.tris(&[x - hw, top, x + hw, top, x, top - hh], rgba(t, "TEXT"))?;
        }
        if self.hover == Some(Target::ReportCategory) {
            crate::hover_edge(l, lay.category, rgba(t, "ACCENT"))?;
        }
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
        // Rows: (first character, text, x offset of each character boundary).
        let mut rows: Vec<(usize, String, Vec<f64>)> = Vec::new();
        let mut k = 0usize;
        for para in r.text.split('\n') {
            let mut cur = String::new();
            let mut xs = vec![0.0];
            let mut start = k;
            for c in para.chars() {
                cur.push(c);
                let w = measure(&cur, font);
                if w > inner && cur.chars().count() > 1 {
                    cur.pop();
                    rows.push((
                        start,
                        std::mem::take(&mut cur),
                        std::mem::replace(&mut xs, vec![0.0]),
                    ));
                    start = k;
                    cur.push(c);
                    xs.push(measure(&cur, font));
                } else {
                    xs.push(w);
                }
                k += 1;
            }
            rows.push((start, cur, xs));
            k += 1; // the newline
        }
        let caret = r.caret.min(r.text.chars().count());
        let caret_row = rows
            .iter()
            .rposition(|(st, _, _)| *st <= caret)
            .unwrap_or(0);
        let fit = (((b[3] - b[1]) - 2.0 * rp::BOX_PAD * s) / line_h)
            .floor()
            .max(1.0) as usize;
        let mut first = rows.len().saturating_sub(fit);
        if r.focused {
            first = first.min(caret_row);
        }
        let last = rows.len().min(first + fit);
        l.clip_push(
            b[0] as i32,
            b[1] as i32,
            (b[2] - b[0]).max(0.0) as i32,
            (b[3] - b[1]).max(0.0) as i32,
        )?;
        let x0 = b[0] + rp::BOX_PAD * s;
        let mut hit_rows = Vec::new();
        if r.text.is_empty() && !r.focused {
            l.text(
                x0,
                b[3] - rp::BOX_PAD * s - line_h + 4.0 * s,
                font,
                0,
                rgba(t, "TEXT_MUTED"),
                b"Describe the problem...",
            )?;
        } else {
            let sel = r.selection();
            for (n, (st, line, xs)) in rows[first..last].iter().enumerate() {
                let base = b[3] - rp::BOX_PAD * s - (n + 1) as f64 * line_h + 4.0 * s;
                let len = xs.len() - 1;
                if let (true, Some((sa, sz))) = (r.focused, sel) {
                    let (a, z) = (sa.max(*st), sz.min(st + len));
                    if a < z {
                        l.rect(
                            [
                                x0 + xs[a - st],
                                base - 3.0 * s,
                                x0 + xs[z - st],
                                base + line_h - 5.0 * s,
                            ],
                            rgba(t, "ACCENT_SOFT"),
                        )?;
                    }
                }
                l.text(x0, base, font, 0, rgba(t, "TEXT"), line.as_bytes())?;
                if r.focused && first + n == caret_row {
                    let cx = x0 + xs[(caret - st).min(len)];
                    l.rect(
                        [cx, base - 3.0 * s, cx + 1.0, base + line_h - 5.0 * s],
                        rgba(t, "TEXT"),
                    )?;
                }
                hit_rows.push((*st, base - 4.0 * s, base + line_h - 4.0 * s, x0, xs.clone()));
            }
        }
        *self.report_rows.borrow_mut() = hit_rows;
        l.clip_pop()?;
        if self.hover == Some(Target::ReportText) {
            crate::hover_edge(l, b, rgba(t, "ACCENT"))?;
        }
        hits.push((b, Target::ReportText));
        // Checks.
        for (k, c) in lay.checks.iter().enumerate() {
            let on = r.checks[k];
            let ok = r.available[k];
            // MEASURED ui.py `_draw_bug_report`: a 12 px box, its label 5 px after it.
            let side = 12.0 * s;
            let cy = (c[1] + c[3]) / 2.0;
            let sq = [c[0], cy - side / 2.0, c[0] + side, cy + side / 2.0];
            let lit = ok && self.hover == Some(Target::ReportCheck(k));
            framed(
                l,
                sq,
                if lit {
                    "ACCENT"
                } else if ok {
                    "BORDER_STRONG"
                } else {
                    "BORDER"
                },
                if on { "ACCENT" } else { "FIELD_BG" },
            )?;
            let room = c[2] - (sq[2] + 5.0 * s);
            let text = if ok {
                CHECKS[k].to_string()
            } else {
                NOT_YET
                    .iter()
                    .map(|tail| format!("{}{tail}", CHECKS[k]))
                    .find(|t| measure(t, 11.0 * s) <= room)
                    .unwrap_or_else(|| CHECKS[k].to_string())
            };
            l.clip_push(
                c[0] as i32,
                c[1] as i32,
                (c[2] - c[0]).max(0.0) as i32,
                (c[3] - c[1]).max(0.0) as i32,
            )?;
            l.text(
                sq[2] + 5.0 * s,
                mid(*c),
                11.0 * s,
                0,
                rgba(t, if ok { "TEXT" } else { "TEXT_DISABLED" }),
                text.as_bytes(),
            )?;
            l.clip_pop()?;
            hits.push((*c, Target::ReportCheck(k)));
        }
        // Status and Submit. MEASURED ui.py `_draw_bug_report`: a CHIP_BG box with a
        // 2 px BORDER_STRONG bar on its left holds the result line, else the notice,
        // wrapped to at most four lines.
        let sr = lay.status;
        crate::round_rect(l, sr, 4.0 * s, rgba(t, "CHIP_BG"), None)?;
        l.rect(
            [sr[0], sr[1], sr[0] + 2.0 * s, sr[3]],
            rgba(t, "BORDER_STRONG"),
        )?;
        let notice = if r.status.is_empty() {
            NOTICE
        } else {
            &r.status
        };
        l.clip_push(
            sr[0] as i32,
            sr[1] as i32,
            (sr[2] - sr[0]).max(0.0) as i32,
            (sr[3] - sr[1]).max(0.0) as i32,
        )?;
        let width = (sr[2] - sr[0] - 16.0 * s).max(1.0);
        for (i, line) in wrap(notice, width, 11.0 * s, measure)
            .iter()
            .take(4)
            .enumerate()
        {
            l.text(
                sr[0] + 8.0 * s,
                sr[3] - (i + 1) as f64 * 12.0 * s - 2.0 * s,
                11.0 * s,
                0,
                rgba(t, "TEXT_MUTED"),
                line.as_bytes(),
            )?;
        }
        l.clip_pop()?;
        framed(l, lay.submit, "ACCENT", "ACCENT")?;
        if self.hover == Some(Target::ReportSubmit) {
            // Hovered: lighter, like a hovered Blender button (OURS amount).
            let b = lay.submit;
            l.rect([b[0] + 1.0, b[1] + 1.0, b[2] - 1.0, b[3] - 1.0], {
                let a = rgba(t, "ACCENT");
                let k = |i: usize| a[i] * 0.82 + 0.18;
                [k(0), k(1), k(2), 1.0]
            })?;
        }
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

    /// The character under `(x, y)` (list coordinates, y up) in the report box as
    /// last drawn (None: not over a text row).
    pub fn report_caret_at(&self, x: f64, y: f64) -> Option<usize> {
        let rows = self.report_rows.borrow();
        let row = rows
            .iter()
            .find(|(_, lo, hi, _, _)| *lo <= y && y < *hi)
            .or_else(|| rows.last().filter(|(_, lo, _, _, _)| y < *lo))?;
        let (st, _, _, x0, xs) = row;
        let k = xs
            .iter()
            .enumerate()
            .min_by(|a, b| (x0 + a.1 - x).abs().total_cmp(&(x0 + b.1 - x).abs()))
            .map_or(0, |(k, _)| k);
        Some(st + k)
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
