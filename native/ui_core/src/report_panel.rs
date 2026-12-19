//! Bug Report panel model: layout, hit testing, chip packing, interaction state,
//! report numbering, Markdown formatting, and GitHub issue URL generation (#363).
//!
//! GPL-3.0-or-later.
//!
//! Coordinates for `compute_layout` / `hit_test` are Blender REGION pixels:
//! origin bottom-left, y up.

use serde_json::Value;

pub const BOX_PAD: f64 = 10.0;
pub const LINE_H: f64 = 17.0;
pub const GITHUB_NEW_ISSUE: &str = "https://github.com/ContributionRich/Narwhal3D/issues/new";
pub const GITHUB_PREFILL_LIMIT: i64 = 3500;

pub const CHECK_SHOT: u32 = 0;
pub const CHECK_LOG: u32 = 1;
pub const CHECK_AI: u32 = 2;
pub const CHECK_FILE: u32 = 3;
pub const CHECK_USAGE: u32 = 4;

pub const HIT_NONE: u32 = 0;
pub const HIT_CATEGORY: u32 = 1;
pub const HIT_BOX: u32 = 2;
pub const HIT_CHECK: u32 = 3;
pub const HIT_BUTTON: u32 = 4;

pub const BUTTON_SUBMIT: u32 = 0;
pub const BUTTON_CLEAR: u32 = 1;

pub const ACTION_NONE: u32 = 0;
pub const ACTION_BLUR: u32 = 1;
pub const ACTION_FOCUS: u32 = 2;
pub const ACTION_CATEGORY_MENU: u32 = 3;
pub const ACTION_CHECK: u32 = 4;
pub const ACTION_SUBMIT: u32 = 5;
pub const ACTION_CLEAR: u32 = 6;
pub const ACTION_EDITED: u32 = 7;
pub const ACTION_MOVED: u32 = 8;
pub const ACTION_COPY: u32 = 9;

pub const EDITOR_OP_NONE: u32 = 0;
pub const EDITOR_OP_BACKSPACE: u32 = 1;
pub const EDITOR_OP_DELETE: u32 = 2;
pub const EDITOR_OP_SELECT_ALL: u32 = 3;
pub const EDITOR_OP_COPY: u32 = 4;
pub const EDITOR_OP_CUT: u32 = 5;
pub const EDITOR_OP_MOVE_LEFT: u32 = 6;
pub const EDITOR_OP_MOVE_RIGHT: u32 = 7;
pub const EDITOR_OP_HOME: u32 = 8;
pub const EDITOR_OP_END: u32 = 9;
pub const EDITOR_OP_VERTICAL_MOVE: u32 = 10;
pub const EDITOR_OP_INSERT_CHAR: u32 = 11;
pub const EDITOR_OP_INSERT_NEWLINE: u32 = 12;
pub const EDITOR_OP_INSERT_PASTE: u32 = 13;

pub const KEY_CHAR: u32 = 0;
pub const KEY_BACK: u32 = 1;
pub const KEY_DELETE: u32 = 2;
pub const KEY_ENTER: u32 = 3;
pub const KEY_SUBMIT: u32 = 4;
pub const KEY_PASTE: u32 = 5;
pub const KEY_ESC: u32 = 6;
pub const KEY_SELECT_ALL: u32 = 7;
pub const KEY_COPY: u32 = 8;
pub const KEY_CUT: u32 = 9;
pub const KEY_LEFT: u32 = 10;
pub const KEY_RIGHT: u32 = 11;
pub const KEY_HOME: u32 = 12;
pub const KEY_END: u32 = 13;
pub const KEY_UP: u32 = 14;
pub const KEY_DOWN: u32 = 15;

pub const STATE_FLAG_INCLUDE_SHOT: u32 = 1 << 0;
pub const STATE_FLAG_INCLUDE_LOG: u32 = 1 << 1;
pub const STATE_FLAG_INCLUDE_AI: u32 = 1 << 2;
pub const STATE_FLAG_INCLUDE_FILE: u32 = 1 << 3;
pub const STATE_FLAG_MONITOR_USAGE: u32 = 1 << 4;
pub const STATE_FLAG_DRAGGING: u32 = 1 << 5;
pub const STATE_FLAG_HAS_GOAL_X: u32 = 1 << 6;
pub const STATE_FLAG_MASK: u32 = (1 << 7) - 1;

