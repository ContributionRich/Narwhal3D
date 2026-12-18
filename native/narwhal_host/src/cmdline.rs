// SPDX-License-Identifier: GPL-3.0-or-later
//! The command line's state: one input field (ui_core `TextField`), the transcript and
//! the last command. Keys are routed by ui_core's `routing::console_route`, the same
//! policy the current runtime uses, so this module only executes the routed action.
//!
//! MEASURED (Rhino help, commands/repeat): Enter or Space on an empty prompt repeats the
//! previous command. MEASURED (the app, ui.py UP/DOWN branches): Up recalls the last
//! entered command into the line; Down clears it. Esc cancels the typed text; on an
//! empty line it clears the selection (the host's earlier Esc behaviour).

use narwhal_ui_core::editor::TextField;
use narwhal_ui_core::routing::{self, ConsoleAction, Event, Key, Text, TextSource};

/// Transcript lines kept (OURS).
pub const TRANSCRIPT_LIMIT: usize = 500;
pub const PROMPT: &str = "Command:";

/// What the host must do after a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing beyond a redraw (or not even that when not consumed).
    Edited,
    NotConsumed,
    /// Run this command line (already recorded in the transcript as `> text`).
    Run(String),
    /// Esc on an empty line.
    Cancel,
}

pub struct CommandLine {
    field: TextField,
    transcript: Vec<String>,
    last: Option<String>,
}

impl Default for CommandLine {
    fn default() -> Self {
        Self::new()
    }
}

fn points(s: &str) -> Vec<u32> {
    s.chars().map(|c| c as u32).collect()
}

fn string(p: &[u32]) -> String {
    p.iter().filter_map(|&c| char::from_u32(c)).collect()
}

impl CommandLine {
    pub fn new() -> Self {
        Self {
            field: TextField::new(&[], false, None),
            transcript: Vec::new(),
            last: None,
        }
    }

    pub fn text(&self) -> String {
        string(self.field.text())
    }

    /// Caret and selection in characters.
    pub fn caret(&self) -> usize {
        self.field.caret()
    }

    pub fn selection(&self) -> Option<(usize, usize)> {
        self.field.selection()
    }

    /// Text before character index `i` (for measuring caret / selection x).
    pub fn prefix(&self, i: usize) -> String {
        string(&self.field.text()[..i.min(self.field.text().len())])
    }

    pub fn transcript(&self) -> &[String] {
        &self.transcript
    }

    pub fn last_command(&self) -> Option<&str> {
        self.last.as_deref()
    }

    pub fn message(&mut self, line: impl Into<String>) {
        self.transcript.push(line.into());
        if self.transcript.len() > TRANSCRIPT_LIMIT {
            let extra = self.transcript.len() - TRANSCRIPT_LIMIT;
            self.transcript.drain(..extra);
        }
    }

    fn snapshot(&self) -> u32 {
        let text = self.field.text();
        let mut s = routing::CONSOLE_FOCUSED;
        if !text.is_empty() {
            s |= routing::CONSOLE_HAS_TEXT;
        }
        if string(text).trim().is_empty() {
            // blank
        } else {
            s |= routing::CONSOLE_NONBLANK;
        }
        if self.last.is_some() {
            s |= routing::CONSOLE_LAST_COMMAND;
        }
        s
    }

    fn submit(&mut self, line: String) -> Outcome {
        self.field.set_text(&[]);
        let line = line.trim().to_string();
        let line = if line.is_empty() {
            match &self.last {
                Some(l) => l.clone(),
                None => return Outcome::Edited,
            }
        } else {
            line
        };
        self.message(format!("> {line}"));
        self.last = Some(line.clone());
        Outcome::Run(line)
    }

