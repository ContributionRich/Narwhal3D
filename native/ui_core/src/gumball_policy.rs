//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Gumball mode, menu, copy-toggle, numeric-entry, alignment, snappy,
//! tooltip/drag-label, and relocate-gesture policy (#381).
//!
//! Owns the policy tables, message builders, numeric/alignment/copy/snappy
//! predicates, menu row formatting, menu action dispatch, double-click timing
//! window, and relocate-gesture state machine previously split across
//! `narwhal3d/gumball.py` and `narwhal3d/ui.py`.

use serde_json::{json, Value};

pub const ALT_HOLD_MS: f64 = 250.0;
pub const DOUBLE_CLICK_SECONDS: f64 = 0.5;
const EPS: f64 = 1e-9;
const RELOCATED_EPS: f64 = 1e-12;

pub const IMPLEMENTED_MODES: &[&str] = &[
    "move", "rotate", "scale", "origin", "plane", "scale2d", "scale3d", "menu",
];

pub const EXTRUDE_MODES: &[&str] = &[
    "extrude_axis",
    "extrude_plane",
    "extrude_scale",
    "extrude_open",
];

pub const COPYABLE_KINDS: &[&str] = &["move", "plane", "origin"];

pub const SNAPPY_MODES: &[&str] = &["origin"];

pub const ALIGNMENTS: &[(&str, bool)] = &[
    ("CPlane", true),
    ("Object", true),
    ("World", true),
    ("View", true),
];

