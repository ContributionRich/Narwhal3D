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

    /// Edge hunt mouse #3: a right click on the command line or on an empty part of
    /// the status bar does nothing (today claims it); in a viewport it still repeats.
    #[test]
    fn right_click_on_command_line_or_empty_status_bar_does_nothing() {
        let mut a = chrome_app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        let n = a.scene.doc.objects.len();
        let r = narwhal_host_chrome::Chrome::regions_state(1280, 800, &a.hud.chrome_state);
        let cmd = ((r.console[0] + r.console[2]) / 2.0, 800.0 - (r.console[1] + r.console[3]) / 2.0);
        let sy = 800.0 - (r.status[1] + r.status[3]) / 2.0;
        let sx = (0..1280)
            .rev()
            .map(f64::from)
            .find(|&x| a.hud.status_pane_at(x, sy, 1280, 800).is_none())
            .expect("an empty status-bar spot");
        let rclick = |a: &mut App, (x, y): (f64, f64)| {
            a.cursor(x, y);
            if let Ok(c) = a.nav_press_changed(x, y, narwhal_host_chrome::PointerButton::Right) {
                let _ = c;
                a.right_click();
            }
        };
        for p in [cmd, (sx, sy)] {
            rclick(&mut a, p);
            assert_eq!(a.prompt(), "Command:", "{p:?} repeated the last command");
            assert!(a.hud.choose_popup.is_none());
        }
        assert_eq!(a.scene.doc.objects.len(), n);
        let v = ((r.viewport[0] + r.viewport[2]) / 2.0, 800.0 - (r.viewport[1] + r.viewport[3]) / 2.0);
        rclick(&mut a, v);
        assert!(a.prompt().starts_with("Start of line"), "{}", a.prompt());
    }

    /// Edge hunt mouse #5: wheel notches inside the open View menu, then Escape (the
    /// real key path) closes it, and the wheel never zoomed the camera under it.
    #[test]
    fn escape_closes_the_view_menu_after_wheeling_in_it() {
        use narwhal_host_chrome::Target;
        let mut a = chrome_app();
        let view = a.hud.chrome.as_ref().unwrap().menus().iter().position(|m| m.0 == "View").unwrap();
        let (x, y) = centre(&a, &Target::MenuTitle(view));
        a.click(x, y);
        assert!(menu_open(&a));
        a.hud.encode(1280, 800, &mut crate::app::tests::mono).unwrap();
        // The pointer rests on a submenu row (today's run: Modeling Aids), which opens it.
        let sub = a.hud.chrome.as_ref().unwrap().menus()[view]
            .1
            .iter()
            .position(|r| matches!(r, narwhal_host_chrome::content::MenuRow::Submenu { .. }))
            .unwrap();
        let (mx, my) = centre(&a, &Target::MenuRow(vec![view, sub]));
        a.cursor(mx, my);
        assert_eq!(
            a.hud.chrome.as_ref().unwrap().open_menu(),
            Some(&[view, sub][..]),
            "hover opened the submenu"
        );
        let cams: Vec<_> = a.scene.views.iter().map(|v| format!("{:?}", v.camera)).collect();
        // Three notches with the pointer at rest (no motion between them).
        for _ in 0..3 {
            a.wheel(mx, my, -1.0, 0);
        }
        assert!(menu_open(&a), "a wheel inside the menu keeps it open");
        // MEASURED today (probe menu_wheel): the first notch closes the hover-opened
        // submenu and lights the View menu's first row, each further notch steps down
        // (Blender: like Down) -- three notches light row 2.
        let c = a.hud.chrome.as_ref().unwrap();
        assert_eq!(c.open_menu(), Some(&[view][..]));
        assert_eq!(c.hover(), Some(&Target::MenuRow(vec![view, 2])));
        let after: Vec<_> = a.scene.views.iter().map(|v| format!("{:?}", v.camera)).collect();
        assert_eq!(cams, after, "the wheel did not reach a camera");
        press(&mut a, &Key::Named(NamedKey::Escape), None, chord(false, false, false), false, false);
        assert!(!menu_open(&a), "Escape closes the menu");
    }

    /// Edge hunt mouse #8: the second press of a double-click on a toolbar button does
    /// not cancel its command (only its help line shows again, as in today's console),
    /// and one on the Ortho pane toggles it once.
    #[test]
    fn double_click_on_toolbar_button_or_status_pane_acts_once() {
        use narwhal_host_chrome::Target;
        let mut a = chrome_app();
        // The first toolbar button whose press starts a prompting command.
        let (x, y) = (0..40)
            .filter_map(|i| {
                a.hud.chrome.as_ref().unwrap().frame().rect_of(&Target::Tool(i))?;
                Some(centre(&a, &Target::Tool(i)))
            })
            .collect::<Vec<_>>()
            .into_iter()
            .find(|&(x, y)| {
                // The window draws a frame between clicks.
                a.hud.encode(1280, 800, &mut crate::app::tests::mono).unwrap();
                a.press_with(x, y, false, false);
                a.release(x, y);
                let started = a.prompt() != "Command:";
                typed(&mut a, "\u{1b}\u{1b}");
                // Let the next press count as a new click.
                a.chrome_click.0 = 0.0;
                started
            })
            .expect("a command button");
        a.hud.encode(1280, 800, &mut crate::app::tests::mono).unwrap();
        a.press_with(x, y, false, false);
        a.release(x, y);
        let started = a.prompt();
        let lines = a.hud.cmd.transcript().len();
        assert_ne!(started, "Command:", "the first press starts the tool's command");
        a.hud.encode(1280, 800, &mut crate::app::tests::mono).unwrap();
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert_eq!(a.prompt(), started);
        // MEASURED today (clicks_multi 10): the help line again, no "cancelled".
        let t = a.hud.cmd.transcript();
        assert_eq!(t.len(), lines + 1, "{t:?}");
        assert_eq!(t[lines], t[lines - 1], "the help line repeats");
        assert!(!t[lines..].iter().any(|l| l.ends_with(" cancelled")), "{t:?}");
        typed(&mut a, "\u{1b}\u{1b}");
        let sy = 800.0 - 5.0;
        let sx = (0..1280)
            .map(f64::from)
            .find(|&x| a.hud.status_pane_at(x, sy, 1280, 800).as_deref() == Some("ortho"))
            .expect("the Ortho pane");
        let ortho = a.hud.flag("ortho");
        a.press_with(sx, sy, false, false);
        a.release(sx, sy);
        a.press_with(sx, sy, false, false);
        a.release(sx, sy);
        assert_ne!(a.hud.flag("ortho"), ortho, "toggled once, not twice");
    }

    /// Edge hunt mouse #8 (tooltip): resting on a status-bar button pane shows today's
    /// "Narwhal 3D status bar pane." tip (drawn), the Units pulldown shows none, and
    /// leaving the bar drops it.
    #[test]
    fn status_button_panes_show_todays_tooltip() {
        let mut a = chrome_app();
        let sy = 800.0 - 5.0;
        let pane = |a: &App, id: &str| {
            (0..1280)
                .map(f64::from)
                .find(|&x| a.hud.status_pane_at(x, sy, 1280, 800).as_deref() == Some(id))
                .unwrap_or_else(|| panic!("{id} pane"))
        };
        let (ortho, units) = (pane(&a, "ortho"), pane(&a, "units"));
        let drawn = |a: &mut App| {
            let bytes = a.hud.encode(1280, 800, &mut crate::app::tests::mono).unwrap();
            let needle = crate::ui::STATUS_TIP.as_bytes();
            bytes.windows(needle.len()).any(|w| w == needle)
        };
        assert!(a.cursor(ortho, sy).redraw);
        assert_eq!(a.hud.status_tip, Some((ortho, sy)));
        assert!(drawn(&mut a), "the tip is drawn");
        a.cursor(units, sy);
        assert_eq!(a.hud.status_tip, None, "the Units pulldown has no tip");
        assert!(!drawn(&mut a));
        a.cursor(ortho, sy);
        a.cursor(640.0, 400.0);
        assert_eq!(a.hud.status_tip, None);
    }

    /// Edge hunt mouse #7: the QA drag at the real window size -- 2560 x 1348 at
    /// scale 1.3, press on the dock's left edge (x 2195), 20 motion steps to x 1995,
    /// release -- widens the docked panel by those 200 px.
    #[test]
    fn dragging_the_dock_left_edge_at_the_qa_window_size_resizes_it() {
        use crate::{document::Document, render::Mode, Scene};
        let (w, h) = (2560u32, 1348u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.hud.chrome_state.scale = 1.3;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.hud.encode(w, h, &mut crate::app::tests::mono).unwrap();
        let before = a.hud.chrome_state.dock_width;
        a.cursor(2195.0, 900.0);
        a.press_with(2195.0, 900.0, false, false);
        for k in 1..=20 {
            let x = 2195.0 - 10.0 * f64::from(k);
            a.cursor(x, 900.0);
            a.hud.encode(w, h, &mut crate::app::tests::mono).unwrap();
        }
        a.release(1995.0, 900.0);
        let grew = (a.hud.chrome_state.dock_width - before) * 1.3;
        assert!((grew - 200.0).abs() < 1.0, "the dock grew {grew} px");
    }
}
