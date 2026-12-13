//! Curve Rebuild popup model, layout, hit-testing, focus and state machine (#376).
//!
//! GPL-3.0-or-later.
//!
//! Owns all non-host behaviour previously in `narwhal3d/rebuild_popup.py`:
//! - `Draft`, `parse_count`, `normalize_counts`, `current_labels`, `feedback`
//! - `Rect`, `Layout`, `layout`, `hit`, `scroll_for`, `fit`, `wrap_words`
//! - Event classification (`classify_event`)
//! - Popup state machine (`RebuildPopup`: focus ring, text fields via `editor::TextField`,
//!   count validation & coupling, checkbox toggles, pointer/wheel/key handling, OK/Cancel
//!   action emission, signature computation).
//!
//! Host painting (`_paint_*`, `_GpuPainter`) and Blender operator invocation remain in
//! Python glue.

use crate::editor::TextField;
use crate::layout_algorithm::{try_index_at, LayoutError};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const POINT_MIN: i64 = 2;
pub const POINT_MAX: i64 = 10_000;
pub const DEGREE_MIN: i64 = 1;
pub const DEGREE_MAX: i64 = 11;
pub const MAX_FIELD_CHARS: i64 = 12;

/// Tab / arrow focus ring order. `"close"` and footer buttons are focusable;
/// the unimplemented advanced row is not.
pub const FOCUS_ORDER: [&str; 8] = [
    "close", "point", "degree", "delete", "create", "tangent", "cancel", "ok",
];
pub const SURFACE_FOCUS_ORDER: [&str; 9] = [
    "close", "point_u", "degree_u", "point_v", "degree_v", "delete", "create", "cancel", "ok",
];
pub const SURFACE_FIELDS: [&str; 4] = ["point_u", "degree_u", "point_v", "degree_v"];
pub const SURFACE_BODY_TARGETS: [&str; 6] = [
    "point_u", "degree_u", "point_v", "degree_v", "delete", "create",
];

pub const BODY_TARGETS: [&str; 5] = ["point", "degree", "delete", "create", "tangent"];
pub const HOVERABLE: [&str; 8] = [
    "point", "degree", "delete", "create", "tangent", "close", "cancel", "ok",
];

// Layout geometry constants (CSS pixels at scale 1.0).
pub const DIALOG_W: f64 = 454.0;
pub const EDGE_X: f64 = 14.0;
pub const EDGE_Y: f64 = 12.0;
pub const HEADER_H: f64 = 66.0;
pub const FOOTER_H: f64 = 57.0;
pub const PAD_X: f64 = 17.0;
pub const COL_GAP: f64 = 11.0;
pub const FIELD_H: f64 = 33.0;
pub const CURRENT_GAP: f64 = 5.0;
pub const OPTION_H: f64 = 17.0;
pub const OPTION_GAP: f64 = 10.0;
pub const BUTTON_H: f64 = 31.0;
pub const LINE: f64 = 1.45;
pub const SCROLL_STEP: f64 = 40.0;

pub const FS_TITLE: f64 = 15.0;
pub const FS_SUB: f64 = 10.5;
pub const FS_MINI: f64 = 10.0;
pub const FS_LABEL: f64 = 11.5;
pub const FS_HINT: f64 = 10.0;
pub const FS_FIELD: f64 = 12.0;
pub const FS_FEEDBACK: f64 = 10.5;
pub const FS_ADV_TITLE: f64 = 11.0;
pub const FS_ADV_STATE: f64 = 10.5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RebuildPopupError {
    InvalidScale,
    InvalidCoordinate,
    MeasureFailed,
    UnknownTarget,
    UnknownField,
}

/// Surface U/V settings are independent of the legacy curve count pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceDraft {
    pub u: (i64, i64),
    pub v: (i64, i64),
}

/// Settings the Rebuild operator reads, as the popup edits them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub surface: Option<SurfaceDraft>,
    pub point_count: i64,
    pub degree: i64,
    pub delete_input: bool,
    pub current_layer: bool,
    pub preserve_tangents: bool,
    pub last_report: String,
}

impl Draft {
    pub fn to_json(&self) -> Value {
        json!({
            "surface": self.surface.is_some(),
            "point_count_u": self.surface.as_ref().map_or(10, |s| s.u.0),
            "degree_u": self.surface.as_ref().map_or(3, |s| s.u.1),
            "point_count_v": self.surface.as_ref().map_or(10, |s| s.v.0),
            "degree_v": self.surface.as_ref().map_or(3, |s| s.v.1),
            "point_count": self.point_count,
            "degree": self.degree,
            "delete_input": self.delete_input,
            "current_layer": self.current_layer,
            "preserve_tangents": self.preserve_tangents,
            "last_report": self.last_report,
        })
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        Some(Self {
            surface: if obj.get("surface").and_then(Value::as_bool).unwrap_or(false) {
                Some(SurfaceDraft {
                    u: (
                        obj.get("point_count_u")?.as_i64()?,
                        obj.get("degree_u")?.as_i64()?,
                    ),
                    v: (
                        obj.get("point_count_v")?.as_i64()?,
                        obj.get("degree_v")?.as_i64()?,
                    ),
                })
            } else {
                None
            },
            point_count: obj.get("point_count").and_then(Value::as_i64)?,
            degree: obj.get("degree").and_then(Value::as_i64)?,
            delete_input: obj.get("delete_input").and_then(Value::as_bool)?,
            current_layer: obj.get("current_layer").and_then(Value::as_bool)?,
            preserve_tangents: obj.get("preserve_tangents").and_then(Value::as_bool)?,
            last_report: obj
                .get("last_report")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        })
    }
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            surface: None,
            point_count: 10,
            degree: 3,
            delete_input: true,
            current_layer: false,
            preserve_tangents: false,
            last_report: String::new(),
        }
    }
}