pub const NUMERIC_PROMPTS: &[(&str, &str)] = &[
    ("distance", "Distance"),
    ("angle", "Angle (deg)"),
    ("factor", "Scale factor"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuEntry {
    pub label: &'static str,
    pub key: &'static str,
    pub implemented: bool,
    pub separator_after: bool,
}

/// Every entry from the reference documentation's Gumball menu, in exact order.
pub const MENU_ENTRIES: &[MenuEntry] = &[
    MenuEntry {
        label: "Relocate Gumball",
        key: "relocate",
        implemented: true,
        separator_after: false,
    },
    MenuEntry {
        label: "Reset Gumball",
        key: "reset",
        implemented: true,
        separator_after: true,
    },
    MenuEntry {
        label: "AutoReset Gumball",
        key: "autoreset",
        implemented: true,
        separator_after: false,
    },
    MenuEntry {
        label: "Gumball On",
        key: "on",
        implemented: true,
        separator_after: false,
    },
    MenuEntry {
        label: "Gumball Off",
        key: "off",
        implemented: true,
        separator_after: false,
    },
    MenuEntry {
        label: "Align to CPlane",
        key: "align_cplane",
        implemented: true,
        separator_after: false,
    },
    MenuEntry {
        label: "Align to Object",
        key: "align_object",
        implemented: true,
        separator_after: false,
    },
    MenuEntry {
        label: "Align to World",
        key: "align_world",
        implemented: true,
        separator_after: false,
    },
    MenuEntry {
        label: "Align to View",
        key: "align_view",
        implemented: true,
        separator_after: true,
    },
    MenuEntry {
        label: "Snappy Dragging",
        key: "snappy",
        implemented: true,
        separator_after: false,
    },
    MenuEntry {
        label: "Smooth Dragging",
        key: "smooth",
        implemented: true,
        separator_after: true,
    },
    MenuEntry {
        label: "Merge faces after extrude",
        key: "merge_faces",
        implemented: false,
        separator_after: false,
    },
    MenuEntry {
        label: "Rotate View Around Gumball",
        key: "rotate_view_around",
        implemented: true,
        separator_after: false,
    },
    MenuEntry {
        label: "Drag Strength",
        key: "drag_strength",
        implemented: true,
        separator_after: true,
    },
    MenuEntry {
        label: "Settings...",
        key: "settings",
        implemented: false,
        separator_after: false,
    },
];

pub const TOOLTIP_MOVE: &[&str] = &[
    "Drag to move along the axis",
    "Click to type a distance (Shift reverses)",
    "Tap Alt while dragging to copy",
    "Double-click to relocate the Gumball along the axis",
    "Ctrl to extrude along the axis",
];

pub const TOOLTIP_PLANE: &[&str] = &[
    "Drag to move on the plane",
    "Shift to Scale2D",
    "Tap Alt while dragging to copy",
    "Double-click to relocate the Gumball on the plane",
    "Ctrl to extrude on the plane",
];

pub const TOOLTIP_ROTATE: &[&str] = &[
    "Drag to rotate about the axis",
    "Click to type an angle",
    "Ctrl to loft between angles - not implemented",
];

pub const TOOLTIP_SCALE: &[&str] = &[
    "Drag to scale along the axis",
    "Shift to Scale3D",
    "Click to type a scale factor",
    "Ctrl to extrude face inward/outward",
];

pub const TOOLTIP_ORIGIN: &[&str] = &["Drag to move freely", "Tap Alt while dragging to copy"];

pub const TOOLTIP_EXTRUDE_HANDLE: &[&str] = &[
    "Drag to extrude along the axis",
    "Ctrl to extrude open along the axis",
    "Shift Both Sides - not implemented yet",
];

pub const TOOLTIP_MENU: &[&str] = &["Click to open the Gumball menu"];

pub fn mode_is_implemented(mode: &str) -> bool {
    IMPLEMENTED_MODES.contains(&mode) || EXTRUDE_MODES.contains(&mode)
}

pub fn mode_not_implemented_message(mode: &str, kind: Option<&str>) -> String {
    if mode == "extrude_both" {
        return "Gumball: Shift-drag Both Sides from the dot is not implemented yet".to_string();
    }
    if mode == "extrude" {
        if kind == Some("rotate") {
            return "Gumball: Ctrl-drag Rotate (straight loft between angles) is not implemented yet"
                .to_string();
        }
        return "Gumball: Ctrl-drag Extrude is not implemented yet".to_string();
    }
    if mode == "cut" {
        return "Gumball: the Cut handle is not implemented yet".to_string();
    }
    format!("Gumball: the {mode} mode is not implemented yet")
}

pub fn numeric_kind(mode: &str) -> Option<&'static str> {
    match mode {
        "move" => Some("distance"),
        "rotate" => Some("angle"),
        "scale" | "scale2d" | "scale3d" => Some("factor"),
        _ => None,
    }
}

fn axis_char(axis: Option<i64>) -> Option<char> {
    match axis {
        Some(0) => Some('x'),
        Some(1) => Some('y'),
        Some(2) => Some('z'),
        _ => None,
    }
}

fn spanned_plane_name(axis: Option<i64>) -> Option<String> {
    let ax = match axis {
        Some(0..=2) => axis?,
        _ => return None,
    };
    let mut pair = [(ax + 1) % 3, (ax + 2) % 3];
    pair.sort_unstable();
    let a = axis_char(Some(pair[0]))?;
    let b = axis_char(Some(pair[1]))?;
    Some(format!("{a}{b}"))
}

pub fn numeric_prompt(mode: &str, axis: Option<i64>) -> Option<String> {
    let kind = numeric_kind(mode)?;
    let base = NUMERIC_PROMPTS
        .iter()
        .find_map(|(k, v)| (*k == kind).then_some(*v))?;
    let where_str = if matches!(mode, "plane" | "scale2d") {
        spanned_plane_name(axis)
    } else {
        axis_char(axis).map(|c| c.to_string())
    };
    match where_str {
        Some(w) => Some(format!("{base} ({w}):")),
        None => Some(format!("{base}:")),
    }
}

pub fn numeric_not_available_message(mode: &str) -> String {
    if mode == "plane" {
        return "Gumball: a Move-2D handle takes a typed scale factor only with Shift -- Shift+click it instead".to_string();
    }
    if mode == "origin" {
        return "Gumball: the origin handle does not take a typed value".to_string();
    }
    format!("Gumball: the {mode} handle does not take a typed value")
}

pub fn canonical_alignment(name: Option<&str>) -> Option<&'static str> {
    let key = name.unwrap_or("").trim().to_ascii_lowercase();
    ALIGNMENTS
        .iter()
        .find_map(|(declared, _)| (declared.to_ascii_lowercase() == key).then_some(*declared))
}