pub const ACTION_FLAG_SET_CARET_FROM_POINT: u32 = 1 << 0;
pub const ACTION_FLAG_HAS_TARGET_LINE: u32 = 1 << 1;

/// Fixed 320-byte C layout record for the Bug Report panel.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReportPanelLayout {
    pub title: [f64; 4],
    pub category: [f64; 4],
    pub box_rect: [f64; 4],
    pub checks: [[f64; 4]; 5],
    pub submit: [f64; 4],
    pub status: [f64; 4],
}

/// Fixed 32-byte C state record for the Bug Report panel's interactive flags and scroll.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReportPanelState {
    pub focus: u32,
    pub flags: u32,
    pub scroll: i64,
    pub goal_x: f64,
    pub reserved: u64,
}

/// Fixed 64-byte C action/geometry result from interaction operations.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReportPanelAction {
    pub code: u32,
    pub detail: u32,
    pub editor_op: u32,
    pub flags: u32,
    pub result_i64: i64,
    pub view_rows: i64,
    pub view_line_h: f64,
    pub view_x0: f64,
    pub view_top: f64,
    pub view_width: f64,
}

/// Fixed 24-byte C placement record for one packed chip.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReportChipPlacement {
    pub row: u32,
    pub index: u32,
    pub x: f64,
    pub width: f64,
}

pub fn category_label(category: &str) -> Option<&'static str> {
    match category {
        "bug" => Some("Bug"),
        "behavior" => Some("Behavior"),
        "idea" => Some("Idea"),
        "missing" => Some("Missing feature"),
        _ => None,
    }
}

/// Approved v4.4 dropdown, editor, attachments, notice and full-width submit layout.
pub fn compute_layout(body: [f64; 4], scale: f64) -> ReportPanelLayout {
    let s = if scale < 0.5 { 0.5 } else { scale };
    let [x0, y0, x1, y1] = body;
    let pad = 11.0 * s;
    let gap = 8.0 * s;
    let left = x0 + pad;
    let right = if x1 - pad > left { x1 - pad } else { left };
    let title = [left, y1 - 25.0 * s, right, y1 - 10.0 * s];
    let category = [left, title[1] - gap - 31.0 * s, right, title[1] - gap];
    let submit = [left, y0 + pad, right, y0 + pad + 32.0 * s];
    let status = [left, submit[3] + gap, right, submit[3] + gap + 56.0 * s];
    let mut checks = [[0.0; 4]; 5];
    let mut cy = status[3] + gap;
    // Reverse order from bottom to top: usage(4), file(3), ai(2), log(1), shot(0).
    for idx in (0..5).rev() {
        checks[idx] = [left, cy, right, cy + 27.0 * s];
        cy += 27.0 * s;
    }
    let box_y0 = cy + gap;
    let box_y1 = if category[1] - gap > box_y0 {
        category[1] - gap
    } else {
        box_y0
    };
    let box_rect = [left, box_y0, right, box_y1];
    ReportPanelLayout {
        title,
        category,
        box_rect,
        checks,
        submit,
        status,
    }
}

#[inline]
pub fn inside_rect(r: [f64; 4], x: f64, y: f64) -> bool {
    r[0] <= x && x < r[2] && r[1] <= y && y < r[3]
}

/// Hit-test `(x, y)` against `lay`. Returns `(hit_kind, hit_id)`.
pub fn hit_test(lay: &ReportPanelLayout, x: f64, y: f64) -> (u32, u32) {
    if inside_rect(lay.category, x, y) {
        return (HIT_CATEGORY, 0);
    }
    if inside_rect(lay.box_rect, x, y) {
        return (HIT_BOX, 0);
    }
    for (idx, r) in lay.checks.iter().enumerate() {
        if inside_rect(*r, x, y) {
            return (HIT_CHECK, idx as u32);
        }
    }
    if inside_rect(lay.submit, x, y) {
        return (HIT_BUTTON, BUTTON_SUBMIT);
    }
    (HIT_NONE, 0)
}

