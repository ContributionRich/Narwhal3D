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
/// With NumLock on the keypad key types "." and stays a character. The same naming
/// fallback names an unnamed ⌫ (Backspace) by its physical code (#1764).
fn effective(p: &Press) -> Key {
    match (&p.logical, p.physical) {
        (Key::Unidentified(_) | Key::Dead(_), PhysicalKey::Code(KeyCode::Delete)) => {
            Key::Named(NamedKey::Delete)
        }
        (Key::Unidentified(_) | Key::Dead(_), PhysicalKey::Code(KeyCode::Backspace)) => {
            Key::Named(NamedKey::Backspace)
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
        Key::Named(NamedKey::Home) => Some("HOME".into()),
        Key::Named(NamedKey::End) => Some("END".into()),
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

/// The key and modifiers of a press for the user's keymap: the physical key, whatever the
/// layout prints on it. `None`: a modifier alone, or a key no shortcut can have.
pub fn pressed_chord(p: &Press) -> Option<narwhal_ui_core::user_keymap::ResolvedChord> {
    use narwhal_ui_core::user_keymap as uk;
    let key = match (effective(p), p.physical) {
        (Key::Named(NamedKey::Delete), _) => uk::KeyCode::Named(uk::NamedKey::Delete),
        (_, PhysicalKey::Code(KeyCode::NumpadEnter)) => uk::KeyCode::Named(uk::NamedKey::Enter),
        (_, PhysicalKey::Code(c)) => uk::KeyCode::parse(&format!("{c:?}"))?,
        // A key the system gives no position for: what it means.
        (Key::Named(n), _) => uk::KeyCode::parse(&format!("{n:?}"))?,
        (Key::Character(c), _) => uk::KeyCode::parse(&c)?,
        _ => return None,
    };
    Some(uk::ResolvedChord {
        ctrl: p.mods.control_key(),
        alt: p.mods.alt_key(),
        shift: p.mods.shift_key(),
        meta: p.mods.super_key(),
        key,
    })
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
    let chord = pressed_chord(p);
    if app.keyboard_recording() {
        return (app.record_shortcut(chord), "shortcut recorder".into());
    }
    let name = shortcut_name(&key).unwrap_or_default();
    if app.has_user_keymap() {
        if let Some(c) = chord.and_then(|k| app.user_shortcut(k, &name, shortcut_mods(p.mods))) {
            return (c, "user shortcut".into());
        }
    } else if let Some(c) = app.shortcut(&name, shortcut_mods(p.mods)) {
        return (c, format!("shortcut {name}"));
    }
    // OURS (#1764): ⌫ is the delete key on Mac keyboards and the Backspace key on
    // Windows, and winit names it Backspace on both — so a bare ⌫ on an empty command
    // line with a selection deletes the selection, like Delete. ⌫ with text on the
    // line (or in a focused field, popup or menu, where `shortcut` declines) keeps
    // editing text.
    if key == Key::Named(NamedKey::Backspace)
        && shortcut_mods(p.mods) == 0
        && app.hud.cmd.text().is_empty()
        && !app.scene.selected.is_empty()
    {
        if let Some(c) = app.shortcut("DEL", 0) {
            return (c, "shortcut DEL".into());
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

/// Tests: one real press through [`press`] (the window's path), from its parts.
#[cfg(test)]
pub(crate) fn press_key(
    a: &mut App,
    key: &Key,
    text: Option<&str>,
    mods: ModifiersState,
    repeat: bool,
    preedit: bool,
) -> Changed {
    let p = Press {
        logical: key.clone(),
        physical: PhysicalKey::Unidentified(winit::keyboard::NativeKeyCode::Unidentified),
        text: text.map(str::to_string),
        mods,
        repeat,
        preedit,
    };
    press(a, &p).0
}

#[cfg(test)]
pub(crate) mod tests {
    use super::press_key as press;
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

    /// MEASURED run7 menus_open 09: an open menu draws over the autocomplete list
    /// (today keeps the list open, under the File menu).
    #[test]
    fn an_open_menu_covers_the_autocomplete_list() {
        let mut a = chrome_app();
        typed(&mut a, "Box");
        assert!(!a.hud.completions.is_empty());
        let find = |b: &[u8], n: &str| b.windows(n.len()).position(|w| w == n.as_bytes());
        a.hud
            .encode(1280, 800, &mut crate::app::tests::mono)
            .unwrap();
        let (x, y) = centre(&a, &narwhal_host_chrome::Target::MenuTitle(0));
        a.click(x, y);
        assert!(menu_open(&a), "a press on File opens it with the list up");
        assert!(!a.hud.completions.is_empty(), "the list stays open");
        let b = a
            .hud
            .encode(1280, 800, &mut crate::app::tests::mono)
            .unwrap();
        let list = find(&b, "BoundingBox").expect("the list is drawn");
        let menu = find(&b, "Incremental Save").expect("the File menu is drawn");
        assert!(list < menu, "the menu is drawn after (over) the list");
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
        let cmd = (
            (r.console[0] + r.console[2]) / 2.0,
            800.0 - (r.console[1] + r.console[3]) / 2.0,
        );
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
        let v = (
            (r.viewport[0] + r.viewport[2]) / 2.0,
            800.0 - (r.viewport[1] + r.viewport[3]) / 2.0,
        );
        rclick(&mut a, v);
        assert!(a.prompt().starts_with("Start of line"), "{}", a.prompt());
    }

    /// Edge hunt mouse #5: wheel notches inside the open View menu, then Escape (the
    /// real key path) closes it, and the wheel never zoomed the camera under it.
    #[test]
    fn escape_closes_the_view_menu_after_wheeling_in_it() {
        use narwhal_host_chrome::Target;
        let mut a = chrome_app();
        let view = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .menus()
            .iter()
            .position(|m| m.0 == "View")
            .unwrap();
        let (x, y) = centre(&a, &Target::MenuTitle(view));
        a.click(x, y);
        assert!(menu_open(&a));
        a.hud
            .encode(1280, 800, &mut crate::app::tests::mono)
            .unwrap();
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
        let cams: Vec<_> = a
            .scene
            .views
            .iter()
            .map(|v| format!("{:?}", v.camera))
            .collect();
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
        let after: Vec<_> = a
            .scene
            .views
            .iter()
            .map(|v| format!("{:?}", v.camera))
            .collect();
        assert_eq!(cams, after, "the wheel did not reach a camera");
        press(
            &mut a,
            &Key::Named(NamedKey::Escape),
            None,
            chord(false, false, false),
            false,
            false,
        );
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
                a.hud
                    .chrome
                    .as_ref()
                    .unwrap()
                    .frame()
                    .rect_of(&Target::Tool(i))?;
                Some(centre(&a, &Target::Tool(i)))
            })
            .collect::<Vec<_>>()
            .into_iter()
            .find(|&(x, y)| {
                // The window draws a frame between clicks.
                a.hud
                    .encode(1280, 800, &mut crate::app::tests::mono)
                    .unwrap();
                a.press_with(x, y, false, false);
                a.release(x, y);
                let started = a.prompt() != "Command:";
                typed(&mut a, "\u{1b}\u{1b}");
                // Let the next press count as a new click.
                a.chrome_click.0 = 0.0;
                started
            })
            .expect("a command button");
        a.hud
            .encode(1280, 800, &mut crate::app::tests::mono)
            .unwrap();
        a.press_with(x, y, false, false);
        a.release(x, y);
        let started = a.prompt();
        let lines = a.hud.cmd.transcript().len();
        assert_ne!(
            started, "Command:",
            "the first press starts the tool's command"
        );
        a.hud
            .encode(1280, 800, &mut crate::app::tests::mono)
            .unwrap();
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert_eq!(a.prompt(), started);
        // MEASURED today (clicks_multi 10): the help line again, no "cancelled".
        let t = a.hud.cmd.transcript();
        assert_eq!(t.len(), lines + 1, "{t:?}");
        assert_eq!(t[lines], t[lines - 1], "the help line repeats");
        assert!(
            !t[lines..].iter().any(|l| l.ends_with(" cancelled")),
            "{t:?}"
        );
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
            let bytes = a
                .hud
                .encode(1280, 800, &mut crate::app::tests::mono)
                .unwrap();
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
        // run7 status_rclick / clicks_multi 08: a press hides it, and it stays hidden
        // while the pointer stays on that pane; another pane shows it again.
        a.cursor(ortho, sy);
        assert!(a.pointer_pressed().redraw);
        assert_eq!(a.hud.status_tip, None);
        a.cursor(ortho + 1.0, sy);
        assert_eq!(a.hud.status_tip, None, "no tip back on the pressed pane");
        assert!(!drawn(&mut a));
        let grid = pane(&a, "grid_snap");
        a.cursor(grid, sy);
        assert!(a.hud.status_tip.is_some(), "another pane shows its tip");
        // run9 wheel_regions 07: wheeling over the pane hides the tip like a press.
        a.wheel(grid, sy, -1.0, 0);
        assert_eq!(a.hud.status_tip, None, "no tip while wheeling");
        a.cursor(grid + 1.0, sy);
        assert_eq!(a.hud.status_tip, None, "it stays away on that pane");
        a.cursor(grid, sy);
        // run7 hover_tips 03/05: a hovered Units pulldown and title arrow highlight.
        let open = |a: &App, id: &str| {
            a.hud
                .cells()
                .iter()
                .any(|c| c["id"].as_str() == Some(id) && c["open"] == true)
        };
        a.cursor(units, sy);
        assert!(open(&a, "units"), "hovered Units draws pressed");
        a.cursor(640.0, 400.0);
        assert!(!open(&a, "units"));
        let arrow = a.hud.view_chrome(0).unwrap().arrow;
        a.cursor((arrow[0] + arrow[2]) / 2.0, (arrow[1] + arrow[3]) / 2.0);
        assert_eq!(a.hud.hover_title_arrow, Some(0));
        let lit = a
            .hud
            .encode(1280, 800, &mut crate::app::tests::mono)
            .unwrap();
        a.hud.hover_title_arrow = None;
        let plain = a
            .hud
            .encode(1280, 800, &mut crate::app::tests::mono)
            .unwrap();
        a.hud.hover_title_arrow = Some(0);
        assert_ne!(lit, plain, "the hovered arrow draws its box");
        a.cursor(640.0, 400.0);
        assert_eq!(a.hud.hover_title_arrow, None);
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