/// Parse a whole number in `[lo, hi]`, trimming surrounding whitespace.
///
/// Any sign, decimal point, letter, empty string, non-ASCII digit, or out-of-range
/// value is refused with `"{label} must be a whole number from {lo} to {hi}."`.
pub fn parse_count(text: Option<&str>, lo: i64, hi: i64, label: &str) -> Result<i64, String> {
    let t = text.unwrap_or("").trim();
    let message = format!("{label} must be a whole number from {lo} to {hi}.");
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return Err(message);
    }
    let Ok(value) = t.parse::<i64>() else {
        return Err(message);
    };
    if value < lo || value > hi {
        return Err(message);
    }
    Ok(value)
}

/// Enforce `point_count >= degree + 1` with `last_set` winning (`"PointCount"` vs `"Degree"`).
pub fn normalize_counts(point_count: i64, degree: i64, last_set: &str) -> (i64, i64) {
    let mut p = degree.clamp(DEGREE_MIN, DEGREE_MAX);
    let mut n = point_count.max(POINT_MIN);
    if n < p + 1 {
        if last_set == "PointCount" {
            p = n - 1;
        } else {
            n = p + 1;
        }
    }
    (n, p)
}

/// Compute the `"Current:"` readouts for `(point_count, degree)` of the queued selection.
pub fn current_labels(counts: Option<&[(i64, i64)]>) -> (String, String) {
    let Some(items) = counts else {
        return (String::new(), String::new());
    };
    if items.is_empty() {
        return (String::new(), String::new());
    }
    let first_n = items[0].0;
    let first_p = items[0].1;
    let varies_n = items.iter().any(|c| c.0 != first_n);
    let varies_p = items.iter().any(|c| c.1 != first_p);
    let label_n = if varies_n {
        "Current: varies".to_string()
    } else {
        format!("Current: {first_n}")
    };
    let label_p = if varies_p {
        "Current: varies".to_string()
    } else {
        format!("Current: {first_p}")
    };
    (label_n, label_p)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn to_json(&self) -> Value {
        json!({"x": self.x, "y": self.y, "w": self.w, "h": self.h})
    }

    #[inline]
    pub fn right(&self) -> f64 {
        self.x + self.w
    }

    #[inline]
    pub fn top(&self) -> f64 {
        self.y + self.h
    }

    #[inline]
    pub fn contains(&self, px: f64, py: f64) -> bool {
        self.x <= px && px < self.right() && self.y <= py && py < self.top()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub scale: f64,
    pub dialog: Rect,
    pub header: Rect,
    pub body: Rect,
    pub footer: Rect,
    pub rects: BTreeMap<String, Rect>,
    pub targets: BTreeMap<String, Rect>,
    pub spans: BTreeMap<String, (f64, f64)>,
    pub body_h: f64,
    pub content_h: f64,
    pub max_scroll: f64,
    pub scroll: f64,
    pub feedback: Vec<String>,
    pub current: (String, String),
}

impl Layout {
    pub fn to_json(&self) -> Value {
        let mut rects = Map::new();
        for (k, r) in &self.rects {
            rects.insert(k.clone(), r.to_json());
        }
        let mut targets = Map::new();
        for (k, r) in &self.targets {
            targets.insert(k.clone(), r.to_json());
        }
        let mut spans = Map::new();
        for (k, &(a, b)) in &self.spans {
            spans.insert(k.clone(), json!([a, b]));
        }
        json!({
            "scale": self.scale,
            "dialog": self.dialog.to_json(),
            "header": self.header.to_json(),
            "body": self.body.to_json(),
            "footer": self.footer.to_json(),
            "rects": Value::Object(rects),
            "targets": Value::Object(targets),
            "spans": Value::Object(spans),
            "body_h": self.body_h,
            "content_h": self.content_h,
            "max_scroll": self.max_scroll,
            "scroll": self.scroll,
            "feedback": self.feedback,
            "current": [self.current.0, self.current.1],
        })
    }
}

/// Greedy word-wrap of `text` to `width` using `measure(str) -> Result<f64, RebuildPopupError>`.
pub fn wrap_words<F>(
    text: &str,
    width: f64,
    measure: &mut F,
) -> Result<Vec<String>, RebuildPopupError>
where
    F: FnMut(&str) -> Result<f64, RebuildPopupError>,
{
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let trial = if cur.is_empty() {
            word.to_string()
        } else {
            format!("{cur} {word}")
        };
        if !cur.is_empty() && measure(&trial)? > width {
            lines.push(cur);
            cur = word.to_string();
        } else {
            cur = trial;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    Ok(lines)
}

/// Ellipsise `text` so that its measured width at `size` is `<= width`.
pub fn fit_text<F>(
    text: &str,
    width: f64,
    size: f64,
    measure: &mut F,
) -> Result<String, RebuildPopupError>
where
    F: FnMut(&str, f64) -> Result<f64, RebuildPopupError>,
{
    if !width.is_finite() || !size.is_finite() {
        return Err(RebuildPopupError::InvalidCoordinate);
    }
    if width <= 0.0 {
        return Ok(String::new());
    }
    if measure(text, size)? <= width {
        return Ok(text.to_string());
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        let mut candidate: String = chars.iter().collect();
        candidate.push('\u{2026}');
        if measure(&candidate, size)? <= width {
            return Ok(candidate);
        }
        chars.pop();
    }
    Ok(String::new())
}

/// Compute the full Rebuild popup layout in region pixels at `scale`.
pub fn compute_layout<F>(
    region_w: f64,
    region_h: f64,
    scale: f64,
    feedback_text: &str,
    scroll: f64,
    current: (&str, &str),
    measure: &mut F,
) -> Result<Layout, RebuildPopupError>
where
    F: FnMut(&str, f64) -> Result<f64, RebuildPopupError>,
{
    compute_layout_for_kind(
        region_w,
        region_h,
        scale,
        feedback_text,
        scroll,
        current,
        false,
        measure,
    )
}

// The surface selector extends the existing curve layout adapter without changing its API.
#[allow(clippy::too_many_arguments)]
pub fn compute_layout_for_kind<F>(
    region_w: f64,
    region_h: f64,
    scale: f64,
    feedback_text: &str,
    scroll: f64,
    current: (&str, &str),
    surface: bool,
    measure: &mut F,
) -> Result<Layout, RebuildPopupError>
where
    F: FnMut(&str, f64) -> Result<f64, RebuildPopupError>,
{
    if !scale.is_finite() || scale <= 0.0 {
        return Err(RebuildPopupError::InvalidScale);
    }
    if !region_w.is_finite() || !region_h.is_finite() || !scroll.is_finite() {
        return Err(RebuildPopupError::InvalidCoordinate);
    }
    let s = scale;
    let width = (DIALOG_W * s).min(region_w - 2.0 * EDGE_X * s).max(1.0);
    let inner = width - 2.0 * PAD_X * s;
    let col = (inner - COL_GAP * s) / 2.0;
    let col_x = [PAD_X * s, PAD_X * s + col + COL_GAP * s];
    let x_in = PAD_X * s;

    let lh = |fs: f64| fs * LINE * s;

    let mut items: BTreeMap<String, (f64, f64, f64, f64)> = BTreeMap::new();
    let mut y = 15.0 * s;
    items.insert("mini".to_string(), (x_in, y, inner, lh(FS_MINI)));
    y += lh(FS_MINI) + 9.0 * s;

    let rows: &[&[&str; 2]] = if surface {
        &[&["point_u", "degree_u"], &["point_v", "degree_v"]]
    } else {
        &[&["point", "degree"]]
    };
    for row in rows {
        for (rid, &cx) in row.iter().zip(col_x.iter()) {
            let title_h = lh(FS_LABEL);
            let box_top = y + title_h + 6.0 * s;
            items.insert(format!("{rid}_title"), (cx, y, col, title_h));
            items.insert(format!("{rid}_box"), (cx, box_top, col, FIELD_H * s));
            items.insert(
                (*rid).to_string(),
                (cx, y, col, title_h + 6.0 * s + FIELD_H * s),
            );
            items.insert(
                format!("{rid}_current"),
                (
                    cx,
                    box_top + FIELD_H * s + CURRENT_GAP * s,
                    col,
                    lh(FS_HINT),
                ),
            );
        }
        y += lh(FS_LABEL) + 6.0 * s + FIELD_H * s + CURRENT_GAP * s + lh(FS_HINT) + 17.0 * s;
    }
    let checks: &[&str] = if surface {
        &["delete", "create"]
    } else {
        &["delete", "create", "tangent"]
    };
    for rid in checks {
        items.insert(rid.to_string(), (x_in, y, inner, OPTION_H * s));
        y += OPTION_H * s + OPTION_GAP * s;
    }
    y += 17.0 * s - OPTION_GAP * s;

    let fb_size = FS_FEEDBACK * s;
    let lines = wrap_words(feedback_text, inner - 20.0 * s, &mut |t| {
        measure(t, fb_size)
    })?;
    if !lines.is_empty() {
        let fb_h = (lines.len() as f64) * lh(FS_FEEDBACK) + 18.0 * s;
        items.insert("feedback".to_string(), (x_in, y, inner, fb_h));
        y += fb_h + 15.0 * s;
    }

    let adv_h = 2.0 * s + 20.0 * s + lh(FS_ADV_TITLE) + 5.0 * s + lh(FS_ADV_STATE);
    items.insert("advanced".to_string(), (x_in, y, inner, adv_h));
    let content_h = y + adv_h + 13.0 * s;

    let header_h = HEADER_H * s;
    let footer_h = FOOTER_H * s;
    let height = (content_h + header_h + footer_h)
        .min(region_h - 2.0 * EDGE_Y * s)
        .max(1.0);
    let available = height - header_h - footer_h;
    // Float drift from the height arithmetic must not create a phantom scroll range.
    let body_h = if available >= content_h - 1e-6 {
        content_h
    } else {
        available.max(0.0)
    };
    let max_scroll = (content_h - body_h).max(0.0);
    let clamped_scroll = scroll.max(0.0).min(max_scroll);

    let left = (region_w - width) / 2.0;
    let bottom = (region_h - height) / 2.0;
    let dialog = Rect {
        x: left,
        y: bottom,
        w: width,
        h: height,
    };
    let header = Rect {
        x: left,
        y: bottom + height - header_h,
        w: width,
        h: header_h,
    };
    let footer = Rect {
        x: left,
        y: bottom,
        w: width,
        h: footer_h,
    };
    let body = Rect {
        x: left,
        y: bottom + footer_h,
        w: width,
        h: body_h,
    };

    let mut rects: BTreeMap<String, Rect> = BTreeMap::new();
    for (name, &(xl, top, w, h)) in &items {
        rects.insert(
            name.clone(),
            Rect {
                x: left + xl,
                y: body.top() - top + clamped_scroll - h,
                w,
                h,
            },
        );
    }

    let mut spans: BTreeMap<String, (f64, f64)> = BTreeMap::new();
    let mut targets: BTreeMap<String, Rect> = BTreeMap::new();
    for name in BODY_TARGETS.into_iter().chain(SURFACE_BODY_TARGETS) {
        if let Some(&(_, top, _, h)) = items.get(name) {
            if let Some(&rect) = rects.get(name) {
                targets.insert(name.to_string(), rect);
            }
            spans.insert(name.to_string(), (top, top + h));
        }
    }
    if let Some(&(_, top, _, h)) = items.get("feedback") {
        spans.insert("feedback".to_string(), (top, top + h));
    }

    let title_top = header.top() - 15.0 * s;
    let icon = Rect {
        x: left + PAD_X * s,
        y: title_top - 34.0 * s,
        w: 34.0 * s,
        h: 34.0 * s,
    };
    let text_x = icon.right() + 10.0 * s;
    let text_w = width - (text_x - left) - PAD_X * s - 25.0 * s;
    let title = Rect {
        x: text_x,
        y: title_top - lh(FS_TITLE),
        w: text_w,
        h: lh(FS_TITLE),
    };
    let subtitle = Rect {
        x: text_x,
        y: title.y - 2.0 * s - lh(FS_SUB),
        w: text_w,
        h: lh(FS_SUB),
    };
    let close = Rect {
        x: left + width - PAD_X * s + 2.0 * s - 25.0 * s,
        y: header.top() - 14.0 * s - 25.0 * s,
        w: 25.0 * s,
        h: 25.0 * s,
    };
    rects.insert("icon".to_string(), icon);
    rects.insert("title".to_string(), title);
    rects.insert("subtitle".to_string(), subtitle);
    rects.insert("close".to_string(), close);
    targets.insert("close".to_string(), close);

    let mut ok_w = 110.0 * s;
    let mut cancel_w = 92.0 * s;
    let gap = 8.0 * s;
    let room = (width - 2.0 * PAD_X * s - gap).max(0.0);
    let shrink = (room / (ok_w + cancel_w)).min(1.0);
    ok_w *= shrink;
    cancel_w *= shrink;
    let button_y = footer.y + (footer_h - BUTTON_H * s) / 2.0;
    let ok_rect = Rect {
        x: left + width - PAD_X * s - ok_w,
        y: button_y,
        w: ok_w,
        h: BUTTON_H * s,
    };
    let cancel_rect = Rect {
        x: ok_rect.x - gap - cancel_w,
        y: button_y,
        w: cancel_w,
        h: BUTTON_H * s,
    };
    rects.insert("ok".to_string(), ok_rect);
    rects.insert("cancel".to_string(), cancel_rect);
    targets.insert("ok".to_string(), ok_rect);
    targets.insert("cancel".to_string(), cancel_rect);

    Ok(Layout {
        scale: s,
        dialog,
        header,
        body,
        footer,
        rects,
        targets,
        spans,
        body_h,
        content_h,
        max_scroll,
        scroll: clamped_scroll,
        feedback: lines,
        current: (current.0.to_string(), current.1.to_string()),
    })
}

/// Hit-test `(x, y)` against a computed layout: returns a target id, `"panel"`, or `"scrim"`.
pub fn hit_test(
    targets: &BTreeMap<String, Rect>,
    body: Rect,
    dialog: Rect,
    x: f64,
    y: f64,
) -> &'static str {
    for name in ["close", "cancel", "ok"] {
        if targets.get(name).is_some_and(|r| r.contains(x, y)) {
            return name;
        }
    }
    if body.contains(x, y) {
        for name in BODY_TARGETS.into_iter().chain(SURFACE_BODY_TARGETS) {
            if targets.get(name).is_some_and(|r| r.contains(x, y)) {
                return name;
            }
        }
        return "panel";
    }
    if dialog.contains(x, y) {
        return "panel";
    }
    "scrim"
}

/// Compute the scroll offset that brings `target` fully into the body viewport.
pub fn scroll_for(
    spans: &BTreeMap<String, (f64, f64)>,
    scroll: f64,
    body_h: f64,
    max_scroll: f64,
    target: &str,
) -> Result<f64, RebuildPopupError> {
    let &(top, bottom) = spans.get(target).ok_or(RebuildPopupError::UnknownTarget)?;
    let mut s = scroll;
    if top < s {
        s = top;
    } else if bottom > s + body_h {
        s = bottom - body_h;
    }
    Ok(s.max(0.0).min(max_scroll))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventRoute {
    Passthrough,
    ConsumeRelease,
    Mouse,
    Key {
        kind: String,
        ch: String,
        needs_clipboard: bool,
    },
    ConsumeNoop,
}

impl EventRoute {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Passthrough => json!({"route": "passthrough"}),
            Self::ConsumeRelease => json!({"route": "consume_release"}),
            Self::Mouse => json!({"route": "mouse"}),
            Self::Key {
                kind,
                ch,
                needs_clipboard,
            } => json!({
                "route": "key",
                "kind": kind,
                "ch": ch,
                "needs_clipboard": needs_clipboard,
            }),
            Self::ConsumeNoop => json!({"route": "consume_noop"}),
        }
    }
}