/// Apply a pointer click to the panel state and return the resulting action.
pub fn click_transition(
    lay: &ReportPanelLayout,
    state: &mut ReportPanelState,
    x: f64,
    y: f64,
    log_ok: bool,
    has_view: bool,
) -> ReportPanelAction {
    let (kind, ident) = hit_test(lay, x, y);
    match kind {
        HIT_NONE => {
            if state.focus != 0 {
                state.focus = 0;
                ReportPanelAction {
                    code: ACTION_BLUR,
                    ..Default::default()
                }
            } else {
                ReportPanelAction {
                    code: ACTION_NONE,
                    ..Default::default()
                }
            }
        }
        HIT_BOX => {
            state.focus = 1;
            let mut flags = 0;
            if has_view {
                state.flags |= STATE_FLAG_DRAGGING;
                state.flags &= !STATE_FLAG_HAS_GOAL_X;
                state.goal_x = 0.0;
                flags |= ACTION_FLAG_SET_CARET_FROM_POINT;
            }
            ReportPanelAction {
                code: ACTION_FOCUS,
                flags,
                ..Default::default()
            }
        }
        HIT_CATEGORY => {
            state.focus = 0;
            ReportPanelAction {
                code: ACTION_CATEGORY_MENU,
                ..Default::default()
            }
        }
        HIT_CHECK => {
            match ident {
                CHECK_SHOT => state.flags ^= STATE_FLAG_INCLUDE_SHOT,
                CHECK_FILE => state.flags ^= STATE_FLAG_INCLUDE_FILE,
                CHECK_AI => state.flags ^= STATE_FLAG_INCLUDE_AI,
                CHECK_USAGE => state.flags ^= STATE_FLAG_MONITOR_USAGE,
                CHECK_LOG if log_ok => state.flags ^= STATE_FLAG_INCLUDE_LOG,
                _ => {}
            }
            ReportPanelAction {
                code: ACTION_CHECK,
                detail: ident,
                ..Default::default()
            }
        }
        HIT_BUTTON => {
            if ident == BUTTON_CLEAR {
                ReportPanelAction {
                    code: ACTION_CLEAR,
                    ..Default::default()
                }
            } else {
                ReportPanelAction {
                    code: ACTION_SUBMIT,
                    ..Default::default()
                }
            }
        }
        _ => ReportPanelAction::default(),
    }
}

