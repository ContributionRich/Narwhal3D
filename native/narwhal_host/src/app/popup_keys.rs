// SPDX-License-Identifier: GPL-3.0-or-later
//! Keyboard ownership of the open HUD popup (Choose object, context / middle-button
//! menus, the Gumball menu, a viewport title menu, the property, Osnap and layer
//! popups).
//!
//! MEASURED (shell_popup.py: "handle_event UNCONDITIONALLY before pickers/navigation/
//! shortcuts"; native_popup keyboard navigation): while a popup is open it owns every
//! key. Up/Down move its highlighted row, Enter/Return activate that row exactly as a
//! click on it would, Esc closes it, and nothing else -- typing, Enter, Esc, Delete,
//! Ctrl+Z, shortcuts -- reaches the command line, the running command or the selection
//! behind it. Losing window focus closes it without acting (OURS: no row is chosen).
use super::{App, Changed};
use narwhal_ui_core::layer_popup;
use narwhal_ui_core::routing::Key;

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// A HUD popup is open (it owns the keyboard).
    pub(crate) fn popup_open(&self) -> bool {
        self.hud.choose_popup.is_some()
            || self.hud.prop_popup.is_some()
            || self.hud.osnap_popup.is_some()
    }

    /// The open popup's anchor and its keyboard-reachable row count.
    fn popup_rows(&self) -> Option<([f64; 2], usize)> {
        if let Some((at, rows)) = &self.hud.choose_popup {
            return Some((*at, rows.len()));
        }
        if let Some((at, rows)) = &self.hud.prop_popup {
            return Some((*at, rows.len()));
        }
        let (at, rows) = self.hud.osnap_popup.as_ref()?;
        Some((*at, rows.len()))
    }

    /// The keyboard-highlighted row of the open popup (none once it closed or another
    /// popup opened in its place).
    pub(crate) fn popup_key_row(&self) -> Option<usize> {
        let (at, n) = self.popup_rows()?;
        self.popup_row
            .filter(|(_, a)| *a == at)
            .map(|(k, _)| k)
            .filter(|&k| k < n)
    }

    /// Closes every HUD popup and forgets what it was for; nothing is chosen.
    pub(crate) fn close_popups(&mut self) {
        self.hud.choose_popup = None;
        self.hud.choose_min_w = None;
        self.hud.choose_menu = None;
        self.hud.menu_tip = None;
        self.hud.prop_popup = None;
        self.hud.osnap_popup = None;
        self.hud.marks.choose_hover = None;
        self.choosing = None;
        self.view_menu = None;
        self.popup_actions = None;
        self.prop_choices.clear();
        self.popup_row = None;
    }

    /// The open popup's key handling: `Some` whenever a popup is open (it consumes
    /// every key), `None` otherwise.
    pub(super) fn popup_key(&mut self, key: Key, mods: u32, text: &str) -> Option<Changed> {
        let (at, n) = self.popup_rows()?;
        // ChangeLayer's list: only Up / Down / Enter on a row work it; any other key
        // closes it and goes on to the typed answer.
        if self.popup_passes_typing() {
            let on_row = self.popup_key_row().is_some();
            let works = matches!(key, Key::Up | Key::Down)
                || (matches!(key, Key::Ret | Key::NumpadEnter) && on_row);
            if !works {
                self.close_popups();
                self.sync();
                return None;
            }
        }
        // A Blender-look menu's mnemonic letter chooses its row (MEASURED today: the
        // underlined letters, Blender `ui_menu_block_set_keyaccels`).
        if self.hud.menu_look().is_some() && mods & !narwhal_ui_core::routing::SHIFT == 0 {
            let letter = match key {
                Key::A => Some('a'),
                Key::C => Some('c'),
                Key::V => Some('v'),
                Key::X => Some('x'),
                Key::Y => Some('y'),
                Key::Z => Some('z'),
                Key::Other => {
                    let mut it = text.chars();
                    it.next()
                        .filter(|c| c.is_ascii_alphabetic() && it.next().is_none())
                }
                _ => None,
            };
            if let Some(ch) = letter {
                let rows = self.hud.choose_popup.as_ref().map(|p| p.1.clone())?;
                return match crate::ui::menu_accel_row(&rows, ch) {
                    Some(k) => {
                        self.popup_row = Some((k, at));
                        self.popup_key(Key::Ret, 0, "")
                    }
                    None => Some(Changed::default()),
                };
            }
        }
        match key {
            Key::Esc => {
                self.close_popups();
                self.sync();
                Some(redraw())
            }
            Key::Up | Key::Down if n > 0 => {
                let k = match (self.popup_key_row(), key) {
                    (None, Key::Down) => 0,
                    (None, _) => n - 1,
                    (Some(k), Key::Down) => (k + 1) % n,
                    (Some(k), _) => (k + n - 1) % n,
                };
                self.popup_row = Some((k, at));
                self.sync();
                Some(redraw())
            }
            Key::Ret | Key::NumpadEnter => {
                let Some(k) = self.popup_key_row() else {
                    return Some(Changed::default());
                };
                // Exactly the click on that row (the same pick routes, nothing else).
                // The choose popup's rows include separators and a header, so its
                // own layout (scrolled) places row k; the others are uniform rows.
                let r = match self.hud.choose_layout() {
                    Some((_, boxes, _)) if k < boxes.len() => boxes[k],
                    _ => layer_popup::menu_row(at, k),
                };
                let cursor = self.cursor;
                let active = self.scene.active;
                let c = self.press_with(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0, false, false);
                // A key press has no release: no drag or click is left pending, and the
                // pointer and active viewport stay where the user left them.
                self.press = None;
                self.cursor = cursor;
                self.scene.active = active;
                self.sync();
                Some(Changed { redraw: true, ..c })
            }
            _ => Some(Changed::default()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::*;
    use crate::document::{Geometry, NurbsCurve};
    use crate::snap;

    const W: u32 = super::super::tests::W;
    const H: u32 = super::super::tests::H;

    fn mono(t: &str, _: f64) -> f64 {
        t.chars().count() as f64 * 7.0
    }

    /// Two coincident lines and a click on them: the real "Choose object" menu.
    fn choose_fixture() -> App {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        a.scene.selected.clear();
        let (x, y) = snap::project(a.scene.camera(), [2.0, 0.0, 0.0]).unwrap();
        a.click(x, y);
        a.hud.encode(W, H, &mut mono).unwrap();
        assert!(a.hud.choose_popup.is_some(), "ambiguous click: the menu");
        a
    }

    /// The next command really runs: Line starts and draws a line.
    fn next_line_runs(a: &mut App) {
        let n = a.scene.doc.objects.len();
        typed(a, "Line\n");
        assert!(a.prompt().starts_with("Start of line"), "{}", a.prompt());
        typed(a, "10,10,0\n12,10,0\n");
        assert_eq!(a.scene.doc.objects.len(), n + 1, "{}", last(a));
    }

    fn line_count(a: &App) -> usize {
        a.scene
            .doc
            .objects
            .iter()
            .filter(|o| matches!(o.geometry, Geometry::Curve(NurbsCurve { order: 2, .. })))
            .count()
    }

    #[test]
    fn enter_and_text_never_reach_the_command_line_behind_a_popup() {
        let mut a = choose_fixture();
        // Enter with no highlighted row: no repeat of Line, menu stays, nothing chosen.
        a.key(Key::Ret, 0, "");
        assert!(a.runner.active_name().is_none(), "Enter repeated a command");
        assert!(a.hud.choose_popup.is_some());
        assert!(a.scene.selected.is_empty());
        // Printable text and Delete go nowhere.
        a.key(Key::Other, 0, "x");
        a.key(Key::Del, 0, "");
        assert_eq!(a.hud.cmd.text(), "");
        assert!(a.shortcut("DEL", 0).is_none(), "the popup takes Delete");
        assert_eq!(line_count(&a), 2);
        // Esc closes the menu only.
        a.key(Key::Esc, 0, "");
        assert!(a.hud.choose_popup.is_none());
        assert!(a.choosing.is_none());
        next_line_runs(&mut a);
    }

    #[test]
    fn esc_closes_a_context_menu_and_keeps_the_selection() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "abc");
        let (x, y) = snap::project(a.scene.camera(), [2.0, 0.0, 0.0]).unwrap();
        a.cursor(x, y);
        a.context_menu();
        assert!(a.hud.choose_popup.is_some(), "the context menu");
        a.key(Key::Esc, 0, "");
        assert!(a.hud.choose_popup.is_none());
        assert_eq!(
            a.scene.selected,
            vec![0],
            "Esc closed the menu, not the selection"
        );
        assert_eq!(a.hud.cmd.text(), "abc", "the line kept its text");
        a.key(Key::Esc, 0, "");
        assert_eq!(
            a.hud.cmd.text(),
            "abc",
            "idle Esc keeps the text, like today"
        );
        a.hud.cmd.clear();
        next_line_runs(&mut a);
    }

    #[test]
    fn arrows_and_enter_choose_a_row_like_a_click() {
        let mut a = choose_fixture();
        a.key(Key::Down, 0, "");
        a.key(Key::Down, 0, "");
        assert_eq!(a.popup_key_row(), Some(1));
        a.hud.encode(W, H, &mut mono).unwrap();
        assert_eq!(
            a.hud.marks.choose_hover,
            Some(1),
            "the keyboard row is drawn"
        );
        a.key(Key::Up, 0, "");
        a.key(Key::Up, 0, "");
        assert_eq!(a.popup_key_row(), Some(1), "Up wraps");
        a.key(Key::Ret, 0, "");
        assert!(a.hud.choose_popup.is_none());
        assert_eq!(a.scene.selected, vec![1]);
        assert!(a.runner.active_name().is_none());
        next_line_runs(&mut a);
    }

    #[test]
    fn a_row_click_release_and_focus_loss_are_shielded() {
        // The release of the click that picks a row does nothing else.
        let mut a = choose_fixture();
        let (at, _) = a.hud.choose_popup.clone().unwrap();
        let r = layer_popup::menu_row(at, 0);
        let (x, y) = (r[0] + 5.0, r[1] + r[3] / 2.0);
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert_eq!(a.scene.selected.len(), 1);
        assert!(a.hud.choose_popup.is_none());
        assert!(a.runner.active_name().is_none());
        next_line_runs(&mut a);
        // Focus loss closes an open popup without choosing.
        let mut a = choose_fixture();
        a.key(Key::Down, 0, "");
        a.focus_lost();
        assert!(a.hud.choose_popup.is_none());
        assert!(a.scene.selected.is_empty());
        assert!(a.popup_key_row().is_none());
        next_line_runs(&mut a);
    }

    #[test]
    fn the_gumball_menu_owns_the_keys() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected = vec![0];
        a.gumball_menu([100.0, 100.0]);
        assert!(a.hud.choose_popup.is_some());
        a.key(Key::Ret, 0, "");
        assert!(a.runner.active_name().is_none());
        a.key(Key::Other, 0, "q");
        assert_eq!(a.hud.cmd.text(), "");
        // Delete (a shortcut on an idle line with a selection) is the popup's too.
        assert!(a.shortcut("DEL", 0).is_none(), "Delete went past the popup");
        a.key(Key::Del, 0, "");
        assert_eq!(a.scene.doc.objects.len(), 1);
        a.key(Key::Esc, 0, "");
        assert!(a.hud.choose_popup.is_none());
        assert_eq!(a.scene.selected, vec![0]);
        next_line_runs(&mut a);
    }

    /// The Osnap popup draws its keyboard row highlighted (the frame bytes change
    /// with the row), and Enter toggles that row like a click.
    #[test]
    fn osnap_popup_draws_its_keyboard_row() {
        let mut a = app();
        typed(&mut a, "Osnap\n");
        assert!(a.hud.osnap_popup.is_some());
        let plain = a.hud.encode(W, H, &mut mono).unwrap();
        a.key(Key::Down, 0, "");
        assert_eq!(a.hud.marks.popup_row, Some(0));
        let lit = a.hud.encode(W, H, &mut mono).unwrap();
        assert_ne!(plain, lit, "the keyboard row is drawn");
        a.key(Key::Down, 0, "");
        assert_eq!(a.hud.marks.popup_row, Some(1));
        assert_ne!(
            lit,
            a.hud.encode(W, H, &mut mono).unwrap(),
            "it follows the row"
        );
        a.key(Key::Esc, 0, "");
        assert_eq!(a.hud.marks.popup_row, None);
        next_line_runs(&mut a);
    }
}