    /// Route one key press. `text` is the key's typed text (may be empty).
    pub fn key(&mut self, key: Key, mods: u32, text: &str) -> Outcome {
        let payload = points(text);
        let class = Text::classify(&payload, false);
        let ev = Event::press(key).with(mods).text(class, class);
        let route = routing::console_route(&ev, self.snapshot());
        use ConsoleAction as A;
        match route.action {
            A::PassThrough => return Outcome::NotConsumed,
            A::Submit => return self.submit(self.text()),
            A::RepeatLast => return self.submit(String::new()),
            A::Escape => {
                if self.field.text().is_empty() {
                    return Outcome::Cancel;
                }
                self.field.set_text(&[]);
            }
            A::SelectAll => self.field.select_all(),
            A::Left => self.field.r#move(-1, route.select),
            A::Right => self.field.r#move(1, route.select),
            A::Home => self.field.home(route.select),
            A::End => self.field.end(route.select),
            A::Backspace => self.field.backspace(),
            A::Delete => self.field.delete(),
            A::Insert | A::AppendAscii => {
                if route.text != TextSource::None {
                    if route.action == A::AppendAscii {
                        self.field.end(false);
                    }
                    self.field.insert(&payload);
                }
            }
            A::Up => {
                if let Some(last) = self.last.clone() {
                    self.field.set_text(&points(&last));
                    self.field.end(false);
                }
            }
            A::Down => self.field.set_text(&[]),
            A::TrimLast => {
                let mut t = self.field.text().to_vec();
                t.pop();
                self.field.set_text(&t);
                self.field.end(false);
            }
            // Not implemented in the native host yet: no clipboard, completion or
            // command-line undo. Consumed so the keys do not reach the viewport.
            A::Tab | A::Copy | A::Cut | A::Paste | A::Undo | A::Redo => {}
        }
        Outcome::Edited
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(c: &mut CommandLine, s: &str) {
        for ch in s.chars() {
            let key = if ch == ' ' { Key::Space } else { Key::Other };
            assert_eq!(c.key(key, 0, &ch.to_string()), Outcome::Edited);
        }
    }

    #[test]
    fn typing_editing_and_submit() {
        let mut c = CommandLine::new();
        typed(&mut c, "Lne");
        c.key(Key::Left, 0, "");
        c.key(Key::Left, 0, "");
        typed(&mut c, "i");
        assert_eq!((c.text().as_str(), c.caret()), ("Line", 2));
        c.key(Key::End, routing::SHIFT, "");
        assert_eq!(c.selection(), Some((2, 4)));
        c.key(Key::BackSpace, 0, "");
        assert_eq!(c.text(), "Li");
        typed(&mut c, "ne");
        assert_eq!(c.key(Key::Ret, 0, ""), Outcome::Run("Line".into()));
        assert_eq!(c.text(), "");
        assert_eq!(c.transcript().last().unwrap(), "> Line");
    }

    #[test]
    fn enter_and_space_on_an_empty_line_repeat_the_last_command() {
        let mut c = CommandLine::new();
        assert_eq!(c.key(Key::Ret, 0, ""), Outcome::Edited, "nothing to repeat");
        typed(&mut c, "Box");
        c.key(Key::Ret, 0, "");
        assert_eq!(c.key(Key::Ret, 0, ""), Outcome::Run("Box".into()));
        assert_eq!(c.key(Key::Space, 0, " "), Outcome::Run("Box".into()));
    }

    #[test]
    fn up_recalls_down_clears_escape_cancels() {
        let mut c = CommandLine::new();
        typed(&mut c, "Circle");
        c.key(Key::Ret, 0, "");
        c.key(Key::Up, 0, "");
        assert_eq!((c.text().as_str(), c.caret()), ("Circle", 6));
        c.key(Key::Down, 0, "");
        assert_eq!(c.text(), "");
        typed(&mut c, "Arc");
        assert_eq!(c.key(Key::Esc, 0, ""), Outcome::Edited);
        assert_eq!(c.text(), "");
        assert_eq!(c.key(Key::Esc, 0, ""), Outcome::Cancel);
    }
}
