// SPDX-License-Identifier: GPL-3.0-or-later
//! The command line's state: one input field (ui_core `TextField`), the transcript and
//! the last command. Keys are routed by ui_core's `routing::console_route`, the same
//! policy the current runtime uses. The host owns clipboard IO and maps glyph hits
//! into the code-point positions stored here.
//!
//! MEASURED (help `commands/repeat`): Enter or Space on an empty prompt repeats the
//! previous command. MEASURED (the app, ui.py UP/DOWN branches): Up recalls the last
//! entered command into the line; Down clears it. OURS (#1245): repeated arrows
//! traverse a bounded chronological command history, ending at an empty line. Esc cancels the typed text; on an
//! empty line it clears the selection (the host's earlier Esc behaviour).

use crate::editor::TextField;
use crate::routing::{self, ConsoleAction, Event, Key, Text, TextSource};

/// Transcript lines kept (OURS).
pub const TRANSCRIPT_LIMIT: usize = 500;
/// Recent commands kept for the middle-button popup (OURS).
pub const RECENT_LIMIT: usize = 12;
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
    /// Tab: autocomplete when idle, the direction lock during a point pick.
    Tab,
    /// Put this text on the clipboard (Copy, or Cut after removing it).
    Clipboard(String),
    /// Insert the clipboard's text at the caret ([`CommandLine::paste`]).
    Paste,
    Undo,
    Redo,
}