fn is_mouse_type(etype: &str) -> bool {
    matches!(
        etype,
        "MOUSEMOVE"
            | "INBETWEEN_MOUSEMOVE"
            | "LEFTMOUSE"
            | "RIGHTMOUSE"
            | "MIDDLEMOUSE"
            | "WHEELUPMOUSE"
            | "WHEELDOWNMOUSE"
    )
}

fn is_modifier_type(etype: &str) -> bool {
    matches!(
        etype,
        "LEFT_SHIFT"
            | "RIGHT_SHIFT"
            | "LEFT_CTRL"
            | "RIGHT_CTRL"
            | "LEFT_ALT"
            | "RIGHT_ALT"
            | "OSKEY"
            | "NONE"
    )
}

fn key_kind(etype: &str) -> Option<&'static str> {
    match etype {
        "ESC" => Some("esc"),
        "RET" | "NUMPAD_ENTER" => Some("enter"),
        "TAB" => Some("tab"),
        "BACK_SPACE" => Some("back"),
        "DEL" => Some("delete"),
        "LEFT_ARROW" => Some("left"),
        "RIGHT_ARROW" => Some("right"),
        "UP_ARROW" => Some("up"),
        "DOWN_ARROW" => Some("down"),
        "HOME" => Some("home"),
        "END" => Some("end"),
        "SPACE" => Some("space"),
        _ => None,
    }
}