/// Apply a key event while the panel is active and return the editor op and action code.
pub fn key_transition(
    state: &mut ReportPanelState,
    kind: u32,
    has_measure_width: bool,
    caret_x: f64,
    caret_line: i64,
    span_count: i64,
) -> ReportPanelAction {
    if state.focus == 0 {
        return ReportPanelAction {
            code: ACTION_NONE,
            ..Default::default()
        };
    }
    if kind == KEY_ESC {
        state.focus = 0;
        return ReportPanelAction {
            code: ACTION_BLUR,
            ..Default::default()
        };
    }
    if kind == KEY_SUBMIT {
        return ReportPanelAction {
            code: ACTION_SUBMIT,
            ..Default::default()
        };
    }
    if kind == KEY_UP || kind == KEY_DOWN {
        if has_measure_width {
            let x = if (state.flags & STATE_FLAG_HAS_GOAL_X) != 0 {
                state.goal_x
            } else {
                caret_x
            };
            state.flags |= STATE_FLAG_HAS_GOAL_X;
            state.goal_x = x;
            let delta = if kind == KEY_UP { -1 } else { 1 };
            let target = caret_line.saturating_add(delta);
            let mut flags = 0;
            if target >= 0 && target < span_count {
                flags |= ACTION_FLAG_HAS_TARGET_LINE;
            }
            return ReportPanelAction {
                code: ACTION_MOVED,
                editor_op: EDITOR_OP_VERTICAL_MOVE,
                flags,
                result_i64: target,
                view_x0: x,
                ..Default::default()
            };
        }
        state.flags &= !STATE_FLAG_HAS_GOAL_X;
        state.goal_x = 0.0;
        return ReportPanelAction {
            code: ACTION_MOVED,
            editor_op: EDITOR_OP_NONE,
            ..Default::default()
        };
    }

    let (code, editor_op) = match kind {
        KEY_BACK => (ACTION_EDITED, EDITOR_OP_BACKSPACE),
        KEY_DELETE => (ACTION_EDITED, EDITOR_OP_DELETE),
        KEY_SELECT_ALL => (ACTION_MOVED, EDITOR_OP_SELECT_ALL),
        KEY_COPY => (ACTION_COPY, EDITOR_OP_COPY),
        KEY_CUT => (ACTION_EDITED, EDITOR_OP_CUT),
        KEY_LEFT => (ACTION_MOVED, EDITOR_OP_MOVE_LEFT),
        KEY_RIGHT => (ACTION_MOVED, EDITOR_OP_MOVE_RIGHT),
        KEY_HOME => (ACTION_MOVED, EDITOR_OP_HOME),
        KEY_END => (ACTION_MOVED, EDITOR_OP_END),
        KEY_CHAR => (ACTION_EDITED, EDITOR_OP_INSERT_CHAR),
        KEY_ENTER => (ACTION_EDITED, EDITOR_OP_INSERT_NEWLINE),
        KEY_PASTE => (ACTION_EDITED, EDITOR_OP_INSERT_PASTE),
        _ => {
            return ReportPanelAction {
                code: ACTION_NONE,
                ..Default::default()
            };
        }
    };
    state.flags &= !STATE_FLAG_HAS_GOAL_X;
    state.goal_x = 0.0;
    ReportPanelAction {
        code,
        editor_op,
        ..Default::default()
    }
}

/// Compute text-box view geometry and clamp scroll so `caret_line` stays visible.
pub fn compute_text_view(
    box_rect: [f64; 4],
    scale: f64,
    caret_line: i64,
    span_count: i64,
    state: &mut ReportPanelState,
) -> ReportPanelAction {
    let s = if scale < 0.5 { 0.5 } else { scale };
    let width = (box_rect[2] - box_rect[0]) - 2.0 * BOX_PAD * s;
    let line_h = LINE_H * s;
    let raw_rows = (((box_rect[3] - box_rect[1]) - 2.0 * BOX_PAD * s) / line_h).floor() as i64;
    let rows = if raw_rows < 1 { 1 } else { raw_rows };
    let mut first = state.scroll;
    if caret_line < first {
        first = caret_line;
    }
    let min_for_caret = caret_line - rows + 1;
    if first < min_for_caret {
        first = min_for_caret;
    }
    let max_first = (span_count - rows).max(0);
    if first > max_first {
        first = max_first;
    }
    if first < 0 {
        first = 0;
    }
    state.scroll = first;
    ReportPanelAction {
        code: ACTION_NONE,
        result_i64: first,
        view_rows: rows,
        view_line_h: line_h,
        view_x0: box_rect[0] + BOX_PAD * s,
        view_top: box_rect[3] - BOX_PAD * s,
        view_width: width,
        ..Default::default()
    }
}

/// Compute visual line index under region coordinate `y`.
pub fn line_at_y(first: i64, top: f64, line_h: f64, y: f64) -> i64 {
    first.saturating_add(((top - y) / line_h).floor() as i64)
}

