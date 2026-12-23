// SPDX-License-Identifier: GPL-3.0-or-later
//! The window's keyboard path: one winit key press -> an application shortcut or the
//! routed key. `main.rs` calls [`press`] for every real press, and the tests drive the
//! same function, so a key that reaches the window reaches the same handler in both.
//!
//! `NARWHAL_LOG_KEYS=1` prints one stderr line per keyboard event (logical key, physical
//! code, location, text, modifiers, the focus target and the handler that took it).

use crate::app::{App, Changed};
use narwhal_ui_core::routing::Key as RKey;
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};

/// One key press as the window received it.
#[derive(Clone, Debug)]
pub struct Press {
    pub logical: Key,
    pub physical: PhysicalKey,
    pub text: Option<String>,
    pub mods: ModifiersState,
    pub repeat: bool,
    /// An input method is composing.
    pub preedit: bool,
}

impl Press {
    /// A plain press of `logical` on `physical`, with no text or modifiers.
    pub fn new(logical: Key, physical: KeyCode) -> Self {
        Press {
            logical,
            physical: PhysicalKey::Code(physical),
            text: None,
            mods: ModifiersState::empty(),
            repeat: false,
            preedit: false,
        }
    }
}

/// The key a press means. A layout that leaves the Delete key unnamed (logical
/// `Unidentified`/`Dead`) still means Delete by its physical code; so does the keypad's
/// Delete (KP_Delete, NumLock off), which winit names `Delete` at the numpad location.
/// With NumLock on the keypad key types "." and stays a character.
fn effective(p: &Press) -> Key {
    match (&p.logical, p.physical) {
        (Key::Unidentified(_) | Key::Dead(_), PhysicalKey::Code(KeyCode::Delete)) => {
            Key::Named(NamedKey::Delete)
        }
        (Key::Unidentified(_) | Key::Dead(_), PhysicalKey::Code(KeyCode::NumpadDecimal))
            if p.text.as_deref().is_none_or(str::is_empty) =>
        {
            Key::Named(NamedKey::Delete)
        }
        (k, _) => k.clone(),
    }
}

/// winit key -> ui_core routing key and its typed text.
pub fn route_key(key: &Key, text: Option<&str>) -> (RKey, String) {
    let text = text.unwrap_or("").to_string();
    let k = match key {
        Key::Named(n) => match n {
            NamedKey::Enter => RKey::Ret,
            NamedKey::Tab => RKey::Tab,
            NamedKey::Escape => RKey::Esc,
            NamedKey::ArrowUp => RKey::Up,
            NamedKey::ArrowDown => RKey::Down,
            NamedKey::ArrowLeft => RKey::Left,
            NamedKey::ArrowRight => RKey::Right,
            NamedKey::Home => RKey::Home,
            NamedKey::End => RKey::End,
            NamedKey::Backspace => RKey::BackSpace,
            NamedKey::Delete => RKey::Del,
            NamedKey::Space => RKey::Space,
            NamedKey::Insert => RKey::Insert,
            NamedKey::F2 => RKey::F2,
            _ => RKey::Other,
        },
        Key::Character(c) => match c.to_ascii_lowercase().as_str() {
            "a" => RKey::A,
            "c" => RKey::C,
            "v" => RKey::V,
            "x" => RKey::X,
            "y" => RKey::Y,
            "z" => RKey::Z,
            _ => RKey::Other,
        },
        _ => RKey::Other,
    };
    // Control characters (Enter's "\r", Backspace's "\u{8}", Delete's "\u{7f}") are not
    // typed text.
    let text = if text.chars().any(char::is_control) {
        String::new()
    } else {
        text
    };
    (k, text)
}

/// A shortcut key's keymap name ("S", "F1", "DEL"), when it can be one.
pub fn shortcut_name(key: &Key) -> Option<String> {
    match key {
        Key::Character(c) if c.chars().count() == 1 => Some(c.to_uppercase()),
        Key::Named(NamedKey::Delete) => Some("DEL".into()),
        Key::Named(n) => {
            let f = format!("{n:?}");
            (f.len() <= 3 && f.starts_with('F') && f[1..].parse::<u8>().is_ok()).then_some(f)
        }
        _ => None,
    }
}

/// ui_core keymap MOD_* bits.
pub fn shortcut_mods(m: ModifiersState) -> u32 {
    use narwhal_ui_core::keymap_policy::{MOD_ALT, MOD_CTRL, MOD_OSKEY, MOD_SHIFT};
    (if m.control_key() { MOD_CTRL } else { 0 })
        | (if m.shift_key() { MOD_SHIFT } else { 0 })
        | (if m.alt_key() { MOD_ALT } else { 0 })
        | (if m.super_key() { MOD_OSKEY } else { 0 })
}

/// ui_core routing modifier bits.
pub fn routing_mods(m: ModifiersState) -> u32 {
    use narwhal_ui_core::routing::{ALT, CTRL, OSKEY, SHIFT};
    (if m.control_key() { CTRL } else { 0 })
        | (if m.shift_key() { SHIFT } else { 0 })
        | (if m.alt_key() { ALT } else { 0 })
        | (if m.super_key() { OSKEY } else { 0 })
}

/// `NARWHAL_LOG_KEYS` is set (and not "0").
pub fn logging() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("NARWHAL_LOG_KEYS").is_some_and(|v| v != "0"))
}

/// One `[keys]` line when logging is on.
pub fn log(line: impl FnOnce() -> String) {
    if logging() {
        eprintln!("[keys] {}", line());
    }
}

/// Describes a press and the handler that took it.
pub fn describe(p: &Press, handler: &str, focus: &str) -> String {
    format!(
        "{handler}: logical={:?} physical={:?} text={:?} repeat={} mods={:?} preedit={} focus={}",
        p.logical, p.physical, p.text, p.repeat, p.mods, p.preedit, focus
    )
}

/// One real key press: an application shortcut first (Ctrl+S, F1, Delete on an idle
/// line...), else the routed key. Returns what changed and the handler that took it.
pub fn press(app: &mut App, p: &Press) -> (Changed, String) {
    let key = effective(p);
    if let Some(name) = shortcut_name(&key) {
        if let Some(c) = app.shortcut(&name, shortcut_mods(p.mods)) {
            return (c, format!("shortcut {name}"));
        }
    }
    let (k, mut text) = route_key(&key, p.text.as_deref());
    // A chord's text is not typed (Alt+X is not "x"), nor a composing key.
    if p.mods.control_key() || p.mods.alt_key() || p.mods.super_key() || p.preedit {
        text.clear();
    }
    let mut mods = routing_mods(p.mods);
    if p.repeat {
        mods |= narwhal_ui_core::routing::REPEAT;
    }
    (app.key(k, mods, &text), format!("app.key {k:?}"))
}
