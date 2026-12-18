//! AI settings popup geometry and navigation (A4), AI Settings Popup ABI 1.
//!
//! Rust owns the side-anchored panel placement, header/body/footer bands, card and
//! field layout, text wrapping and the status line cap, scrolling, the open list,
//! the half-open clipped hit test, keyboard list movement, the Tab order and the
//! text-field scroll offset. The host keeps the draft values, validation,
//! callbacks, text measurement (blf) and painting.
//!
//! Rectangles are `[left, bottom, right, top]` in physical window pixels, y up.
//! Rounding is round-half-even, as in the retired Python.

use crate::layout_algorithm::{try_wrap_spans, LayoutError};
use crate::text_metrics_ffi::NarwhalTextMeasure;
use serde_json::{json, Value};
use std::ffi::c_void;

pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_SHORT: u32 = 3;

pub const OP_LAYOUT: u32 = 0;
pub const OP_DROPDOWN: u32 = 1;
pub const OP_HIT: u32 = 2;
pub const OP_MENU_MOVE: u32 = 3;
pub const OP_TAB: u32 = 4;
pub const OP_FIELD_OFFSET: u32 = 5;
pub const OP_ENSURE_VISIBLE: u32 = 6;

const MAX_INPUT_BYTES: usize = 1 << 20;
/// Largest window side, anchor distance or scale product accepted.
const MAX_COORD: f64 = 1e9;
const STATUS_LINES: usize = 3;
const MENU_ROWS: i64 = 7;
const NARROW_INNER: f64 = 300.0;

const FIELD_INSET: f64 = 11.0;
const ELLIPSIS: u32 = 0x2026;

type Rect = [i64; 4];

/// Width of `text` (UTF-32) at the unrounded font size; `None` aborts the call.
pub type Measure<'a> = &'a mut dyn FnMut(&[u32]) -> Option<f64>;

fn round(v: f64) -> i64 {
    v.round_ties_even() as i64
}

fn round_rect(r: [f64; 4]) -> Rect {
    r.map(round)
}

fn inside(r: &[f64; 4], x: f64, y: f64) -> bool {
    r[0] <= x && x < r[2] && r[1] <= y && y < r[3]
}

fn intersect(a: &[f64; 4], b: &[f64; 4]) -> [f64; 4] {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}

fn num(v: &Value, key: &str) -> Option<f64> {
    v.get(key)?.as_f64().filter(|n| n.abs() <= MAX_COORD)
}

fn scale(v: &Value) -> Option<f64> {
    num(v, "scale").filter(|s| *s > 0.0)
}

fn int(v: &Value, key: &str) -> Option<i64> {
    v.get(key)?
        .as_i64()
        .filter(|n| n.unsigned_abs() <= MAX_COORD as u64)
}

fn flag(v: &Value, key: &str) -> Option<bool> {
    v.get(key)?.as_bool()
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str()
}

fn floats<const N: usize>(v: &Value) -> Option<[f64; N]> {
    let items = v.as_array()?;
    if items.len() != N {
        return None;
    }
    let mut out = [0.0; N];
    for (slot, item) in out.iter_mut().zip(items) {
        *slot = item.as_f64().filter(|n| n.abs() <= MAX_COORD)?;
    }
    Some(out)
}

struct Node {
    key: String,
    kind: &'static str,
    rect: [f64; 4],
    text: String,
    size: u32,
    tone: &'static str,
}

impl Node {
    fn json(&self, r: &Rect) -> Value {
        json!([self.key, self.kind, r, self.text, self.size, self.tone])
    }
}

/// The scroll body in unscaled units, y down from the body top.
struct Body<'a, 'm> {
    nodes: Vec<Node>,
    cursor: f64,
    left: f64,
    right: f64,
    scale: f64,
    error_field: &'a str,
    error: &'a str,
    measure: Measure<'m>,
}