pub struct CommandLine {
    field: TextField,
    transcript: Vec<String>,
    last: Option<String>,
    /// Commands run, most recent first, each once.
    recent: Vec<String>,
    /// Text an input method is composing (not yet committed), shown at the caret.
    preedit: String,
    recall: Vec<String>,
    recall_at: usize,
    history_selection: crate::cmdbar_select::SelectState,
    input_drag: bool,
    /// A command is running (`CONSOLE_ACTIVE_COMMAND`): Space no longer repeats.
    pub active: bool,
    /// QA console hold: nesting depth and lines appended while held. Lines appended
    /// during one input event are QA-logged once, in their final form, when the event
    /// ends -- the harness reads an append-only stream, so an echo the event later
    /// resolved ("> E" -> "> EdgeSrf", a Box pick -> its top) must not be logged twice.
    qa_depth: u32,
    qa_held: usize,
    /// Record QA-logged lines in `qa_emitted` (tests turn it on).
    pub qa_record: bool,
    pub qa_emitted: Vec<String>,
    /// Lines are dropped while set: a command replaced by a shortcut ends silently.
    pub muted: bool,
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
            recent: Vec::new(),
            preedit: String::new(),
            recall: Vec::new(),
            recall_at: 0,
            history_selection: Default::default(),
            input_drag: false,
            active: false,
            qa_depth: 0,
            qa_held: 0,
            qa_record: false,
            qa_emitted: Vec::new(),
            muted: false,
        }
    }

    fn qa_emit(&mut self, line: &str) {
        if std::env::var_os("NARWHAL_QA_CONSOLE_LOG").is_some() {
            eprintln!("[console] {line}");
        }
        if self.qa_record {
            self.qa_emitted.push(line.to_string());
        }
    }

    /// Start holding QA console lines (one input event). Nests.
    pub fn qa_hold(&mut self) {
        self.qa_depth += 1;
    }

    /// End a hold: the outermost release logs every held line in its final text.
    pub fn qa_release(&mut self) {
        self.qa_depth = self.qa_depth.saturating_sub(1);
        if self.qa_depth == 0 && self.qa_held > 0 {
            let n = self.qa_held.min(self.transcript.len());
            self.qa_held = 0;
            let lines: Vec<String> = self.transcript[self.transcript.len() - n..].to_vec();
            for l in lines {
                self.qa_emit(&l);
            }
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

    /// Re-echo the line just submitted as `line` (Enter accepted a completion: today's
    /// app echoes the completed name, "> EdgeSrf" for a typed "E").
    pub fn replace_echo(&mut self, line: &str) {
        if let Some(l) = self.transcript.last_mut().filter(|l| l.starts_with("> ")) {
            *l = format!("> {line}");
            if self.qa_depth == 0 && std::env::var_os("NARWHAL_QA_CONSOLE_LOG").is_some() {
                // Unheld: the raw echo was already logged.
                eprintln!("[console-replace] > {line}");
            }
        }
    }

    /// Replace transcript line `index` (a pick echo the command later resolved).
    pub fn replace_line(&mut self, index: usize, line: &str) {
        if let Some(l) = self.transcript.get_mut(index) {
            *l = line.to_string();
            // Held lines are logged at release, already replaced.
            if self.qa_depth == 0 {
                self.qa_emit(line);
            }
        }
    }

    pub fn last_command(&self) -> Option<&str> {
        self.last.as_deref()
    }

    pub fn message(&mut self, line: impl Into<String>) {
        if self.muted {
            return;
        }
        self.history_selection.clear();
        let line = line.into();
        // Opt-in QA echo (the real-input parity harness compares console transcripts).
        if self.qa_depth > 0 {
            self.qa_held += 1;
        } else {
            self.qa_emit(&line);
        }
        self.transcript.push(line);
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
        if self.active {
            s |= routing::CONSOLE_ACTIVE_COMMAND;
        }
        s
    }

    /// Clear the line (a completion was accepted, or a command consumed it).
    pub fn clear(&mut self) {
        self.field.set_text(&[]);
    }

    /// Insert pasted text at the caret (single line: line breaks become spaces).
    pub fn paste(&mut self, text: &str) {
        let one_line: String = text
            .chars()
            .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
            .filter(|c| !c.is_control())
            .collect();
        self.history_selection.clear();
        self.field.insert(&points(one_line.trim_end()));
    }

    /// Remember `name` as the Enter/Space repeat target and the newest recent command.
    pub fn set_last(&mut self, name: &str) {
        self.last = Some(name.to_string());
        self.recall.push(name.to_string());
        if self.recall.len() > TRANSCRIPT_LIMIT {
            self.recall.remove(0);
        }
        self.recall_at = self.recall.len();
        self.recent.retain(|r| r != name);
        self.recent.insert(0, name.to_string());
        self.recent.truncate(RECENT_LIMIT);
    }

    /// Commands run, most recent first, each once (at most [`RECENT_LIMIT`]).
    pub fn recalling(&self) -> bool {
        self.recall_at < self.recall.len()
    }

    pub fn recent(&self) -> &[String] {
        &self.recent
    }

    /// The input method's composition (empty when none).
    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    pub fn set_preedit(&mut self, text: &str) {
        self.preedit = text.to_string();
    }

    fn submit(&mut self, line: String) -> Outcome {
        self.field.set_text(&[]);
        let line = line.trim().to_string();
        if self.active {
            // Inside a command an empty Enter is the command's own (accept/cancel step).
            // A typed answer is echoed, as today's app does ("> 0,0,0").
            if !line.is_empty() {
                self.message(format!("> {line}"));
            }
            return Outcome::Run(line);
        }
        if line.is_empty() {
            // A repeat is not echoed (today prints only the command's help line).
            return match &self.last {
                Some(l) => Outcome::Run(l.clone()),
                None => Outcome::Edited,
            };
        }
        self.message(format!("> {line}"));
        Outcome::Run(line)
    }

    /// Begin or extend a pointer selection. A history row is its transcript index;
    /// `None` selects the editable input. Columns are Unicode code-point indices.
    pub fn pointer(&mut self, row: Option<usize>, col: usize, extend: bool) {
        if !extend {
            self.input_drag = row.is_none();
            self.history_selection.clear();
            if self.input_drag {
                self.field.set_caret(col as i64, false);
                return;
            }
        }
        if self.input_drag {
            self.field.set_caret(col as i64, true);
        } else if let Some(row) = row.filter(|r| *r < self.transcript.len()) {
            let text = points(&self.transcript[row]);
            let rows = self.transcript.len() as i64;
            if extend {
                self.history_selection
                    .drag(&text, row as i64, col as i64, rows);
            } else {
                self.field.set_caret(self.field.caret() as i64, false);
                self.history_selection
                    .press(&text, row as i64, col as i64, rows, 0.0, 0.0, 0.0, 0.0, 0.0);
            }
        }
    }

    pub fn pointer_release(&mut self) {
        self.input_drag = false;
        self.history_selection.release();
    }

    pub fn pointer_dragging(&self) -> bool {
        self.input_drag || self.history_selection.dragging != 0
    }

    pub fn history_span(&self, row: usize) -> Option<(usize, usize)> {
        self.history_selection
            .row_span(row as i64, self.transcript.get(row)?.chars().count())
    }

    pub fn history_copy(&self) -> Option<String> {
        self.history_selection.range()?;
        Some(
            self.transcript
                .iter()
                .enumerate()
                .filter_map(|(row, text)| {
                    self.history_span(row)
                        .map(|(a, b)| text.chars().skip(a).take(b - a).collect::<String>())
                })
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    /// Route one key press. `text` is the key's typed text (may be empty).
    pub fn key(&mut self, key: Key, mods: u32, text: &str) -> Outcome {
        if key == Key::C && mods == routing::CTRL {
            if let Some(text) = self.history_copy() {
                return Outcome::Clipboard(text);
            }
        }
        let payload = points(text);
        let class = Text::classify(&payload, false);
        let ev = Event::press(key).with(mods).text(class, class);
        let route = routing::console_route(&ev, self.snapshot());
        self.history_selection.clear();
        use ConsoleAction as A;
        if !matches!(route.action, A::Up | A::Down | A::Copy) {
            self.recall_at = self.recall.len();
        }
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
                self.recall_at = self.recall_at.saturating_sub(1);
                if let Some(line) = self.recall.get(self.recall_at) {
                    self.field.set_text(&points(line));
                    self.field.end(false);
                }
            }
            A::Down => {
                self.recall_at = (self.recall_at + 1).min(self.recall.len());
                let line = self
                    .recall
                    .get(self.recall_at)
                    .map(String::as_str)
                    .unwrap_or("");
                self.field.set_text(&points(line));
                self.field.end(false);
            }
            A::TrimLast => {
                let mut t = self.field.text().to_vec();
                t.pop();
                self.field.set_text(&t);
                self.field.end(false);
            }
            A::Tab => return Outcome::Tab,
            // OURS: with no selection, Copy/Cut take the whole line.
            A::Copy | A::Cut => {
                let all = self.field.selection().is_none();
                if all {
                    self.field.select_all();
                }
                let text = self
                    .field
                    .selection()
                    .map_or(String::new(), |(a, b)| string(&self.field.text()[a..b]));
                if route.action == A::Cut {
                    self.field.delete_selection();
                } else if all {
                    self.field.end(false);
                }
                return Outcome::Clipboard(text);
            }
            A::Paste => return Outcome::Paste,
            A::Undo => return Outcome::Undo,
            A::Redo => return Outcome::Redo,
        }
        Outcome::Edited
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qa_log_holds_one_event_and_logs_final_lines_once() {
        let mut c = CommandLine::new();
        c.qa_record = true;
        c.qa_hold();
        c.message("> E");
        c.replace_echo("EdgeSrf");
        c.message("EdgeSrf: help");
        c.qa_hold();
        c.message("> w1,2,3");
        let at = c.transcript().len() - 1;
        c.qa_release();
        assert!(c.qa_emitted.is_empty(), "nested release must not flush");
        c.replace_line(at, "> w1,2,9");
        c.qa_release();
        assert_eq!(c.qa_emitted, vec!["> EdgeSrf", "EdgeSrf: help", "> w1,2,9"]);
        c.message("unheld");
        assert_eq!(c.qa_emitted.last().unwrap(), "unheld");
    }

    #[test]
    fn clipboard_keys_and_paste() {
        let mut c = CommandLine::new();
        typed(&mut c, "Line");
        assert_eq!(
            c.key(Key::C, routing::CTRL, "c"),
            Outcome::Clipboard("Line".into())
        );
        assert_eq!(c.text(), "Line");
        c.key(Key::Home, 0, "");
        c.key(Key::Right, 0, "");
        c.key(Key::End, routing::SHIFT, "");
        assert_eq!(
            c.key(Key::X, routing::CTRL, "x"),
            Outcome::Clipboard("ine".into())
        );
        assert_eq!(c.text(), "L");
        assert_eq!(c.key(Key::V, routing::CTRL, "v"), Outcome::Paste);
        c.paste("ine\n");
        assert_eq!(c.text(), "Line");
        assert_eq!(c.key(Key::Tab, 0, ""), Outcome::Tab);
        assert_eq!(c.key(Key::Z, routing::CTRL, "z"), Outcome::Undo);
        assert_eq!(c.key(Key::Y, routing::CTRL, "y"), Outcome::Redo);
    }

    #[test]
    fn inside_a_command_enter_goes_to_the_command() {
        let mut c = CommandLine::new();
        c.set_last("Line");
        c.active = true;
        assert_eq!(c.key(Key::Ret, 0, ""), Outcome::Run(String::new()));
        // Space does not repeat inside a command (CONSOLE_ACTIVE_COMMAND).
        assert_eq!(c.key(Key::Space, 0, " "), Outcome::Edited);
    }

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
        assert_eq!(c.key(Key::Ret, 0, ""), Outcome::Run("Box".into()));
        c.set_last("Box");
        assert_eq!(c.key(Key::Ret, 0, ""), Outcome::Run("Box".into()));
        assert_eq!(c.key(Key::Space, 0, " "), Outcome::Run("Box".into()));
        // Today's app: a repeat prints no "> Box"; a typed answer inside a command does.
        let echoes = c.transcript().iter().filter(|l| *l == "> Box").count();
        assert_eq!(echoes, 1, "{:?}", c.transcript());
        c.active = true;
        typed(&mut c, "0,0,0");
        assert_eq!(c.key(Key::Ret, 0, ""), Outcome::Run("0,0,0".into()));
        assert_eq!(c.transcript().last().unwrap(), "> 0,0,0");
        c.key(Key::Ret, 0, "");
        assert_eq!(
            c.transcript().last().unwrap(),
            "> 0,0,0",
            "an empty Enter is not echoed"
        );
    }

    #[test]
    fn up_recalls_down_clears_escape_cancels() {
        let mut c = CommandLine::new();
        typed(&mut c, "Circle");
        c.key(Key::Ret, 0, "");
        c.set_last("Circle");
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

#[cfg(test)]
mod acceptance {
    use super::*;
    #[test]
    fn shift_left_copies_last_three_characters() {
        let mut c = CommandLine::new();
        c.paste("Circle");
        for _ in 0..3 {
            c.key(Key::Left, routing::SHIFT, "");
        }
        assert_eq!(c.selection(), Some((3, 6)));
        assert_eq!(
            c.key(Key::C, routing::CTRL, "c"),
            Outcome::Clipboard("cle".into())
        );
    }
    #[test]
    fn paste_reaches_point_prompt_unchanged() {
        let mut c = CommandLine::new();
        c.active = true;
        assert_eq!(c.key(Key::V, routing::CTRL, "v"), Outcome::Paste);
        c.paste("10,20,0");
        assert_eq!(c.key(Key::Ret, 0, ""), Outcome::Run("10,20,0".into()));
    }
    #[test]
    fn recall_walks_back_and_forward_to_empty() {
        let mut c = CommandLine::new();
        c.set_last("Box");
        c.set_last("Sphere");
        c.key(Key::Up, 0, "");
        assert_eq!(c.text(), "Sphere");
        c.key(Key::Up, 0, "");
        assert_eq!(c.text(), "Box");
        c.key(Key::Down, 0, "");
        assert_eq!(c.text(), "Sphere");
        c.key(Key::Down, 0, "");
        assert_eq!(c.text(), "");
    }
    #[test]
    fn drag_two_history_rows_copies_newline() {
        let mut c = CommandLine::new();
        c.message("Box");
        c.message("Sphere");
        c.pointer(Some(0), 0, false);
        c.pointer(Some(1), 6, true);
        c.pointer_release();
        assert_eq!(
            c.key(Key::C, routing::CTRL, "c"),
            Outcome::Clipboard("Box\nSphere".into())
        );
    }
    #[test]
    fn layout_resize_preserves_caret_and_selection() {
        let mut c = CommandLine::new();
        c.paste("Circle");
        c.pointer(None, 3, false);
        c.pointer(None, 6, true);
        c.pointer_release();
        for width in [800.0, 320.0, 1400.0] {
            let p = crate::cmdbar::LayoutParams {
                width,
                height: 80.0,
                flags: crate::cmdbar::REQ_INPUT_ACTIVE | crate::cmdbar::REQ_HAS_SELECTION,
                caret_x: c.caret() as f64 * 7.0,
                selection_x0: 21.0,
                selection_x1: 42.0,
                ..Default::default()
            };
            let snap = crate::cmdbar::build_snapshot(0, &p, &[], &[]);
            assert!(!snap.items.is_empty());
            assert_eq!(c.caret(), 6);
            assert_eq!(c.selection(), Some((3, 6)));
        }
    }
}
