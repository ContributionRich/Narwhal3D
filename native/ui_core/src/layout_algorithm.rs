//! Port of `narwhal3d/textfield.py` lines 165-271: the layout helpers for multi-line text
//! (`_wrap_paragraph`, `wrap_spans`, `caret_xy`, `index_at`, `selection_rects`).
//! RUST-PORTS-02 packet 2, extended for production host-substring metric qualification (#213).
//!
//! This module does not depend on `textfield_model.rs`: its inputs are plain code points,
//! spans and a measure callback.
//!
//! Domain: `text` is a slice of Python code points (`&[u32]`). Indices are Python codepoint
//! indices. Spans and indices are `i64` because the reference accepts any Python int and
//! slices them with Python semantics (negative indices wrap, out-of-range bounds clamp).
//!
//! The measure callback is the only font-dependent input. The reference calls it on specific
//! substrings, in a specific order. This port makes the same calls in the same order, so a
//! stateful or non-additive measure gives the same result. Widths are NOT assumed to be
//! additive: kerning makes `measure("AV") != measure("A") + measure("V")`. Caching
//! requires an additional purity/epoch contract (enforced by `text_metrics.rs`).
//!
//! Errors (the reference raises or never returns; these are not silently changed):
//! * `NoSpans`: `caret_xy` and `index_at` index `spans[line]` on an empty list (`IndexError`).
//! * `IndexOutOfRange`: `selection_rects` evaluates `text[end]` for `end < -len(text)`
//!   (`IndexError`).
//! * `NoProgress`: non-empty paragraph exhausted while measure("") exceeds width.
//!   The current Python implementation also explicitly refuses this case, rather
//!   than the historical infinite loop. No fallback or measurement restart is used.
//! * `MetricFailed`: host substring measurement failed or returned a non-finite width.
//!
//! `line_height` (the last parameter of the reference `caret_xy`) is never read there, so it is
//! not a parameter here. The adapter must ignore it, whatever its Python type.

/// `(start, end)` index pair. `text[start:end]` uses Python slice semantics.
pub type Span = (i64, i64);

const SPACE: u32 = 0x20;
const LF: u32 = 0x0A;
const ELLIPSIS_UNICODE: u32 = 0x2026;

pub const ELLIPSIZE_EMPTY_WHEN_NONPOSITIVE_WIDTH: u32 = 1 << 0;
pub const ELLIPSIZE_EMPTY_WHEN_EXHAUSTED: u32 = 1 << 1;
pub const ELLIPSIZE_FLAG_MASK: u32 =
    ELLIPSIZE_EMPTY_WHEN_NONPOSITIVE_WIDTH | ELLIPSIZE_EMPTY_WHEN_EXHAUSTED;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrapWordsMode {
    Clip = 0,
    Greedy = 1,
    RailLabel = 2,
}

impl WrapWordsMode {
    pub fn from_u32(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Clip),
            1 => Some(Self::Greedy),
            2 => Some(Self::RailLabel),
            _ => None,
        }
    }
}

/// Exact CPython 3.13 `str.isspace()` code-point set for `str.split()` parity.
fn is_py_whitespace(cp: u32) -> bool {
    matches!(
        cp,
        0x0009..=0x000D
            | 0x001C..=0x0020
            | 0x0085
            | 0x00A0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
    )
}