impl Body<'_, '_> {
    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        key: &str,
        kind: &'static str,
        (l, t, r, h): (f64, f64, f64, f64),
        text: &str,
        size: u32,
        tone: &'static str,
    ) {
        self.nodes.push(Node {
            key: key.to_owned(),
            kind,
            rect: [l, t, r, t + h],
            text: text.to_owned(),
            size,
            tone,
        });
    }

    fn row(&mut self, key: &str, kind: &'static str, h: f64, text: &str) {
        let at = (self.left, self.cursor, self.right, h);
        self.push(key, kind, at, text, 12, "text");
    }

    /// Wrapped 11 px lines between `a` and `b`; past `limit` the last one ends in "…".
    fn lines(
        &mut self,
        key: &str,
        text: &str,
        tone: &'static str,
        (a, b): (f64, f64),
        limit: Option<usize>,
    ) -> Option<()> {
        let available = ((b - a) * self.scale).max(1.0);
        let chars: Vec<u32> = text.chars().map(u32::from).collect();
        let spans = try_wrap_spans(&chars, available, &mut |part| {
            (self.measure)(part).ok_or(LayoutError::MetricFailed)
        })
        .ok()?;
        let shown = limit.unwrap_or(spans.len()).min(spans.len());
        for (index, &(lo, hi)) in spans[..shown].iter().enumerate() {
            let mut value = chars[lo as usize..hi as usize].to_vec();
            if spans.len() > shown && index == shown - 1 {
                value.push(ELLIPSIS);
                while value.len() > 1 && (self.measure)(&value)? > available {
                    value.remove(value.len() - 2);
                }
            }
            let line: String = value.into_iter().filter_map(char::from_u32).collect();
            self.push(key, "text", (a, self.cursor, b, 16.0), &line, 11, tone);
            self.cursor += 16.0;
        }
        Some(())
    }

    fn full_lines(&mut self, key: &str, text: &str, tone: &'static str) -> Option<()> {
        self.lines(key, text, tone, (self.left, self.right), None)
    }

    fn field(
        &mut self,
        key: &str,
        label: &str,
        kind: &'static str,
        text: &str,
        help: &str,
    ) -> Option<()> {
        self.row(&format!("{key}_label"), "text", 17.0, label);
        self.cursor += 21.0;
        self.row(key, kind, 35.0, text);
        self.cursor += 41.0;
        if self.error_field == key {
            let error = self.error;
            self.full_lines(&format!("{key}_error"), error, "error")?;
        } else if !help.is_empty() {
            self.full_lines(&format!("{key}_help"), help, "muted")?;
        }
        self.cursor += 8.0;
        Some(())
    }

    /// Opens a card; returns its index for [`Body::end_card`].
    fn start_card(&mut self, key: &str, pad: f64, w: f64, title: &str, subtitle: &str) -> usize {
        let (c, left, right) = (self.cursor, self.left, self.right);
        let index = self.nodes.len();
        self.push(key, "card", (pad, c, w - pad, 0.0), "", 12, "text");
        let badge = (left, c + 12.0, left + 28.0, 28.0);
        self.push(&format!("{key}_badge"), "badge", badge, key, 12, "text");
        let at = (left + 38.0, c + 10.0, right, 20.0);
        self.push(&format!("{key}_title"), "text", at, title, 14, "text");
        let at = (left + 38.0, c + 30.0, right, 16.0);
        self.push(
            &format!("{key}_subtitle"),
            "text",
            at,
            subtitle,
            11,
            "muted",
        );
        self.cursor += 58.0;
        index
    }

    fn end_card(&mut self, index: usize) {
        self.cursor += 5.0;
        self.nodes[index].rect[3] = self.cursor;
        self.cursor += 12.0;
    }
}