/// Pack chips into rows so no label is clipped and each row shares spare width equally.
pub fn pack_chip_rows(
    width: f64,
    label_widths: &[f64],
    gap: f64,
    label_pad: f64,
) -> Vec<ReportChipPlacement> {
    let mut rows: Vec<Vec<(usize, f64)>> = Vec::new();
    let mut cur: Vec<(usize, f64)> = Vec::new();
    let mut used = 0.0;
    for (i, &lw) in label_widths.iter().enumerate() {
        let w = lw + 2.0 * label_pad;
        let mut need = if cur.is_empty() { w } else { used + gap + w };
        if !cur.is_empty() && need > width {
            rows.push(cur);
            cur = Vec::new();
            need = w;
        }
        cur.push((i, w));
        used = need;
    }
    if !cur.is_empty() {
        rows.push(cur);
    }
    let mut out = Vec::with_capacity(label_widths.len());
    for (row_idx, row) in rows.into_iter().enumerate() {
        let len = row.len();
        let sum_w: f64 = row.iter().map(|&(_, w)| w).sum();
        let natural = sum_w + gap * (len.saturating_sub(1) as f64);
        let extra = (width - natural).max(0.0) / (len as f64);
        let mut x = 0.0;
        for (i, w) in row {
            let ww = width.min(w + extra);
            out.push(ReportChipPlacement {
                row: row_idx as u32,
                index: i as u32,
                x,
                width: ww,
            });
            x += ww + gap;
        }
    }
    out
}

/// Parse `^## #(\d+)\b` headings in `markdown` and return `max + 1` (1 when none).
pub fn next_number(markdown: &str) -> u64 {
    let mut max_num: u64 = 0;
    for line in markdown.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(rest) = line.strip_prefix("## #") {
            let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits_len > 0 {
                // Word boundary `\b`: next char (if any) must not be ASCII word char [A-Za-z0-9_]
                let after = rest.as_bytes().get(digits_len).copied();
                let is_boundary = match after {
                    None => true,
                    Some(b) => !(b.is_ascii_alphanumeric() || b == b'_'),
                };
                if is_boundary {
                    if let Ok(n) = rest[..digits_len].parse::<u64>() {
                        if n > max_num {
                            max_num = n;
                        }
                    }
                }
            }
        }
    }
    max_num.saturating_add(1)
}

/// Count lines matching `^\*\*Status:\*\* open\s*$`.
pub fn count_open(markdown: &str) -> u64 {
    let mut count: u64 = 0;
    for line in markdown.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(rest) = line.strip_prefix("**Status:** open") {
            if rest.chars().all(char::is_whitespace) {
                count = count.saturating_add(1);
            }
        }
    }
    count
}

/// Relative path for report `number`'s document copy (`files/0005.3dm` or platform sep).
pub fn file_rel(number: i64, sep: char) -> String {
    format!("files{sep}{number:04}.3dm")
}

/// Context entry value for `format_report`.
pub enum ContextValue {
    Scalar(String),
    List(Vec<String>),
}

