// SPDX-License-Identifier: GPL-3.0-or-later
//! The Document Notes window (`DocumentNotes`): the model's notes in a multi-line text box,
//! a `Locked` check box, Cancel and OK. Layout and keys are OURS: Enter adds a line,
//! Ctrl+Enter is OK, Esc is Cancel, Tab moves between the parts. Locked notes can be
//! read, selected and copied; an edit is refused until `Locked` is taken off.
//!
//! The host turns window keys into [`NotesKey`]s and owns the clipboard.

use super::dialog::{button, DialogInput, DialogKey, Outcome};
use crate::text_box::{TextBox, TextKey, TextOutcome};
use crate::{rgba, Measure, Rect};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::theme::ThemeId;
use std::collections::{BTreeMap, HashMap};

pub const HEADING: &str = "Document Notes";
/// Why an edit did nothing.
pub const LOCKED: &str = "The notes are locked: take Locked off to change them";
/// Shown for notes another application wrote as HTML.
pub const HTML: &str = "These notes are HTML from another application, shown as stored";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotesPart {
    Text,
    Locked,
    Cancel,
    Ok,
    Card,
}

/// Tab order.
const ORDER: [NotesPart; 4] = [
    NotesPart::Text,
    NotesPart::Locked,
    NotesPart::Cancel,
    NotesPart::Ok,
];

/// A key of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotesKey {
    /// An edit, or a caret move within the line.
    Edit(TextKey),
    Up {
        shift: bool,
    },
    Down {
        shift: bool,
    },
    /// Ctrl+Home, Ctrl+End: the start or the end of the notes.
    Ends {
        end: bool,
        shift: bool,
    },
    Tab {
        shift: bool,
    },
    Enter,
    /// Ctrl+Enter.
    Accept,
    Escape,
}

#[derive(Clone, Debug)]
pub struct NotesDialog {
    pub text: TextBox,
    pub locked: bool,
    pub html: bool,
    pub focus: NotesPart,
    /// Why the last edit was refused ("" when it was not).
    pub error: String,
    opened: String,
    hover: Option<NotesPart>,
    hits: Vec<(Rect, NotesPart)>,
    /// A press in the text that is still held: moving selects.
    dragging: bool,
    /// The first row shown, and how many fit.
    first: usize,
    fits: usize,
    /// Bring the caret's row into view at the next paint.
    follow: bool,
    /// The text's rows, for this width and font; None after an edit.
    rows: Option<Vec<Row>>,
    /// The row lengths of each line of the text, so that an edit measures only its line.
    lines: HashMap<String, Vec<usize>>,
    /// The x offset of each character boundary of the rows near those shown.
    offsets: BTreeMap<usize, Vec<f64>>,
    laid: (f64, f64),
    /// Where the rows are: left, top of the first shown, row height (list coordinates).
    place: (f64, f64, f64),
    /// The x that Up and Down keep to.
    goal: Option<f64>,
}

/// A drawn row: its first character and how many it has. `wrapped`: the line goes on in the
/// next row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    start: usize,
    len: usize,
    wrapped: bool,
}

impl Row {
    /// The last place for the caret: after a wrapped row's end comes the next row.
    fn last(&self) -> usize {
        self.len - usize::from(self.wrapped && self.len > 0)
    }
}

/// As drawn: a tab has no glyph and takes four spaces.
fn drawn(chars: &[char]) -> String {
    chars.iter().collect::<String>().replace('\t', "    ")
}

/// The lengths of the rows that `line` takes, each at most `inner` wide and broken
/// between words where it can. Measuring is slow
/// (the text is shaped), so this does it a few times a row, not once a character.
fn row_lengths(line: &str, inner: f64, width: &mut dyn FnMut(&[char]) -> f64) -> Vec<usize> {
    /// More than any row holds.
    const MOST: usize = 512;
    let chars: Vec<char> = line.chars().collect();
    let (mut rest, mut out) = (&chars[..], Vec::new());
    loop {
        if rest.len() <= MOST && (rest.len() <= 1 || width(rest) <= inner) {
            out.push(rest.len());
            return out;
        }
        // `fits` characters do, `over` do not.
        let (mut fits, mut over) = (1, rest.len().min(MOST));
        while over - fits > 1 {
            let k = (fits + over) / 2;
            if width(&rest[..k]) <= inner {
                fits = k;
            } else {
                over = k;
            }
        }
        // Between words, where the row has more than one.
        let space = rest[..fits].iter().rposition(|c| c.is_whitespace());
        if let (Some(k), false) = (space, rest[fits].is_whitespace()) {
            fits = k + 1;
        }
        out.push(fits);
        rest = &rest[fits..];
    }
}