/// The panel, its three bands, the pinned items and the scrolled body items.
pub fn layout(q: &Value, measure: Measure) -> Option<Value> {
    let s = scale(q)?;
    let [ww, wh] = floats::<2>(q.get("window")?)?;
    let [ax, ay] = floats::<2>(q.get("anchor")?)?;
    if ww <= 0.0 || wh <= 0.0 {
        return None;
    }
    let margin = round(8.0 * s).min((ww.min(wh) / 4.0) as i64);
    let width = round(520.0 * s).min(ww as i64 - 2 * margin);
    let height = round(720.0 * s).min(wh as i64 - 2 * margin);
    let (m, wf, hf, gap) = (
        margin as f64,
        width as f64,
        height as f64,
        round(8.0 * s) as f64,
    );
    // Prefer LEFT of the right-dock button, never centred over the document.
    let mut x = ax - wf - gap;
    if x < m && ax + gap + wf <= ww - m {
        x = ax + gap;
    }
    let left = round(m.max(x.min(ww - m - wf)));
    let top = round((m + hf).max(ay.min(wh - m)));
    let panel = [left, top - height, left + width, top];
    let head = round(66.0 * s).min(height.div_euclid(4));
    let foot = round(64.0 * s).min(height.div_euclid(4));
    let body = [left, top - height + foot, left + width, top - head];
    let header = [left, body[3], left + width, top];
    let footer = [left, top - height, left + width, body[1]];

    let (xf, tf, headf, footf) = (left as f64, top as f64, head as f64, foot as f64);
    let w = wf / s;
    let pad = 18f64.min(w / 12.0);
    let mut pinned: Vec<Value> = Vec::new();
    let mut controls: Vec<Value> = Vec::new();
    let mut pin = |key: &str, kind, r: [f64; 4], text: &str, size, tone| {
        let rect = round_rect(r);
        let node = Node {
            key: key.to_owned(),
            kind,
            rect: r,
            text: text.to_owned(),
            size,
            tone,
        };
        pinned.push(node.json(&rect));
        if kind == "button" {
            controls.push(json!([key, rect]));
        }
        rect
    };
    let r = [
        xf + pad * s,
        tf - 32.0 * s,
        xf + wf - 50.0 * s,
        tf - 8.0 * s,
    ];
    pin("title", "text", r, "AI Assistant Settings", 18, "text");
    let r = [
        xf + pad * s,
        tf - headf + 8.0 * s,
        xf + wf - 45.0 * s,
        tf - 35.0 * s,
    ];
    let subtitle = "Connect Narwhal to your language model.";
    pin("subtitle", "text", r, subtitle, 11, "muted");
    let r = [
        xf + wf - 42.0 * s,
        tf - 42.0 * s,
        xf + wf - 12.0 * s,
        tf - 12.0 * s,
    ];
    pin("close", "button", r, "", 12, "text");
    let bottom = panel[1] as f64;
    let y = bottom + (14.0 * s).min(footf / 5.0);
    let bw = (120.0 * s).min(((wf - 3.0 * pad * s) / 2.0).max(1.0));
    let button_top = y + (35.0 * s).min(footf - 2.0 * (y - bottom));
    let r = [
        xf + wf - pad * s - 2.0 * bw - 8.0 * s,
        y,
        xf + wf - pad * s - bw - 8.0 * s,
        button_top,
    ];
    let cancel = pin("cancel", "button", r, "Cancel", 12, "text");
    let r = [xf + wf - pad * s - bw, y, xf + wf - pad * s, button_top];
    pin("save", "button", r, "Save settings", 12, "text");
    let r = [xf + pad * s, y, cancel[0] as f64 - 8.0 * s, y + 35.0 * s];
    pin("save_hint", "text", r, "Saved only on Save", 11, "muted");

    let (nodes, cursor) = body_nodes(q, s, w, pad, measure)?;
    let content_height = round((cursor + 12.0) * s);
    let max_scroll = (content_height - (body[3] - body[1])).max(0);
    let scroll = round(num(q, "scroll")?.min(max_scroll as f64).max(0.0));
    let (body_top, sf) = (body[3] as f64, scroll as f64);
    let mut items = Vec::with_capacity(nodes.len());
    for node in &nodes {
        let [a, t, b, low] = node.rect;
        let rect = round_rect([
            xf + a * s,
            body_top - low * s + sf,
            xf + b * s,
            body_top - t * s + sf,
        ]);
        items.push(node.json(&rect));
        if matches!(node.kind, "field" | "button") {
            controls.push(json!([node.key, rect]));
        }
    }
    Some(json!({
        "rect": panel, "body": body, "header": header, "footer": footer,
        "fixed": pinned, "items": items, "controls": controls,
        "content_height": content_height, "max_scroll": max_scroll, "scroll": scroll,
    }))
}