fn split_py_words(text: &[u32]) -> Vec<(usize, usize)> {
    let mut words = Vec::new();
    let mut start: Option<usize> = None;
    for (i, &cp) in text.iter().enumerate() {
        if is_py_whitespace(cp) {
            if let Some(s) = start.take() {
                words.push((s, i));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        words.push((s, text.len()));
    }
    words
}

/// Ellipsize `text` to fit within `width` using exact substring measurement.
/// Returns `(prefix_len, append_ellipsis)` so the fitted string is
/// `text[..prefix_len]` followed by `ellipsis` when `append_ellipsis` is true.
pub fn try_ellipsize<F: FnMut(&[u32]) -> Result<f64, LayoutError>>(
    text: &[u32],
    ellipsis: &[u32],
    width: f64,
    flags: u32,
    measure: &mut F,
) -> Result<(usize, bool), LayoutError> {
    if (flags & ELLIPSIZE_EMPTY_WHEN_NONPOSITIVE_WIDTH) != 0 && width <= 0.0 {
        return Ok((0, false));
    }
    if measure(text)? <= width {
        return Ok((text.len(), false));
    }
    let mut len = text.len();
    let mut buf = Vec::with_capacity(len.saturating_add(ellipsis.len()));
    while len > 0 {
        buf.clear();
        if let Some(prefix) = text.get(..len) {
            buf.extend_from_slice(prefix);
        }
        buf.extend_from_slice(ellipsis);
        if measure(&buf)? <= width {
            break;
        }
        len -= 1;
    }
    if len == 0 && (flags & ELLIPSIZE_EMPTY_WHEN_EXHAUSTED) != 0 {
        return Ok((0, false));
    }
    Ok((len, true))
}

fn push_line(out_cps: &mut Vec<u32>, out_spans: &mut Vec<Span>, line: &[u32]) {
    let start = out_cps.len() as i64;
    out_cps.extend_from_slice(line);
    let end = out_cps.len() as i64;
    out_spans.push((start, end));
}

fn push_clipped_line<F: FnMut(&[u32]) -> Result<f64, LayoutError>>(
    out_cps: &mut Vec<u32>,
    out_spans: &mut Vec<Span>,
    line: &[u32],
    width: f64,
    measure: &mut F,
) -> Result<(), LayoutError> {
    let ellipsis = [ELLIPSIS_UNICODE];
    let (prefix_len, append_ellipsis) = try_ellipsize(
        line,
        &ellipsis,
        width,
        ELLIPSIZE_EMPTY_WHEN_NONPOSITIVE_WIDTH | ELLIPSIZE_EMPTY_WHEN_EXHAUSTED,
        measure,
    )?;
    let start = out_cps.len() as i64;
    if let Some(prefix) = line.get(..prefix_len) {
        out_cps.extend_from_slice(prefix);
    }
    if append_ellipsis {
        out_cps.extend_from_slice(&ellipsis);
    }
    let end = out_cps.len() as i64;
    out_spans.push((start, end));
    Ok(())
}

/// Word-wrap or fit `text` into lines according to `mode`, returning concatenated
/// code points and `(start, end)` spans indexing into those code points.
pub fn try_wrap_words<F: FnMut(&[u32]) -> Result<f64, LayoutError>>(
    text: &[u32],
    width: f64,
    mode: WrapWordsMode,
    measure: &mut F,
) -> Result<(Vec<u32>, Vec<Span>), LayoutError> {
    let mut out_cps = Vec::new();
    let mut out_spans = Vec::new();
    match mode {
        WrapWordsMode::Clip => {
            let words = split_py_words(text);
            let Some(&(first_s, first_e)) = words.first() else {
                return Ok((out_cps, out_spans));
            };
            let mut line = text.get(first_s..first_e).unwrap_or_default().to_vec();
            for &(ws, we) in words.iter().skip(1) {
                let word = text.get(ws..we).unwrap_or_default();
                let mut candidate = Vec::with_capacity(line.len() + 1 + word.len());
                candidate.extend_from_slice(&line);
                candidate.push(SPACE);
                candidate.extend_from_slice(word);
                if measure(&candidate)? <= width {
                    line = candidate;
                } else {
                    push_clipped_line(&mut out_cps, &mut out_spans, &line, width, measure)?;
                    line.clear();
                    line.extend_from_slice(word);
                }
            }
            push_clipped_line(&mut out_cps, &mut out_spans, &line, width, measure)?;
            Ok((out_cps, out_spans))
        }
        WrapWordsMode::Greedy => {
            let words = split_py_words(text);
            let mut cur: Vec<u32> = Vec::new();
            for &(ws, we) in &words {
                let word = text.get(ws..we).unwrap_or_default();
                if cur.is_empty() {
                    cur.extend_from_slice(word);
                } else {
                    let mut trial = Vec::with_capacity(cur.len() + 1 + word.len());
                    trial.extend_from_slice(&cur);
                    trial.push(SPACE);
                    trial.extend_from_slice(word);
                    if measure(&trial)? > width {
                        push_line(&mut out_cps, &mut out_spans, &cur);
                        cur.clear();
                        cur.extend_from_slice(word);
                    } else {
                        cur = trial;
                    }
                }
            }
            if !cur.is_empty() {
                push_line(&mut out_cps, &mut out_spans, &cur);
            }
            Ok((out_cps, out_spans))
        }
        WrapWordsMode::RailLabel => {
            if measure(text)? <= width {
                push_line(&mut out_cps, &mut out_spans, text);
                return Ok((out_cps, out_spans));
            }
            let Some(pos) = text.iter().position(|&c| c == SPACE) else {
                push_line(&mut out_cps, &mut out_spans, text);
                return Ok((out_cps, out_spans));
            };
            push_line(
                &mut out_cps,
                &mut out_spans,
                text.get(..pos).unwrap_or_default(),
            );
            push_line(
                &mut out_cps,
                &mut out_spans,
                text.get(pos + 1..).unwrap_or_default(),
            );
            Ok((out_cps, out_spans))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutError {
    NoSpans,
    IndexOutOfRange,
    NoProgress,
    MetricFailed,
}

/// Python `lo if v < lo else hi if v > hi else v`, with no assumption that `lo <= hi`.
/// (`i64::clamp` panics when `lo > hi`, and the reference relies on that case for empty spans.)
fn py_clamp(v: i64, lo: i64, hi: i64) -> i64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// `text[start:end]` for step 1: negative bounds add the length, bounds clamp to `[0, len]`,
/// and an end before the start gives an empty slice.
fn py_slice(text: &[u32], start: i64, end: i64) -> &[u32] {
    let n = text.len() as i64;
    let adjust = |i: i64| if i < 0 { (i + n).max(0) } else { i.min(n) };
    let s = adjust(start);
    let e = adjust(end).max(s);
    &text[s as usize..e as usize]
}

/// `text[i]` for an in-range (possibly negative) index, or `None` where Python raises IndexError.
fn py_index(text: &[u32], i: i64) -> Option<u32> {
    let n = text.len() as i64;
    let j = if i < 0 { i + n } else { i };
    if j < 0 || j >= n {
        None
    } else {
        Some(text[j as usize])
    }
}

/// `str.rstrip(" ")`: trailing ASCII spaces only (not tabs, not other whitespace).
fn rstrip_spaces(s: &[u32]) -> &[u32] {
    let mut end = s.len();
    while end > 0 && s[end - 1] == SPACE {
        end -= 1;
    }
    &s[..end]
}

/// `_wrap_paragraph`: append the visual lines of `text[p0:p1]` (no newline inside) to `out`.
fn try_wrap_paragraph<F: FnMut(&[u32]) -> Result<f64, LayoutError>>(
    text: &[u32],
    p0: i64,
    p1: i64,
    width: f64,
    measure: &mut F,
    out: &mut Vec<Span>,
) -> Result<(), LayoutError> {
    let mut start = p0;
    loop {
        if measure(rstrip_spaces(py_slice(text, start, p1)))? <= width {
            out.push((start, p1));
            return Ok(());
        }
        if start >= p1 {
            return Err(LayoutError::NoProgress);
        }
        // Word breaks: just after a run of spaces. The fit test ignores trailing spaces.
        let mut best: Option<i64> = None;
        for j in (start + 1)..p1 {
            if text[(j - 1) as usize] == SPACE && text[j as usize] != SPACE {
                if measure(rstrip_spaces(py_slice(text, start, j)))? <= width {
                    best = Some(j);
                } else {
                    break;
                }
            }
        }
        // A word longer than a line: break by characters, at least one per line.
        let best = match best {
            Some(b) => b,
            None => {
                let mut b = start + 1;
                for k in (start + 2)..=p1 {
                    if measure(py_slice(text, start, k))? <= width {
                        b = k;
                    } else {
                        break;
                    }
                }
                b
            }
        };
        out.push((start, best));
        start = best;
    }
}

/// Visual lines of `text` as `(start, end)` spans wrapped to `width` with fallible measurement.
/// Paragraphs split on `\n`, which belongs to no span. Empty text gives `[(0, 0)]`; an empty
/// paragraph gives `(i, i)`.
pub fn try_wrap_spans<F: FnMut(&[u32]) -> Result<f64, LayoutError>>(
    text: &[u32],
    width: f64,
    measure: &mut F,
) -> Result<Vec<Span>, LayoutError> {
    let mut spans = Vec::new();
    let mut p0: i64 = 0;
    loop {
        let nl = text[p0 as usize..]
            .iter()
            .position(|&c| c == LF)
            .map(|i| p0 + i as i64);
        let p1 = nl.unwrap_or(text.len() as i64);
        if p1 == p0 {
            spans.push((p0, p0));
        } else {
            try_wrap_paragraph(text, p0, p1, width, measure, &mut spans)?;
        }
        match nl {
            None => return Ok(spans),
            Some(nl) => p0 = nl + 1,
        }
    }
}

/// Infallible convenience wrapper around [`try_wrap_spans`].
#[cfg(test)]
pub fn wrap_spans<F: FnMut(&[u32]) -> f64>(
    text: &[u32],
    width: f64,
    measure: &mut F,
) -> Result<Vec<Span>, LayoutError> {
    try_wrap_spans(text, width, &mut |s| Ok(measure(s)))
}

/// `(x, line)` of the caret at `index` with fallible measurement. The caret goes on the last
/// line whose `start <= index`.
pub fn try_caret_xy<F: FnMut(&[u32]) -> Result<f64, LayoutError>>(
    spans: &[Span],
    text: &[u32],
    index: i64,
    measure: &mut F,
) -> Result<(f64, usize), LayoutError> {
    let index = py_clamp(index, 0, text.len() as i64);
    let mut line = 0usize;
    for (i, &(start, _)) in spans.iter().enumerate() {
        if start <= index {
            line = i;
        } else {
            break;
        }
    }
    let &(start, end) = spans.get(line).ok_or(LayoutError::NoSpans)?;
    Ok((measure(py_slice(text, start, end.min(index)))?, line))
}

/// Infallible convenience wrapper around [`try_caret_xy`].
#[cfg(test)]
pub fn caret_xy<F: FnMut(&[u32]) -> f64>(
    spans: &[Span],
    text: &[u32],
    index: i64,
    measure: &mut F,
) -> Result<(f64, usize), LayoutError> {
    try_caret_xy(spans, text, index, &mut |s| Ok(measure(s)))
}

/// Text index whose boundary is nearest pixel `x` on visual `line` with fallible measurement.
/// The line index is clamped to the valid range. Ties go to the earlier index. On a soft-wrapped
/// line the line's end index is excluded, because `caret_xy` draws that index at the start of
/// the next line.
pub fn try_index_at<F: FnMut(&[u32]) -> Result<f64, LayoutError>>(
    spans: &[Span],
    text: &[u32],
    x: f64,
    line: i64,
    measure: &mut F,
) -> Result<i64, LayoutError> {
    let line = py_clamp(line, 0, spans.len() as i64 - 1);
    let line_idx = usize::try_from(line).map_err(|_| LayoutError::NoSpans)?;
    let &(start, end) = spans.get(line_idx).ok_or(LayoutError::NoSpans)?;
    let mut last = end;
    if let Some(&(next_start, _)) = spans.get(line_idx + 1) {
        if next_start == end && end > start {
            last = end - 1;
        }
    }
    let mut best = start;
    let mut best_d: Option<f64> = None;
    for k in start..=last {
        let d = (measure(py_slice(text, start, k))? - x).abs();
        if best_d.is_none_or(|bd| d < bd) {
            best = k;
            best_d = Some(d);
        }
    }
    Ok(best)
}

/// Infallible convenience wrapper around [`try_index_at`].
#[cfg(test)]
pub fn index_at<F: FnMut(&[u32]) -> f64>(
    spans: &[Span],
    text: &[u32],
    x: f64,
    line: i64,
    measure: &mut F,
) -> Result<i64, LayoutError> {
    try_index_at(spans, text, x, line, &mut |s| Ok(measure(s)))
}

#[test]
fn nearest_boundary_keeps_first_tie_and_nan() {
    let spans = [(1, 3)];
    let text = [65, 66, 67];
    for (x, expected) in [
        (0.0, 1),
        (5.0, 1),
        (9.0, 2),
        (15.0, 2),
        (20.0, 3),
        (f64::NAN, 1),
    ] {
        let mut lengths = Vec::new();
        let actual = index_at(&spans, &text, x, 0, &mut |s| {
            lengths.push(s.len());
            s.len() as f64 * 10.0
        });
        assert_eq!(actual, Ok(expected));
        assert_eq!(lengths, [0, 1, 2]);
    }
}

/// Highlight rectangles `(line_number, x0, x1)`, one per visual line touched by `sel`,
/// with fallible measurement. `sel` is `None` for no selection. A line whose only selected
/// character is its trailing `\n` (including an empty paragraph inside the selection) gets a
/// zero-width rect.
pub fn try_selection_rects<F: FnMut(&[u32]) -> Result<f64, LayoutError>>(
    spans: &[Span],
    text: &[u32],
    sel: Option<(i64, i64)>,
    measure: &mut F,
) -> Result<Vec<(usize, f64, f64)>, LayoutError> {
    let Some((lo, hi)) = sel else {
        return Ok(Vec::new());
    };
    let n = text.len() as i64;
    let mut rects = Vec::new();
    for (i, &(start, end)) in spans.iter().enumerate() {
        let a = lo.max(start);
        let b = hi.min(end);
        let newline_selected = if end < n {
            match py_index(text, end) {
                None => return Err(LayoutError::IndexOutOfRange),
                Some(c) => c == LF && lo <= end && end < hi,
            }
        } else {
            false
        };
        if a < b || newline_selected {
            let a = a.min(end);
            let b = a.max(b);
            let x0 = measure(py_slice(text, start, a))?;
            let x1 = measure(py_slice(text, start, b))?;
            rects.push((i, x0, x1));
        }
    }
    Ok(rects)
}

/// Infallible convenience wrapper around [`try_selection_rects`].
#[cfg(test)]
pub fn selection_rects<F: FnMut(&[u32]) -> f64>(
    spans: &[Span],
    text: &[u32],
    sel: Option<(i64, i64)>,
    measure: &mut F,
) -> Result<Vec<(usize, f64, f64)>, LayoutError> {
    try_selection_rects(spans, text, sel, &mut |s| Ok(measure(s)))
}

/// Ported from the retired Python wrap-progress watchdog test: a width or metric that can
/// never fit refuses with `NoProgress` after a bounded number of measurements, and the
/// existing zero / infinite / non-additive behaviour is unchanged.
#[cfg(test)]
mod wrap_progress_tests {
    use super::*;

    fn chars(s: &str) -> Vec<u32> {
        s.chars().map(|c| c as u32).collect()
    }

    #[test]
    fn no_progress_refuses_without_unbounded_measurement() {
        for (width, invalid_metric) in [(-1.0, false), (f64::NAN, false), (0.0, true)] {
            let mut calls = 0usize;
            let mut measure = |s: &[u32]| {
                calls += 1;
                assert!(calls <= 12, "unbounded wrap detected by the watchdog");
                if invalid_metric {
                    s.len().max(1) as f64
                } else {
                    s.len() as f64
                }
            };
            assert_eq!(
                wrap_spans(&chars("abc"), width, &mut measure),
                Err(LayoutError::NoProgress),
                "width {width}"
            );
        }
    }

    #[test]
    fn zero_infinite_and_nonadditive_behaviour() {
        let mut len = |s: &[u32]| s.len() as f64;
        assert_eq!(
            wrap_spans(&chars("abc"), 0.0, &mut len).unwrap(),
            vec![(0, 1), (1, 2), (2, 3), (3, 3)]
        );
        assert_eq!(
            wrap_spans(&chars("abc"), f64::INFINITY, &mut len).unwrap(),
            vec![(0, 3)]
        );
        assert_eq!(
            wrap_spans(&chars(""), -1.0, &mut len).unwrap(),
            vec![(0, 0)]
        );
        let av = chars("AV");
        let mut kerning = |s: &[u32]| {
            let pairs = s.windows(2).filter(|w| *w == av.as_slice()).count();
            s.len() as f64 * 10.0 - 8.0 * pairs as f64
        };
        assert_eq!(
            wrap_spans(&chars("AV AV"), 13.0, &mut kerning).unwrap(),
            vec![(0, 3), (3, 5)]
        );
    }
}
