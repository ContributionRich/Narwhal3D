// SPDX-License-Identifier: GPL-3.0-or-later
//! DocumentNotes (#100): the notes kept with the model (openNURBS `ON_3dmNotes`, so they
//! survive `.narwhal` and `.3dm` and other applications see them). `DocumentNotes` opens the
//! notes window; OURS: `-DocumentNotes`, typed options, or no window take the command line,
//! which shows the notes and has `Set`, `Add` (a line at the end), `Clear` and `Locked`.
//! A change is one Undo step. Locked notes change only once `Locked` is off.
use super::docstate::DocPrompt;
use super::import_styles::yes_no_option;
use super::{App, Changed};
use crate::camera::{MOD_CTRL, MOD_SHIFT};
use narwhal_host_chrome::panels::notes_dialog::{NotesDialog, NotesKey};
use narwhal_host_chrome::text_box::TextKey;
use narwhal_host_chrome::{Dialog, Outcome};
use narwhal_host_document::Notes;
use narwhal_ui_core::routing::Key;

pub(super) const NAME: &str = "DocumentNotes";

/// What the command line waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ask {
    Option,
    Set,
    Add,
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

/// The text with `\n` line ends, as it is shown and edited.
fn shown(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// `edited` with the line ends of `before`, which another application may depend on.
fn stored(edited: &str, before: &str) -> String {
    if before.contains("\r\n") {
        edited.replace('\n', "\r\n")
    } else {
        edited.into()
    }
}

impl App {
    fn notes(&self) -> Notes {
        let a = self.history.authority.as_ref();
        a.map(|a| a.doc.notes().clone()).unwrap_or_default()
    }

    /// `line`: what follows the command's name.
    pub(super) fn notes_command(&mut self, line: &str, dashed: bool) -> Changed {
        self.hud
            .cmd
            .set_last(if dashed { "-DocumentNotes" } else { NAME });
        if let Err(why) = self.ensure_authority() {
            self.hud.cmd.message(format!("{NAME}: {why}"));
            return redraw();
        }
        if !line.is_empty() {
            return self.notes_input(Ask::Option, line);
        }
        let now = self.notes();
        if !dashed && self.hud.chrome.is_some() {
            let window = NotesDialog::new(&shown(&now.text), now.locked, now.html);
            let dialog = Dialog::Notes(Box::new(window));
            self.open_dialog(dialog, super::dialogs::Purpose::Notes);
            return redraw();
        }
        if now.text.is_empty() {
            self.hud.cmd.message("The model has no notes");
        }
        for line in shown(&now.text).lines() {
            self.hud.cmd.message(line.to_string());
        }
        if now.html {
            self.hud.cmd.message("(HTML from another application)");
        }
        self.notes_ask(Ask::Option)
    }

    fn notes_ask(&mut self, ask: Ask) -> Changed {
        self.doc_prompt = Some(DocPrompt::Notes(ask));
        self.ask_states();
        redraw()
    }

    pub(super) fn notes_question(&self, ask: Ask) -> String {
        let locked = if self.notes().locked { "Yes" } else { "No" };
        match ask {
            Ask::Option => format!("Document notes ( Set  Add  Clear  Locked={locked} ):"),
            Ask::Set => "New notes, replacing the present ones:".into(),
            Ask::Add => "Line to add to the notes:".into(),
        }
    }

    /// The typed answer: an option, or the text that `Set` and `Add` ask for.
    pub(super) fn notes_input(&mut self, ask: Ask, line: &str) -> Changed {
        let line = line.trim();
        if line.is_empty() {
            return self.notes_end(ask);
        }
        let now = self.notes();
        if ask == Ask::Option {
            if let Some((value, rest)) = yes_no_option("Locked", line, now.locked) {
                let value = match value {
                    Ok(v) if rest.is_empty() => v,
                    Ok(_) => return self.notes_wrong(format!("\"{rest}\" is too much here")),
                    Err(why) => return self.notes_wrong(why),
                };
                if value && now.text.is_empty() {
                    return self.notes_wrong("there are no notes to lock".into());
                }
                return self.notes_change(&now.text, value);
            }
        }
        let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let (ask, text) = match ask {
            Ask::Option if word.eq_ignore_ascii_case("Set") => (Ask::Set, rest.trim()),
            Ask::Option if word.eq_ignore_ascii_case("Add") => (Ask::Add, rest.trim()),
            Ask::Option if line.eq_ignore_ascii_case("Clear") => (Ask::Option, ""),
            Ask::Option => {
                return self.notes_wrong(format!("\"{line}\" is not Set, Add, Clear or Locked"))
            }
            asked => (asked, line),
        };
        if now.locked {
            return self.notes_wrong("the notes are locked: Locked=No first".into());
        }
        if ask != Ask::Option && text.is_empty() {
            return self.notes_ask(ask);
        }
        if ask == Ask::Add && !now.text.is_empty() {
            let end = if now.text.ends_with(['\n', '\r']) {
                ""
            } else {
                "\n"
            };
            let all = format!("{}{end}{text}", shown(&now.text));
            return self.notes_change(&stored(&all, &now.text), false);
        }
        self.notes_change(text, false)
    }

    /// Nothing typed: the options end, a text that was asked for is not given.
    fn notes_end(&mut self, ask: Ask) -> Changed {
        self.doc_prompt = None;
        if ask != Ask::Option {
            self.hud.cmd.message(format!("{NAME}: nothing changed"));
        }
        self.sync();
        redraw()
    }

    /// A refusal; the options are asked for again.
    fn notes_wrong(&mut self, why: String) -> Changed {
        self.hud.cmd.message(format!("{NAME}: {why}"));
        self.notes_ask(Ask::Option)
    }

    /// The notes as given, in one Undo step; the same notes again record none.
    fn notes_change(&mut self, text: &str, locked: bool) -> Changed {
        let before = self.notes();
        let done = match self.history.authority.as_mut() {
            Some(a) => a.step(NAME, |t| t.set_notes(text, locked)),
            None => Err("no document".into()),
        };
        let now = self.notes();
        let said = match done {
            Err(why) => why,
            Ok(_) if now == before => "nothing changed".into(),
            Ok(_) => {
                let text = match (now.text == before.text, now.text.is_empty()) {
                    (true, _) => None,
                    (false, true) => Some("cleared"),
                    (false, false) => Some("changed"),
                };
                let lock = match (before.locked, now.locked) {
                    (false, true) => Some("locked"),
                    (true, false) => Some("unlocked"),
                    _ => None,
                };
                let parts: Vec<&str> = text.into_iter().chain(lock).collect();
                parts.join(" and ")
            }
        };
        self.hud.cmd.message(format!("{NAME}: {said}"));
        self.sync();
        redraw()
    }

    /// The notes window's answer.
    pub(super) fn notes_answer(&mut self, outcome: Outcome) -> Changed {
        let Outcome::Notes { text, locked } = outcome else {
            self.hud.cmd.message(format!("{NAME} cancelled"));
            return redraw();
        };
        let before = self.notes().text;
        let text = text.map_or_else(|| before.clone(), |t| stored(&t, &before));
        self.notes_change(&text, locked)
    }

    /// A key while the notes window is open (None: it is not).
    pub(super) fn notes_key(&mut self, key: Key, mods: u32, text: &str) -> Option<Changed> {
        let Some(Dialog::Notes(window)) = self.hud.dialog.as_mut() else {
            return None;
        };
        let shift = mods & MOD_SHIFT != 0;
        let edit = if mods & MOD_CTRL != 0 {
            match key {
                Key::Ret | Key::NumpadEnter => NotesKey::Accept,
                Key::A => NotesKey::Edit(TextKey::SelectAll),
                Key::C => NotesKey::Edit(TextKey::Copy),
                Key::X => NotesKey::Edit(TextKey::Cut),
                Key::V => {
                    let text = self.clipboard.get().unwrap_or_default();
                    NotesKey::Edit(TextKey::Paste(text))
                }
                Key::Home => NotesKey::Ends { end: false, shift },
                Key::End => NotesKey::Ends { end: true, shift },
                _ => return Some(Changed::default()),
            }
        } else {
            match key {
                Key::Ret | Key::NumpadEnter => NotesKey::Enter,
                Key::Esc => NotesKey::Escape,
                Key::Tab => NotesKey::Tab { shift },
                Key::Up => NotesKey::Up { shift },
                Key::Down => NotesKey::Down { shift },
                Key::Left => NotesKey::Edit(TextKey::Left { shift }),
                Key::Right => NotesKey::Edit(TextKey::Right { shift }),
                Key::Home => NotesKey::Edit(TextKey::Home { shift }),
                Key::End => NotesKey::Edit(TextKey::End { shift }),
                Key::BackSpace => NotesKey::Edit(TextKey::Backspace),
                Key::Del => NotesKey::Edit(TextKey::Delete),
                _ => match text.chars().next() {
                    Some(c) if !c.is_control() => NotesKey::Edit(TextKey::Char(c)),
                    _ => return Some(Changed::default()),
                },
            }
        };
        let (outcome, copied) = window.key(edit);
        if let Some(text) = copied {
            self.clipboard.set(text);
        }
        Some(self.dialog_outcome(outcome))
    }
}

#[cfg(test)]
#[path = "notes_tests.rs"]
mod tests;
