//! Blender shortcut-competition and keymap claim policy (#366).
//!
//! Owns the application's shortcut registration tables and the pure predicates
//! that decide which host keymap items compete with the application's keys.
//! Python keeps only host `bpy` keymap enumeration, applying `active = False/True`,
//! and registering keymap items.

use serde_json::{json, Value};
use std::sync::OnceLock;

/// Modifier bitmask flags for keymap descriptors and shortcut definitions.
pub const MOD_CTRL: u32 = 1 << 0;
pub const MOD_SHIFT: u32 = 1 << 1;
pub const MOD_ALT: u32 = 1 << 2;
pub const MOD_OSKEY: u32 = 1 << 3;
pub const MOD_ANY: u32 = 1 << 4;
pub const MOD_MASK: u32 = MOD_CTRL | MOD_SHIFT | MOD_ALT | MOD_OSKEY | MOD_ANY;

/// Suppression reason codes returned by [`classify_item`].
pub const REASON_NONE: u32 = 0;
pub const REASON_COMPETING_LETTER: u32 = 1;
pub const REASON_COMPETING_RMB: u32 = 2;
pub const REASON_COMPETING_DESTRUCTIVE: u32 = 3;
pub const REASON_COMPETING_DOCUMENT_BYPASS: u32 = 4;

/// One application-owned shortcut registration entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShortcutSpec {
    pub keymap_name: &'static str,
    pub space_type: &'static str,
    pub key: &'static str,
    pub mods: u32,
    pub idname: &'static str,
    pub command: Option<&'static str>,
}