fn body_nodes(q: &Value, s: f64, w: f64, pad: f64, measure: Measure) -> Option<(Vec<Node>, f64)> {
    let labels = q.get("labels")?;
    let (status, busy) = (text(q, "status")?, flag(q, "busy")?);
    let status_tone = if flag(q, "status_error")? {
        "error"
    } else {
        "muted"
    };
    let (left, right) = (pad + 14.0, w - pad - 14.0);
    let inner = (right - left).max(1.0);
    let mut b = Body {
        nodes: Vec::new(),
        cursor: 12.0,
        left,
        right,
        scale: s,
        error_field: text(q, "error_field")?,
        error: text(q, "error")?,
        measure,
    };
    if b.error_field == "save" {
        let error = b.error;
        b.full_lines("save_error", error, "error")?;
        b.cursor += 8.0;
    }

    let card = b.start_card(
        "connection",
        pad,
        w,
        "Connection",
        "Provider and API endpoint",
    );
    b.field("provider", "Provider", "button", text(q, "provider")?, "")?;
    b.field(
        "endpoint",
        text(labels, "endpoint")?,
        "field",
        "",
        "Local HTTP is supported. Use HTTPS for remote servers.",
    )?;
    b.end_card(card);

    let card = b.start_card(
        "models",
        pad,
        w,
        "Model",
        "Discover models or enter an ID manually",
    );
    let label = if busy {
        "Refreshing…"
    } else {
        "Refresh models"
    };
    let at = (left, b.cursor, left + inner.min(138.0), 35.0);
    b.push("refresh", "button", at, label, 12, "text");
    let toolbar_top = b.cursor;
    if inner >= NARROW_INNER {
        let beside = (left + 150.0, right);
        b.lines("status", status, status_tone, beside, Some(STATUS_LINES))?;
        b.cursor = b.cursor.max(toolbar_top + 35.0);
    } else {
        b.cursor += 41.0;
        let under = (left, right);
        b.lines("status", status, status_tone, under, Some(STATUS_LINES))?;
    }
    b.cursor += 12.0;
    let choose = if flag(q, "has_models")? {
        "Choose a discovered model"
    } else {
        "No models discovered — enter an ID below"
    };
    b.field("available", "Available models", "button", choose, "")?;
    b.field(
        "model",
        text(labels, "model")?,
        "field",
        "",
        "Manual entry is always available, even if discovery fails.",
    )?;
    if flag(q, "compatible")? {
        b.row(
            "short_reasoning",
            "button",
            35.0,
            "Prefer shorter reasoning",
        );
        b.cursor += 43.0;
        b.full_lines(
            "reasoning_help",
            "Optional reasoning_effort=low; enable only if your compatible backend \
             supports it. Geometry checks stay unchanged.",
            "muted",
        )?;
    }
    b.end_card(card);

    let card = b.start_card(
        "security",
        pad,
        w,
        "Credentials & security",
        "Authentication and connection security",
    );
    b.field(
        "credential_env",
        text(labels, "credential_env")?,
        "field",
        "",
        "Only the variable name is saved, never the secret key.",
    )?;
    b.row("insecure", "button", 35.0, "Allow unencrypted remote HTTP");
    b.cursor += 43.0;
    if flag(q, "allow_insecure")? {
        let (start, index) = (b.cursor, b.nodes.len());
        b.cursor += 8.0;
        b.lines(
            "warning_text",
            "Security warning: remote HTTP can expose prompts and credentials. \
             Use HTTPS whenever possible.",
            "error",
            (left + 10.0, right - 10.0),
            None,
        )?;
        b.cursor += 8.0;
        // Behind its text: painting follows item order.
        let frame = Node {
            key: "warning".into(),
            kind: "warning",
            rect: [left, start, right, b.cursor],
            text: String::new(),
            size: 12,
            tone: "text",
        };
        b.nodes.insert(index, frame);
    }
    if flag(q, "revoke")? {
        b.row(
            "revoke",
            "button",
            35.0,
            "Forget workspace-sharing permission",
        );
        b.cursor += 43.0;
    }
    b.end_card(card);
    b.full_lines(
        "note",
        "Set the named environment variable before launching Narwhal 3D.",
        "muted",
    )?;
    Some((b.nodes, b.cursor))
}