/// Format one report entry as Markdown, matching `narwhal3d/bugreport.py` byte-for-byte.
#[allow(clippy::too_many_arguments)]
pub fn format_report(
    number: i64,
    when: &str,
    category: &str,
    text: &str,
    context: &[(String, ContextValue)],
    shot_rel: Option<&str>,
    log_lines: Option<&[String]>,
    doc_rel: Option<&str>,
    doc_error: Option<&str>,
    ai_diagnostics: Option<&str>,
) -> String {
    let label = category_label(category).unwrap_or(category);
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("## #{number} -- {label} -- {when}"));
    lines.push(String::new());
    lines.push("**User report:**".to_string());
    lines.push(String::new());
    for ln in text.trim().split('\n') {
        if ln.is_empty() {
            lines.push(">".to_string());
        } else {
            lines.push(format!("> {ln}"));
        }
    }
    lines.push(String::new());
    lines.push("**Context (captured automatically):**".to_string());
    lines.push(String::new());
    for (k, v) in context {
        match v {
            ContextValue::List(items) => {
                lines.push(format!("- {k}:"));
                if items.is_empty() {
                    lines.push("    (none)".to_string());
                } else {
                    for item in items {
                        lines.push(format!("    {item}"));
                    }
                }
            }
            ContextValue::Scalar(val) => {
                lines.push(format!("- {k}: {val}"));
            }
        }
    }
    if let Some(shot) = shot_rel {
        if !shot.is_empty() {
            lines.push(format!("- Screenshot: `{shot}`"));
        }
    }
    if let Some(doc) = doc_rel {
        if !doc.is_empty() {
            lines.push(format!(
                "- Document file: `{doc}` (a copy, as it was when reported)"
            ));
        } else if let Some(err) = doc_error {
            if !err.is_empty() {
                lines.push(format!("- Document file: NOT saved -- {err}"));
            }
        }
    } else if let Some(err) = doc_error {
        if !err.is_empty() {
            lines.push(format!("- Document file: NOT saved -- {err}"));
        }
    }
    if let Some(logs) = log_lines {
        if !logs.is_empty() {
            lines.push(String::new());
            lines.push(format!("**Session log (last {} lines):**", logs.len()));
            lines.push(String::new());
            lines.push("```".to_string());
            for ln in logs {
                lines.push(ln.replace("```", "'''"));
            }
            lines.push("```".to_string());
        }
    }
    if let Some(ai) = ai_diagnostics {
        lines.push(String::new());
        lines.push(
            "**AI diagnostics (structural metadata; no chat text, images or credentials):**"
                .to_string(),
        );
        lines.push(String::new());
        lines.push("```json".to_string());
        lines.push(ai.replace("```", "'''"));
        lines.push("```".to_string());
    }
    lines.push(String::new());
    lines.push("**Status:** open".to_string());
    lines.push(String::new());
    lines.push("---".to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// Split lines matching Python's `str.splitlines()` (without keeping line endings).
fn py_splitlines(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            out.push(&s[start..i]);
            i += 1;
            start = i;
        } else if b == b'\r' {
            out.push(&s[start..i]);
            i += 1;
            if i < bytes.len() && bytes[i] == b'\n' {
                i += 1;
            }
            start = i;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        out.push(&s[start..]);
    }
    out
}

/// Build a bounded issue title from the selected category and first non-blank report line.
pub fn github_title(category: &str, text: &str) -> String {
    let label = category_label(category).unwrap_or("Report");
    let first = py_splitlines(text)
        .into_iter()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or("Report");
    let prefix = format!("[{label}] ");
    let prefix_chars = prefix.chars().count();
    let budget = 100usize.saturating_sub(prefix_chars).max(1);
    let truncated: String = first.chars().take(budget).collect();
    format!("{prefix}{truncated}")
}

/// Return a privacy-reviewed Markdown body for a user-controlled GitHub submission.
pub fn github_body(entry: &str, home: &str) -> String {
    let mut body = entry.to_string();
    if !home.is_empty() && home != "/" && home != "\\" {
        body = body.replace(home, "~");
    }
    let mut lines: Vec<String> = Vec::new();
    for line in py_splitlines(&body) {
        if line.starts_with("- Screenshot: `") {
            lines.push(
                "- Screenshot: saved locally; attach it manually if it is safe to share"
                    .to_string(),
            );
        } else if line.starts_with("- Document file: `") {
            lines.push(
                "- Document file: saved locally; attach it only after reviewing its contents"
                    .to_string(),
            );
        } else {
            lines.push(line.to_string());
        }
    }
    let notice = "<!-- Review this report and remove private information before submitting. \
Narwhal did not upload any screenshot, log, or document automatically. -->";
    let joined = lines.join("\n");
    format!("{notice}\n\n{}\n", joined.trim())
}

/// Encode a UTF-8 string using `application/x-www-form-urlencoded` (`urllib.parse.quote_plus`).
fn quote_plus(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
    }
    out
}

/// Build a prefilled GitHub issue URL; oversized bodies are truncated with clipboard notice.
pub fn github_issue_url(category: &str, text: &str, body: &str, limit: i64) -> String {
    let lim = if limit < 200 { 200 } else { limit as usize };
    let body_chars = body.chars().count();
    let final_body = if body_chars > lim {
        let prefix: String = body.chars().take(lim).collect();
        format!(
            "{}\n\n---\nThe full sanitized report is in your clipboard. Paste it here before submitting.\n",
            prefix.trim_end()
        )
    } else {
        body.to_string()
    };
    let title = github_title(category, text);
    format!(
        "{GITHUB_NEW_ISSUE}?title={}&body={}&labels=bug",
        quote_plus(&title),
        quote_plus(&final_body)
    )
}

