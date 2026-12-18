// SPDX-License-Identifier: GPL-3.0-or-later
//! Window input the command line does not own: application shortcuts, right/middle
//! clicks, IME text and focus loss.
//!
//! Shortcuts come from ui_core's application table (`keymap_policy::SHORTCUTS`, the same
//! one the Blender host registers): Ctrl+S Save, Ctrl+O Open, Ctrl+N New, Ctrl+Q Exit,
//! Ctrl+Alt+W/S/R/G/X display modes, Ctrl+P, Ctrl+J, F1, F8, F10, F11, Delete. The keys
//! that edit the command line (Ctrl+A/C/V/X, Ctrl+Z/Y Undo/Redo) stay the command line's,
//! and Delete is the document's only when the command line is empty and idle (ui.py:10226).
use super::{App, Changed};
use narwhal_ui_core::keymap_policy::SHORTCUTS;
use narwhal_ui_core::routing::Key;

/// Commands the command line already routes (editing and history).
const LINE_OWNED: [&str; 5] = ["Undo", "Redo", "CopyToClipboard", "Paste", "Cut"];

/// The application command bound to `key` (a keymap name: "S", "F1", "DEL") with exactly
/// `mods` (ui_core keymap MOD_* bits).
pub fn shortcut_command(key: &str, mods: u32) -> Option<&'static str> {
    SHORTCUTS
        .iter()
        .find(|s| s.idname == "narwhal.run_command" && s.key == key && s.mods == mods)
        .and_then(|s| s.command)
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// A command or prompt is waiting for input (shortcuts must not interrupt it).
    fn busy(&self) -> Option<String> {
        if let Some(name) = self.runner.active_name() {
            return Some(name.to_string());
        }
        let waiting = self.doc_prompt.is_some()
            || self.prop_prompt.is_some()
            || self.renaming.is_some()
            || self.inserting.is_some()
            || self.annotating.is_some()
            || self.gum_typed.is_some()
            || self.sel_rect_cmd.is_some();
        waiting.then(|| "a prompt".to_string())
    }

    /// An application shortcut, or `None` when the key is not one (or is the command
    /// line's): the caller then routes it to [`App::key`].
    pub fn shortcut(&mut self, key: &str, mods: u32) -> Option<Changed> {
        let command = shortcut_command(key, mods)?;
        if LINE_OWNED.contains(&command) {
            return None;
        }
        let idle_line = self.hud.cmd.text().is_empty() && self.busy().is_none();
        if command == "Delete" && (!idle_line || self.scene.selected.is_empty()) {
            return None;
        }
        if let Some(what) = self.busy() {
            // OURS: a shortcut never interrupts a running command or a waiting prompt.
            self.hud
                .cmd
                .message(format!("{command}: finish or cancel {what} first (Esc)"));
            self.sync();
            return Some(redraw());
        }
        self.hud.cmd.message(format!("> {command}"));
        let mut c = self.run_name(command);
        if c.geometry {
            self.scene.rebuild();
            c.upload = true;
        }
        self.sync();
        c.redraw = true;
        Some(c)
    }

    /// A stationary right click in a viewport: Enter -- accepts the running command's
    /// step, or repeats the last command when idle.
    pub fn right_click(&mut self) -> Changed {
        self.key(Key::Ret, 0, "")
    }

    /// A right click held for the context-menu delay.
    pub fn context_menu(&mut self) -> Changed {
        self.hud
            .cmd
            .message("The viewport context menu is not implemented in the native host yet");
        self.sync();
        redraw()
    }

    /// A stationary middle click (Pan mode: click and hold opens the popup menu).
    pub fn middle_click(&mut self) -> Changed {
        self.hud
            .cmd
            .message("The middle-button popup menu is not implemented in the native host yet");
        self.sync();
        redraw()
    }

    /// Text an input method committed (composed characters): typed into the command line.
    pub fn commit_text(&mut self, text: &str) -> Changed {
        self.hud.cmd.paste(text);
        self.sync();
        redraw()
    }

    /// The window lost focus: releases and modifier changes will not arrive, so a held
    /// drag (Gumball, selection rectangle) is abandoned -- nothing is applied -- and the
    /// modifiers read as up.
    pub fn focus_lost(&mut self) -> Changed {
        self.press = None;
        self.hud.sel_rect = None;
        self.gum = None;
        self.gum_alt = None;
        self.scene.set_preview(Default::default());
        self.alt = false;
        self.shift = false;
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::*;
    use narwhal_ui_core::keymap_policy::{MOD_ALT, MOD_CTRL};

    #[test]
    fn the_shortcut_table_is_ui_cores() {
        assert_eq!(shortcut_command("S", MOD_CTRL), Some("Save"));
        assert_eq!(shortcut_command("Q", MOD_CTRL), Some("Exit"));
        assert_eq!(
            shortcut_command("W", MOD_CTRL | MOD_ALT),
            Some("SetDisplayMode Wireframe")
        );
        assert_eq!(shortcut_command("S", 0), None, "a bare letter is typing");
        assert_eq!(shortcut_command("Q", MOD_CTRL | MOD_ALT), None);
    }

    #[test]
    fn shortcuts_run_commands_and_never_type() {
        let mut a = app();
        // Ctrl+Alt+W: wireframe, nothing typed.
        let c = a.shortcut("W", MOD_CTRL | MOD_ALT).expect("a shortcut");
        assert!(c.redraw);
        assert_eq!(a.mode, crate::render::Mode::Wireframe);
        assert_eq!(a.hud.cmd.text(), "");
        // Ctrl+Q with nothing unsaved: exits.
        assert!(a.shortcut("Q", MOD_CTRL).is_some());
        assert!(a.exit_approved());
        // The command line's own keys are not taken.
        assert!(a.shortcut("Z", MOD_CTRL).is_none());
        assert!(a.shortcut("C", MOD_CTRL).is_none());
        assert!(a.shortcut("S", 0).is_none());
    }

    #[test]
    fn delete_is_the_documents_only_on_an_empty_idle_line() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        assert!(a.shortcut("DEL", 0).is_none(), "nothing selected");
        a.scene.selected = vec![0];
        typed(&mut a, "ab");
        assert!(a.shortcut("DEL", 0).is_none(), "text: the line deletes");
        typed(&mut a, "\u{1b}");
        a.scene.selected = vec![0];
        assert!(a.shortcut("DEL", 0).is_some());
        assert!(
            a.scene.doc.objects.is_empty(),
            "{:?}",
            a.hud.cmd.transcript()
        );
    }

    #[test]
    fn a_shortcut_does_not_interrupt_a_running_command() {
        let mut a = app();
        typed(&mut a, "Line\n");
        assert!(a.shortcut("N", MOD_CTRL).is_some());
        assert!(
            last(&a).starts_with("New: finish or cancel Line"),
            "{}",
            last(&a)
        );
        assert!(a.prompt().starts_with("Start of line"));
    }

    #[test]
    fn right_click_is_enter_and_repeats_when_idle() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n1,0,0\n1,1,0\n");
        a.right_click();
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        assert_eq!(a.prompt(), "Command:");
        a.right_click();
        assert!(
            a.prompt().starts_with("Start of polyline"),
            "{}",
            a.prompt()
        );
    }

    #[test]
    fn ime_text_and_focus_loss() {
        let mut a = app();
        a.commit_text("日本");
        assert_eq!(a.hud.cmd.text(), "日本");
        // A left press waiting for its release is forgotten; Alt/Shift read as up.
        a.alt = true;
        a.shift = true;
        a.press = Some(([1.0, 1.0], narwhal_host_select::Mods::default()));
        a.focus_lost();
        assert!(a.press.is_none() && !a.alt && !a.shift);
        assert!(!a.release(1.0, 1.0).redraw);
    }
}