/// Application shortcuts installed into the addon keyconfig.
pub const SHORTCUTS: &[ShortcutSpec] = &[
    ShortcutSpec {
        keymap_name: "3D View",
        space_type: "VIEW_3D",
        key: "ESC",
        mods: 0,
        idname: "narwhal.cancel",
        command: None,
    },
    ShortcutSpec {
        keymap_name: "3D View",
        space_type: "VIEW_3D",
        key: "RET",
        mods: 0,
        idname: "narwhal.repeat_last",
        command: None,
    },
    ShortcutSpec {
        keymap_name: "3D View",
        space_type: "VIEW_3D",
        key: "SPACE",
        mods: 0,
        idname: "narwhal.repeat_last",
        command: None,
    },
    ShortcutSpec {
        keymap_name: "3D View",
        space_type: "VIEW_3D",
        key: "DEL",
        mods: 0,
        idname: "narwhal.run_command",
        command: Some("Delete"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "S",
        mods: MOD_CTRL,
        idname: "narwhal.run_command",
        command: Some("Save"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "O",
        mods: MOD_CTRL,
        idname: "narwhal.run_command",
        command: Some("Open"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "N",
        mods: MOD_CTRL,
        idname: "narwhal.run_command",
        command: Some("New"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "Q",
        mods: MOD_CTRL,
        idname: "narwhal.run_command",
        command: Some("Exit"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "W",
        mods: MOD_CTRL | MOD_ALT,
        idname: "narwhal.run_command",
        command: Some("SetDisplayMode Wireframe"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "S",
        mods: MOD_CTRL | MOD_ALT,
        idname: "narwhal.run_command",
        command: Some("SetDisplayMode Shaded"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "R",
        mods: MOD_CTRL | MOD_ALT,
        idname: "narwhal.run_command",
        command: Some("SetDisplayMode Rendered"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "G",
        mods: MOD_CTRL | MOD_ALT,
        idname: "narwhal.run_command",
        command: Some("SetDisplayMode Ghosted"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "X",
        mods: MOD_CTRL | MOD_ALT,
        idname: "narwhal.run_command",
        command: Some("SetDisplayMode XRay"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "D",
        mods: MOD_CTRL | MOD_ALT,
        idname: "narwhal.run_command",
        command: Some("SetDisplayMode Diffuse"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "C",
        mods: MOD_CTRL | MOD_ALT,
        idname: "narwhal.run_command",
        command: Some("SetDisplayMode Chrome"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "Z",
        mods: MOD_CTRL | MOD_ALT,
        idname: "narwhal.run_command",
        command: Some("SetDisplayMode Zebra"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "K",
        mods: MOD_CTRL | MOD_ALT,
        idname: "narwhal.run_command",
        command: Some("SetDisplayMode Curvature"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "M",
        mods: MOD_CTRL | MOD_ALT,
        idname: "narwhal.run_command",
        command: Some("SetDisplayMode MinRadius"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "P",
        mods: MOD_CTRL,
        idname: "narwhal.run_command",
        command: Some("Print"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "Z",
        mods: MOD_CTRL,
        idname: "narwhal.run_command",
        command: Some("Undo"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "Y",
        mods: MOD_CTRL,
        idname: "narwhal.run_command",
        command: Some("Redo"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "Z",
        mods: MOD_CTRL | MOD_SHIFT,
        idname: "narwhal.run_command",
        command: Some("Redo"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "F1",
        mods: 0,
        idname: "narwhal.run_command",
        command: Some("Help"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "C",
        mods: MOD_CTRL,
        idname: "narwhal.run_command",
        command: Some("CopyToClipboard"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "V",
        mods: MOD_CTRL,
        idname: "narwhal.run_command",
        command: Some("Paste"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "X",
        mods: MOD_CTRL,
        idname: "narwhal.run_command",
        command: Some("Cut"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "J",
        mods: MOD_CTRL,
        idname: "narwhal.run_command",
        command: Some("Join"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "F10",
        mods: 0,
        idname: "narwhal.run_command",
        command: Some("PointsOn"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "F11",
        mods: 0,
        idname: "narwhal.run_command",
        command: Some("PointsOff"),
    },
    ShortcutSpec {
        keymap_name: "Window",
        space_type: "EMPTY",
        key: "F8",
        mods: 0,
        idname: "narwhal.run_command",
        command: Some("Ortho"),
    },
];

/// Modifier combinations used for right-button and middle-button navigation.
pub const NAV_MODIFIERS: &[u32] = &[
    0,
    MOD_SHIFT,
    MOD_CTRL,
    MOD_ALT,
    MOD_CTRL | MOD_SHIFT,
    MOD_SHIFT | MOD_ALT,
    MOD_CTRL | MOD_ALT,
    MOD_CTRL | MOD_SHIFT | MOD_ALT,
];

/// Ctrl+wheel zoom bindings: (event_type, delta).
pub const CTRL_WHEEL_ZOOM_KEYS: &[(&str, i32)] = &[("WHEELINMOUSE", 1), ("WHEELOUTMOUSE", -1)];

/// Target host keymaps scanned for competing shortcuts.
pub const SUPPRESS_TARGET_KEYMAPS: &[&str] = &["Object Mode", "3D View", "Object Non-modal"];

/// Non-letter keys whose host bindings edit geometry behind the document's back.
pub const DESTRUCTIVE_KEYS: &[&str] = &["DEL", "BACK_SPACE"];

/// Host operators that add or remove objects without updating the exact document.
pub const DOCUMENT_BYPASS_OPERATORS: &[&str] = &[
    "view3d.copybuffer",
    "view3d.pastebuffer",
    "object.duplicate_move_linked",
    "object.duplicate_move",
    "object.join",
];

/// Operator prefixes whose operators mutate object data outside the document.
pub const DOCUMENT_MUTATOR_PREFIXES: &[&str] = &[
    "object.",
    "mesh.",
    "curve.",
    "transform.",
    "view3d.copybuffer",
    "view3d.pastebuffer",
];

/// Operator prefixes matching [`DOCUMENT_MUTATOR_PREFIXES`] that only change
/// selection or mode and are safe to leave active.
pub const DOCUMENT_MUTATOR_SAFE: &[&str] = &[
    "object.select",
    "object.mode_set",
    "object.hide_view_clear",
    "object.editmode_toggle",
];

/// Keymaps scoped for document-bypass suppression.
pub const DOCUMENT_BYPASS_KEYMAPS: &[&str] = &["3D View", "Object Mode", "Object Non-modal"];

/// Host `(keymap_name, idname)` pairs that compete with right-button navigation.
pub const RMB_COMPETITORS: &[(&str, &str)] = &[
    ("Object Mode", "wm.call_menu"),
    ("3D View", "view3d.cursor3d"),
    ("3D View", "transform.translate"),
    ("3D View", "view3d.select_lasso"),
];

/// Borrowed descriptor of one host keymap item to classify.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemDescriptor<'a> {
    pub keymap_name: &'a str,
    pub idname: &'a str,
    pub map_type: &'a str,
    pub key_type: &'a str,
    pub value: &'a str,
    pub mods: u32,
}

#[inline]
fn is_typeable_upper(key_type: &str) -> bool {
    let bytes = key_type.as_bytes();
    bytes.len() == 1 && bytes[0].is_ascii_uppercase()
}

/// True if `(key_type, ctrl, shift, alt)` is claimed by [`SHORTCUTS`].
pub fn is_claimed_key_combo(key_type: &str, mods: u32) -> bool {
    let combo_mods = mods & (MOD_CTRL | MOD_SHIFT | MOD_ALT);
    SHORTCUTS
        .iter()
        .any(|s| s.key == key_type && (s.mods & (MOD_CTRL | MOD_SHIFT | MOD_ALT)) == combo_mods)
}

/// True if this item is a bare or Shift+letter bound to a non-Narwhal operator.
pub fn is_competing_letter(item: &ItemDescriptor<'_>) -> bool {
    item.map_type == "KEYBOARD"
        && is_typeable_upper(item.key_type)
        && (item.mods & (MOD_CTRL | MOD_ALT | MOD_OSKEY)) == 0
        && !item.idname.starts_with("narwhal.")
}

/// True if this item is a non-letter destructive key bound to a non-Narwhal operator.
pub fn is_competing_destructive(item: &ItemDescriptor<'_>) -> bool {
    item.map_type == "KEYBOARD"
        && DESTRUCTIVE_KEYS.contains(&item.key_type)
        && (item.mods & (MOD_CTRL | MOD_ALT | MOD_OSKEY)) == 0
        && !item.idname.starts_with("narwhal.")
}

/// True if this item is a RIGHTMOUSE binding that fights right-button navigation.
pub fn is_competing_rmb(item: &ItemDescriptor<'_>) -> bool {
    item.map_type == "MOUSE"
        && item.key_type == "RIGHTMOUSE"
        && !item.idname.starts_with("narwhal.")
        && RMB_COMPETITORS
            .iter()
            .any(|&(km, op)| km == item.keymap_name && op == item.idname)
}

/// True if this item is a host binding that would edit object data outside the document.
pub fn is_competing_document_bypass(item: &ItemDescriptor<'_>) -> bool {
    if !DOCUMENT_BYPASS_KEYMAPS.contains(&item.keymap_name) {
        return false;
    }
    if item.map_type != "KEYBOARD" || item.idname.starts_with("narwhal.") {
        return false;
    }
    if DOCUMENT_BYPASS_OPERATORS.contains(&item.idname) {
        return true;
    }
    if DOCUMENT_MUTATOR_SAFE
        .iter()
        .any(|prefix| item.idname.starts_with(prefix))
    {
        return false;
    }
    if !DOCUMENT_MUTATOR_PREFIXES
        .iter()
        .any(|prefix| item.idname.starts_with(prefix))
    {
        return false;
    }
    // Bare/Shift letters belong to `is_competing_letter` so the two predicates
    // do not overlap on the same item.
    if is_typeable_upper(item.key_type) && (item.mods & (MOD_CTRL | MOD_ALT | MOD_OSKEY)) == 0 {
        return false;
    }
    !is_claimed_key_combo(item.key_type, item.mods)
}

/// Classify a single keymap item descriptor and return its suppression reason code
/// (`REASON_NONE` when the item should be left untouched).
pub fn classify_item(item: &ItemDescriptor<'_>) -> u32 {
    if is_competing_letter(item) {
        REASON_COMPETING_LETTER
    } else if is_competing_rmb(item) {
        REASON_COMPETING_RMB
    } else if is_competing_destructive(item) {
        REASON_COMPETING_DESTRUCTIVE
    } else if is_competing_document_bypass(item) {
        REASON_COMPETING_DOCUMENT_BYPASS
    } else {
        REASON_NONE
    }
}

/// One keymap-item property assignment made at registration.
#[derive(Clone, Debug, PartialEq)]
pub enum PropValue {
    Str(String),
    Int(i32),
    Bool(bool),
}

/// One fully expanded addon-keyconfig registration. The host glue only calls
/// `keymaps.new(keymap_name, space_type)`, `keymap_items.new(idname, key, "PRESS",
/// **mods)` and assigns `props` in order -- every expansion decision lives here.
#[derive(Clone, Debug, PartialEq)]
pub struct Registration {
    pub keymap_name: &'static str,
    pub space_type: &'static str,
    pub key: String,
    pub mods: u32,
    pub idname: &'static str,
    pub props: Vec<(&'static str, PropValue)>,
}

/// Editors in which a bare or shifted letter starts typing on the command line.
pub const TYPING_KEYMAPS: &[(&str, &str)] = &[("3D View", "VIEW_3D"), ("Info", "INFO")];

/// The complete, ordered list of keymap items `register()` installs.
///
/// Order is part of the contract (Blender resolves equal keys by order):
/// shortcuts, then bare+Shift letters per typing editor, then RMB and MMB
/// navigation per modifier set, then Ctrl+wheel zoom.
pub fn registrations() -> Vec<Registration> {
    let mut out = Vec::new();
    for s in SHORTCUTS {
        out.push(Registration {
            keymap_name: s.keymap_name,
            space_type: s.space_type,
            key: s.key.to_string(),
            mods: s.mods,
            idname: s.idname,
            props: s
                .command
                .map(|c| vec![("command", PropValue::Str(c.to_string()))])
                .unwrap_or_default(),
        });
    }
    for &(km, sp) in TYPING_KEYMAPS {
        for c in b'a'..=b'z' {
            for mods in [0, MOD_SHIFT] {
                out.push(Registration {
                    keymap_name: km,
                    space_type: sp,
                    key: (c.to_ascii_uppercase() as char).to_string(),
                    mods,
                    idname: "narwhal.begin_typing",
                    props: vec![("char", PropValue::Str((c as char).to_string()))],
                });
            }
        }
    }
    for (key, idname) in [
        ("RIGHTMOUSE", "narwhal.navigate"),
        ("MIDDLEMOUSE", "narwhal.navigate_mmb"),
    ] {
        for &mods in NAV_MODIFIERS {
            out.push(Registration {
                keymap_name: "3D View",
                space_type: "VIEW_3D",
                key: key.to_string(),
                mods,
                idname,
                props: Vec::new(),
            });
        }
    }
    for &(key, delta) in CTRL_WHEEL_ZOOM_KEYS {
        out.push(Registration {
            keymap_name: "3D View",
            space_type: "VIEW_3D",
            key: key.to_string(),
            mods: MOD_CTRL,
            idname: "view3d.zoom",
            props: vec![
                ("delta", PropValue::Int(delta)),
                ("use_cursor_init", PropValue::Bool(false)),
            ],
        });
    }
    out
}

fn registrations_json() -> Vec<Value> {
    registrations()
        .into_iter()
        .map(|r| {
            let props: Vec<Value> = r
                .props
                .iter()
                .map(|(n, v)| match v {
                    PropValue::Str(s) => json!([n, s]),
                    PropValue::Int(i) => json!([n, i]),
                    PropValue::Bool(b) => json!([n, b]),
                })
                .collect();
            json!([r.keymap_name, r.space_type, r.key, r.mods, r.idname, props])
        })
        .collect()
}

/// Canonical JSON string describing the Rust-owned keymap registration and
/// target-suppression tables.
pub fn tables_json() -> &'static str {
    static CACHED: OnceLock<String> = OnceLock::new();
    CACHED.get_or_init(|| {
        let typeable: Vec<String> = (b'a'..=b'z').map(|c| (c as char).to_string()).collect();
        let typeable_upper: Vec<String> = (b'A'..=b'Z').map(|c| (c as char).to_string()).collect();
        let shortcuts: Vec<Value> = SHORTCUTS
            .iter()
            .map(|s| {
                json!([
                    s.keymap_name,
                    s.space_type,
                    s.key,
                    s.mods,
                    s.idname,
                    s.command,
                ])
            })
            .collect();
        let wheel: Vec<Value> = CTRL_WHEEL_ZOOM_KEYS
            .iter()
            .map(|(k, d)| json!([k, d]))
            .collect();
        json!({
            "shortcuts": shortcuts,
            "typeable": typeable,
            "typeable_upper": typeable_upper,
            "nav_modifiers": NAV_MODIFIERS,
            "ctrl_wheel_zoom_keys": wheel,
            "suppress_target_keymaps": SUPPRESS_TARGET_KEYMAPS,
            "registrations": registrations_json(),
            "draw_handlers": crate::draw_handlers::draw_handlers_json(),
            "classes": crate::registration::REGISTERED_CLASSES,
            "host_sidebar_categories": crate::registration::HOST_SIDEBAR_CATEGORIES,
        })
        .to_string()
    })
}