/// Dispatch JSON/UTF-8 text operations for FFI `narwhal_ui_report_panel_text_op_v1`.
pub(crate) fn run_text_op(op: u32, input: &str) -> Result<String, ()> {
    match op {
        0 => Ok(next_number(input).to_string()),
        1 => Ok(count_open(input).to_string()),
        2 => {
            let v: Value = serde_json::from_str(input).map_err(|_| ())?;
            let number = v.get("number").and_then(Value::as_i64).ok_or(())?;
            let sep = v
                .get("sep")
                .and_then(Value::as_str)
                .and_then(|s| s.chars().next())
                .unwrap_or('/');
            Ok(file_rel(number, sep))
        }
        3 => {
            let v: Value = serde_json::from_str(input).map_err(|_| ())?;
            let number = v.get("number").and_then(Value::as_i64).ok_or(())?;
            let when = v.get("when").and_then(Value::as_str).ok_or(())?;
            let category = v.get("category").and_then(Value::as_str).ok_or(())?;
            let text = v.get("text").and_then(Value::as_str).ok_or(())?;
            let ctx_arr = v.get("context").and_then(Value::as_array).ok_or(())?;
            let mut context = Vec::with_capacity(ctx_arr.len());
            for item in ctx_arr {
                let pair = item.as_array().ok_or(())?;
                if pair.len() != 2 {
                    return Err(());
                }
                let k = pair[0].as_str().ok_or(())?.to_string();
                let val = match &pair[1] {
                    Value::Array(arr) => {
                        let mut list = Vec::with_capacity(arr.len());
                        for elem in arr {
                            let s = elem.as_str().ok_or(())?.to_string();
                            list.push(s);
                        }
                        ContextValue::List(list)
                    }
                    Value::String(s) => ContextValue::Scalar(s.clone()),
                    _ => return Err(()),
                };
                context.push((k, val));
            }
            let shot_rel = match v.get("shot_rel") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.as_str()),
                _ => return Err(()),
            };
            let log_lines_owned: Option<Vec<String>> = match v.get("log_lines") {
                None | Some(Value::Null) => None,
                Some(Value::Array(arr)) => {
                    let mut out = Vec::with_capacity(arr.len());
                    for elem in arr {
                        out.push(elem.as_str().ok_or(())?.to_string());
                    }
                    Some(out)
                }
                _ => return Err(()),
            };
            let doc_rel = match v.get("doc_rel") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.as_str()),
                _ => return Err(()),
            };
            let doc_error = match v.get("doc_error") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.as_str()),
                _ => return Err(()),
            };
            let ai_diagnostics = match v.get("ai_diagnostics") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.as_str()),
                _ => return Err(()),
            };
            Ok(format_report(
                number,
                when,
                category,
                text,
                &context,
                shot_rel,
                log_lines_owned.as_deref(),
                doc_rel,
                doc_error,
                ai_diagnostics,
            ))
        }
        4 => {
            let v: Value = serde_json::from_str(input).map_err(|_| ())?;
            let category = v.get("category").and_then(Value::as_str).ok_or(())?;
            let text = v.get("text").and_then(Value::as_str).ok_or(())?;
            Ok(github_title(category, text))
        }
        5 => {
            let v: Value = serde_json::from_str(input).map_err(|_| ())?;
            let entry = v.get("entry").and_then(Value::as_str).ok_or(())?;
            let home = v.get("home").and_then(Value::as_str).unwrap_or("");
            Ok(github_body(entry, home))
        }
        6 => {
            let v: Value = serde_json::from_str(input).map_err(|_| ())?;
            let category = v.get("category").and_then(Value::as_str).ok_or(())?;
            let text = v.get("text").and_then(Value::as_str).ok_or(())?;
            let body = v.get("body").and_then(Value::as_str).ok_or(())?;
            let limit = v
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(GITHUB_PREFILL_LIMIT);
            Ok(github_issue_url(category, text, body, limit))
        }
        _ => Err(()),
    }
}