fn ctrl_kind(etype: &str) -> Option<&'static str> {
    match etype {
        "A" => Some("select_all"),
        "C" => Some("copy"),
        "X" => Some("cut"),
        "V" => Some("paste"),
        _ => None,
    }
}

fn is_printable_str(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| !c.is_control())
}

/// Classify a Blender event for the Rebuild popup.
pub fn classify_event(
    is_open: bool,
    release_pending: bool,
    etype: &str,
    value: &str,
    ctrl: bool,
    alt: bool,
    ascii: &str,
) -> EventRoute {
    if !is_open {
        if release_pending && etype == "LEFTMOUSE" && value == "RELEASE" {
            return EventRoute::ConsumeRelease;
        }
        return EventRoute::Passthrough;
    }
    if etype.starts_with("TIMER")
        || etype.starts_with("WINDOW_")
        || etype.starts_with("FILE_")
        || is_modifier_type(etype)
    {
        return EventRoute::Passthrough;
    }
    if is_mouse_type(etype) {
        return EventRoute::Mouse;
    }
    if value == "RELEASE" {
        return EventRoute::ConsumeNoop;
    }
    let mut kind = key_kind(etype);
    if kind.is_none() && ctrl {
        kind = ctrl_kind(etype);
    }
    if kind.is_none() && is_printable_str(ascii) && !ctrl && !alt {
        kind = Some("char");
    }
    match kind {
        Some(k) => EventRoute::Key {
            kind: k.to_string(),
            ch: ascii.to_string(),
            needs_clipboard: k == "paste",
        },
        None => EventRoute::ConsumeNoop,
    }
}

