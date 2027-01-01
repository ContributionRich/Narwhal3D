// SPDX-License-Identifier: GPL-3.0-or-later
//! Window input the command line does not own: application shortcuts, right/middle
//! clicks, IME text and focus loss.
//!
//! Shortcuts come from ui_core's application table (`keymap_policy::SHORTCUTS`, the same
//! one the Blender host registers): Ctrl+S Save, Ctrl+O Open, Ctrl+N New, Ctrl+Q Exit,
//! Ctrl+Alt+W/S/R/G/X display modes, Ctrl+P, Ctrl+J, F1, F8, F10, F11, Delete; and the
//! native table (`NATIVE_SHORTCUTS`): Ctrl+G/Ctrl+Shift+G group, Ctrl+H hide, Ctrl+L lock
//! and their Show/Unlock forms. The keys
//! that edit the command line (Ctrl+A/C/V/X, Ctrl+Z/Y Undo/Redo) stay the command line's,
//! and Delete is the document's only when the command line is empty and idle (ui.py:10226).
use super::{App, Changed};
use narwhal_ui_core::keymap_policy::SHORTCUTS;
use narwhal_ui_core::routing::Key;

/// Commands the command line already routes (editing and history).
const LINE_OWNED: &[&str] = &["Undo", "Redo", "CopyToClipboard", "Paste", "Cut"];

/// The application command bound to `key` (a keymap name: "S", "F1", "DEL") with exactly
/// `mods` (ui_core keymap MOD_* bits).
pub fn shortcut_command(key: &str, mods: u32) -> Option<&'static str> {
    SHORTCUTS
        .iter()
        .find(|s| s.idname == "narwhal.run_command" && s.key == key && s.mods == mods)
        .and_then(|s| s.command)
}

/// Native-host shortcuts past the shared table (MEASURED, command reference shortcut
/// rows): Ctrl+G Group, Ctrl+Shift+G Ungroup, Ctrl+H Hide, Ctrl+Alt+H Show,
/// Ctrl+Shift+H ShowSelected, Ctrl+L Lock, Ctrl+Alt+L Unlock, Ctrl+Shift+L
/// UnlockSelected. (Ctrl+Alt+G stays the Ghosted display mode.) Backspace runs
/// Delete like the Delete key (MEASURED help commands/delete.htm: "Delete or
/// Backspace"); text on the command line or a focused field keeps the key (#1764).
const NATIVE_SHORTCUTS: [(&str, u32, &str); 9] = {
    use narwhal_ui_core::keymap_policy::{MOD_ALT as A, MOD_CTRL as C, MOD_SHIFT as S};
    [
        ("G", C, "Group"),
        ("G", C | S, "Ungroup"),
        ("H", C, "Hide"),
        ("H", C | A, "Show"),
        ("H", C | S, "ShowSelected"),
        ("L", C, "Lock"),
        ("L", C | A, "Unlock"),
        ("L", C | S, "UnlockSelected"),
        ("BACK_SPACE", 0, "Delete"),
    ]
};