pub fn alignment_is_implemented(name: Option<&str>) -> bool {
    let Some(key) = canonical_alignment(name) else {
        return false;
    };
    ALIGNMENTS
        .iter()
        .find_map(|(declared, impl_flag)| (*declared == key).then_some(*impl_flag))
        .unwrap_or(false)
}

pub fn alignment_not_implemented_message(name: Option<&str>, reason: Option<&str>) -> String {
    if canonical_alignment(name) == Some("Object") {
        if let Some(r) = reason.filter(|s| !s.is_empty()) {
            return format!("Gumball: Align to Object is not implemented yet for {r}");
        }
        return "Gumball: Align to Object is not implemented yet because the per-object frame is unavailable".to_string();
    }
    match name {
        Some(n) => format!("Gumball: the {n} alignment is not implemented yet"),
        None => "Gumball: the None alignment is not implemented yet".to_string(),
    }
}

pub fn copy_is_available(kind: &str) -> bool {
    COPYABLE_KINDS.contains(&kind)
}

pub fn copy_not_available_message(kind: &str) -> String {
    format!("Gumball: copy while dragging is only implemented for the move handles, not for {kind}")
}

pub fn toggle_copy(was_on: bool) -> bool {
    !was_on
}

pub fn alt_release_ends_copy(held_ms: Option<f64>, hold_ms: f64) -> bool {
    match held_ms {
        Some(held) if hold_ms.is_finite() => held >= hold_ms,
        _ => false,
    }
}

pub fn relocated_origin(default_origin: [f64; 3], offset: Option<[f64; 3]>) -> [f64; 3] {
    let Some(off) = offset else {
        return default_origin;
    };
    if off == [0.0, 0.0, 0.0] {
        return default_origin;
    }
    [
        default_origin[0] + off[0],
        default_origin[1] + off[1],
        default_origin[2] + off[2],
    ]
}

pub fn relocate_offset(current_offset: Option<[f64; 3]>, delta: [f64; 3]) -> [f64; 3] {
    let cur = current_offset.unwrap_or([0.0, 0.0, 0.0]);
    [cur[0] + delta[0], cur[1] + delta[1], cur[2] + delta[2]]
}

pub fn is_relocated(offset: Option<[f64; 3]>) -> bool {
    let Some(off) = offset else {
        return false;
    };
    off.iter().any(|c| c.abs() > RELOCATED_EPS)
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn unit3(v: [f64; 3]) -> Option<[f64; 3]> {
    let n = dot3(v, v).sqrt();
    (n.is_finite() && n >= EPS).then(|| [v[0] / n, v[1] / n, v[2] / n])
}

pub fn project_onto_axis(
    origin: [f64; 3],
    axis_dir: Option<[f64; 3]>,
    point: [f64; 3],
) -> Option<f64> {
    let n = unit3(axis_dir?)?;
    Some(dot3(sub3(point, origin), n))
}

pub fn plane_delta(
    normal: Option<[f64; 3]>,
    start_world: [f64; 3],
    cursor_world: [f64; 3],
) -> [f64; 3] {
    let d = sub3(cursor_world, start_world);
    let Some(n) = normal.and_then(unit3) else {
        return d;
    };
    let along = dot3(d, n);
    [
        d[0] - n[0] * along,
        d[1] - n[1] * along,
        d[2] - n[2] * along,
    ]
}

pub fn relocate_drag_delta(
    kind: &str,
    axis_dir: Option<[f64; 3]>,
    start_world: [f64; 3],
    cursor_world: [f64; 3],
) -> Option<[f64; 3]> {
    match kind {
        "move" => {
            let n = unit3(axis_dir?)?;
            let d = dot3(sub3(cursor_world, start_world), n);
            Some([n[0] * d, n[1] * d, n[2] * d])
        }
        "plane" => Some(plane_delta(axis_dir, start_world, cursor_world)),
        _ => None,
    }
}

pub fn menu_entry(key: &str) -> Option<&'static MenuEntry> {
    MENU_ENTRIES.iter().find(|e| e.key == key)
}