/// Side-effect requested by the Rust popup state machine for the host glue to perform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostAction {
    CountsChanged { last_set: String },
    ClearPreview,
    SetClipboard { text: String },
    ExecuteOk,
    ExecuteCancel,
    Close,
}

impl HostAction {
    pub fn to_json(&self) -> Value {
        match self {
            Self::CountsChanged { last_set } => {
                json!({"kind": "counts_changed", "last_set": last_set})
            }
            Self::ClearPreview => json!({"kind": "clear_preview"}),
            Self::SetClipboard { text } => json!({"kind": "set_clipboard", "text": text}),
            Self::ExecuteOk => json!({"kind": "execute_ok"}),
            Self::ExecuteCancel => json!({"kind": "execute_cancel"}),
            Self::Close => json!({"kind": "close"}),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSnapshot {
    pub text: String,
    pub caret: usize,
    pub selection: Option<(usize, usize)>,
}

impl FieldSnapshot {
    pub fn to_json(&self) -> Value {
        json!({
            "text": self.text,
            "caret": self.caret,
            "selection": self.selection.map(|(lo, hi)| json!([lo, hi])),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PopupSnapshot {
    pub draft: Draft,
    pub focus: String,
    pub hover: Option<String>,
    pub drag: bool,
    pub scroll: f64,
    pub field_error: Option<(String, String)>,
    pub error: String,
    pub feedback_text: String,
    pub feedback_is_error: bool,
    pub point: FieldSnapshot,
    pub degree: FieldSnapshot,
    pub surface_fields: BTreeMap<String, FieldSnapshot>,
}

impl PopupSnapshot {
    pub fn to_json(&self) -> Value {
        let mut snapshot = json!({
            "draft": self.draft.to_json(),
            "focus": self.focus,
            "hover": self.hover,
            "drag": self.drag,
            "scroll": self.scroll,
            "field_error": self.field_error.as_ref().map(|(r, m)| json!([r, m])),
            "error": self.error,
            "feedback_text": self.feedback_text,
            "feedback_is_error": self.feedback_is_error,
            "point": self.point.to_json(),
            "degree": self.degree.to_json(),
        });
        for (rid, field) in &self.surface_fields {
            snapshot[rid] = field.to_json();
        }
        snapshot
    }
}

fn str_to_u32(s: &str) -> Vec<u32> {
    s.chars().map(|c| c as u32).collect()
}

fn u32_to_string(cps: &[u32]) -> String {
    cps.iter().filter_map(|&c| char::from_u32(c)).collect()
}

fn is_field(rid: &str) -> bool {
    matches!(
        rid,
        "point" | "degree" | "point_u" | "degree_u" | "point_v" | "degree_v"
    )
}

fn is_check(rid: &str) -> bool {
    matches!(rid, "delete" | "create" | "tangent")
}

fn is_hoverable(rid: &str) -> bool {
    HOVERABLE.contains(&rid) || SURFACE_FIELDS.contains(&rid)
}

/// Complete Rebuild popup state machine owned by Rust.
#[derive(Debug, Clone)]
pub struct RebuildPopup {
    pub surface_fields: BTreeMap<String, TextField>,
    pub draft: Draft,
    pub point_field: TextField,
    pub degree_field: TextField,
    pub focus: String,
    pub hover: Option<String>,
    pub drag: bool,
    pub scroll: f64,
    pub field_error: Option<(String, String)>,
    pub error: String,
}

impl RebuildPopup {
    pub fn new(draft: Draft) -> Self {
        let point_cps = str_to_u32(&draft.point_count.to_string());
        let degree_cps = str_to_u32(&draft.degree.to_string());
        let surface_fields = draft
            .surface
            .as_ref()
            .map(|s| {
                SURFACE_FIELDS
                    .into_iter()
                    .zip([s.u.0, s.u.1, s.v.0, s.v.1])
                    .map(|(rid, value)| {
                        (
                            rid.to_string(),
                            TextField::new(
                                &str_to_u32(&value.to_string()),
                                false,
                                Some(MAX_FIELD_CHARS),
                            ),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let focus = if draft.surface.is_some() {
            "point_u"
        } else {
            "point"
        }
        .to_string();
        Self {
            surface_fields,
            draft,
            point_field: TextField::new(&point_cps, false, Some(MAX_FIELD_CHARS)),
            degree_field: TextField::new(&degree_cps, false, Some(MAX_FIELD_CHARS)),
            focus,
            hover: None,
            drag: false,
            scroll: 0.0,
            field_error: None,
            error: String::new(),
        }
    }

    pub fn feedback(&self) -> (String, bool) {
        if let Some((_, ref msg)) = self.field_error {
            return (msg.clone(), true);
        }
        if !self.error.is_empty() {
            return (self.error.clone(), true);
        }
        (String::new(), false)
    }

    fn field(&self, rid: &str) -> Option<&TextField> {
        match rid {
            "point" => Some(&self.point_field),
            "degree" => Some(&self.degree_field),
            _ => self.surface_fields.get(rid),
        }
    }

    fn field_mut(&mut self, rid: &str) -> Option<&mut TextField> {
        match rid {
            "point" => Some(&mut self.point_field),
            "degree" => Some(&mut self.degree_field),
            _ => self.surface_fields.get_mut(rid),
        }
    }

    pub fn snapshot(&self) -> PopupSnapshot {
        let (fb_text, fb_err) = self.feedback();
        PopupSnapshot {
            surface_fields: self
                .surface_fields
                .iter()
                .map(|(rid, f)| {
                    (
                        rid.clone(),
                        FieldSnapshot {
                            text: u32_to_string(f.text()),
                            caret: f.caret(),
                            selection: f.selection(),
                        },
                    )
                })
                .collect(),
            draft: self.draft.clone(),
            focus: self.focus.clone(),
            hover: self.hover.clone(),
            drag: self.drag,
            scroll: self.scroll,
            field_error: self.field_error.clone(),
            error: self.error.clone(),
            feedback_text: fb_text,
            feedback_is_error: fb_err,
            point: FieldSnapshot {
                text: u32_to_string(self.point_field.text()),
                caret: self.point_field.caret(),
                selection: self.point_field.selection(),
            },
            degree: FieldSnapshot {
                text: u32_to_string(self.degree_field.text()),
                caret: self.degree_field.caret(),
                selection: self.degree_field.selection(),
            },
        }
    }

    pub fn active_fields(&self) -> &'static [&'static str] {
        if self.draft.surface.is_some() {
            &SURFACE_FIELDS
        } else {
            &["point", "degree"]
        }
    }

    fn field_value(&self, rid: &str) -> Option<i64> {
        match rid {
            "point" => Some(self.draft.point_count),
            "degree" => Some(self.draft.degree),
            "point_u" => self.draft.surface.as_ref().map(|s| s.u.0),
            "degree_u" => self.draft.surface.as_ref().map(|s| s.u.1),
            "point_v" => self.draft.surface.as_ref().map(|s| s.v.0),
            "degree_v" => self.draft.surface.as_ref().map(|s| s.v.1),
            _ => None,
        }
    }

    pub fn sync_fields(&mut self) {
        for &rid in self.active_fields() {
            if self.field_error.as_ref().is_some_and(|(bad, _)| bad == rid) {
                continue;
            }
            let value = self.field_value(rid).unwrap().to_string();
            let cps = str_to_u32(&value);
            if let Some(field) = self.field_mut(rid) {
                if field.text() != cps.as_slice() {
                    field.set_text(&cps);
                }
            }
        }
    }

    pub fn commit(&mut self, rid: &str, actions: &mut Vec<HostAction>) -> bool {
        if !self.active_fields().contains(&rid) {
            return false;
        }
        let (lo, hi, label, last_set) = match rid {
            "point" => (POINT_MIN, POINT_MAX, "Point count", "PointCount"),
            "degree" => (DEGREE_MIN, DEGREE_MAX, "Degree", "Degree"),
            "point_u" => (POINT_MIN, 256, "Point count U", "PointCountU"),
            "degree_u" => (DEGREE_MIN, DEGREE_MAX, "Degree U", "DegreeU"),
            "point_v" => (POINT_MIN, 256, "Point count V", "PointCountV"),
            "degree_v" => (DEGREE_MIN, DEGREE_MAX, "Degree V", "DegreeV"),
            _ => return false,
        };
        let text = u32_to_string(self.field(rid).unwrap().text());
        let value = match parse_count(Some(&text), lo, hi, label) {
            Ok(v) => v,
            Err(message) => {
                self.field_error = Some((rid.into(), message));
                return false;
            }
        };
        if self.field_error.as_ref().is_some_and(|(bad, _)| bad == rid) {
            self.field_error = None;
        }
        if Some(value) != self.field_value(rid) {
            if let Some(surface) = self.draft.surface.as_mut() {
                let pair = if rid.ends_with("_u") {
                    &mut surface.u
                } else {
                    &mut surface.v
                };
                let point = rid.starts_with("point_");
                if point {
                    pair.0 = value;
                } else {
                    pair.1 = value;
                }
                *pair =
                    normalize_counts(pair.0, pair.1, if point { "PointCount" } else { "Degree" });
            } else {
                if rid == "point" {
                    self.draft.point_count = value;
                } else {
                    self.draft.degree = value;
                }
                (self.draft.point_count, self.draft.degree) =
                    normalize_counts(self.draft.point_count, self.draft.degree, last_set);
            }
            self.error.clear();
            actions.push(HostAction::CountsChanged {
                last_set: last_set.into(),
            });
        }
        self.sync_fields();
        true
    }

    fn leave(&mut self, actions: &mut Vec<HostAction>) {
        let focus = self.focus.clone();
        if is_field(&focus) {
            self.commit(&focus, actions);
        }
    }

    fn toggle(&mut self, rid: &str, actions: &mut Vec<HostAction>) {
        match rid {
            "delete" => self.draft.delete_input = !self.draft.delete_input,
            "create" => self.draft.current_layer = !self.draft.current_layer,
            "tangent" => {
                self.draft.preserve_tangents = !self.draft.preserve_tangents;
                actions.push(HostAction::ClearPreview);
            }
            _ => return,
        }
        self.error.clear();
    }

    fn ok(&mut self, actions: &mut Vec<HostAction>) {
        self.leave(actions);
        if self.field_error.is_some() {
            return;
        }
        self.draft.last_report.clear();
        actions.push(HostAction::ExecuteOk);
    }

    pub fn post_ok_result(
        &mut self,
        finished: bool,
        window_cleared: bool,
        last_report: &str,
    ) -> Vec<HostAction> {
        self.draft.last_report = last_report.to_string();
        if finished || window_cleared {
            vec![HostAction::Close]
        } else {
            self.error = if last_report.is_empty() {
                "Rebuild was cancelled.".to_string()
            } else {
                last_report.to_string()
            };
            Vec::new()
        }
    }

    fn cancel(&mut self, actions: &mut Vec<HostAction>) {
        actions.push(HostAction::ExecuteCancel);
    }

    fn activate(&mut self, rid: &str, actions: &mut Vec<HostAction>) {
        if rid == "close" || rid == "cancel" {
            self.cancel(actions);
        } else if rid == "ok" {
            self.ok(actions);
        } else if is_check(rid) {
            self.toggle(rid, actions);
        }
    }

    fn focus_control(&mut self, rid: &str, actions: &mut Vec<HostAction>) {
        if rid != self.focus {
            self.leave(actions);
            self.focus = rid.to_string();
        }
    }

    fn edited(&mut self, rid: &str) {
        if self
            .field_error
            .as_ref()
            .is_some_and(|(bad_rid, _)| bad_rid == rid)
        {
            self.field_error = None;
        }
    }

    pub fn caret_index<F>(
        &self,
        rid: &str,
        box_x: f64,
        scale: f64,
        x: f64,
        measure_field: &mut F,
    ) -> Result<i64, RebuildPopupError>
    where
        F: FnMut(&str, f64) -> Result<f64, RebuildPopupError>,
    {
        if !box_x.is_finite() || !scale.is_finite() || scale <= 0.0 || !x.is_finite() {
            return Err(RebuildPopupError::InvalidCoordinate);
        }
        let field = self.field(rid).ok_or(RebuildPopupError::UnknownField)?;
        let text = field.text();
        let size = FS_FIELD * scale;
        let guard = measure_field("|", size)?;
        let spans = [(0i64, text.len() as i64)];
        let rel_x = x - (box_x + 9.0 * scale);
        let mut measure_err = false;
        let result = try_index_at(&spans, text, rel_x, 0, &mut |slice| {
            if slice.is_empty() {
                return Ok(0.0);
            }
            let mut s = u32_to_string(slice);
            s.push('|');
            match measure_field(&s, size) {
                Ok(w) => Ok(w - guard),
                Err(_) => {
                    measure_err = true;
                    Err(LayoutError::MetricFailed)
                }
            }
        });
        if measure_err {
            return Err(RebuildPopupError::MeasureFailed);
        }
        result.map_err(|_| RebuildPopupError::MeasureFailed)
    }

    #[allow(clippy::too_many_arguments)]
    fn step_focus<F>(
        &mut self,
        region_w: f64,
        region_h: f64,
        scale: f64,
        counts: Option<&[(i64, i64)]>,
        step: isize,
        actions: &mut Vec<HostAction>,
        measure: &mut F,
    ) -> Result<(), RebuildPopupError>
    where
        F: FnMut(&str, f64) -> Result<f64, RebuildPopupError>,
    {
        self.leave(actions);
        let order: &[&str] = if self.draft.surface.is_some() {
            &SURFACE_FOCUS_ORDER
        } else {
            &FOCUS_ORDER
        };
        let cur_idx = order
            .iter()
            .position(|&name| name == self.focus)
            .unwrap_or(0);
        let len = order.len() as isize;
        let next_idx = ((cur_idx as isize + step).rem_euclid(len)) as usize;
        self.focus = order[next_idx].to_string();

        let (fb_text, _) = self.feedback();
        let (c0, c1) = current_labels(counts);
        let lay = compute_layout_for_kind(
            region_w,
            region_h,
            scale,
            &fb_text,
            self.scroll,
            (&c0, &c1),
            self.draft.surface.is_some(),
            measure,
        )?;
        if lay.spans.contains_key(&self.focus) {
            self.scroll = scroll_for(
                &lay.spans,
                lay.scroll,
                lay.body_h,
                lay.max_scroll,
                &self.focus,
            )?;
        }
        let focus = self.focus.clone();
        if let Some(f) = self.field_mut(&focus) {
            f.select_all();
        }
        Ok(())
    }

    fn field_key(
        &mut self,
        rid: &str,
        kind: &str,
        ch: &str,
        shift: bool,
        actions: &mut Vec<HostAction>,
    ) {
        if kind == "enter" {
            self.commit(rid, actions);
            return;
        }
        match kind {
            "char" | "paste" | "space" => {
                let text: String = if kind == "space" {
                    " ".to_string()
                } else {
                    ch.chars().filter(|c| !c.is_control()).collect()
                };
                if !text.is_empty() {
                    let cps = str_to_u32(&text);
                    if let Some(f) = self.field_mut(rid) {
                        f.insert(&cps);
                    }
                    self.edited(rid);
                }
            }
            "back" | "delete" | "cut" => {
                if kind == "cut" {
                    let selected = self.field(rid).and_then(|f| {
                        f.selection()
                            .map(|(lo, hi)| u32_to_string(f.text().get(lo..hi).unwrap_or(&[])))
                    });
                    if let Some(text) = selected {
                        if !text.is_empty() {
                            if let Some(f) = self.field_mut(rid) {
                                f.delete_selection();
                            }
                            actions.push(HostAction::SetClipboard { text });
                        }
                    }
                } else if kind == "back" {
                    if let Some(f) = self.field_mut(rid) {
                        f.backspace();
                    }
                } else if let Some(f) = self.field_mut(rid) {
                    f.delete();
                }
                self.edited(rid);
            }
            "left" | "right" => {
                let delta = if kind == "left" { -1 } else { 1 };
                if let Some(f) = self.field_mut(rid) {
                    f.r#move(delta, shift);
                }
            }
            "home" => {
                if let Some(f) = self.field_mut(rid) {
                    f.home(shift);
                }
            }
            "end" => {
                if let Some(f) = self.field_mut(rid) {
                    f.end(shift);
                }
            }
            "select_all" => {
                if let Some(f) = self.field_mut(rid) {
                    f.select_all();
                }
            }
            "copy" => {
                let selected = self.field(rid).and_then(|f| {
                    f.selection()
                        .map(|(lo, hi)| u32_to_string(f.text().get(lo..hi).unwrap_or(&[])))
                });
                if let Some(text) = selected {
                    if !text.is_empty() {
                        actions.push(HostAction::SetClipboard { text });
                    }
                }
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn handle_key<F>(
        &mut self,
        region_w: f64,
        region_h: f64,
        scale: f64,
        counts: Option<&[(i64, i64)]>,
        kind: &str,
        ch: &str,
        shift: bool,
        measure: &mut F,
    ) -> Result<Vec<HostAction>, RebuildPopupError>
    where
        F: FnMut(&str, f64) -> Result<f64, RebuildPopupError>,
    {
        let mut actions = Vec::new();
        if kind == "esc" {
            self.cancel(&mut actions);
        } else if matches!(kind, "tab" | "down" | "up") {
            let backward = kind == "up" || (kind == "tab" && shift);
            self.step_focus(
                region_w,
                region_h,
                scale,
                counts,
                if backward { -1 } else { 1 },
                &mut actions,
                measure,
            )?;
        } else if is_field(&self.focus) {
            let focus = self.focus.clone();
            self.field_key(&focus, kind, ch, shift, &mut actions);
        } else if matches!(kind, "enter" | "space") {
            let focus = self.focus.clone();
            self.activate(&focus, &mut actions);
        }
        Ok(actions)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn handle_pointer<F>(
        &mut self,
        region_w: f64,
        region_h: f64,
        scale: f64,
        counts: Option<&[(i64, i64)]>,
        etype: &str,
        value: &str,
        x: f64,
        y: f64,
        shift: bool,
        measure: &mut F,
    ) -> Result<Vec<HostAction>, RebuildPopupError>
    where
        F: FnMut(&str, f64) -> Result<f64, RebuildPopupError>,
    {
        if !x.is_finite() || !y.is_finite() || !region_w.is_finite() || !region_h.is_finite() {
            return Err(RebuildPopupError::InvalidCoordinate);
        }
        let mut actions = Vec::new();
        let inside = x >= 0.0 && x < region_w && y >= 0.0 && y < region_h;
        let (fb_text, _) = self.feedback();
        let (c0, c1) = current_labels(counts);
        let lay = compute_layout_for_kind(
            region_w,
            region_h,
            scale,
            &fb_text,
            self.scroll,
            (&c0, &c1),
            self.draft.surface.is_some(),
            measure,
        )?;
        self.scroll = lay.scroll;

        if matches!(etype, "MOUSEMOVE" | "INBETWEEN_MOUSEMOVE") {
            let target = if inside {
                Some(hit_test(&lay.targets, lay.body, lay.dialog, x, y))
            } else {
                None
            };
            self.hover = target.filter(|t| is_hoverable(t)).map(|t| t.to_string());
            if self.drag && is_field(&self.focus) {
                let focus = self.focus.clone();
                if let Some(box_rect) = lay.rects.get(&format!("{focus}_box")) {
                    let idx = self.caret_index(&focus, box_rect.x, lay.scale, x, measure)?;
                    if let Some(f) = self.field_mut(&focus) {
                        f.set_caret(idx, true);
                    }
                }
            }
        } else if etype == "LEFTMOUSE" {
            if value == "RELEASE" {
                self.drag = false;
            } else if matches!(value, "PRESS" | "DOUBLE_CLICK") && inside {
                let target = hit_test(&lay.targets, lay.body, lay.dialog, x, y);
                if is_field(target) {
                    let was_focused = self.focus == target;
                    self.focus_control(target, &mut actions);
                    if let Some(box_rect) = lay.rects.get(&format!("{target}_box")) {
                        let idx = self.caret_index(target, box_rect.x, lay.scale, x, measure)?;
                        if let Some(f) = self.field_mut(target) {
                            f.set_caret(idx, shift && was_focused);
                        }
                    }
                    self.drag = true;
                } else if is_check(target) || target == "ok" {
                    self.focus_control(target, &mut actions);
                    self.activate(target, &mut actions);
                } else if matches!(target, "close" | "cancel" | "scrim") {
                    self.cancel(&mut actions);
                }
            }
        } else if matches!(etype, "WHEELUPMOUSE" | "WHEELDOWNMOUSE")
            && inside
            && lay.body.contains(x, y)
        {
            let step = if etype == "WHEELUPMOUSE" {
                -SCROLL_STEP
            } else {
                SCROLL_STEP
            };
            let next_lay = compute_layout_for_kind(
                region_w,
                region_h,
                scale,
                &fb_text,
                self.scroll + step * lay.scale,
                (&c0, &c1),
                self.draft.surface.is_some(),
                measure,
            )?;
            self.scroll = next_lay.scroll;
        }
        Ok(actions)
    }

    pub fn scroll_feedback_into_view<F>(
        &mut self,
        region_w: f64,
        region_h: f64,
        scale: f64,
        counts: Option<&[(i64, i64)]>,
        measure: &mut F,
    ) -> Result<(), RebuildPopupError>
    where
        F: FnMut(&str, f64) -> Result<f64, RebuildPopupError>,
    {
        if self.field_error.is_none() && self.error.is_empty() {
            return Ok(());
        }
        let (fb_text, _) = self.feedback();
        let (c0, c1) = current_labels(counts);
        let lay = compute_layout_for_kind(
            region_w,
            region_h,
            scale,
            &fb_text,
            self.scroll,
            (&c0, &c1),
            self.draft.surface.is_some(),
            measure,
        )?;
        if lay.spans.contains_key("feedback") {
            self.scroll = scroll_for(
                &lay.spans,
                lay.scroll,
                lay.body_h,
                lay.max_scroll,
                "feedback",
            )?;
        }
        Ok(())
    }

    pub fn signature_json(
        &self,
        window_message: Option<&str>,
        preview_len: usize,
    ) -> serde_json::Value {
        let mut signature = serde_json::json!([
            self.focus,
            self.hover,
            self.scroll.to_bits(),
            self.drag,
            self.field_error,
            self.error,
            u32_to_string(self.point_field.text()),
            u32_to_string(self.degree_field.text()),
            self.draft.point_count,
            self.draft.degree,
            self.draft.delete_input,
            self.draft.current_layer,
            self.draft.preserve_tangents,
            window_message,
            preview_len,
        ]);
        if self.draft.surface.is_some() {
            signature.as_array_mut().unwrap().push(serde_json::json!([
                self.draft.to_json(),
                self.surface_fields
                    .iter()
                    .map(|(k, f)| (k, u32_to_string(f.text())))
                    .collect::<BTreeMap<_, _>>()
            ]));
        }
        signature
    }
}