/// The row holding character `k`.
fn row_of(rows: &[Row], k: usize) -> usize {
    rows.partition_point(|r| r.start <= k).saturating_sub(1)
}

impl NotesDialog {
    /// `text` has `\n` line ends.
    pub fn new(text: &str, locked: bool, html: bool) -> Self {
        Self {
            text: TextBox::verbatim(text),
            locked,
            html,
            focus: NotesPart::Text,
            error: String::new(),
            opened: text.into(),
            hover: None,
            hits: Vec::new(),
            dragging: false,
            first: 0,
            fits: 1,
            follow: false,
            rows: None,
            lines: HashMap::new(),
            offsets: BTreeMap::new(),
            laid: (0.0, 0.0),
            place: (0.0, 0.0, 1.0),
            goal: None,
        }
    }

    /// Where a part was last painted (list coordinates, y up).
    pub fn rect_of(&self, part: NotesPart) -> Option<Rect> {
        self.hits.iter().find(|(_, h)| *h == part).map(|(r, _)| *r)
    }

    /// The first row shown, how many fit and how many there are, as last painted.
    pub fn scrolled(&self) -> (usize, usize, usize) {
        (
            self.first,
            self.fits,
            self.rows.as_ref().map_or(0, Vec::len),
        )
    }

    fn hit(&self, x: f64, y: f64) -> Option<NotesPart> {
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| r[0] <= x && x < r[2] && r[1] <= y && y < r[3])
            .map(|(_, t)| *t)
    }

    fn ok(&self) -> Outcome {
        let text = self.text.text();
        Outcome::Notes {
            text: (text != self.opened).then_some(text),
            locked: self.locked,
        }
    }

    fn activate(&mut self, part: NotesPart) -> Outcome {
        match part {
            NotesPart::Locked => {
                self.locked = !self.locked;
                self.error.clear();
            }
            NotesPart::Ok => return self.ok(),
            NotesPart::Cancel => return Outcome::Cancelled,
            NotesPart::Text | NotesPart::Card => {}
        }
        Outcome::Pending
    }

    /// The caret's place in row `n` nearest to `x`; None for a row that is not near those shown.
    fn nearest(&self, rows: &[Row], n: usize, x: f64) -> Option<usize> {
        let xs = self.offsets.get(&n)?;
        let far = |k: &usize| (xs[*k] - x).abs();
        let k = (0..=rows[n].last()).min_by(|a, b| far(a).total_cmp(&far(b)))?;
        Some(rows[n].start + k)
    }

    /// The character boundary nearest to a point (list coordinates).
    fn boundary_at(&self, x: f64, y: f64) -> Option<usize> {
        let rows = self.rows.as_ref()?;
        let (left, top, height) = self.place;
        let down = ((top - y) / height).floor() as i64 + self.first as i64;
        let n = down.clamp(0, rows.len() as i64 - 1) as usize;
        self.nearest(rows, n, x - left)
    }

    /// The wheel: `down` rows further (negative: back).
    pub fn wheel(&mut self, down: i64) {
        let rows = self.rows.as_ref().map_or(0, Vec::len);
        let last = rows.saturating_sub(self.fits) as i64;
        self.first = (self.first as i64 + down).clamp(0, last) as usize;
    }

    fn vertical(&mut self, down: bool, shift: bool) {
        let caret = self.text.caret();
        let Some(rows) = &self.rows else {
            // Not drawn since the last edit: to the line's end or start, and on.
            let to = if down {
                TextKey::End { shift }
            } else {
                TextKey::Home { shift }
            };
            self.text.key(to);
            let on = if down {
                TextKey::Right { shift }
            } else {
                TextKey::Left { shift }
            };
            self.text.key(on);
            return;
        };
        let n = row_of(rows, caret);
        let column = caret - rows[n].start;
        let here = self.offsets.get(&n).map(|xs| xs[column]);
        let x = self.goal.or(here);
        let to = if down {
            (n + 1 < rows.len()).then_some(n + 1)
        } else {
            n.checked_sub(1)
        };
        if let Some(to) = to {
            // Scrolled out of sight: the same column.
            let k = (x.and_then(|x| self.nearest(rows, to, x)))
                .unwrap_or_else(|| rows[to].start + column.min(rows[to].last()));
            self.text.place(k, shift);
            self.goal = x;
        }
    }

    /// A key. Some(text): put it on the clipboard.
    pub fn key(&mut self, key: NotesKey) -> (Outcome, Option<String>) {
        let pending = (Outcome::Pending, None);
        match key {
            NotesKey::Escape => return (Outcome::Cancelled, None),
            NotesKey::Accept => return (self.ok(), None),
            NotesKey::Tab { shift } => {
                let at = ORDER.iter().position(|p| *p == self.focus).unwrap_or(0);
                let step = if shift { ORDER.len() - 1 } else { 1 };
                self.focus = ORDER[(at + step) % ORDER.len()];
                return pending;
            }
            _ => {}
        }
        if self.focus != NotesPart::Text {
            let press = matches!(key, NotesKey::Enter | NotesKey::Edit(TextKey::Char(' ')));
            return if press {
                (self.activate(self.focus), None)
            } else {
                pending
            };
        }
        self.error.clear();
        self.follow = true;
        let edit = match key {
            NotesKey::Up { shift } => {
                self.vertical(false, shift);
                return pending;
            }
            NotesKey::Down { shift } => {
                self.vertical(true, shift);
                return pending;
            }
            NotesKey::Ends { end, shift } => {
                self.goal = None;
                let all = self.text.text().chars().count();
                self.text.place(if end { all } else { 0 }, shift);
                return pending;
            }
            NotesKey::Edit(k) => k,
            _ => TextKey::Char('\n'),
        };
        self.goal = None;
        let changes = matches!(
            edit,
            TextKey::Char(_)
                | TextKey::Backspace
                | TextKey::Delete
                | TextKey::Cut
                | TextKey::Paste(_)
        );
        if self.locked && changes {
            self.error = LOCKED.into();
            return pending;
        }
        let copied = match self.text.key(edit) {
            TextOutcome::Copy(t) if !t.is_empty() => Some(t),
            _ => None,
        };
        if changes {
            self.rows = None;
        }
        (Outcome::Pending, copied)
    }

    pub(crate) fn event(&mut self, input: &DialogInput, height: f64) -> Outcome {
        match input {
            DialogInput::Move { x, y } => {
                self.hover = self.hit(*x, height - *y);
                if self.dragging {
                    if let Some(k) = self.boundary_at(*x, height - *y) {
                        self.text.place(k, true);
                        self.follow = true;
                    }
                }
                Outcome::Pending
            }
            DialogInput::Down { x, y } => {
                if self.hit(*x, height - *y) == Some(NotesPart::Text) {
                    self.focus = NotesPart::Text;
                    self.goal = None;
                    if let Some(k) = self.boundary_at(*x, height - *y) {
                        self.text.place(k, false);
                        self.dragging = true;
                    }
                }
                Outcome::Pending
            }
            DialogInput::Up { .. } if self.dragging => {
                self.dragging = false;
                Outcome::Pending
            }
            DialogInput::Up { x, y } => match self.hit(*x, height - *y) {
                Some(part) => self.activate(part),
                None => Outcome::Pending,
            },
            DialogInput::Key(DialogKey::Escape) => Outcome::Cancelled,
            DialogInput::Key(_) => Outcome::Pending,
        }
    }

    /// The rows of `text` at the present width and font.
    fn lay(&mut self, text: &[char], measure: &mut Measure) -> Vec<Row> {
        let (inner, font) = self.laid;
        let mut known = std::mem::take(&mut self.lines);
        let (mut rows, mut start) = (Vec::new(), 0);
        for line in text.split(|c| *c == '\n') {
            let line: String = line.iter().collect();
            let lengths = match (self.lines.get(&line), known.remove(&line)) {
                (Some(now), _) => now.clone(),
                (None, Some(before)) => before,
                _ => row_lengths(&line, inner, &mut |t| measure(&drawn(t), font)),
            };
            for (k, len) in lengths.iter().enumerate() {
                let (len, wrapped) = (*len, k + 1 < lengths.len());
                rows.push(Row {
                    start,
                    len,
                    wrapped,
                });
                start += len;
            }
            start += 1; // the newline
            self.lines.insert(line, lengths);
        }
        self.offsets.clear();
        rows
    }

    pub(crate) fn paint(
        &mut self,
        l: &mut DrawList,
        w: f64,
        h: f64,
        t: ThemeId,
        s: f64,
        measure: &mut Measure,
    ) -> Result<(), DrawListError> {
        let (pad, row, gap, font) = (18.0 * s, 28.0 * s, 6.0 * s, 12.0 * s);
        let (line_h, inset) = (17.0 * s, 7.0 * s);
        let cw = (560.0 * s).min(w - 2.0 * pad).max(1.0);
        let ch = (420.0 * s).min(h - 2.0 * pad).max(1.0);
        let card = [
            ((w - cw) / 2.0).round(),
            ((h - ch) / 2.0).round(),
            ((w + cw) / 2.0).round(),
            ((h + ch) / 2.0).round(),
        ];
        let mut hits = vec![([0.0, 0.0, w, h], NotesPart::Card)];
        l.rect([0.0, 0.0, w, h], super::dialog::modal_scrim(t))?;
        let framed = |l: &mut DrawList, b: Rect, edge: &str, fill: &str| {
            l.rect(b, rgba(t, edge))?;
            let inside = [b[0] + 1.0, b[1] + 1.0, b[2] - 1.0, b[3] - 1.0];
            l.rect(inside, rgba(t, fill))
        };
        framed(l, card, "BORDER_STRONG", "PANEL_BG")?;
        let (x0, x1) = (card[0] + pad, card[2] - pad);
        let top = card[3] - pad - 22.0 * s;
        let ink = rgba(t, "TEXT_STRONG");
        l.text(x0, top + 4.0 * s, 15.0 * s, 0, ink, HEADING.as_bytes())?;

        // The buttons and the check box, from the bottom up; then a line for what to know.
        let bw = (84.0 * s).max(measure("Cancel", font) + 24.0 * s);
        let ok = [x1 - bw, card[1] + pad, x1, card[1] + pad + row];
        let cancel = [ok[0] - gap - bw, ok[1], ok[0] - gap, ok[3]];
        let side = 16.0 * s;
        let mid = (ok[1] + ok[3]) / 2.0;
        let tick = [x0, mid - side / 2.0, x0 + side, mid + side / 2.0];
        let lit = |p: NotesPart| self.hover == Some(p) || self.focus == p;
        let edge = if lit(NotesPart::Locked) {
            "ACCENT"
        } else {
            "BORDER_STRONG"
        };
        framed(
            l,
            tick,
            edge,
            if self.locked { "ACCENT" } else { "FIELD_BG" },
        )?;
        let lx = tick[2] + 8.0 * s;
        l.text(lx, mid - font * 0.35, font, 0, rgba(t, "TEXT"), b"Locked")?;
        let label_end = lx + measure("Locked", font) + gap;
        for (b, part, primary, label) in [
            (cancel, NotesPart::Cancel, false, "Cancel"),
            (ok, NotesPart::Ok, true, "OK"),
        ] {
            button(l, t, b, primary, lit(part), label, font, s)?;
            if self.focus == part {
                crate::hover_edge(l, b, rgba(t, "ACCENT"))?;
            }
        }
        let (note, color) = match (self.error.is_empty(), self.html) {
            (false, _) => (self.error.as_str(), "AXIS_X"),
            (true, true) => (HTML, "TEXT_MUTED"),
            (true, false) => ("", "TEXT"),
        };
        let y = ok[3] + gap;
        l.text(
            x0,
            y + 4.0 * s,
            11.0 * s,
            0,
            rgba(t, color),
            note.as_bytes(),
        )?;

        // The text.
        let b = [x0, y + 20.0 * s, x1, (top - gap).max(y + 20.0 * s + line_h)];
        let typing = self.focus == NotesPart::Text;
        framed(l, b, if typing { "ACCENT" } else { "BORDER" }, "FIELD_BG")?;
        // The bar that shows the place in long notes is beside the text.
        let inner = (b[2] - b[0] - 2.0 * inset - 4.0 * s).max(1.0);
        if self.laid != (inner, font) {
            self.laid = (inner, font);
            self.rows = None;
            self.lines.clear();
        }
        let text: Vec<char> = self.text.text().chars().collect();
        let rows = match self.rows.take() {
            Some(rows) => rows,
            None => self.lay(&text, measure),
        };
        self.fits = (((b[3] - b[1]) - inset) / line_h).floor().max(1.0) as usize;
        let caret = self.text.caret();
        let at = row_of(&rows, caret);
        if std::mem::take(&mut self.follow) {
            self.first = self.first.min(at).max((at + 1).saturating_sub(self.fits));
        }
        self.first = self.first.min(rows.len().saturating_sub(self.fits));
        let (x, ceiling) = (b[0] + inset, b[3] - inset / 2.0);
        self.place = (x, ceiling, line_h);
        l.clip_push(
            b[0] as i32,
            b[1] as i32,
            (b[2] - b[0]).max(0.0) as i32,
            (b[3] - b[1]).max(0.0) as i32,
        )?;
        // The offsets of the rows shown and of those that Up and Down can reach from them.
        let near = self.first.saturating_sub(1)..(self.first + self.fits + 1).min(rows.len());
        let known = std::mem::take(&mut self.offsets);
        for n in near {
            let of = |k: usize| &text[rows[n].start..rows[n].start + k];
            let xs = known.get(&n).cloned();
            let xs = xs.unwrap_or_else(|| {
                let width = |k| {
                    if k == 0 {
                        0.0
                    } else {
                        measure(&drawn(of(k)), font)
                    }
                };
                (0..=rows[n].len).map(width).collect()
            });
            self.offsets.insert(n, xs);
        }
        let selected = self.text.selection();
        for (n, Row { start, len, .. }) in rows.iter().enumerate().skip(self.first).take(self.fits)
        {
            let low = ceiling - (n - self.first + 1) as f64 * line_h;
            let (xs, len) = (&self.offsets[&n], *len);
            let line = drawn(&text[*start..start + len]);
            if let Some((a, z)) = selected {
                let (a, z) = (a.max(*start), z.min(start + len));
                if a < z {
                    let band = [x + xs[a - start], low, x + xs[z - start], low + line_h];
                    l.rect(band, rgba(t, "ACCENT_SOFT"))?;
                }
            }
            l.text(x, low + 4.0 * s, font, 0, rgba(t, "TEXT"), line.as_bytes())?;
            if typing && n == at {
                let cx = x + xs[(caret - start).min(len)];
                let bar = [cx, low + 1.0 * s, cx + 1.0, low + line_h - 1.0 * s];
                l.rect(bar, rgba(t, "TEXT"))?;
            }
        }
        // Where the shown rows are among all of them.
        if rows.len() > self.fits {
            let (all, tall) = (rows.len() as f64, b[3] - b[1] - 4.0);
            let from = b[3] - 2.0 - tall * self.first as f64 / all;
            let to = from - tall * self.fits as f64 / all;
            let bar = [b[2] - 5.0 * s, to, b[2] - 2.0 * s, from];
            l.rect(bar, rgba(t, "BORDER_STRONG"))?;
        }
        l.clip_pop()?;
        self.rows = Some(rows);
        hits.push((b, NotesPart::Text));
        hits.push(([x0, ok[1], label_end, ok[3]], NotesPart::Locked));
        hits.push((cancel, NotesPart::Cancel));
        hits.push((ok, NotesPart::Ok));
        self.hits = hits;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mono(t: &str, _: f64) -> f64 {
        t.chars().count() as f64 * 10.0
    }

    fn draw(d: &mut NotesDialog, measure: &mut Measure) {
        // The text is 100 wide: the card less its edges.
        let (w, h) = (100.0 + 4.0 * 18.0 + 14.0 + 4.0, 400.0);
        let mut l = DrawList::new(w as u32, h as u32, 1).unwrap();
        d.paint(&mut l, w, h, ThemeId::Light, 1.0, measure).unwrap();
    }

    /// A drawn window whose rows hold ten characters of ten units.
    fn laid(text: &str) -> NotesDialog {
        let mut d = NotesDialog::new(text, false, false);
        draw(&mut d, &mut mono);
        d
    }

    fn rows(d: &NotesDialog) -> Vec<(usize, usize)> {
        let rows = d.rows.as_ref().unwrap();
        rows.iter().map(|r| (r.start, r.len)).collect()
    }

    fn go(d: &mut NotesDialog, key: NotesKey) -> usize {
        d.key(key);
        d.text.caret()
    }

    const LINES: &str = "abcdefghijklmno\nxy\n0123456789AB";

    /// Up and Down follow the rows of a wrapped line and keep their x over short ones.
    #[test]
    fn up_and_down_follow_the_wrapped_rows() {
        let mut d = laid(LINES);
        assert_eq!(rows(&d), [(0, 10), (10, 5), (16, 2), (19, 10), (29, 2)]);
        let (down, up) = (
            NotesKey::Down { shift: false },
            NotesKey::Up { shift: false },
        );
        d.text.place(4, false);
        assert_eq!(go(&mut d, down.clone()), 14);
        assert_eq!(go(&mut d, down.clone()), 18, "the short row's end");
        assert_eq!(go(&mut d, down.clone()), 23, "and back to the x it had");
        assert_eq!(go(&mut d, down.clone()), 31);
        assert_eq!(go(&mut d, down), 31, "no row below");
        assert_eq!(go(&mut d, up), 23);
        d.text.place(14, false);
        d.goal = None;
        assert_eq!(go(&mut d, NotesKey::Up { shift: true }), 4);
        assert_eq!(d.text.selection(), Some((4, 14)));
        // Right of a wrapped row is its last character, not the next row's first.
        let (left, top, height) = d.place;
        assert_eq!(d.boundary_at(left + 500.0, top - 0.5 * height), Some(9));
        assert_eq!(d.boundary_at(left + 500.0, top - 1.5 * height), Some(15));
        assert_eq!(d.boundary_at(left + 500.0, top - 99.0 * height), Some(31));
    }

    /// A tab is as wide as four spaces, and one character.
    #[test]
    fn a_tab_is_four_spaces_wide() {
        let d = laid("a\tb");
        assert_eq!(d.offsets[&0], [0.0, 10.0, 50.0, 60.0]);
    }

    /// Before the next paint the rows are not known: the line above or below is still
    /// reached; and out of sight the column is kept.
    #[test]
    fn up_and_down_without_a_drawn_row() {
        let mut d = laid("ab\ncd");
        d.text.place(5, false);
        d.key(NotesKey::Edit(TextKey::Char('!')));
        assert_eq!(go(&mut d, NotesKey::Up { shift: false }), 2);
        assert_eq!(go(&mut d, NotesKey::Down { shift: false }), 3);

        let mut d = laid(&"abc\n".repeat(100));
        d.text.place(2, false);
        d.wheel(50);
        draw(&mut d, &mut mono);
        assert!(!d.offsets.contains_key(&0));
        assert_eq!(go(&mut d, NotesKey::Down { shift: false }), 6);
        draw(&mut d, &mut mono);
        assert_eq!(d.scrolled().0, 1, "the caret is brought back into view");
    }

    /// The wheel ends at the last row, so turning it back moves at once, painted or not.
    #[test]
    fn the_wheel_stops_at_the_end() {
        let mut d = laid(&"abc\n".repeat(100));
        let (_, fits, rows) = d.scrolled();
        d.wheel(1000);
        d.wheel(-1);
        draw(&mut d, &mut mono);
        assert_eq!(d.scrolled().0, rows - fits - 1);
        d.wheel(-1000);
        d.wheel(1);
        assert_eq!(d.scrolled().0, 1);
    }

    /// Long notes: opening measures each line a few times, an edit only what it changes.
    #[test]
    fn long_notes_are_measured_little() {
        let text: Vec<String> = (0..2000).map(|n| format!("{n} ab")).collect();
        let mut d = NotesDialog::new(&text.join("\n"), false, false);
        let count = |d: &mut NotesDialog| {
            let mut n = 0;
            let mut counted = |t: &str, px: f64| {
                n += 1;
                mono(t, px)
            };
            draw(d, &mut counted);
            n
        };
        let opened = count(&mut d);
        assert!((2000..3000).contains(&opened), "{opened}");
        d.key(NotesKey::Edit(TextKey::Char('x')));
        let edited = count(&mut d);
        assert!(edited < 500, "{edited}");
        let moved = count(&mut d);
        assert!(moved < 10, "{moved}");
    }

    /// Rows end between words; a word longer than a row is cut.
    #[test]
    fn rows_break_between_words() {
        let mut width = |t: &[char]| t.len() as f64;
        assert_eq!(row_lengths("one two three", 10.0, &mut width), [8, 5]);
        assert_eq!(row_lengths("one seven  x", 9.0, &mut width), [9, 3]);
        assert_eq!(row_lengths("a\tbcdefghijkl", 10.0, &mut width), [2, 10, 1]);
    }

    /// Rows are as long as they can be, also in a line far longer than one row.
    #[test]
    fn a_very_long_line_wraps() {
        let mut width = |t: &[char]| t.len() as f64;
        assert_eq!(row_lengths("", 10.0, &mut width), [0]);
        assert_eq!(row_lengths("abcdefghij", 10.0, &mut width), [10]);
        let many = row_lengths(&"x".repeat(1234), 10.0, &mut width);
        assert_eq!((many.len(), many[0], many[123]), (124, 10, 4));
        assert_eq!(row_lengths("abc", 0.5, &mut width), [1, 1, 1]);
    }
}
