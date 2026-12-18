//! Command-bar text selection on the painted command bar (#1028, ported to R4).
//!
//! The painter (`cmdbar_paint`) owns the history rows, the input line and the exact
//! geometry it painted; this module owns the mouse selection over them: hit testing a
//! region-local point to a (row, column) with the host's own glyph measurement, click
//! counting and word/line units (`cmdbar_select::SelectState`), drag clamping, the
//! highlight the painter draws and the text Ctrl+C copies. The application only routes
//! press / move / release and applies the input-line range to its text field.
use crate::cmdbar_paint::{Measure, Painted, State};
use crate::cmdbar_select::SelectState;
use crate::layout_algorithm::{try_index_at, try_selection_rects, LayoutError};

/// Which text a selection lives in.
pub const WHICH_NONE: u32 = 0;
pub const WHICH_HISTORY: u32 = 1;
pub const WHICH_INPUT: u32 = 2;

/// OURS: the common desktop double-click interval and pointer slop (as before the port).
pub const MULTI_CLICK_MS: f64 = 400.0;
pub const SLOP_PX: f32 = 4.0;

/// The two selections and the live drag; part of the painter's state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Selection {
    pub history: SelectState,
    pub input: SelectState,
    /// `WHICH_*` while the button is held over a text drag.
    pub drag: u32,
}

/// Text under a point: which, row, column, the row's code points and the row count.
#[derive(Clone, Debug, PartialEq)]
pub struct TextHit {
    pub which: u32,
    pub row: i64,
    pub col: i64,
    pub text: Vec<u32>,
    pub rows: i64,
}