pub fn menu_is_implemented(key: &str) -> bool {
    menu_entry(key).is_some_and(|e| e.implemented)
}

fn python_repr_str(s: &str) -> String {
    if !s.contains('\'') {
        format!("'{s}'")
    } else if !s.contains('"') {
        format!("\"{s}\"")
    } else {
        let escaped = s.replace('\\', "\\\\").replace('\'', "\\'");
        format!("'{escaped}'")
    }
}

pub fn menu_not_implemented_message(key: &str) -> String {
    match menu_entry(key) {
        None => format!(
            "Gumball: {} is not a Gumball menu entry",
            python_repr_str(key)
        ),
        Some(entry) => format!("Gumball: {} is not implemented yet", entry.label),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MenuRowState<'a> {
    pub enabled: bool,
    pub snappy: bool,
    pub alignment: &'a str,
    pub drag_strength: f64,
    pub is_relocated: bool,
    pub autoreset: bool,
    pub rotate_view_around: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedMenuRow {
    pub label: &'static str,
    pub key: &'static str,
    pub implemented: bool,
    pub text: String,
    pub separator_after: bool,
}

pub fn menu_rows(state: &MenuRowState<'_>) -> Vec<RenderedMenuRow> {
    let align_lower = state.alignment.to_ascii_lowercase();
    MENU_ENTRIES
        .iter()
        .map(|e| {
            let text = match e.key {
                "on" => {
                    if state.enabled {
                        format!("{}  *", e.label)
                    } else {
                        e.label.to_string()
                    }
                }
                "off" => {
                    if !state.enabled {
                        format!("{}  *", e.label)
                    } else {
                        e.label.to_string()
                    }
                }
                "snappy" => {
                    if state.snappy {
                        format!("{}  *", e.label)
                    } else {
                        e.label.to_string()
                    }
                }
                "smooth" => {
                    if !state.snappy {
                        format!("{}  *", e.label)
                    } else {
                        e.label.to_string()
                    }
                }
                k if k.starts_with("align_") => {
                    let want = &k[6..];
                    if align_lower == want {
                        format!("{}  *", e.label)
                    } else {
                        e.label.to_string()
                    }
                }
                "drag_strength" => {
                    format!("{} ({}%)", e.label, format_python_g(state.drag_strength))
                }
                "relocate" => {
                    if state.is_relocated {
                        format!("{}  *", e.label)
                    } else {
                        e.label.to_string()
                    }
                }
                "autoreset" => {
                    if state.autoreset {
                        format!("{}  *", e.label)
                    } else {
                        e.label.to_string()
                    }
                }
                "rotate_view_around" => {
                    if state.rotate_view_around {
                        format!("{}  *", e.label)
                    } else {
                        e.label.to_string()
                    }
                }
                _ => e.label.to_string(),
            };
            RenderedMenuRow {
                label: e.label,
                key: e.key,
                implemented: e.implemented,
                text,
                separator_after: e.separator_after,
            }
        })
        .collect()
}

pub fn menu_action_plan(key: &str, is_relocated_now: bool) -> Value {
    if !menu_is_implemented(key) {
        return json!({
            "implemented": false,
            "action": "none",
            "message": menu_not_implemented_message(key),
        });
    }
    match key {
        "reset" => json!({
            "implemented": true,
            "action": "reset",
            "message_if_changed": "Gumball reset to its default position",
            "message_if_unchanged": "Gumball is already at its default position",
        }),
        "relocate" => {
            let suffix = if is_relocated_now {
                "  (currently relocated -- Reset Gumball to undo)"
            } else {
                ""
            };
            json!({
                "implemented": true,
                "action": "info",
                "message": format!("Relocate the Gumball by double-clicking a move arrow or a Move-2D handle{suffix}"),
            })
        }
        "on" => json!({
            "implemented": true,
            "action": "set_enabled",
            "value": true,
            "message": "Gumball on",
        }),
        "off" => json!({
            "implemented": true,
            "action": "set_enabled",
            "value": false,
            "message": "Gumball off",
        }),
        "align_cplane" | "align_object" | "align_world" | "align_view" => {
            let want = match key {
                "align_cplane" => "CPlane",
                "align_object" => "Object",
                "align_world" => "World",
                _ => "View",
            };
            json!({
                "implemented": true,
                "action": "set_alignment",
                "alignment": want,
            })
        }
        "autoreset" => json!({
            "implemented": true,
            "action": "toggle_autoreset",
            "message_if_on": "AutoReset Gumball on: after a rotation the Gumball re-aligns",
            "message_if_off": "AutoReset Gumball off: the Gumball keeps a rotation",
        }),
        "rotate_view_around" => json!({
            "implemented": true,
            "action": "toggle_rotate_view_around",
            "message_if_on": "Rotate View Around Gumball on: orbiting uses the Gumball origin when visible",
            "message_if_off": "Rotate View Around Gumball off: orbiting uses the view center",
        }),
        "snappy" => json!({
            "implemented": true,
            "action": "set_snappy",
            "value": true,
            "message": "Snappy dragging: object snaps are used while dragging",
        }),
        "smooth" => json!({
            "implemented": true,
            "action": "set_snappy",
            "value": false,
            "message": "Smooth dragging: object snaps are ignored while dragging",
        }),
        "drag_strength" => json!({
            "implemented": true,
            "action": "open_drag_strength",
            "message": Value::Null,
        }),
        _ => json!({
            "implemented": false,
            "action": "none",
            "message": menu_not_implemented_message(key),
        }),
    }
}

pub fn snappy_applies(mode: &str) -> bool {
    SNAPPY_MODES.contains(&mode)
}

pub fn tooltip(kind: &str) -> &'static [&'static str] {
    match kind {
        "move" => TOOLTIP_MOVE,
        "plane" => TOOLTIP_PLANE,
        "rotate" => TOOLTIP_ROTATE,
        "scale" => TOOLTIP_SCALE,
        "origin" => TOOLTIP_ORIGIN,
        "extrude_handle" => TOOLTIP_EXTRUDE_HANDLE,
        "menu" => TOOLTIP_MENU,
        _ => &[],
    }
}

/// Format an `f64` identically to Python's `{x:g}` (6 significant digits,
/// fixed-point for `-4 <= exp < 6`, scientific `e+XX`/`e-XX` otherwise).
pub fn format_python_g(x: f64) -> String {
    if x.is_nan() {
        return "nan".to_string();
    }
    if x.is_infinite() {
        return if x.is_sign_negative() {
            "-inf".to_string()
        } else {
            "inf".to_string()
        };
    }
    let sign = if x.is_sign_negative() { "-" } else { "" };
    let v = x.abs();
    if v == 0.0 {
        return format!("{sign}0");
    }
    let sci = format!("{v:.5e}");
    let Some((mant, exp_str)) = sci.split_once('e') else {
        return format!("{sign}{sci}");
    };
    let Ok(exp) = exp_str.parse::<i32>() else {
        return format!("{sign}{sci}");
    };
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    if (-4..6).contains(&exp) {
        let mut out = if exp < 0 {
            let zeros = (-exp - 1) as usize;
            format!("0.{}{}", "0".repeat(zeros), digits)
        } else {
            let int_len = (exp + 1) as usize;
            if int_len >= digits.len() {
                format!("{}{}", digits, "0".repeat(int_len - digits.len()))
            } else {
                let (head, tail) = digits.split_at(int_len);
                format!("{head}.{tail}")
            }
        };
        if out.contains('.') {
            while out.ends_with('0') {
                out.pop();
            }
            if out.ends_with('.') {
                out.pop();
            }
        }
        format!("{sign}{out}")
    } else {
        let mut m = mant.to_string();
        if m.contains('.') {
            while m.ends_with('0') {
                m.pop();
            }
            if m.ends_with('.') {
                m.pop();
            }
        }
        let exp_sign = if exp < 0 { '-' } else { '+' };
        let exp_abs = exp.unsigned_abs();
        format!("{sign}{m}e{exp_sign}{exp_abs:02}")
    }
}

pub fn drag_label(kind: &str, axis: Option<i64>, amount: f64) -> String {
    let name = axis_char(axis).map_or_else(|| "free".to_string(), |c| c.to_string());
    match kind {
        "move" => format!("Gumball: moved {} along {name}", format_python_g(amount)),
        "scale" => format!("Gumball: scaled {} along {name}", format_python_g(amount)),
        "rotate" => format!(
            "Gumball: rotated {} deg about {name}",
            format_python_g(amount.to_degrees())
        ),
        "plane" => {
            let spanned = spanned_plane_name(axis).unwrap_or_else(|| "plane".to_string());
            format!(
                "Gumball: moved {} in the {spanned} plane",
                format_python_g(amount)
            )
        }
        "scale2d" => {
            let spanned = spanned_plane_name(axis).unwrap_or_else(|| "plane".to_string());
            format!(
                "Gumball: scaled {} in the {spanned} plane",
                format_python_g(amount)
            )
        }
        "scale3d" => format!(
            "Gumball: scaled {} in three dimensions",
            format_python_g(amount)
        ),
        "origin" => "Gumball: moved freely on the construction plane".to_string(),
        _ => format!("Gumball: {kind}"),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DoubleClickOutcome {
    pub is_double_click: bool,
    pub new_last_time: f64,
    pub new_last_key: Option<Value>,
}

/// Evaluate whether a press on `key` at `now` completes a double-click.
/// A third rapid press starts a new pair rather than firing twice.
pub fn double_click_step(
    last_time: f64,
    last_key: Option<&Value>,
    key: Option<&Value>,
    now: f64,
    window_seconds: f64,
) -> Option<DoubleClickOutcome> {
    if !last_time.is_finite()
        || !now.is_finite()
        || !window_seconds.is_finite()
        || window_seconds < 0.0
    {
        return None;
    }
    if let (Some(k), Some(lk)) = (key, last_key) {
        if k == lk && (now - last_time) <= window_seconds {
            return Some(DoubleClickOutcome {
                is_double_click: true,
                new_last_time: 0.0,
                new_last_key: None,
            });
        }
    }
    Some(DoubleClickOutcome {
        is_double_click: false,
        new_last_time: now,
        new_last_key: key.cloned(),
    })
}

pub fn relocate_accepts_kind(kind: &str) -> bool {
    matches!(kind, "move" | "plane" | "rotate")
}

pub fn relocate_begin_prompt(kind: &str, label: Option<&str>) -> Option<String> {
    if !relocate_accepts_kind(kind) {
        return None;
    }
    let display = label.filter(|s| !s.is_empty()).unwrap_or(kind);
    if kind == "rotate" {
        Some(format!(
            "Turn the Gumball on {display}: move the mouse and click (the object does not move)"
        ))
    } else {
        Some(format!(
            "Relocate the Gumball on {display}: move the mouse and click  (typing a distance is not implemented yet)"
        ))
    }
}

pub fn relocate_commit_message(
    kind: &str,
    axis: Option<i64>,
    offset: [f64; 3],
    angle_rad: f64,
) -> String {
    if kind == "rotate" {
        let ax = axis_char(axis).unwrap_or('x');
        return format!(
            "Gumball turned {} deg about {ax}  (Reset Gumball to undo)",
            format_python_g(angle_rad.to_degrees())
        );
    }
    if !is_relocated(Some(offset)) {
        return "Gumball is at its default position".to_string();
    }
    format!(
        "Gumball relocated to offset {},{},{}  (Reset Gumball to undo)",
        format_python_g(offset[0]),
        format_python_g(offset[1]),
        format_python_g(offset[2])
    )
}

/// Pure relocate-gesture state machine (double-click arm -> motion -> commit or Esc cancel).
#[derive(Clone, Debug, PartialEq)]
pub struct RelocateSession {
    pub kind: String,
    pub axis: i64,
    pub axis_dir: [f64; 3],
    pub origin: [f64; 3],
    pub offset0: [f64; 3],
    pub offset: [f64; 3],
    pub angle_rad: f64,
    pub turn0: Option<u64>,
    pub turn: Option<u64>,
}

impl RelocateSession {
    pub fn begin(
        kind: &str,
        axis: i64,
        axis_dir: [f64; 3],
        origin: [f64; 3],
        offset0: [f64; 3],
        label: Option<&str>,
        turn0: Option<u64>,
    ) -> Option<(Self, String)> {
        let prompt = relocate_begin_prompt(kind, label)?;
        if !(0..=2).contains(&axis) {
            return None;
        }
        if !axis_dir.iter().all(|v| v.is_finite())
            || !origin.iter().all(|v| v.is_finite())
            || !offset0.iter().all(|v| v.is_finite())
        {
            return None;
        }
        Some((
            Self {
                kind: kind.to_string(),
                axis,
                axis_dir,
                origin,
                offset0,
                offset: offset0,
                angle_rad: 0.0,
                turn0,
                turn: turn0,
            },
            prompt,
        ))
    }

    pub fn motion_translate(&mut self, cursor_world: [f64; 3]) -> bool {
        if self.kind == "rotate" || !cursor_world.iter().all(|v| v.is_finite()) {
            return false;
        }
        let Some(delta) =
            relocate_drag_delta(&self.kind, Some(self.axis_dir), self.origin, cursor_world)
        else {
            return false;
        };
        let want = relocate_offset(Some(self.offset0), delta);
        if want == self.offset {
            return false;
        }
        self.offset = want;
        true
    }

    pub fn motion_rotate(&mut self, angle_rad: f64, new_turn: Option<u64>) -> bool {
        if self.kind != "rotate" || !angle_rad.is_finite() {
            return false;
        }
        self.angle_rad = angle_rad;
        self.turn = new_turn;
        true
    }

    pub fn commit(self) -> String {
        relocate_commit_message(&self.kind, Some(self.axis), self.offset, self.angle_rad)
    }

    pub fn cancel(self) -> ([f64; 3], Option<u64>) {
        (self.offset0, self.turn0)
    }
}

pub fn tables_json() -> Value {
    let alignments: serde_json::Map<String, Value> = ALIGNMENTS
        .iter()
        .map(|(k, v)| ((*k).to_string(), Value::Bool(*v)))
        .collect();
    let numeric_prompts: serde_json::Map<String, Value> = NUMERIC_PROMPTS
        .iter()
        .map(|(k, v)| ((*k).to_string(), Value::String((*v).to_string())))
        .collect();
    let menu_entries: Vec<Value> = MENU_ENTRIES
        .iter()
        .map(|e| json!([e.label, e.key, e.implemented]))
        .collect();
    let menu_keys: Vec<&str> = MENU_ENTRIES.iter().map(|e| e.key).collect();
    let tooltips = json!({
        "move": TOOLTIP_MOVE,
        "plane": TOOLTIP_PLANE,
        "rotate": TOOLTIP_ROTATE,
        "scale": TOOLTIP_SCALE,
        "origin": TOOLTIP_ORIGIN,
        "extrude_handle": TOOLTIP_EXTRUDE_HANDLE,
        "menu": TOOLTIP_MENU,
    });
    json!({
        "implemented_modes": IMPLEMENTED_MODES,
        "extrude_modes": EXTRUDE_MODES,
        "alignments": alignments,
        "numeric_prompts": numeric_prompts,
        "copyable_kinds": COPYABLE_KINDS,
        "menu_entries": menu_entries,
        "menu_keys": menu_keys,
        "snappy_modes": SNAPPY_MODES,
        "tooltips": tooltips,
        "alt_hold_ms": ALT_HOLD_MS,
        "double_click_seconds": DOUBLE_CLICK_SECONDS,
    })
}