/// The native-host shortcut bound to `key` with exactly `mods`.
pub fn native_shortcut(key: &str, mods: u32) -> Option<&'static str> {
    NATIVE_SHORTCUTS
        .iter()
        .find(|(k, m, _)| *k == key && *m == mods)
        .map(|(_, _, c)| *c)
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// A command or prompt is waiting for input (shortcuts must not interrupt it).
    pub(super) fn busy(&self) -> Option<String> {
        if let Some(name) = self.runner.active_name() {
            return Some(name.to_string());
        }
        let flags = [
            ("doc_prompt", self.doc_prompt.is_some()),
            ("prop_prompt", self.prop_prompt.is_some()),
            ("renaming", self.renaming.is_some()),
            ("inserting", self.inserting.is_some()),
            ("picturing", self.picturing.is_some()),
            ("picture_wait", self.picture_wait),
            ("annotating", self.annotating.is_some()),
            ("tooling", self.tooling.is_some()),
            ("gum_typed", self.gum_typed.is_some()),
            ("gum_strength", self.gum_menu.strength_prompt),
            ("sel_rect_cmd", self.sel_rect_cmd.is_some()),
            ("pick_for", self.pick_for.is_some()),
        ];
        flags
            .iter()
            .find(|f| f.1)
            .map(|f| format!("a prompt ({})", f.0))
    }

    /// A shortcut may run now: no text field, input method, popup or menu has the keys.
    pub(super) fn shortcuts_on(&self) -> bool {
        // The focused widget first: while a text field edits, its keys are its own
        // (Delete, Ctrl+C/V/X, Ctrl+S, Ctrl+M never reach the document behind it), and
        // while an input method composes, every key belongs to the composition.
        // An open menubar menu is modal (Blender's menus): it swallows every global
        // shortcut (MEASURED edge-hunt keys menus_open 09: File open, Ctrl+S opened no
        // Save in today's app). The menu's own key handling in `App::key` takes it.
        let menu = self.hud.chrome.as_ref();
        // MitCad sketch session: its own hotkeys (L, R, C, D, T, X, O, M, V,
        // A, Shift+letter constraints, Ctrl+Z undo, Cmd+Enter Finish) own
        // the keyboard; model shortcuts never fire behind an open sketch.
        !self.runner.active_is_sketch()
            && !self.text_field_focused()
            && self.hud.cmd.preedit().is_empty()
            && !self.popup_open()
            && menu.is_none_or(|c| c.open_menu().is_none())
    }

    /// An application shortcut, or `None` when the key is not one (or is the command
    /// line's): the caller then routes it to [`App::key`].
    pub fn shortcut(&mut self, key: &str, mods: u32) -> Option<Changed> {
        if !self.shortcuts_on() {
            return None;
        }
        // Ctrl+M: maximize or restore the active viewport (a view change; it may run
        // during a command).
        if key == "M" && mods == narwhal_ui_core::keymap_policy::MOD_CTRL {
            return Some(self.toggle_maximize());
        }
        // Ctrl+A on an empty, idle command line selects every object (the SelAll
        // shortcut); with text on the line it stays the line's select-all-text.
        if key == "A"
            && mods == narwhal_ui_core::keymap_policy::MOD_CTRL
            && self.hud.cmd.text().is_empty()
            && self.busy().is_none()
        {
            let mut c = self.run_name("SelAll");
            self.sync();
            c.redraw = true;
            c.upload = true;
            return Some(c);
        }
        // Home / End: UndoView / RedoView on an idle, empty command line (with text on
        // the line they move its caret).
        if (key == "HOME" || key == "END")
            && mods == 0
            && self.hud.cmd.text().is_empty()
            && self.busy().is_none()
        {
            let mut c = self.run_name(if key == "HOME" {
                "UndoView"
            } else {
                "RedoView"
            });
            self.sync();
            c.redraw = true;
            return Some(c);
        }
        let command = if key == "F9" && mods == 0 {
            "Snap"
        } else {
            shortcut_command(key, mods).or_else(|| native_shortcut(key, mods))?
        };
        self.run_shortcut(command)
    }

    /// Runs a shortcut's command line; `None`: the command line has the key.
    pub(super) fn run_shortcut(&mut self, command: &str) -> Option<Changed> {
        if matches!(
            command,
            "Ortho" | "Snap" | "Planar" | "Gumball" | "DisableOsnap"
        ) {
            // MEASURED today: F8 runs Ortho, whose help line shows first; F9 runs the
            // Snap command the same way (commands.SnapCmd, a Command with a description).
            if command == "Ortho" || command == "Snap" {
                if let Some(help) = crate::help_lines::help_line(command) {
                    self.hud.cmd.message(help);
                }
            }
            let c = self.mode_command(command)?;
            self.sync();
            return Some(c);
        }
        // MEASURED today (mouse_qa selection/delete_key 06-07): a clicked Gumball handle's
        // waiting "Distance" value does not hold Delete back -- on an empty line, Delete
        // drops that value prompt and deletes the selection.
        if command == "Delete" && self.hud.cmd.text().is_empty() && !self.scene.selected.is_empty()
        {
            let typed = self.gum_typed.take();
            if typed.is_some() && self.busy().is_some() {
                self.gum_typed = typed;
            }
        }
        let idle_line = self.hud.cmd.text().is_empty() && self.busy().is_none();
        if let Some(c) = self.clipboard_shortcut(command, idle_line) {
            return Some(c);
        }
        if LINE_OWNED.contains(&command) {
            return None;
        }
        // MEASURED today (QA run6 lifecycle/empty_doc 06): with nothing selected the key
        // still starts Delete, which asks for objects. Text on the line owns the key.
        if command == "Delete" && !self.hud.cmd.text().is_empty() {
            return None;
        }
        if self.picture_wait {
            // OURS: a file dialog is open; nothing starts behind it.
            self.hud.cmd.message(format!(
                "{command}: finish or cancel a prompt (picture_wait) first (Esc)"
            ));
            self.sync();
            return Some(redraw());
        }
        // MEASURED today (narwhal3d/ui.py NARWHAL_OT_run_command -> AppState.start_command
        // -> command_core Machine::start, which Creates over the active command with no
        // log and no on_cancel; QA run8 keys/during_command 04-05): a shortcut starts its
        // command in place of a running one, silently.
        let mut guard = 0;
        while self.busy().is_some() && guard < 4 {
            self.hud.cmd.muted = true;
            self.key(Key::Esc, 0, "");
            self.hud.cmd.muted = false;
            guard += 1;
        }
        // Today's app echoes no "> name" for a shortcut; the command's help line shows.
        let mut c = self.run_name(command);
        // MEASURED today (command_core REPEAT carries the command NAME; QA run8
        // keys/during_command 06): Space after "SetDisplayMode Wireframe" repeats
        // SetDisplayMode, which asks for its mode.
        if let Some((name, _)) = command.split_once(' ') {
            if self.hud.cmd.last_command().is_some_and(|l| l == command) {
                self.hud.cmd.set_last(name);
            }
        }
        if c.geometry {
            self.scene.rebuild();
            c.upload = true;
        }
        self.sync();
        c.redraw = true;
        Some(c)
    }

    /// A dialog or a dock text field (Bug Report text, AI field, Library search) has
    /// the keyboard focus, so typing and shortcuts are that field's.
    /// NARWHAL_LOG_KEYS: where a key would go first, and the state that gates Delete.
    pub fn key_focus_name(&self) -> String {
        let target = if self.hud.dialog.is_some() {
            "dialog"
        } else if self.text_field_focused() {
            "dock text field"
        } else if !self.hud.cmd.preedit().is_empty() {
            "ime preedit"
        } else if self.popup_open() {
            "popup"
        } else if self
            .hud
            .chrome
            .as_ref()
            .is_some_and(|c| c.open_menu().is_some())
        {
            "menu"
        } else {
            "command line"
        };
        format!(
            "{target} line={:?} busy={:?} selected={}",
            self.hud.cmd.text(),
            self.busy(),
            self.scene.selected.len()
        )
    }

    pub fn text_field_focused(&self) -> bool {
        use narwhal_host_chrome::DockTab;
        let st = &self.hud.chrome_state;
        self.hud.dialog.is_some()
            || (st.dock_tab == DockTab::BugReport && st.report.focused)
            || (st.dock_tab == DockTab::AiAssistant && st.ai.focus.is_some())
            || (st.dock_tab == DockTab::Library
                && (st.library.search_focused
                    || st.library.form.as_ref().is_some_and(|f| f.focused)))
            || (st.dock_tab == DockTab::Layers
                && (st.layer_search_focused || st.layer_edit.is_some()))
            // MitCad's sketch value editor owns the keyboard too.
            || st.sketch_value.is_some()
    }

    /// The window rectangle an input method should place its composition and candidate
    /// window at (I-F10): the command line's caret. `None` while a panel or dialog text
    /// field owns the keyboard (its caret is not reported yet) or before a frame.
    pub fn ime_cursor_area(&self) -> Option<[f64; 4]> {
        if self.text_field_focused() {
            return None;
        }
        self.hud.ime_caret
    }

    /// A right or middle press. The chrome (menus, toolbars, the dock) takes it first;
    /// otherwise the viewport under it becomes active (navigating a viewport activates
    /// it) and the caller starts its drag-or-click tracking. `Some`: the chrome took it.
    /// [`Self::nav_press`] for the event loop: `Err` when the chrome consumed the press,
    /// else `Ok` with a redraw when the press activated another pane.
    pub fn nav_press_changed(
        &mut self,
        x: f64,
        y: f64,
        button: narwhal_host_chrome::PointerButton,
    ) -> Result<Changed, Changed> {
        let before = self.scene.active;
        if let Some(c) = self.nav_press(x, y, button) {
            return Err(c);
        }
        let moved = self.scene.active != before;
        if moved {
            // The title chips and the status readouts follow the active pane.
            self.sync();
        }
        Ok(Changed {
            redraw: moved,
            upload: moved,
            ..Default::default()
        })
    }

    pub fn nav_press(
        &mut self,
        x: f64,
        y: f64,
        button: narwhal_host_chrome::PointerButton,
    ) -> Option<Changed> {
        // A navigation drag starts: the change before it is one UndoView entry.
        self.settle_views();
        let input = narwhal_host_chrome::Input::PointerDown { x, y, button };
        if let Some(c) = self.chrome_input(input) {
            return Some(c);
        }
        if self.hud.view_tab_at(x, y).is_none() {
            self.activate_at(x, y);
        }
        self.nav_refused = None;
        None
    }

    /// A stationary right click in a viewport: Enter -- accepts the running command's
    /// step, or repeats the last command when idle. On a viewport title it opens the
    /// title menu instead (MEASURED, see `viewmenu`).
    pub fn right_click(&mut self) -> Changed {
        // An exact effect computing on its worker: the right click (Enter) waits for it.
        if let Some(job) = self.exact_job.as_mut() {
            job.held.push(super::boolean_bg::Held::RightClick);
            return Changed::default();
        }
        if let Some(c) = self.status_gumball_menu() {
            return c;
        }
        if let Some((x, y)) = self.cursor {
            // MEASURED today's `claim_shell_band_right_click`: a right click on the
            // command line or on the status bar outside a pane is claimed and does
            // nothing (edge hunt mouse #3: native repeated the last command).
            if self.hud.chrome.is_some() {
                let r = narwhal_host_chrome::Chrome::regions_state(
                    self.width,
                    self.height,
                    &self.hud.chrome_state,
                );
                let ly = self.height as f64 - y;
                let inside = |q: [f64; 4]| x >= q[0] && x < q[2] && ly >= q[1] && ly < q[3];
                if inside(r.console) || inside(r.status) {
                    return Changed::default();
                }
            }
            if let Some(c) = self.title_menu(x, y) {
                return c;
            }
        }
        self.key(Key::Ret, 0, "")
    }

    /// MEASURED (help: user interface, main window, "Gumball pane"): "Right-click the
    /// pane to show the Gumball menu."
    pub(super) fn status_gumball_menu(&mut self) -> Option<Changed> {
        let (x, y) = self.cursor?;
        let pane = self.hud.status_pane_at(x, y, self.width, self.height)?;
        if pane != "gumball" {
            // MEASURED ui.py `_statusbar_button_context_menu`: every other clickable pane
            // shows a disabled "<Label> menu: not implemented yet" row.
            let d = narwhal_ui_core::statusbar::decide_context_menu(&pane);
            let label = d["label"].as_str()?.to_string();
            // Upward from the pane like the Units/Tolerance menus (DERIVED: today's
            // Blender menus are clipped inside the window, so none opens below the bar).
            // MEASURED today (run9-fix status_rclick 05): the title is the pane's shown text
            // ("Default" on the Layer pane), Blender's button-menu title.
            let shown = self
                .hud
                .cells()
                .iter()
                .find(|c| c["id"].as_str() == Some(pane.as_str()))
                .and_then(|c| c["text"].as_str().map(str::to_string));
            let (rows, actions) = status_pane_menu_rows(shown.as_deref().unwrap_or(&pane), &label);
            let at = self
                .hud
                .status_popup_at(x, &rows, self.width, self.height, None);
            self.hud.choose_popup = Some((at, rows));
            self.hud.choose_menu = None;
            self.popup_actions = Some(actions);
            self.sync();
            return Some(redraw());
        }
        self.gumball_menu([x, y]);
        if let Some((_, rows)) = self.hud.choose_popup.as_mut() {
            let rows = rows.clone();
            let at = self
                .hud
                .status_popup_at(x, &rows, self.width, self.height, None);
            self.hud.choose_popup = Some((at, rows));
            self.hud.choose_menu = None;
        }
        self.sync();
        Some(redraw())
    }

    /// Text an input method is composing: drawn at the command line's caret until it is
    /// committed or cleared.
    pub fn preedit(&mut self, text: &str) -> Changed {
        // An open popup owns the keyboard: no composition shows behind it.
        if self.popup_open() {
            return Changed::default();
        }
        self.hud.cmd.set_preedit(text);
        redraw()
    }

    /// Text an input method committed (composed characters): typed into the command line.
    pub fn commit_text(&mut self, text: &str) -> Changed {
        self.hud.cmd.set_preedit("");
        // An open popup owns the keyboard (popup_keys): committed text, like typed
        // text, never reaches the command line behind it.
        if self.popup_open() {
            return Changed::default();
        }
        if self.text_field_focused() {
            // The focused field takes the composed characters one by one.
            let mut c = redraw();
            let mut buf = [0u8; 4];
            for ch in text.chars() {
                let k = self.key(Key::Other, 0, ch.encode_utf8(&mut buf));
                c.redraw |= k.redraw;
                c.upload |= k.upload;
                c.geometry |= k.geometry;
            }
            return c;
        }
        self.hud.cmd.paste(text);
        self.sync();
        redraw()
    }

    /// The window lost focus: releases and modifier changes will not arrive, so a held
    /// drag (Gumball, selection rectangle) is abandoned -- nothing is applied -- and the
    /// modifiers read as up.
    pub fn focus_lost(&mut self) -> Changed {
        self.press = None;
        self.divider = None;
        self.hud.cmd.set_preedit("");
        self.hud.sel_rect = None;
        self.gum = None;
        self.gum_alt = None;
        self.grip_drag = None;
        if self.gum_follow.is_some() {
            let _ = self.gumball_follow_cancel();
        }
        self.close_popups();
        // The pointer is no longer ours: forget it, or the next sync rebuilds the
        // command ghost at a stale position (I-F11).
        self.cursor = None;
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
    use super::super::tests::{app, four_views, last, typed};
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
        assert_eq!(
            a.scene.views[a.scene.active].mode,
            crate::render::Mode::Wireframe
        );
        // MEASURED today (edge/keys fkeys_display): "<pane>: <mode>" after the help line.
        let pane = a.scene.views[a.scene.active].name.clone();
        assert_eq!(last(&a), format!("{pane}: Wireframe"));
        a.shortcut("R", MOD_CTRL | MOD_ALT).expect("a shortcut");
        assert_eq!(
            a.scene.views[a.scene.active].mode,
            crate::render::Mode::Rendered
        );
        assert_eq!(last(&a), format!("{pane}: Rendered"));
        // Ctrl+Q with nothing unsaved: exits.
        assert!(a.shortcut("Q", MOD_CTRL).is_some());
        assert!(a.exit_approved());
        // The command line's own keys are not taken.
        assert!(a.shortcut("Z", MOD_CTRL).is_none());
        assert!(a.shortcut("S", 0).is_none());
        // MEASURED today (edge/keys clipboard 07/08): Ctrl+C / Ctrl+X with nothing
        // selected on an idle line print the help line and nothing else.
        assert!(a.scene.selected.is_empty());
        assert!(a.shortcut("C", MOD_CTRL).is_some());
        assert_eq!(
            last(&a),
            "CopyToClipboard: Copy selected document objects to the clipboard."
        );
        assert!(a.shortcut("X", MOD_CTRL).is_some());
        assert_eq!(
            last(&a),
            "Cut: Copy selected document objects to the clipboard, then delete them."
        );
        // With text on the line the keys stay the line's.
        a.hud.cmd.paste("Li");
        assert!(a.shortcut("C", MOD_CTRL).is_none());
        assert!(a.shortcut("X", MOD_CTRL).is_none());
    }

    #[test]
    fn delete_is_the_documents_only_on_an_empty_idle_line() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        // MEASURED today (QA run6 lifecycle/empty_doc 06-07): with nothing selected the
        // key starts Delete, which asks for objects; Esc cancels it.
        assert!(
            a.shortcut("DEL", 0).is_some(),
            "nothing selected starts Delete"
        );
        assert_eq!(
            a.hud.cmd.transcript().last().map(String::as_str),
            Some("Delete: Delete selected objects.")
        );
        assert!(a.busy().is_some(), "Delete waits for objects");
        a.key(Key::Esc, 0, "");
        assert_eq!(last(&a), "Delete cancelled");
        assert_eq!(a.scene.doc.objects.len(), 1);
        a.scene.selected = vec![0];
        typed(&mut a, "ab");
        assert!(a.shortcut("DEL", 0).is_none(), "text: the line deletes");
        a.hud.cmd.clear(); // idle Esc keeps typed text, like today
        a.scene.selected = vec![0];
        assert!(a.shortcut("DEL", 0).is_some());
        assert!(
            a.scene.doc.objects.is_empty(),
            "{:?}",
            a.hud.cmd.transcript()
        );
    }

    /// MEASURED today (mouse_qa selection/delete_key 06-07): a click on a selected box's
    /// Gumball arrow waits for a typed Distance, and Delete -- routed as the window does,
    /// shortcut first, then the command line -- still deletes the box as one Undo step.
    #[cfg(feature = "exact")]
    #[test]
    fn delete_key_deletes_after_a_click_on_a_gumball_arrow() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Box\n0,0,0\n4\n4\n4\n");
        a.scene.selected = vec![0];
        a.sync();
        let cam = a.scene.views[0].camera;
        let w = a.gumball_widget(0).unwrap();
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == narwhal_host_gumball::KIND_MOVE && h.axis == 0)
            .unwrap();
        let line = &h.hot[0];
        let (x, y) = crate::snap::project(&cam, line[line.len() / 2]).unwrap();
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert!(a.gum_typed.is_some(), "{:?}", a.hud.cmd.transcript());
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        // main.rs KeyboardInput: the application shortcut first, else the command line.
        if a.shortcut("DEL", 0).is_none() {
            a.key(Key::Del, 0, "");
        }
        assert!(
            a.scene.doc.objects.is_empty(),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(a.gum_typed.is_none(), "the Distance prompt is dropped");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1
        );
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l == "Deleted 1 object(s)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    #[test]
    fn a_shortcut_replaces_a_running_command_silently() {
        // MEASURED today: run_command -> controller START creates over the active command.
        let mut a = app();
        typed(&mut a, "Line\n");
        assert!(a.shortcut("N", MOD_CTRL).is_some());
        let t = a.hud.cmd.transcript();
        assert!(
            !t.iter()
                .any(|l| l.contains("cancelled") || l.contains("finish or cancel")),
            "{t:?}"
        );
        assert!(!a.prompt().starts_with("Start of line"), "{}", a.prompt());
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

    /// Edge hunt (lifecycle/cancel_midway/07): a right click at Circle's radius prompt is
    /// Enter, which accepts the shown default radius (MEASURED today: "Created Circle1
    /// (r=1)"), never cancels.
    #[test]
    fn right_click_at_a_default_prompt_accepts_it() {
        let mut a = app();
        typed(&mut a, "Circle\n0,8,0\n");
        assert!(a.prompt().starts_with("Radius"), "{}", a.prompt());
        a.right_click();
        assert_eq!(
            last(&a),
            "Created Circle1 (r=1)",
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.prompt(), "Command:");
        // The default is the radius last used (typed 2.5), shown and taken by Enter.
        typed(&mut a, "Circle\n0,0,0\n2.5\nCircle\n5,0,0\n");
        assert!(a.prompt().starts_with("Radius <2.500>"), "{}", a.prompt());
        a.right_click();
        assert_eq!(last(&a), "Created Circle3 (r=2.5)");
        // 2Point leaves it alone; the Diameter size mode shows no default.
        typed(
            &mut a,
            "Circle\n2Point\n0,0,0\n9,0,0\nCircle\n0,0,0\nDiameter\n",
        );
        assert!(
            a.prompt().starts_with("Diameter (") && !a.prompt().contains('<'),
            "{}",
            a.prompt()
        );
        typed(&mut a, "Radius\n");
        assert!(a.prompt().starts_with("Radius <2.500>"), "{}", a.prompt());
    }

    /// QA run8 lifecycle/cancel_midway 07: MEASURED today, a Circle created by a right
    /// click at its radius prompt leaves the earlier selection (the box, with its Gumball)
    /// selected.
    #[test]
    fn creating_a_circle_keeps_the_earlier_selection() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n2,2,0\n2\n");
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "Circle\n0,8,0\n");
        a.right_click();
        assert_eq!(last(&a), "Created Circle1 (r=1)");
        assert_eq!(a.scene.selected, vec![0], "{:?}", a.hud.cmd.transcript());
        typed(&mut a, "Circle\n0,12,0\n3\n");
        assert_eq!(a.scene.selected, vec![0]);
    }

    /// QA run8 mouse/buttons_nav 01-02, MEASURED today: Lines shows "Start of line" on the
    /// prompt line only (no history line) and Esc logs "Lines cancelled".
    #[test]
    fn lines_prompt_stays_off_the_history_and_cancels_by_name() {
        let mut a = app();
        typed(&mut a, "Lines\n");
        assert!(a.prompt().starts_with("Start of line"), "{}", a.prompt());
        let t = a.hud.cmd.transcript();
        assert!(!t.iter().any(|l| l.starts_with("Start of line")), "{t:?}");
        a.key(Key::Esc, 0, "");
        assert_eq!(last(&a), "Lines cancelled");
    }

    #[test]
    fn a_focused_text_field_takes_shortcuts_and_ime_text() {
        use narwhal_host_chrome::DockTab;
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        a.scene.selected = vec![0];
        a.hud.chrome_state.dock_tab = DockTab::BugReport;
        a.hud.chrome_state.report.focused = true;
        // Delete and Ctrl+S belong to the report text, not the document.
        assert!(a.shortcut("DEL", 0).is_none());
        assert!(a.shortcut("S", MOD_CTRL).is_none());
        assert_eq!(a.scene.doc.objects.len(), 1);
        // Composed text goes into the focused report, not the command line.
        a.commit_text("日本");
        assert_eq!(a.hud.chrome_state.report.text, "日本");
        assert_eq!(a.hud.cmd.text(), "");
        // Unfocused, Delete is the document's again.
        a.hud.chrome_state.report.focused = false;
        assert!(a.shortcut("DEL", 0).is_some());
        assert!(a.scene.doc.objects.is_empty());
    }

    /// Edge hunt (keys/fkeys_display/05, 06): F8 prints Ortho's help line and "Ortho is
    /// on." / "Ortho is off." (MEASURED commands.OrthoCmd), as typed Ortho does.
    #[test]
    fn f8_says_what_todays_ortho_says() {
        let mut a = app();
        let help = "Ortho: Toggle ortho: restrict picks to multiples of the ortho angle.";
        let tail = |a: &App| a.hud.cmd.transcript()[a.hud.cmd.transcript().len() - 2..].to_vec();
        a.shortcut("F8", 0).expect("F8");
        assert_eq!(tail(&a), [help, "Ortho is on."]);
        a.shortcut("F8", 0).expect("F8");
        assert_eq!(tail(&a), [help, "Ortho is off."]);
        typed(&mut a, "Ortho\n");
        assert_eq!(tail(&a), [help, "Ortho is on."]);
    }

    /// Edge hunt (keys/leak_keys/16, 18): while Ctrl+N asks "Save changes?" and after
    /// Esc cancels it, the selection and its Gumball stay (MEASURED today).
    #[test]
    fn the_unsaved_question_keeps_the_selection_and_gumball() {
        let (mut a, _) = chrome_app();
        typed(&mut a, "Box\n0,0,0\n2,2,0\n2\nSelAll\n");
        assert_eq!(a.scene.selected, vec![0]);
        assert!(!a.hud.marks.gumball.is_empty());
        a.shortcut("N", MOD_CTRL).expect("Ctrl+N");
        assert!(a.hud.dialog.is_some(), "{}", last(&a));
        assert_eq!(a.scene.selected, vec![0], "while asking");
        assert!(!a.hud.marks.gumball.is_empty(), "Gumball while asking");
        a.key(Key::Esc, 0, "");
        assert!(a.hud.dialog.is_none());
        assert_eq!(last(&a), "New cancelled");
        assert_eq!(a.scene.selected, vec![0], "after Esc");
        assert!(!a.hud.marks.gumball.is_empty(), "Gumball after Esc");
    }

    /// QA run6 keys/leak_keys 15-18: Ctrl+P, Esc, Esc, then Ctrl+N and Esc -- the box
    /// stays selected throughout (MEASURED today: selected at 16 and 18).
    #[test]
    fn print_then_new_keeps_the_selection() {
        let (mut a, _) = chrome_app();
        typed(&mut a, "Box\n0,0,0\n2,2,0\n2\nSelAll\n");
        assert_eq!(a.scene.selected, vec![0]);
        a.shortcut("P", MOD_CTRL).expect("Ctrl+P");
        assert!(a.hud.dialog.is_some(), "Print dialog: {}", last(&a));
        assert_eq!(a.scene.selected, vec![0], "while Print is open");
        a.key(Key::Esc, 0, "");
        assert!(a.hud.dialog.is_none());
        assert_eq!(a.scene.selected, vec![0], "after the Esc that closes Print");
        a.key(Key::Esc, 0, "");
        let after_second = a.scene.selected.clone();
        a.shortcut("N", MOD_CTRL).expect("Ctrl+N");
        assert_eq!(a.scene.selected, after_second, "while asking");
        a.key(Key::Esc, 0, "");
        assert_eq!(a.scene.selected, after_second, "after Esc");
        assert_eq!(
            after_second,
            vec![0],
            "second Esc: {:?}",
            a.hud.cmd.transcript()
        );
    }

    /// MEASURED today (QA run6 keys/cmdline_editing 15): a typed command name in any
    /// case echoes the command's own name ("> Line" for "LINE").
    #[test]
    fn a_typed_name_echoes_the_commands_own_spelling() {
        let mut a = app();
        typed(&mut a, "LINE\n");
        assert!(
            a.hud.cmd.transcript().iter().any(|l| l == "> Line"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(!a.hud.cmd.transcript().iter().any(|l| l == "> LINE"));
    }

    /// MEASURED today (QA run6 lifecycle/selection_persist 06-07): Copy with nothing
    /// selected takes typed names; Enter on names that name nothing refuses them by
    /// name and keeps asking for objects, so a typed SelAll is the next name.
    #[test]
    fn unknown_typed_names_are_refused_and_the_set_step_stays() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n2,2,0\n2\n");
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "Copy\n0,0,0\n0,-6,0\n\n");
        assert_eq!(last(&a), "Copy: no objects named '0,0,0', '0,-6,0'");
        assert_eq!(a.runner.active_name(), Some("Copy"));
        assert_eq!(
            a.runner.step_kind(),
            Some(narwhal_command_core::protocol::StepKind::ObjectsMulti)
        );
        typed(&mut a, "SelAll\n");
        assert_eq!(last(&a), "SelAll added (1 so far) -- press Enter when done");
    }

    /// A chrome app and the window point at the middle of `t`'s box.
    fn chrome_app() -> (
        App,
        impl Fn(&mut App, narwhal_host_chrome::Target) -> (f64, f64),
    ) {
        use crate::document::Document;
        use crate::render::Mode;
        use crate::Scene;
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        let at = move |a: &mut App, t: narwhal_host_chrome::Target| {
            a.hud
                .encode(w, h, &mut |s: &str, px: f64| s.len() as f64 * px * 0.5)
                .unwrap();
            let q = a.hud.chrome.as_ref().unwrap().frame().rect_of(&t);
            let q = q.unwrap_or_else(|| panic!("{t:?} drawn"));
            ((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0)
        };
        (a, at)
    }

    /// The docked panel's left edge drags its width, as the dock area's edge does in
    /// today's app: the viewports give or take exactly that width, the resize shape shows
    /// over the edge, and neither side goes below Chrome::DOCK_MIN_W.
    #[test]
    fn the_docked_panel_width_drags_by_its_left_edge() {
        use super::PointerShape;
        use narwhal_host_chrome::{metrics::RIGHT_PANEL_W, Chrome, Target};
        let (mut a, at) = chrome_app();
        let vw = a.scene.area[2];
        let (x, y) = at(&mut a, Target::DockEdge);
        assert_eq!(a.pointer_shape(x, y), PointerShape::ResizeColumns);
        a.press_with(x, y, false, false);
        a.cursor(x - 50.0, y);
        assert_eq!(
            a.pointer_shape(x - 50.0, y + 200.0),
            PointerShape::ResizeColumns
        );
        a.release(x - 50.0, y);
        assert!(
            (a.hud.chrome_state.dock_width - (RIGHT_PANEL_W + 50.0)).abs() < 1e-9,
            "{}",
            a.hud.chrome_state.dock_width
        );
        assert!(
            (a.scene.area[2] - (vw - 50.0)).abs() < 1e-6,
            "viewports gave the width"
        );
        // Narrower than the smallest panel: held at it.
        let (x, y) = at(&mut a, Target::DockEdge);
        a.press_with(x, y, false, false);
        a.cursor(x + 5000.0, y);
        a.release(x + 5000.0, y);
        assert_eq!(a.hud.chrome_state.dock_width, Chrome::DOCK_MIN_W);
        // Wider than leaves the viewports their smallest width: held there.
        let (x, y) = at(&mut a, Target::DockEdge);
        a.press_with(x, y, false, false);
        a.cursor(-5000.0, y);
        a.release(-5000.0, y);
        assert!(
            // The panes stand PANE_GAP / PANE_GAP_RIGHT inside the viewport region.
            (a.scene.area[2]
                - (Chrome::DOCK_MIN_W
                    - crate::viewchrome::PANE_GAP
                    - crate::viewchrome::PANE_GAP_RIGHT))
                .abs()
                < 1.0,
            "{}",
            a.scene.area[2]
        );
        // A press beside the edge is not a drag.
        let (x, y) = at(&mut a, Target::DockEdge);
        let w = a.hud.chrome_state.dock_width;
        a.press_with(x - 40.0, y, false, false);
        a.cursor(x - 80.0, y);
        a.release(x - 80.0, y);
        assert_eq!(a.hud.chrome_state.dock_width, w);
    }

    /// #1135: a middle (or right) press over the dock goes to the chrome, never to the
    /// viewport's navigation or the middle-button popup.
    #[test]
    fn middle_and_right_presses_over_the_dock_go_to_the_chrome() {
        use narwhal_host_chrome::{DockTab, PointerButton, Target};
        let (mut a, at) = chrome_app();
        let (x, y) = at(&mut a, Target::DockTab(DockTab::Display));
        for b in [PointerButton::Middle, PointerButton::Right] {
            assert!(a.nav_press(x, y, b).is_some(), "{b:?} over the dock");
            assert_eq!(
                a.hud.chrome_state.dock_tab,
                DockTab::Layers,
                "not a left click"
            );
        }
        // Over a viewport the press is the viewport's.
        let v = a.scene.area;
        let (cx, cy) = (v[0] + v[2] / 2.0, v[1] + v[3] / 2.0);
        assert!(a.nav_press(cx, cy, PointerButton::Middle).is_none());
    }

    /// #1134: the dock closes to its tab rail (the viewports take the panel's width)
    /// and a tab reopens it on that panel.
    #[test]
    fn the_dock_closes_and_a_tab_reopens_it() {
        use narwhal_host_chrome::{DockTab, Target};
        let (mut a, at) = chrome_app();
        let open_w = a.scene.area[2];
        let (x, y) = at(&mut a, Target::DockClose);
        a.click(x, y);
        assert!(!a.hud.chrome_state.dock_open);
        assert_eq!(
            a.scene.area[2],
            open_w + 208.0,
            "viewports take the panel width"
        );
        let (x, y) = at(&mut a, Target::DockTab(DockTab::Display));
        a.click(x, y);
        assert!(a.hud.chrome_state.dock_open);
        assert_eq!(a.hud.chrome_state.dock_tab, DockTab::Display);
        assert_eq!(a.scene.area[2], open_w);
    }

    /// #1134: the floating panel resizes by its bottom-right grip (never below its
    /// smallest size), and the new size is written to the preferences file on release
    /// and restored on the next session.
    #[test]
    fn the_floating_panel_resizes_and_its_size_is_restored() {
        use narwhal_host_chrome::Target;
        let (mut a, at) = chrome_app();
        let dir = std::env::temp_dir().join(format!("nh-float-size-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("preferences.json");
        a.load_prefs(file.clone());
        let (x, y) = at(&mut a, Target::DockUndock);
        a.click(x, y);
        let f = a.hud.chrome_state.dock_float.expect("floating");
        let (x, y) = at(&mut a, Target::FloatResize);
        a.press_with(x, y, false, false);
        a.cursor(x + 60.0, y + 40.0);
        a.release(x + 60.0, y + 40.0);
        let g = a.hud.chrome_state.dock_float.unwrap();
        assert_eq!(
            (g[0], g[1]),
            (f[0], f[1]),
            "the corner moves, not the panel"
        );
        assert_eq!((g[2], g[3]), (f[2] + 60.0, f[3] + 40.0), "resized");
        // Written on release, without another change.
        a.wait_for_prefs_writer();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved["right_dock_float"][2], g[2], "{saved}");
        assert_eq!(saved["right_dock_float"][3], g[3], "{saved}");
        // Never smaller than its smallest size.
        let (x, y) = at(&mut a, Target::FloatResize);
        a.press_with(x, y, false, false);
        a.cursor(x - 2000.0, y - 2000.0);
        a.release(x - 2000.0, y - 2000.0);
        let m = a.hud.chrome_state.dock_float.unwrap();
        assert_eq!([m[2], m[3]], narwhal_host_chrome::Chrome::FLOAT_MIN);
        // The next session restores the size.
        let (mut b, _) = chrome_app();
        b.load_prefs(file);
        assert_eq!(b.hud.chrome_state.dock_float, Some(m), "restored");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #1134: the panel undocks into a floating panel over the viewports (they take
    /// the docked width), works there, moves by its title bar, docks back, and its
    /// floating place is restored on restart.
    #[test]
    fn the_panel_undocks_floats_moves_redocks_and_is_restored() {
        use narwhal_host_chrome::{DockTab, Target};
        let (mut a, at) = chrome_app();
        let open_w = a.scene.area[2];
        let (x, y) = at(&mut a, Target::DockUndock);
        a.click(x, y);
        let f = a.hud.chrome_state.dock_float.expect("floating");
        assert!(a.hud.chrome_state.dock_open);
        assert_eq!(a.scene.area[2], open_w + 208.0, "viewports take the width");
        // The panel works while floating: a tab shows it there, its controls answer.
        let (x, y) = at(&mut a, Target::DockTab(DockTab::Display));
        a.click(x, y);
        assert_eq!(a.hud.chrome_state.dock_tab, DockTab::Display);
        assert!(a.hud.chrome_state.dock_float.is_some(), "still floating");
        let (x, y) = at(&mut a, Target::DisplayScope(true));
        assert!(x < a.scene.area[0] + a.scene.area[2], "over the viewports");
        a.click(x, y);
        assert!(a.hud.chrome_state.display.all, "the floating panel's click");
        // Drag by the title bar.
        let (x, y) = at(&mut a, Target::FloatTitle);
        a.press_with(x, y, false, false);
        a.cursor(x - 100.0, y + 50.0);
        a.release(x - 100.0, y + 50.0);
        let g = a.hud.chrome_state.dock_float.unwrap();
        assert_eq!((g[0], g[1]), (f[0] - 100.0, f[1] + 50.0), "moved");
        // Restart: floating, at the moved place.
        let dir = std::env::temp_dir().join(format!("nh-float-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("preferences.json");
        a.prefs_path = Some(file.clone());
        a.save_prefs().unwrap();
        let (mut b, at_b) = chrome_app();
        b.load_prefs(file.clone());
        assert_eq!(b.hud.chrome_state.dock_float, Some(g), "restored");
        assert_eq!(b.hud.chrome_state.dock_tab, DockTab::Display);
        assert_eq!(b.scene.area[2], open_w + 208.0, "restored floating");
        // Dock back: the viewports give the width back, and that is restored too.
        let (x, y) = at_b(&mut b, Target::FloatRedock);
        b.click(x, y);
        assert!(b.hud.chrome_state.dock_float.is_none());
        assert_eq!(b.scene.area[2], open_w);
        b.save_prefs().unwrap();
        let (mut c, _) = chrome_app();
        c.load_prefs(file);
        assert!(c.hud.chrome_state.dock_float.is_none(), "docked restored");
        let _ = std::fs::remove_dir_all(&dir);
        // Floating over a viewport divider, a press on the panel is the panel's: it
        // never starts a divider drag.
        assert!(!c.scene.maximized);
        let (x, y) = at(&mut c, Target::DockUndock);
        c.click(x, y);
        let (x0, y0, w, h) = (
            c.scene.area[0],
            c.scene.area[1],
            c.scene.area[2],
            c.scene.area[3],
        );
        let mid = (x0 + w / 2.0, y0 + h / 2.0);
        assert!(
            c.divider_at(mid.0, mid.1).is_some(),
            "the dividers cross here"
        );
        c.hud.chrome_state.dock_float = Some([mid.0 - 100.0, mid.1 - 200.0, 200.0, 300.0]);
        c.press_with(mid.0, mid.1, false, false);
        assert!(c.divider.is_none(), "the panel takes the press");
        c.release(mid.0, mid.1);
    }

    /// Integration hazard (A IME): committed or composing IME text never reaches the
    /// command line behind an open popup; after Esc closes it, the next command runs.
    #[test]
    fn ime_text_never_passes_an_open_popup() {
        let mut a = app();
        typed(&mut a, "Osnap\n");
        assert!(a.popup_open());
        a.preedit("にほ");
        a.commit_text("日本");
        assert_eq!(a.hud.cmd.text(), "");
        a.key(Key::Esc, 0, "");
        assert!(!a.popup_open());
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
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

    /// #1135: no shortcut fires while a text field edits or an IME composes -- Ctrl+M
    /// included -- and Delete never removes the selection mid-composition.
    #[test]
    fn shortcuts_never_fire_while_text_is_being_edited_or_composed() {
        use narwhal_host_chrome::DockTab;
        let mut a = four_views();
        assert!(!a.scene.maximized);
        a.hud.chrome_state.dock_tab = DockTab::Library;
        a.hud.chrome_state.library.search_focused = true;
        assert!(a.shortcut("M", MOD_CTRL).is_none());
        assert!(
            !a.scene.maximized,
            "Ctrl+M maximized behind a focused search field"
        );
        a.hud.chrome_state.library.search_focused = false;
        assert!(a.shortcut("M", MOD_CTRL).is_some());
        assert!(a.scene.maximized);
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        a.scene.selected = vec![0];
        a.preedit("\u{3042}");
        assert!(
            a.shortcut("DEL", 0).is_none(),
            "Delete during IME composition"
        );
        assert!(a.shortcut("M", MOD_CTRL).is_none());
        assert_eq!(a.scene.doc.objects.len(), 1);
        a.commit_text("\u{3042}");
        assert_eq!(a.hud.cmd.text(), "\u{3042}");
    }
}

/// OURS: how near (logical pixels, either side of a divider's centre line) a press
/// must be to drag it. The 2 px gap plus 3 px of each neighbouring pane's margin:
/// acquired before the pane gets the press (RT-04: it used to be the gap alone).
pub const DIVIDER_GRAB_PX: f64 = 4.0;
/// OURS: no pane is dragged narrower or shorter than this (logical pixels).
pub const MIN_VIEW_PX: f64 = 48.0;

/// A viewport divider drag: the vertical and/or horizontal line (fractions) it holds
/// -- both at a junction -- and where in the line the press was (pixels), so the line
/// follows the pointer without jumping to it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DividerDrag {
    pub lines: [Option<f64>; 2],
    pub grab: [f64; 2],
    /// The views each line moves (a bit per index, `layout::line_run`).
    pub runs: [u64; 2],
}

/// The pointer shape the window shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerShape {
    Default,
    Crosshair,
    /// Over (or dragging) a vertical divider: left-right.
    ResizeColumns,
    /// A horizontal divider: up-down.
    ResizeRows,
    /// A junction: both.
    ResizeAll,
}

impl App {
    fn logical_scale(&self) -> f64 {
        let s = self.hud.chrome_state.scale;
        if s.is_finite() && s > 0.0 {
            s
        } else {
            1.0
        }
    }

    /// The viewport divider(s) under window pixel `(x, y)` (inside the viewport area,
    /// not maximized), within [`DIVIDER_GRAB_PX`] logical pixels of the line.
    pub(super) fn divider_at(&self, x: f64, y: f64) -> Option<DividerDrag> {
        let s = &self.scene;
        if s.maximized {
            return None;
        }
        let [x0, y0, w, h] = s.area;
        if x < x0 || y < y0 || x > x0 + w || y > y0 + h {
            return None;
        }
        let px = DIVIDER_GRAB_PX * self.logical_scale();
        // Never more than half the smallest pane (tiny windows keep their panes).
        let half = crate::layout::MIN_FRACTION / 2.0;
        let tol = [(px / w).min(half), (px / h).min(half)];
        let lines = crate::layout::dividers_near(&s.rects, (x - x0) / w, (y - y0) / h, tol);
        if lines == [None, None] {
            return None;
        }
        let grab = [
            lines[0].map_or(0.0, |c| x - (x0 + c * w)),
            lines[1].map_or(0.0, |c| y - (y0 + c * h)),
        ];
        let (u, v) = ((x - x0) / w, (y - y0) / h);
        let runs = [
            lines[0].map_or(0, |c| crate::layout::line_run(&s.rects, true, c, v)),
            // OURS: a junction drags the horizontal line along its whole length (which
            // column's run a corner press means is not measured).
            lines[1].map_or(0, |c| match lines[0] {
                Some(_) => u64::MAX,
                None => crate::layout::line_run(&s.rects, false, c, u),
            }),
        ];
        Some(DividerDrag { lines, grab, runs })
    }

    /// Moves the held divider(s) to follow the pointer at `(x, y)`.
    pub(super) fn drag_divider(&mut self, d: DividerDrag, x: f64, y: f64) -> DividerDrag {
        let [x0, y0, w, h] = self.scene.area;
        let min_px = MIN_VIEW_PX * self.logical_scale();
        let mut out = d;
        if let Some(at) = d.lines[0] {
            let to = (x - d.grab[0] - x0) / w;
            out.lines[0] = Some(crate::layout::move_divider_run(
                &mut self.scene.rects,
                true,
                at,
                to,
                min_px / w,
                d.runs[0],
            ));
        }
        if let Some(at) = d.lines[1] {
            let to = (y - d.grab[1] - y0) / h;
            out.lines[1] = Some(crate::layout::move_divider_run(
                &mut self.scene.rects,
                false,
                at,
                to,
                min_px / h,
                d.runs[1],
            ));
        }
        out
    }

    /// The pointer shape at `(x, y)`: a resize shape over (or while dragging) a
    /// divider, the pick crosshair while a point is wanted, else the arrow.
    pub fn pointer_shape(&self, x: f64, y: f64) -> PointerShape {
        let lines = match self.divider {
            Some(d) => Some(d.lines),
            None if self.hud.dialog.is_none()
                && self.hud.choose_popup.is_none()
                && !self.over_float_panel(x, y) =>
            {
                self.divider_at(x, y).map(|d| d.lines)
            }
            None => None,
        };
        if self.dock_resize.is_some() || self.over_dock_edge(x, y) {
            return PointerShape::ResizeColumns;
        }
        match lines {
            Some([Some(_), Some(_)]) => PointerShape::ResizeAll,
            Some([Some(_), None]) => PointerShape::ResizeColumns,
            Some([None, Some(_)]) => PointerShape::ResizeRows,
            _ if self.pick_cursor(x, y) => PointerShape::Crosshair,
            _ => PointerShape::Default,
        }
    }

    /// Over the docked panel's draggable left edge (window pixels, y down).
    pub(super) fn over_dock_edge(&self, x: f64, y: f64) -> bool {
        self.hud.chrome.as_ref().is_some_and(|c| {
            c.frame().hit(x, self.height as f64 - y) == Some(&narwhal_host_chrome::Target::DockEdge)
        })
    }

    pub(super) fn over_float_panel(&self, x: f64, y: f64) -> bool {
        narwhal_host_chrome::Chrome::float_rect(self.width, self.height, &self.hud.chrome_state)
            .is_some_and(|r| {
                let ly = self.height as f64 - y;
                r[0] <= x && x < r[2] && r[1] <= ly && ly < r[3]
            })
    }
}

#[cfg(test)]
mod viewports {
    use super::super::tests::{four_views, typed};

    /// Split, close and a divider drag; the panes (cameras, CPlanes, rectangles) are
    /// saved with the document and come back on Open.
    #[test]
    fn split_close_resize_and_persist() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "SplitViewportVertical\n");
        assert_eq!(a.scene.views.len(), 5);
        assert_eq!(a.scene.active, 4);
        let (l, r) = (a.scene.views[0].camera, a.scene.views[4].camera);
        assert_eq!(l.rotation, r.rotation, "the new pane copies the view");
        assert!((l.x0 + l.width) < r.x0 && (r.x0 - l.x0 - l.width) <= crate::VIEW_GAP + 1e-9);
        // The new pane gets its own construction plane.
        a.scene.views[4].camera.cplane = crate::camera::CPLANE_FRONT;
        // Drag the middle divider right by 40 px.
        let mid = a.scene.views[1].camera.x0 - crate::VIEW_GAP_AFTER;
        let y = a.scene.views[1].camera.y0 + 20.0;
        let w1 = a.scene.views[1].camera.width;
        a.press_with(mid, y, false, false);
        a.cursor(mid + 40.0, y);
        a.release(mid + 40.0, y);
        assert!((a.scene.views[1].camera.width - (w1 - 40.0)).abs() < 1e-6);
        // Save, scramble, reopen: the five panes return as saved.
        let dir = std::env::temp_dir().join(format!("nw-viewports-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("v.3dm");
        let saved = a.scene.layout_json();
        typed(&mut a, &format!("Save {}\n", f.display()));
        assert!(!a.is_dirty(), "view changes do not make the document dirty");
        typed(&mut a, "4View\n");
        assert_eq!(a.scene.views.len(), 4);
        typed(&mut a, &format!("Open {}\n", f.display()));
        assert_eq!(a.scene.views.len(), 5, "{:?}", a.hud.cmd.transcript());
        assert_eq!(a.scene.layout_json(), saved);
        assert_eq!(a.scene.views[4].camera.cplane, crate::camera::CPLANE_FRONT);
        // Close the active pane: its neighbour takes the space; the last cannot close.
        typed(&mut a, "CloseViewport\n");
        assert_eq!(a.scene.views.len(), 4);
        let area: f64 = a
            .scene
            .rects
            .iter()
            .map(|r| (r[2] - r[0]) * (r[3] - r[1]))
            .sum();
        assert!((area - 1.0).abs() < 1e-12);
        for _ in 0..3 {
            typed(&mut a, "CloseViewport\n");
        }
        assert_eq!(a.scene.views.len(), 1);
        typed(&mut a, "CloseViewport\n");
        assert!(super::super::tests::last(&a).contains("last viewport"));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A popup menu row drawn over a divider takes the press (popup first): it runs
    /// that row and starts no resize; with the popup closed the same pixel resizes.
    #[test]
    fn a_popup_row_over_a_divider_wins_the_press() {
        let mut a = four_views();
        let mid = a.scene.views[1].camera.x0 - crate::VIEW_GAP_AFTER;
        let y = a.scene.views[1].camera.y0 + 60.0;
        assert!(
            a.divider_at(mid, y).is_some(),
            "the pixel is on the divider"
        );
        // The context menu opened just left of the divider spans it.
        a.cursor(mid - 30.0, y - 30.0);
        a.context_menu();
        let (_, rows) = a.hud.choose_popup.clone().expect("the context menu");
        let k = rows.iter().position(|r| r.contains("Add items")).unwrap();
        let r = a.hud.choose_layout().unwrap().1[k];
        let ry = r[1] + r[3] / 2.0;
        assert!(r[0] < mid && mid < r[0] + r[2]);
        assert!(
            a.divider_at(mid, ry).is_some(),
            "the row lies over the divider"
        );
        let rects = a.scene.rects.clone();
        a.press_with(mid, ry, false, false);
        assert!(a.divider.is_none(), "no resize started");
        a.cursor(mid + 40.0, ry);
        a.release(mid + 40.0, ry);
        assert_eq!(a.scene.rects, rects, "nothing resized");
        assert!(a.hud.choose_popup.is_none());
        assert!(super::super::tests::last(&a).contains("not implemented"));
        // Closed: the divider resizes from the same pixel.
        a.press_with(mid, ry, false, false);
        assert!(a.divider.is_some());
    }
}

/// RT-04: real press / move / release sequences through the App event entry points, at
/// many offsets across the divider zone, fractional and HiDPI scale included.
#[cfg(test)]
mod divider_events {
    use super::super::tests::four_views;
    use super::{PointerShape, DIVIDER_GRAB_PX, MIN_VIEW_PX};
    use crate::app::App;

    /// Every pane's camera without its pixel rectangle.
    fn cameras(a: &App) -> Vec<crate::camera::Camera> {
        a.scene
            .views
            .iter()
            .map(|v| {
                let mut c = v.camera;
                (c.x0, c.y0, c.width, c.height) = (0.0, 0.0, 0.0, 0.0);
                c
            })
            .collect()
    }

    fn seam(a: &App) -> (f64, f64) {
        let [x0, y0, w, h] = a.scene.area;
        (x0 + a.scene.rects[0][2] * w, y0 + a.scene.rects[0][3] * h)
    }

    /// Press at `(x, y)`, drag by `(dx, dy)` in three moves, release. Returns how far
    /// the vertical and horizontal seams moved.
    fn drag(a: &mut App, x: f64, y: f64, dx: f64, dy: f64) -> (f64, f64) {
        let before = seam(a);
        a.press_with(x, y, false, false);
        for k in 1..=3 {
            let t = k as f64 / 3.0;
            a.cursor(x + dx * t, y + dy * t);
        }
        a.release(x + dx, y + dy);
        let after = seam(a);
        (after.0 - before.0, after.1 - before.1)
    }

    #[test]
    fn whole_zone_acquires_on_both_seams_at_every_scale() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let mut a = four_views();
            a.hud.chrome_state.scale = scale;
            let zone = DIVIDER_GRAB_PX * scale;
            let (sx, sy) = seam(&a);
            let [x0, y0, w, h] = a.scene.area;
            let (along_x, along_y) = (x0 + w * 0.25, y0 + h * 0.25);
            let cams = cameras(&a);
            // Offsets across the zone, fractional ones included, both sides.
            let mut offsets = vec![
                -zone,
                -zone + 0.25,
                -2.5,
                -1.5,
                -0.5,
                0.0,
                0.5,
                1.5,
                2.5,
                zone,
            ];
            offsets.retain(|o: &f64| o.abs() <= zone);
            for &o in &offsets {
                // Vertical seam, away from the junction: drag 30 px right and back.
                let (mx, my) = drag(&mut a, sx + o, along_y, 30.0, 0.0);
                assert!(
                    (mx - 30.0).abs() < 1e-6 && my == 0.0,
                    "scale {scale} offset {o}: {mx},{my}"
                );
                drag(&mut a, sx + o + 30.0, along_y, -30.0, 0.0);
                // Horizontal seam.
                let (mx, my) = drag(&mut a, along_x, sy + o, 0.0, -25.0);
                assert!(
                    (my + 25.0).abs() < 1e-6 && mx == 0.0,
                    "scale {scale} offset {o}: {mx},{my}"
                );
                drag(&mut a, along_x, sy + o - 25.0, 0.0, 25.0);
            }
            // Just outside the zone the pane gets the press: nothing moves.
            for o in [-(zone + 1.0), zone + 1.0] {
                assert_eq!(
                    drag(&mut a, sx + o, along_y, 30.0, 0.0),
                    (0.0, 0.0),
                    "scale {scale} {o}"
                );
                assert_eq!(
                    drag(&mut a, along_x, sy + o, 0.0, 30.0),
                    (0.0, 0.0),
                    "scale {scale} {o}"
                );
            }
            assert_eq!(
                cameras(&a),
                cams,
                "pane cameras are unchanged by divider drags"
            );
        }
    }

    #[test]
    fn junction_drags_both_and_shapes_follow_orientation() {
        let mut a = four_views();
        let (sx, sy) = seam(&a);
        let [x0, y0, w, h] = a.scene.area;
        assert_eq!(a.pointer_shape(sx + 1.0, sy - 2.0), PointerShape::ResizeAll);
        assert_eq!(
            a.pointer_shape(sx + 1.0, y0 + h * 0.25),
            PointerShape::ResizeColumns
        );
        assert_eq!(
            a.pointer_shape(x0 + w * 0.25, sy - 3.0),
            PointerShape::ResizeRows
        );
        assert_eq!(
            a.pointer_shape(x0 + w * 0.25, y0 + h * 0.25),
            PointerShape::Default
        );
        // A junction press moves both lines, and the shape stays while dragging.
        a.press_with(sx + 1.0, sy - 2.0, false, false);
        a.cursor(sx + 20.0, sy + 10.0);
        assert_eq!(
            a.pointer_shape(sx + 300.0, sy + 300.0),
            PointerShape::ResizeAll
        );
        a.release(sx + 41.0, sy + 18.0);
        let (nx, ny) = seam(&a);
        assert!(
            (nx - sx - 40.0).abs() < 1e-6 && (ny - sy - 20.0).abs() < 1e-6,
            "{nx},{ny}"
        );
        // A grab off-centre does not jump the line to the pointer.
        let before = seam(&a);
        a.press_with(before.0 + 3.0, y0 + h * 0.25, false, false);
        a.cursor(before.0 + 3.0, y0 + h * 0.25);
        a.release(before.0 + 3.0, y0 + h * 0.25);
        assert_eq!(seam(&a), before);
        // Maximized: no dividers at all.
        a.scene.maximized = true;
        assert_eq!(
            a.pointer_shape(before.0, y0 + h * 0.25),
            PointerShape::Default
        );
    }

    #[test]
    fn minimum_pane_size_holds_in_pixels() {
        for scale in [1.0, 2.0] {
            let mut a = four_views();
            a.hud.chrome_state.scale = scale;
            let (sx, _) = seam(&a);
            let [x0, y0, w, h] = a.scene.area;
            drag(&mut a, sx, y0 + h * 0.25, -10_000.0, 0.0);
            let left = seam(&a).0 - x0;
            let min = (MIN_VIEW_PX * scale).max(crate::layout::MIN_FRACTION * w);
            assert!((left - min).abs() < 1e-6, "scale {scale}: {left} vs {min}");
            let s0 = seam(&a).0;
            drag(&mut a, s0, y0 + h * 0.25, 10_000.0, 0.0);
            assert!((x0 + w - seam(&a).0 - min).abs() < 1e-6);
            for v in &a.scene.views {
                assert!(v.camera.width + crate::VIEW_GAP >= min - 1e-6);
            }
        }
    }
}

/// MEASURED today (run9 popups/status_rclick 01/03/05): the pane's right-click menu is
/// Blender's button context menu with our row appended -- the pane name as the title,
/// a greyed "Add to Quick Favorites", a separator, "Online Manual", "Header", then the
/// disabled "<Label> menu: not implemented yet" row. The two Blender rows open Blender
/// pages/submenus that have no native equivalent yet, so they say so by name
/// (`Action::Todo`), never silently.
pub(super) fn status_pane_menu_rows(
    pane: &str, // the title: the pane's shown text
    label: &str,
) -> (Vec<String>, Vec<super::ctxmenu::Action>) {
    use super::ctxmenu::Action;
    use crate::ui::{POPUP_GREYED, POPUP_HEADER, POPUP_SEPARATOR};
    let title = pane;
    let rows = vec![
        format!("{POPUP_HEADER}{title}"),
        POPUP_SEPARATOR.to_string(),
        format!("{POPUP_GREYED}Add to Quick Favorites"),
        POPUP_SEPARATOR.to_string(),
        "Online Manual".to_string(),
        "Header".to_string(),
        format!("{POPUP_GREYED}{label}"),
    ];
    let actions = vec![
        Action::Disabled,
        Action::Disabled,
        Action::Disabled,
        Action::Disabled,
        Action::Todo("Online Manual".into()),
        Action::Todo("Header".into()),
        Action::Disabled,
    ];
    (rows, actions)
}