/// The open list: below its control when it fits, else above, always in the body.
fn dropdown(q: &Value) -> Option<Value> {
    let body = floats::<4>(q.get("body")?)?.map(|v| v as i64);
    let r = floats::<4>(q.get("control")?)?.map(|v| v as i64);
    let n = int(q, "count").filter(|n| *n > 0)?;
    let index = int(q, "index")?.min(n - 1).max(0);
    let row = round(30.0 * scale(q)?).max(1);
    let room = body[3] - body[1];
    let shown = MENU_ROWS.min(n).min(room.div_euclid(row)).max(1);
    let offset = int(q, "offset")?.min(n - shown).max(0);
    let height = (shown * row).min(room);
    let top = if r[1] - height >= body[1] {
        r[1]
    } else {
        body[3].min(r[3] + height)
    };
    let top = top.max(body[1] + height);
    let rows: Vec<Value> = (0..shown)
        .map(|i| {
            let y = top - i * row;
            json!([offset + i, [r[0], (top - height).max(y - row), r[2], y]])
        })
        .collect();
    Some(json!({"index": index, "offset": offset,
                "rect": [r[0], top - height, r[2], top], "rows": rows}))
}

/// `["outside"]`, `["row", index]`, `["dismiss"]`, `["control", key]`, `["body"]` (empty
/// scroll area) or `["none"]` (empty header or footer).
fn hit(q: &Value) -> Option<Value> {
    let (x, y) = (num(q, "x")?, num(q, "y")?);
    let band = |key: &str| floats::<4>(q.get(key)?);
    let (header, footer, body) = (band("header")?, band("footer")?, band("body")?);
    if !inside(&band("rect")?, x, y) {
        return Some(json!(["outside"]));
    }
    if let Some(rows) = q.get("rows").filter(|v| !v.is_null()) {
        for row in rows.as_array()? {
            if inside(&floats(row.get(1)?)?, x, y) {
                return Some(json!(["row", row.get(0)?.as_i64()?]));
            }
        }
        return Some(json!(["dismiss"]));
    }
    for control in q.get("controls")?.as_array()? {
        let key = control.get(0)?.as_str()?;
        let clip = match key {
            "close" => &header,
            "cancel" | "save" => &footer,
            _ => &body,
        };
        if inside(&intersect(&floats(control.get(1)?)?, clip), x, y) {
            return Some(json!(["control", key]));
        }
    }
    Some(json!([if inside(&body, x, y) { "body" } else { "none" }]))
}

/// Moves the highlighted row and scrolls the list just enough to show it.
fn menu_move(q: &Value) -> Option<Value> {
    let n = int(q, "count").filter(|n| *n > 0)?;
    let shown = int(q, "shown")?.max(1);
    let index = (int(q, "index")? + int(q, "delta")?).min(n - 1).max(0);
    let offset = int(q, "offset")?.min(index).max(index - shown + 1);
    Some(json!([index, offset]))
}

/// The next focus: controls the provider hides are skipped, revoke follows `insecure`.
fn tab(q: &Value) -> Option<Value> {
    let (compatible, revoke) = (flag(q, "compatible")?, flag(q, "revoke")?);
    let mut order = Vec::new();
    for key in q.get("order")?.as_array()? {
        let key = key.as_str()?;
        if key != "short_reasoning" || compatible {
            order.push(key);
        }
        if key == "insecure" && revoke {
            order.push("revoke");
        }
    }
    let focus = text(q, "focus")?;
    let at = order.iter().position(|key| *key == focus)?;
    let step = if flag(q, "back")? { order.len() - 1 } else { 1 };
    Some(json!(order[(at + step) % order.len()]))
}