fn points(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

/// Column nearest `x` (relative to the row's painted left edge) in one unwrapped line.
fn column(
    measure: &mut dyn Measure,
    font: u32,
    size: f64,
    text: &[u32],
    x: f64,
) -> Result<i64, LayoutError> {
    let spans = [(0i64, text.len() as i64)];
    let mut m = |s: &[u32]| -> Result<f64, LayoutError> {
        if s.is_empty() {
            Ok(0.0)
        } else {
            measure.width(font, size, s)
        }
    };
    try_index_at(&spans, text, x, 0, &mut m)
}

/// `(x0, x1)` of `text[lo..hi]` in one unwrapped line, relative to its left edge.
pub fn span_x(
    measure: &mut dyn Measure,
    font: u32,
    size: f64,
    text: &[u32],
    lo: i64,
    hi: i64,
) -> Result<Option<(f64, f64)>, LayoutError> {
    let spans = [(0i64, text.len() as i64)];
    let mut m = |s: &[u32]| -> Result<f64, LayoutError> {
        if s.is_empty() {
            Ok(0.0)
        } else {
            measure.width(font, size, s)
        }
    };
    let rects = try_selection_rects(&spans, text, Some((lo, hi)), &mut m)?;
    Ok(rects.first().map(|r| (r.1, r.2)))
}

/// The input line or history row under region-local (x, y) in the last paint.
///
/// With `clamp`, the input line is skipped and a point outside every history row snaps
/// to the nearest painted one (above the top row = its start, below the bottom = its end).
pub fn text_at(
    state: &State,
    painted: &Painted,
    measure: &mut dyn Measure,
    x: f64,
    y: f64,
    clamp: bool,
) -> Result<Option<TextHit>, LayoutError> {
    let Some(theme) = state.theme.as_ref() else {
        return Ok(None);
    };
    if let Some(r) = painted.input_rect {
        if !clamp && r[1] <= y && y < r[3] && x >= r[0] - 4.0 {
            let text = points(&state.input_text);
            let col = column(
                measure,
                theme.font_id,
                theme.input_font,
                &text,
                x - r[0].round(),
            )?;
            return Ok(Some(TextHit {
                which: WHICH_INPUT,
                row: 0,
                col,
                text,
                rows: 1,
            }));
        }
    }
    let n = state.history.len();
    let rows: Vec<(usize, [f64; 4])> = painted
        .history_rows
        .iter()
        .filter_map(|&(i, r)| usize::try_from(i).ok().filter(|&i| i < n).map(|i| (i, r)))
        .collect();
    let hit = |i: usize, col: i64| TextHit {
        which: WHICH_HISTORY,
        row: i as i64,
        col,
        text: points(&state.history[i]),
        rows: n as i64,
    };
    match rows.iter().find(|(_, r)| r[1] <= y && y < r[3]) {
        Some(&(i, r)) => {
            let text = points(&state.history[i]);
            let col = column(
                measure,
                theme.font_id,
                theme.font_size,
                &text,
                x - r[0].round(),
            )?;
            Ok(Some(TextHit { col, ..hit(i, 0) }))
        }
        None if !clamp || rows.is_empty() => Ok(None),
        None => {
            let top = rows
                .iter()
                .max_by(|a, b| a.1[3].total_cmp(&b.1[3]))
                .unwrap();
            let bottom = rows
                .iter()
                .min_by(|a, b| a.1[1].total_cmp(&b.1[1]))
                .unwrap();
            if y >= top.1[3] {
                Ok(Some(hit(top.0, -1)))
            } else {
                Ok(Some(hit(bottom.0, 1 << 40)))
            }
        }
    }
}

/// Click elsewhere: drop both selections (except `keep`, whose click history a press on
/// its text needs to count double and triple clicks) and any drag. True when a visible
/// selection changed.
pub fn clear(sel: &mut Selection, keep: u32) -> bool {
    sel.drag = WHICH_NONE;
    let mut changed = false;
    for (which, s) in [
        (WHICH_HISTORY, &mut sel.history),
        (WHICH_INPUT, &mut sel.input),
    ] {
        if which != keep && s.range().is_some() {
            s.clear();
            changed = true;
        }
    }
    changed
}

/// A left press at region-local (x, y): starts a selection on the text under it and
/// clears the others. Returns (which, clicks); which is `WHICH_NONE` off the text.
pub fn press(
    state: &State,
    painted: &Painted,
    sel: &mut Selection,
    measure: &mut dyn Measure,
    x: f64,
    y: f64,
    time_ms: f64,
) -> Result<(u32, u32), LayoutError> {
    let hit = text_at(state, painted, measure, x, y, false)?;
    clear(sel, hit.as_ref().map_or(WHICH_NONE, |h| h.which));
    let Some(h) = hit else {
        return Ok((WHICH_NONE, 0));
    };
    let target = if h.which == WHICH_INPUT {
        &mut sel.input
    } else {
        &mut sel.history
    };
    let clicks = target.press(
        &h.text,
        h.row,
        h.col,
        h.rows,
        time_ms,
        x as f32,
        y as f32,
        MULTI_CLICK_MS,
        SLOP_PX,
    );
    sel.drag = h.which;
    Ok((h.which, clicks))
}

/// The pointer moved: extend a held selection. Returns the drag's `WHICH_*` (0: none live).
pub fn drag(
    state: &State,
    painted: &Painted,
    sel: &mut Selection,
    measure: &mut dyn Measure,
    x: f64,
    y: f64,
) -> Result<u32, LayoutError> {
    match sel.drag {
        WHICH_INPUT => {
            if let (Some(r), Some(theme)) = (painted.input_rect, state.theme.as_ref()) {
                let text = points(&state.input_text);
                let col = column(
                    measure,
                    theme.font_id,
                    theme.input_font,
                    &text,
                    x - r[0].round(),
                )?;
                sel.input.drag(&text, 0, col, 1);
            }
            Ok(WHICH_INPUT)
        }
        WHICH_HISTORY => {
            if let Some(h) = text_at(state, painted, measure, x, y, true)? {
                if h.which == WHICH_HISTORY {
                    sel.history.drag(&h.text, h.row, h.col, h.rows);
                }
            }
            Ok(WHICH_HISTORY)
        }
        _ => Ok(WHICH_NONE),
    }
}

/// The button went up: end a live drag. Returns the drag's `WHICH_*` (0: none was live).
pub fn release(sel: &mut Selection) -> u32 {
    let which = sel.drag;
    match which {
        WHICH_HISTORY => sel.history.release(),
        WHICH_INPUT => sel.input.release(),
        _ => {}
    }
    sel.drag = WHICH_NONE;
    which
}

/// The selected history text (rows joined by newlines), or "" when none is selected.
pub fn history_copy_text(state: &State, sel: &Selection) -> String {
    let Some((r0, _, r1, _)) = sel.history.range() else {
        return String::new();
    };
    let n = state.history.len() as i64;
    let mut parts = Vec::new();
    for row in r0.max(0)..=r1.min(n - 1) {
        let line: Vec<char> = state.history[row as usize].chars().collect();
        if let Some((lo, hi)) = sel.history.row_span(row, line.len()) {
            parts.push(line[lo..hi].iter().collect::<String>());
        }
    }
    parts.join("\n")
}

/// The input-line selection for the application's text field: `Some((lo, hi))` ordered,
/// else `None` with the caret column in the second slot.
pub fn input_range(sel: &Selection) -> (Option<(i64, i64)>, i64) {
    match sel.input.range() {
        Some((_, c0, _, c1)) => (Some((c0, c1)), c1),
        None => (None, sel.input.caret_col),
    }
}
