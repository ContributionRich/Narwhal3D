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
            || self.hud.layer_popup.is_some()
    }

    /// The open popup's anchor and its keyboard-reachable row count.
    fn popup_rows(&self) -> Option<([f64; 2], usize)> {
        if let Some((at, rows)) = &self.hud.choose_popup {
            return Some((*at, rows.len()));
        }
        if let Some((at, rows)) = &self.hud.prop_popup {
            return Some((*at, rows.len()));
        }
        if let Some((at, rows)) = &self.hud.osnap_popup {
            return Some((*at, rows.len()));
        }
        let p = self.hud.layer_popup.as_ref()?;
        // The colour picker's swatches are its rows (in palette order).
        Some((
            p.at,
            if p.menu {
                layer_popup::MENU.len()
            } else {
                layer_popup::PALETTE.len()
            },
        ))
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
        self.hud.prop_popup = None;
        self.hud.osnap_popup = None;
        self.hud.layer_popup = None;
        self.hud.marks.choose_hover = None;
        self.choosing = None;
        self.view_menu = None;
        self.popup_actions = None;
        self.prop_choices.clear();
        self.popup_row = None;
    }

    /// The open popup's key handling: `Some` whenever a popup is open (it consumes
    /// every key), `None` otherwise.
    pub(super) fn popup_key(&mut self, key: Key, _mods: u32, _text: &str) -> Option<Changed> {
        let (at, n) = self.popup_rows()?;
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
                let r = match &self.hud.layer_popup {
                    Some(p) if !p.menu => layer_popup::swatch_rect(at, k),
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
        assert_eq!(a.hud.cmd.text(), "");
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
        assert_ne!(lit, a.hud.encode(W, H, &mut mono).unwrap(), "it follows the row");
        a.key(Key::Esc, 0, "");
        assert_eq!(a.hud.marks.popup_row, None);
        next_line_runs(&mut a);
    }

    /// The layer colour picker's swatches are keyboard rows: Down moves through the
    /// palette (drawn with an accent frame), Enter sets that colour as ONE Undo step.
    #[test]
    fn layer_colour_picker_keyboard_rows() {
        use crate::Mode;
        use crate::document::Document;
        use crate::Scene;
        use narwhal_host_chrome::Target;
        use narwhal_host_document as hd;
        use narwhal_ui_core::layer_popup::PALETTE;
        use narwhal_ui_core::layers_panel::COL_COLOR;
        let dir = std::env::temp_dir().join(format!("nw-host-colourkeys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("layers.3dm");
        hd::testing::write_fixture(&src).unwrap();
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        typed(&mut a, &format!("Open {}\n", src.display()));
        a.hud.encode(w, h, &mut mono).unwrap();
        let t = Target::LayerCell {
            id: 1,
            column: COL_COLOR,
        };
        let q = a.hud.chrome.as_ref().unwrap().frame().rect_of(&t).unwrap();
        a.click((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
        assert!(!a.hud.layer_popup.expect("picker open").menu);
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        let plain = a.hud.encode(w, h, &mut mono).unwrap();
        for _ in 0..3 {
            a.key(Key::Down, 0, "");
        }
        assert_eq!(a.popup_key_row(), Some(2));
        assert_eq!(a.hud.marks.popup_row, Some(2));
        assert_ne!(plain, a.hud.encode(w, h, &mut mono).unwrap(), "swatch framed");
        a.key(Key::Ret, 0, "");
        assert!(a.hud.layer_popup.is_none());
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let c = doc.layers()[0].color;
        assert_eq!([c[0], c[1], c[2]], PALETTE[2]);
        assert_eq!(doc.undo_count(), undos + 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
