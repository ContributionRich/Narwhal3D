// SPDX-License-Identifier: GPL-3.0-or-later
//! The window's key presses, from winit's own event values to the application: the
//! one path every real key takes (main.rs calls [`press`]), so tests drive the same
//! code a key event does.
use crate::app::{App, Changed};
use narwhal_ui_core::routing::Key as RKey;
use winit::keyboard::{Key, ModifiersState, NamedKey};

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
    // Control characters (Enter's "\r", Backspace's "\u{8}") are not typed text.
    let text = if text.chars().any(char::is_control) {
        String::new()
    } else {
        text
    };
    (k, text)
}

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

/// One pressed (non-synthetic) key: application shortcuts first (Ctrl+S, F1, Delete on
/// an idle line...), then the focused widget / command line.
pub fn press(
    app: &mut App,
    key: &Key,
    text: Option<&str>,
    mods: ModifiersState,
    repeat: bool,
    preedit: bool,
) -> Changed {
    if let Some(name) = shortcut_name(key) {
        if let Some(c) = app.shortcut(&name, shortcut_mods(mods)) {
            return c;
        }
    }
    let (k, mut text) = route_key(key, text);
    // A chord's text is not typed (Alt+X is not "x"), nor a composing key.
    if mods.control_key() || mods.alt_key() || mods.super_key() || preedit {
        text.clear();
    }
    let mut m = routing_mods(mods);
    if repeat {
        m |= narwhal_ui_core::routing::REPEAT;
    }
    app.key(k, m, &text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn chord(ctrl: bool, alt: bool, shift: bool) -> ModifiersState {
        let mut m = ModifiersState::empty();
        m.set(ModifiersState::CONTROL, ctrl);
        m.set(ModifiersState::ALT, alt);
        m.set(ModifiersState::SHIFT, shift);
        m
    }

    fn ch(c: &str) -> Key {
        Key::Character(c.into())
    }

    fn last_line(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// Edge hunt keys #2: Ctrl+Alt+W/S/R/G/X through the real winit key path set the
    /// active pane's mode and say so ("Top: Wireframe", today's set_display_mode),
    /// idle and with a Box selected.
    #[test]
    fn ctrl_alt_display_mode_chords_set_the_mode_through_the_key_event() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n20,20,0\n20\n");
        typed(&mut a, "\u{1b}SelAll\n");
        let pane = a.scene.views[a.scene.active].name.clone();
        let m = chord(true, true, false);
        for (k, mode) in [
            ("w", crate::render::Mode::Wireframe),
            ("r", crate::render::Mode::Rendered),
            ("g", crate::render::Mode::Ghosted),
            ("s", crate::render::Mode::Shaded),
        ] {
            // X11 reports the chord's letter with its text cleared or a control char.
            let c = press(&mut a, &ch(k), Some("\u{17}"), m, false, false);
            assert!(c.redraw, "{k}");
            assert_eq!(a.scene.views[a.scene.active].mode, mode, "{k}");
            assert_eq!(last_line(&a), format!("{pane}: {}", mode.name()), "{k}");
            assert_eq!(a.hud.cmd.text(), "", "a chord never types");
        }
    }

    /// A 1280 x 800 window with today's chrome (menubar, dock, status bar).
    pub(crate) fn chrome_app() -> App {
        use crate::{document::Document, render::Mode, Scene};
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.hud.encode(w, h, &mut crate::app::tests::mono).unwrap();
        a
    }

    pub(crate) fn centre(a: &App, t: &narwhal_host_chrome::Target) -> (f64, f64) {
        let q = a.hud.chrome.as_ref().unwrap().frame().rect_of(t).unwrap();
        ((q[0] + q[2]) / 2.0, 800.0 - (q[1] + q[3]) / 2.0)
    }

    fn menu_open(a: &App) -> bool {
        a.hud.chrome.as_ref().unwrap().open_menu().is_some()
    }

    /// Edge hunt keys #4: an open menubar menu is modal -- Ctrl+S (and every other
    /// global shortcut) is swallowed, the menu stays open, nothing runs.
    #[test]
    fn an_open_menu_swallows_global_shortcuts() {
        let mut a = chrome_app();
        let (x, y) = centre(&a, &narwhal_host_chrome::Target::MenuTitle(0));
        a.click(x, y);
        assert!(menu_open(&a));
        let before = a.hud.cmd.transcript().len();
        let maxed = a.scene.maximized;
        let ortho = a.hud.flag("ortho");
        for (k, m) in [
            (ch("s"), chord(true, false, false)),
            (ch("o"), chord(true, false, false)),
            (ch("n"), chord(true, false, false)),
            (ch("m"), chord(true, false, false)),
            (ch("a"), chord(true, false, false)),
            (ch("w"), chord(true, true, false)),
            (Key::Named(NamedKey::F8), chord(false, false, false)),
            (Key::Named(NamedKey::F9), chord(false, false, false)),
        ] {
            press(&mut a, &k, None, m, false, false);
            assert!(menu_open(&a), "{k:?} closed the menu");
        }
        assert_eq!(a.hud.cmd.transcript().len(), before, "nothing ran");
        assert_eq!(a.scene.maximized, maxed);
        assert_eq!(a.hud.flag("ortho"), ortho);
        assert!(a.hud.dialog.is_none());
        assert_eq!(
            a.scene.views[a.scene.active].mode,
            crate::render::Mode::Shaded
        );
        // Esc still closes it, and the shortcut works again afterwards.
        press(
            &mut a,
            &Key::Named(NamedKey::Escape),
            None,
            chord(false, false, false),
            false,
            false,
        );
        assert!(!menu_open(&a));
        press(
            &mut a,
            &Key::Named(NamedKey::F8),
            None,
            chord(false, false, false),
            false,
            false,
        );
        assert_ne!(a.hud.flag("ortho"), ortho);
    }
}
