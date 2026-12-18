//! Command-bar text selection: mouse press/drag/multi-click selection over the
//! command input line and the history rows (issue: command-bar text cannot be
//! highlighted to copy).
//!
//! Positions are `(row, col)` with `col` a code-point index into that row's text
//! (the same index domain as `editor.rs`, so multi-byte characters are one column).
//! The host maps a pointer x to `col` with the text-layout `index_at` export, which
//! uses the exact glyph metrics the draw uses; this module owns everything after that:
//! click counting, word/line units, drag extension, clamping past either end and the
//! ordered range that is painted and copied.
//!
//! OURS: a word is a maximal run of one class (word characters = alphanumeric or
//! `_`; whitespace; any other single character is its own unit), matching the
//! usual desktop text-field double-click.

/// Unit the selection grows by while dragging.
pub const UNIT_CHAR: u32 = 1;
pub const UNIT_WORD: u32 = 2;
pub const UNIT_LINE: u32 = 3;

/// Host-owned selection state (`#[repr(C)]`, 64 bytes). Zeroed = no selection.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SelectState {
    /// The unit under the initial press: `[anchor_lo, anchor_hi)` in `anchor_row`.
    pub anchor_row: i64,
    pub anchor_lo: i64,
    pub anchor_hi: i64,
    pub caret_row: i64,
    pub caret_col: i64,
    /// `UNIT_*`, or 0 when there is no selection at all.
    pub unit: u32,
    /// 1 while the button is held.
    pub dragging: u32,
    pub last_press_ms: f64,
    pub last_x: f32,
    pub last_y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Word,
    Space,
    Other,
}

fn class_of(cp: u32) -> Class {
    match char::from_u32(cp) {
        Some(c) if c.is_alphanumeric() || c == '_' => Class::Word,
        Some(c) if c.is_whitespace() => Class::Space,
        _ => Class::Other,
    }
}

/// The word unit containing `index` (a caret position). At the end of the text, or
/// between two classes, the character BEFORE the caret wins only when there is no
/// character after it. Punctuation is a one-character unit.
pub fn word_bounds(text: &[u32], index: i64) -> (usize, usize) {
    let n = text.len();
    if n == 0 {
        return (0, 0);
    }
    let i = index.clamp(0, n as i64) as usize;
    let at = if i == n { n - 1 } else { i };
    let class = class_of(text[at]);
    if class == Class::Other {
        return (at, at + 1);
    }
    let mut lo = at;
    while lo > 0 && class_of(text[lo - 1]) == class {
        lo -= 1;
    }
    let mut hi = at + 1;
    while hi < n && class_of(text[hi]) == class {
        hi += 1;
    }
    (lo, hi)
}

/// Clamp a raw pointer position: above the first row is the start of the text, below
/// the last row is its end, and a column outside the row is clamped to it.
fn clamp_pos(raw_row: i64, col: i64, rows: i64, len: usize) -> (i64, i64) {
    let len = len as i64;
    if rows <= 0 {
        return (0, 0);
    }
    if raw_row < 0 {
        (0, 0)
    } else if raw_row >= rows {
        (rows - 1, len)
    } else {
        (raw_row, col.clamp(0, len))
    }
}

fn unit_bounds(unit: u32, text: &[u32], col: i64) -> (i64, i64) {
    match unit {
        UNIT_WORD => {
            let (a, b) = word_bounds(text, col);
            (a as i64, b as i64)
        }
        UNIT_LINE => (0, text.len() as i64),
        _ => (col, col),
    }
}

impl SelectState {
    pub fn clear(&mut self) {
        *self = SelectState {
            last_press_ms: self.last_press_ms,
            last_x: self.last_x,
            last_y: self.last_y,
            ..SelectState::default()
        };
    }

    /// A left press. `text` is the text of the (clamped) row under the pointer.
    /// Consecutive presses within `multi_ms` and `slop` pixels count up 1, 2, 3 and
    /// then wrap to 1. Returns the click count used.
    #[allow(clippy::too_many_arguments)]
    pub fn press(
        &mut self,
        text: &[u32],
        raw_row: i64,
        col: i64,
        rows: i64,
        time_ms: f64,
        x: f32,
        y: f32,
        multi_ms: f64,
        slop: f32,
    ) -> u32 {
        let near = (x - self.last_x).abs() <= slop && (y - self.last_y).abs() <= slop;
        let quick = self.unit != 0
            && time_ms >= self.last_press_ms
            && time_ms - self.last_press_ms <= multi_ms;
        let clicks = if near && quick {
            self.unit % 3 + 1
        } else {
            UNIT_CHAR
        };
        let (row, col) = clamp_pos(raw_row, col, rows, text.len());
        let (lo, hi) = unit_bounds(clicks, text, col);
        *self = SelectState {
            anchor_row: row,
            anchor_lo: lo,
            anchor_hi: hi,
            caret_row: row,
            caret_col: hi,
            unit: clicks,
            dragging: 1,
            last_press_ms: time_ms,
            last_x: x,
            last_y: y,
        };
        clicks
    }

    /// Pointer moved with the button held: extend from the anchor unit to the unit
    /// under the pointer. No-op when not dragging.
    pub fn drag(&mut self, text: &[u32], raw_row: i64, col: i64, rows: i64) {
        if self.dragging == 0 || self.unit == 0 {
            return;
        }
        let (row, col) = clamp_pos(raw_row, col, rows, text.len());
        let (lo, hi) = unit_bounds(self.unit, text, col);
        let before = (row, col) < (self.anchor_row, self.anchor_lo)
            || (row == self.anchor_row && lo < self.anchor_lo);
        self.caret_row = row;
        self.caret_col = if before { lo } else { hi };
    }

    pub fn release(&mut self) {
        self.dragging = 0;
    }

    /// Ordered non-empty range `(row0, col0, row1, col1)`, or None.
    pub fn range(&self) -> Option<(i64, i64, i64, i64)> {
        if self.unit == 0 {
            return None;
        }
        let caret = (self.caret_row, self.caret_col);
        let (start, end) = if caret < (self.anchor_row, self.anchor_lo) {
            (caret, (self.anchor_row, self.anchor_hi))
        } else {
            (
                (self.anchor_row, self.anchor_lo),
                caret.max((self.anchor_row, self.anchor_hi)),
            )
        };
        (start < end).then_some((start.0, start.1, end.0, end.1))
    }

    /// The selected `[lo, hi)` of row `row` whose text has `len` code points.
    pub fn row_span(&self, row: i64, len: usize) -> Option<(usize, usize)> {
        let (r0, c0, r1, c1) = self.range()?;
        if row < r0 || row > r1 {
            return None;
        }
        let len = len as i64;
        let lo = if row == r0 { c0.clamp(0, len) } else { 0 };
        let hi = if row == r1 { c1.clamp(0, len) } else { len };
        // an empty span inside a multi-row range still counts: it carries a newline
        Some((lo as usize, hi as usize))
    }
}
