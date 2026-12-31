// SPDX-License-Identifier: GPL-3.0-or-later
//! The user's keyboard shortcuts (#1273): `keymap.json` beside the preferences file, the
//! window that edits them (Options > Keyboard) and the key presses they take.
//!
//! With no file, or with exactly the Narwhal Default keymap, the built-in shortcuts of
//! `input` run as they always did. Any other keymap replaces all of them, except Ctrl+M
//! (maximize the viewport), which is no command and works until the keymap uses it.
//!
//! What types on the command line stays the command line's: Enter and Esc always, and
//! while it holds text or a command runs also letters, digits, the editing keys and
//! Ctrl+A/C/V/X/Y/Z. Only a "During a command" shortcut may take one of those from a
//! running command, and then only on an empty line.

use super::file_dialogs::{start_dir, FileRequest};
use super::{App, Changed, Chosen};
use narwhal_host_chrome::panels::keyboard_dialog::{KeyboardDialog, Request};
use narwhal_host_chrome::Dialog;
use narwhal_ui_core::keymap_policy::MOD_CTRL;
use narwhal_ui_core::user_keymap::{
    Context, KeyCode, KeymapDocument, NamedKey, Platform, Preset, ResolvedChord,
};
use std::path::{Path, PathBuf};

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

/// Reads a keymap file; the error says what is wrong with it.
fn read_keymap(path: &Path) -> Result<KeymapDocument, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    KeymapDocument::from_json(&text).map_err(|e| e.to_string())
}

fn is_builtin(keymap: &KeymapDocument) -> bool {
    Preset::NarwhalDefault
        .document()
        .is_ok_and(|d| d.bindings == keymap.bindings)
}

/// The press edits the command line: it types, moves the caret or is one of its
/// clipboard and Undo keys.
fn edits_line(chord: ResolvedChord) -> bool {
    let command = chord.ctrl || chord.meta;
    match chord.key {
        _ if chord.alt => false,
        KeyCode::Function(_) => false,
        KeyCode::Named(NamedKey::PageUp | NamedKey::PageDown | NamedKey::Insert) => false,
        KeyCode::Letter(c) if command => b"ACVXYZ".contains(&c),
        KeyCode::Digit(_) | KeyCode::Punctuation(_) | KeyCode::Numpad(_) => !command,
        _ => true,
    }
}

impl App {
    fn keymap_path(&self) -> Option<PathBuf> {
        Some(self.prefs_path.as_ref()?.with_file_name("keymap.json"))
    }