/// Horizontal text scroll keeping the caret's physical pixel inside the clip, with no
/// blank space after text that got shorter.
fn field_offset(q: &Value) -> Option<Value> {
    let (s, r) = (scale(q)?, floats::<4>(q.get("control")?)?);
    let (caret, full) = (num(q, "caret")?, num(q, "text")?);
    let clip = round(r[2] - FIELD_INSET * s) - round(r[0] + FIELD_INSET * s) - 1;
    let width = clip.max(1) as f64;
    let limit = (full - width).max(0.0);
    let offset = num(q, "offset")?.min(caret).min(limit).max(0.0);
    Some(json!(offset.max(caret - width)))
}

/// Scroll position that brings a body control fully into view with a small gap.
fn ensure_visible(q: &Value) -> Option<Value> {
    let (s, r) = (scale(q)?, floats::<4>(q.get("control")?)?);
    let body = floats::<4>(q.get("body")?)?;
    let (scroll, gap) = (num(q, "scroll")?, round(6.0 * s) as f64);
    Some(json!(if r[1] < body[1] {
        scroll + (body[1] - r[1] + gap)
    } else if r[3] > body[3] {
        scroll - (r[3] - body[3] + gap)
    } else {
        scroll
    }))
}

/// Runs `op`; `None` is a refusal (bad op, schema or number, or a failed measure).
pub fn call(op: u32, request: &Value, measure: Measure) -> Option<Value> {
    match op {
        OP_LAYOUT => layout(request, measure),
        OP_DROPDOWN => dropdown(request),
        OP_HIT => hit(request),
        OP_MENU_MOVE => menu_move(request),
        OP_TAB => tab(request),
        OP_FIELD_OFFSET => field_offset(request),
        OP_ENSURE_VISIBLE => ensure_visible(request),
        _ => None,
    }
}

#[no_mangle]
pub extern "C" fn narwhal_ui_ai_settings_popup_abi() -> u32 {
    1
}

/// Runs `op` on a UTF-8 JSON request and writes the UTF-8 JSON answer. `measure`
/// gives the width of UTF-32 text at the popup's 11 px small-text size; only
/// `OP_LAYOUT` calls it, and no lock is held meanwhile.
///
/// Status: 0 OK; 1 ERR_ARG (null pointer, bad op, invalid UTF-8/JSON/schema, number
/// out of range, failed measurement; nothing written); 3 ERR_SHORT (`out_cap` too
/// small; the needed byte count is written to `*required_out`, nothing else).
///
/// # Safety
/// `input` must hold `input_len` bytes, `out` must hold `out_cap` writable bytes
/// (may be null when `out_cap` is 0), `required_out` must be valid, and `measure`,
/// when given, must be safe to call with `user_data`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_ai_settings_popup_call(
    op: u32,
    input: *const u8,
    input_len: usize,
    measure: Option<NarwhalTextMeasure>,
    user_data: *mut c_void,
    out: *mut u8,
    out_cap: usize,
    required_out: *mut usize,
) -> u32 {
    if required_out.is_null()
        || input.is_null()
        || input_len > MAX_INPUT_BYTES
        || (out.is_null() && out_cap > 0)
    {
        return STATUS_ERR_ARG;
    }
    let bytes = std::slice::from_raw_parts(input, input_len);
    let Ok(request) = serde_json::from_slice::<Value>(bytes) else {
        return STATUS_ERR_ARG;
    };
    let mut host = |part: &[u32]| {
        let mut width = f64::NAN;
        let status = measure?(part.as_ptr(), part.len(), user_data, &mut width);
        (status == 0 && width.is_finite()).then_some(width)
    };
    let Some(answer) = call(op, &request, &mut host) else {
        return STATUS_ERR_ARG;
    };
    let Ok(text) = serde_json::to_vec(&answer) else {
        return STATUS_ERR_ARG;
    };
    *required_out = text.len();
    if text.len() > out_cap {
        return STATUS_ERR_SHORT;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    STATUS_OK
}
