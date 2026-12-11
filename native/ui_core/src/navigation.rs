//! Pure viewport navigation rules and RMB drag/delay state machine (#367).
//!
//! Owns the projection-sensitive right-button navigation table, middle-button
//! mode tables and refusal messages, scroll-wheel mapping, Blender keymap
//! competitor table, and RMB drag-threshold / context-menu-delay decisions.

pub const MOD_CTRL: u32 = 1 << 0;
pub const MOD_SHIFT: u32 = 1 << 1;
pub const MOD_ALT: u32 = 1 << 2;
pub const MOD_MASK: u32 = MOD_CTRL | MOD_SHIFT | MOD_ALT;

pub const DEFAULT_CONTEXT_MENU_DELAY_MS: i64 = 250;
pub const DEFAULT_CONTEXT_MENU_DELAY_MS_F64: f64 = 250.0;
/// OURS: How far the pointer may move (in px) and still count as a right-click
/// rather than a navigation drag.
pub const RMB_DRAG_THRESHOLD_PX: f64 = 4.0;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavAction {
    Rotate = 0,
    Pan = 1,
    Zoom = 2,
    Dolly = 3,
    Tilt = 4,
    Lens = 5,
    RotateCamera = 6,
    None = 7,
}

impl NavAction {
    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Rotate),
            1 => Some(Self::Pan),
            2 => Some(Self::Zoom),
            3 => Some(Self::Dolly),
            4 => Some(Self::Tilt),
            5 => Some(Self::Lens),
            6 => Some(Self::RotateCamera),
            7 => Some(Self::None),
            _ => None,
        }
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlenderOp {
    None = 0,
    View3dRotate = 1,
    View3dMove = 2,
    View3dZoom = 3,
    View3dDolly = 4,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MmbMode {
    Pan = 0,
    Rotate = 1,
    SwapPanAndZoom = 2,
    PopupMenu = 3,
    PopupToolbar = 4,
    RunMacro = 5,
}

impl MmbMode {
    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Pan),
            1 => Some(Self::Rotate),
            2 => Some(Self::SwapPanAndZoom),
            3 => Some(Self::PopupMenu),
            4 => Some(Self::PopupToolbar),
            5 => Some(Self::RunMacro),
            _ => None,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "Pan" => Some(Self::Pan),
            "Rotate" => Some(Self::Rotate),
            "Swap pan and zoom" => Some(Self::SwapPanAndZoom),
            "Most-recently used commands popup menu" => Some(Self::PopupMenu),
            "Popup this Toolbar" => Some(Self::PopupToolbar),
            "Run this Macro" => Some(Self::RunMacro),
            _ => None,
        }
    }

    pub fn is_view_mode(self) -> bool {
        matches!(self, Self::Pan | Self::Rotate | Self::SwapPanAndZoom)
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RmbOutcome {
    Pending = 0,
    Drag = 1,
    Enter = 2,
    Menu = 3,
}

/// Map a navigation action to its Blender operator code (`BlenderOp::None` if unimplemented).
pub fn blender_op(action: NavAction) -> BlenderOp {
    match action {
        NavAction::Rotate => BlenderOp::View3dRotate,
        NavAction::Pan => BlenderOp::View3dMove,
        NavAction::Zoom => BlenderOp::View3dZoom,
        NavAction::Dolly => BlenderOp::View3dDolly,
        NavAction::Tilt | NavAction::Lens | NavAction::RotateCamera | NavAction::None => {
            BlenderOp::None
        }
    }
}

/// True when `action` has an implemented Blender navigation modal.
pub fn is_implemented(action: NavAction) -> bool {
    blender_op(action) != BlenderOp::None
}

/// Right-button drag action mapping.
///
/// Most-specific modifier combinations win:
/// - Ctrl+Shift+Alt -> Lens
/// - Ctrl+Alt       -> RotateCamera
/// - Shift+Alt      -> Tilt
/// - Ctrl+Shift     -> Rotate (forces parallel view to rotate)
/// - Ctrl           -> Zoom
/// - Alt            -> Dolly
/// - Shift          -> Pan
/// - unmodified     -> Rotate in perspective, Pan in parallel
pub fn rmb_action(perspective: bool, mods: u32) -> NavAction {
    let ctrl = mods & MOD_CTRL != 0;
    let shift = mods & MOD_SHIFT != 0;
    let alt = mods & MOD_ALT != 0;
    if ctrl && shift && alt {
        return NavAction::Lens;
    }
    if ctrl && alt {
        return NavAction::RotateCamera;
    }
    if shift && alt {
        return NavAction::Tilt;
    }
    if ctrl && shift {
        return NavAction::Rotate;
    }
    if ctrl {
        return NavAction::Zoom;
    }
    if alt {
        return NavAction::Dolly;
    }
    if shift {
        return NavAction::Pan;
    }
    if perspective {
        NavAction::Rotate
    } else {
        NavAction::Pan
    }
}

/// Middle-button drag action mapping for a configured MMB mode and modifiers.
///
/// Non-view modes and unknown modes return `NavAction::None`.
pub fn mmb_action(mode: Option<MmbMode>, mods: u32) -> NavAction {
    let ctrl = mods & MOD_CTRL != 0;
    let shift = mods & MOD_SHIFT != 0;
    let alt = mods & MOD_ALT != 0;
    match mode {
        Some(MmbMode::Pan) => {
            if ctrl {
                NavAction::Zoom
            } else if alt || shift {
                NavAction::Rotate
            } else {
                NavAction::Pan
            }
        }
        Some(MmbMode::Rotate) => {
            if ctrl {
                NavAction::Zoom
            } else if shift {
                NavAction::Pan
            } else {
                NavAction::Rotate
            }
        }
        Some(MmbMode::SwapPanAndZoom) => {
            if ctrl {
                NavAction::Pan
            } else if shift {
                NavAction::Zoom
            } else {
                NavAction::Rotate
            }
        }
        _ => NavAction::None,
    }
}

/// Format a string matching Python's `repr()` for single-line ASCII/UTF-8 mode names.
fn py_repr_str(s: &str) -> String {
    let use_double = s.contains('\'') && !s.contains('"');
    let quote = if use_double { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\'' if !use_double => out.push_str("\\'"),
            '"' if use_double => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Return the refusal message for an unimplemented or unsupported MMB mode, or `None`
/// when `mode` is a supported view-manipulation mode.
pub fn mmb_message(mode: &str) -> Option<String> {
    match MmbMode::from_name(mode) {
        Some(m) if m.is_view_mode() => None,
        Some(_) => Some(format!(
            "the middle mouse button's {} mode is not implemented yet (it needs UI we have not built)",
            py_repr_str(mode)
        )),
        None => Some(format!(
            "{} is not a supported middle-mouse-button mode",
            py_repr_str(mode)
        )),
    }
}

/// Scroll-wheel action: Alt+scroll dollies, everything else zooms.
pub fn scroll_action(mods: u32) -> NavAction {
    if mods & MOD_ALT != 0 {
        NavAction::Dolly
    } else {
        NavAction::Zoom
    }
}

/// Update tracked pointer travel during an RMB press and test the drag threshold.
///
/// Returns `None` if any coordinate, previous distance, or threshold is non-finite.
pub fn rmb_move_step(
    press_x: f64,
    press_y: f64,
    cur_x: f64,
    cur_y: f64,
    prev_moved_px: f64,
    drag_threshold_px: f64,
) -> Option<(f64, RmbOutcome)> {
    if !press_x.is_finite()
        || !press_y.is_finite()
        || !cur_x.is_finite()
        || !cur_y.is_finite()
        || !prev_moved_px.is_finite()
        || !drag_threshold_px.is_finite()
    {
        return None;
    }
    let dx = cur_x - press_x;
    let dy = cur_y - press_y;
    let dist = (dx * dx + dy * dy).sqrt();
    if !dist.is_finite() {
        return None;
    }
    let moved = if dist > prev_moved_px {
        dist
    } else {
        prev_moved_px
    };
    let outcome = if moved > drag_threshold_px {
        RmbOutcome::Drag
    } else {
        RmbOutcome::Pending
    };
    Some((moved, outcome))
}

/// Decide what a right-button press turned out to be at release.
///
/// Movement wins over hold duration; `delay_ms == 0` makes every stationary press
/// open the context menu (`held_ms >= 0.0`).
pub fn rmb_release_action(
    held_ms: f64,
    moved_px: f64,
    delay_ms: f64,
    drag_threshold_px: f64,
) -> RmbOutcome {
    if moved_px > drag_threshold_px {
        return RmbOutcome::Drag;
    }
    if held_ms >= delay_ms {
        return RmbOutcome::Menu;
    }
    RmbOutcome::Enter
}

/// Validate a configured context-menu delay in milliseconds (must be non-negative).
pub fn validate_context_menu_delay_ms(ms: i64) -> Option<i64> {
    (ms >= 0).then_some(ms)
}

const RMB_COMPETITOR_ROWS: [(&str, bool, bool, bool, &str); 5] = [
    ("Object Mode", false, false, false, "wm.call_menu"),
    ("3D View", false, true, false, "view3d.cursor3d"),
    ("3D View", false, true, false, "transform.translate"),
    ("3D View", true, false, false, "view3d.select_lasso"),
    ("3D View", true, true, false, "view3d.select_lasso"),
];

/// True if `(keymap_name, idname)` is a Blender keymap item that competes with
/// Narwhal 3D right-button navigation.
pub fn is_rmb_competitor(keymap_name: &str, idname: &str) -> bool {
    RMB_COMPETITOR_ROWS
        .iter()
        .any(|&(km, _, _, _, op)| km == keymap_name && op == idname)
}

/// Authoritative navigation decision tables and defaults serialized as UTF-8 JSON.
///
/// Python (`narwhal3d/navigate.py`) derives `BLENDER_OP`, `MMB_*`, `RMB_COMPETITORS`,
/// `DEFAULT_CONTEXT_MENU_DELAY_MS`, and `RMB_DRAG_THRESHOLD_PX` exclusively from this
/// Rust-owned export so there is a single source of truth.
pub fn navigation_tables_json() -> String {
    let action_name = |a: NavAction| -> &'static str {
        match a {
            NavAction::Rotate => "rotate",
            NavAction::Pan => "pan",
            NavAction::Zoom => "zoom",
            NavAction::Dolly => "dolly",
            NavAction::Tilt => "tilt",
            NavAction::Lens => "lens",
            NavAction::RotateCamera => "rotate_camera",
            NavAction::None => "none",
        }
    };
    let op_name = |op: BlenderOp| -> Option<&'static str> {
        match op {
            BlenderOp::None => None,
            BlenderOp::View3dRotate => Some("view3d.rotate"),
            BlenderOp::View3dMove => Some("view3d.move"),
            BlenderOp::View3dZoom => Some("view3d.zoom"),
            BlenderOp::View3dDolly => Some("view3d.dolly"),
        }
    };
    let all_actions = [
        NavAction::Rotate,
        NavAction::Pan,
        NavAction::Zoom,
        NavAction::Dolly,
        NavAction::Tilt,
        NavAction::Lens,
        NavAction::RotateCamera,
        NavAction::None,
    ];
    let mut blender_op_map = serde_json::Map::new();
    let mut actions_arr = Vec::with_capacity(all_actions.len());
    for a in all_actions {
        let name = action_name(a);
        actions_arr.push(serde_json::Value::String(name.to_owned()));
        let val = match op_name(blender_op(a)) {
            Some(s) => serde_json::Value::String(s.to_owned()),
            None => serde_json::Value::Null,
        };
        blender_op_map.insert(name.to_owned(), val);
    }
    let competitors: Vec<serde_json::Value> = RMB_COMPETITOR_ROWS
        .iter()
        .map(|&(km, c, s, a, op)| serde_json::json!([km, c, s, a, op]))
        .collect();
    serde_json::json!({
        "actions": actions_arr,
        "blender_op": blender_op_map,
        "mmb_modes": [
            "Pan",
            "Rotate",
            "Swap pan and zoom",
            "Most-recently used commands popup menu",
            "Popup this Toolbar",
            "Run this Macro"
        ],
        "mmb_view_modes": ["Pan", "Rotate", "Swap pan and zoom"],
        "mmb_not_implemented": [
            "Most-recently used commands popup menu",
            "Popup this Toolbar",
            "Run this Macro"
        ],
        "default_mmb_mode": "Pan",
        "rmb_competitors": competitors,
        "default_context_menu_delay_ms": DEFAULT_CONTEXT_MENU_DELAY_MS,
        "rmb_drag_threshold_px": RMB_DRAG_THRESHOLD_PX,
    })
    .to_string()
}