    fn command_names(&self) -> Vec<String> {
        let entries = self.runner.catalog().entries().iter();
        let mut names: Vec<String> = entries.map(|e| e.name.to_string()).collect();
        // Commands only this app has (UndoView) are in no catalog.
        for own in super::HOST_RUN_COMMANDS {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(own)) {
                names.push(own.to_string());
            }
        }
        names
    }

    /// What does not fit this version: a shortcut for a command it does not have.
    pub(super) fn unknown_command(&self, keymap: &KeymapDocument) -> Option<String> {
        let names = self.command_names();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        keymap.validate(&names).first().map(ToString::to_string)
    }

    /// The saved keymap, at startup. A file that cannot be used is named and left as it
    /// is; the built-in shortcuts work.
    pub(super) fn load_keymap(&mut self) {
        let Some(path) = self.keymap_path().filter(|p| p.exists()) else {
            return self.use_keymap(None);
        };
        match read_keymap(&path) {
            Ok(k) => {
                if let Some(why) = self.unknown_command(&k) {
                    self.hud.cmd.message(format!("Keyboard: {why}"));
                }
                self.use_keymap(Some(k));
            }
            Err(e) => {
                self.use_keymap(None);
                self.hud.cmd.message(format!(
                    "Keyboard: keymap.json is not used, the built-in shortcuts are: {e}"
                ));
            }
        }
    }

    fn use_keymap(&mut self, keymap: Option<KeymapDocument>) {
        self.keymap = keymap.filter(|k| !is_builtin(k));
        let platform = Platform::current();
        self.hud.chrome_state.accels = self.keymap.as_ref().map(|k| {
            let mut out = std::collections::BTreeMap::new();
            for b in &k.bindings {
                out.entry(b.line().to_ascii_lowercase())
                    .or_insert_with(|| b.chord.resolve(platform).display(platform));
            }
            out
        });
    }

    pub(crate) fn has_user_keymap(&self) -> bool {
        self.keymap.is_some()
    }

    /// Options > Keyboard: the shortcuts in use.
    pub(super) fn keyboard_open(&mut self) -> Changed {
        let saved = self.keymap.clone();
        let Some(keymap) = saved.or_else(|| Preset::NarwhalDefault.document().ok()) else {
            return redraw();
        };
        let window = KeyboardDialog::new(keymap, self.command_names(), Platform::current());
        self.open_dialog(
            Dialog::Keyboard(Box::new(window)),
            super::dialogs::Purpose::Keyboard,
        );
        redraw()
    }

    /// OK: saved, then used from the next key press on.
    pub(super) fn apply_keymap(&mut self, keymap: KeymapDocument) -> Changed {
        let name = if is_builtin(&keymap) {
            "the built-in shortcuts".to_string()
        } else {
            format!("{} shortcuts", keymap.bindings.len())
        };
        let message = match self.save_keymap(&keymap) {
            Ok(()) => format!("Keyboard: {name} in use"),
            Err(e) => format!("Keyboard: {name} in use until Narwhal 3D closes; not saved: {e}"),
        };
        self.use_keymap(Some(keymap));
        self.hud.cmd.message(message);
        redraw()
    }

    fn save_keymap(&self, keymap: &KeymapDocument) -> Result<(), String> {
        let path = self.keymap_path().ok_or("there is no settings folder")?;
        // A file that could not be read keeps its contents under another name.
        if path.exists() && read_keymap(&path).is_err() {
            let aside = path.with_file_name("keymap.json.unreadable");
            std::fs::rename(&path, aside).map_err(|e| e.to_string())?;
        }
        write_keymap(&path, keymap)
    }

    /// Import and Export in the window. An imported keymap shows in the window; only OK
    /// uses it.
    pub(super) fn keymap_file(&mut self, file: Request) -> Changed {
        let open = file == Request::Import;
        let request = FileRequest {
            title: if open {
                "Import keymap"
            } else {
                "Export keymap"
            }
            .into(),
            open,
            filters: vec![("Keymaps".into(), vec!["json".into()])],
            start_dir: start_dir(None),
            file_name: (!open).then(|| "keymap.json".into()),
        };
        let chosen = self.choose_full(request);
        let names = self.command_names();
        let Some(Dialog::Keyboard(window)) = self.hud.dialog.as_mut() else {
            return redraw();
        };
        let path = match chosen {
            Chosen::Path(p) => p,
            Chosen::Cancelled => return redraw(),
            Chosen::Unavailable => {
                window.message = "No file window is available here".into();
                return redraw();
            }
        };
        let shown = path.file_name().unwrap_or_default().to_string_lossy();
        window.message = if open {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let read = read_keymap(&path).and_then(|k| match k.validate(&names).first() {
                Some(e) => Err(e.to_string()),
                None => Ok(k),
            });
            match read {
                Ok(k) => {
                    let n = k.bindings.len();
                    window.set_keymap(k);
                    format!("{shown}: {n} shortcuts; OK uses them")
                }
                Err(e) => format!("{shown} is not used: {e}"),
            }
        } else {
            match write_keymap(&path, window.keymap()) {
                Ok(()) => format!("Written to {shown}"),
                Err(e) => format!("{shown} was not written: {e}"),
            }
        };
        redraw()
    }

    /// The window waits for the new shortcut.
    pub(crate) fn keyboard_recording(&self) -> bool {
        matches!(&self.hud.dialog, Some(Dialog::Keyboard(k)) if k.is_recording())
    }

    pub(crate) fn record_shortcut(&mut self, pressed: Option<ResolvedChord>) -> Changed {
        if let (Some(Dialog::Keyboard(k)), Some(pressed)) = (self.hud.dialog.as_mut(), pressed) {
            k.record(pressed);
        }
        redraw()
    }

    /// A key press with a user keymap: runs its command, or `None` when the command line
    /// has the key. `name` and `mods` are the press for [`App::shortcut`].
    pub(crate) fn user_shortcut(
        &mut self,
        pressed: ResolvedChord,
        name: &str,
        mods: u32,
    ) -> Option<Changed> {
        if !self.shortcuts_on()
            || matches!(
                pressed.key,
                KeyCode::Named(NamedKey::Enter | NamedKey::Escape)
            )
        {
            return None;
        }
        let busy = self.busy().is_some();
        let empty = self.hud.cmd.text().is_empty();
        let edits = edits_line(pressed);
        let line = {
            let here = |c: Context| match c {
                Context::ActiveCommand => busy && empty,
                Context::Viewport => !busy && empty,
                // Delete starts over a running command, as the built-in one does.
                Context::Global => {
                    !edits
                        || (empty && !busy)
                        || (empty
                            && matches!(
                                pressed.key,
                                KeyCode::Named(NamedKey::Delete | NamedKey::Backspace)
                            ))
                }
            };
            let bindings = &self.keymap.as_ref()?.bindings;
            bindings
                .iter()
                .rev() // of two alike, max_by_key gives the last: the first in the file
                .filter(|b| b.chord.resolve(Platform::current()) == pressed && here(b.context))
                .max_by_key(|b| b.context.precedence())
                .map(|b| b.line())
        };
        match line {
            // The keys the command line itself does these with, also on an empty line.
            Some(line) => match line.as_str() {
                "Undo" => Some(self.key(narwhal_ui_core::routing::Key::Z, routed_ctrl(), "")),
                "Redo" => Some(self.key(narwhal_ui_core::routing::Key::Y, routed_ctrl(), "")),
                "CopyToClipboard" | "Paste" | "Cut" => self.run_shortcut(&line).or_else(|| {
                    use narwhal_ui_core::routing::Key;
                    let key = match line.as_str() {
                        "Paste" => Key::V,
                        "Cut" => Key::X,
                        _ => Key::C,
                    };
                    Some(self.key(key, routed_ctrl(), ""))
                }),
                _ => self
                    .run_shortcut(&line)
                    .map(|c| Changed { upload: true, ..c }),
            },
            None if name == "M" && mods == MOD_CTRL => self.shortcut(name, mods),
            // Undo and Redo without a shortcut: the command line would still run them.
            None if !busy
                && empty
                && (pressed.ctrl || pressed.meta)
                && !pressed.alt
                && matches!(pressed.key, KeyCode::Letter(b'Z' | b'Y')) =>
            {
                Some(Changed::default())
            }
            None => None,
        }
    }
}

fn routed_ctrl() -> u32 {
    narwhal_ui_core::routing::CTRL
}

/// Writes the file whole or not at all: a sibling first, then in its place.
fn write_keymap(path: &Path, keymap: &KeymapDocument) -> Result<(), String> {
    let text = keymap.to_json().map_err(|e| e.to_string())?;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    let part = path.with_extension(format!("{}.part", std::process::id()));
    let written = std::fs::write(&part, text).and_then(|()| std::fs::rename(&part, path));
    written.map_err(|e| {
        std::fs::remove_file(&part).ok();
        e.to_string()
    })
}
