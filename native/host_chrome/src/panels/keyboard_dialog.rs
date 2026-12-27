// SPDX-License-Identifier: GPL-3.0-or-later
//! The keyboard shortcuts (Options > Keyboard, #1273): every command with its shortcut,
//! searched and filtered; record, add, clear and reset; the built-in keymaps; import and
//! export. The window edits a copy: OK hands it to the host, Cancel drops it. Layout is
//! OURS.
//!
//! A recorded chord that another command already has asks first: Reassign takes it from
//! that command, Keep leaves everything as it was.

use super::dialog::{button, DialogInput, DialogKey, Outcome};
use crate::{rgba, Measure, Rect};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::theme::ThemeId;
use narwhal_ui_core::user_keymap::{
    os_reserved, Binding, Context, KeyChord, KeymapDocument, KeymapError, Platform, Preset,
    ResolvedChord,
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    All,
    Unassigned,
    Conflicts,
}

impl Filter {
    pub const ALL: [Filter; 3] = [Filter::All, Filter::Unassigned, Filter::Conflicts];
    fn name(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Unassigned => "Unassigned",
            Filter::Conflicts => "Conflicts",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyboardHit {
    Filter(Filter),
    Preset(Preset),
    /// A row of the list, counted from the first one shown by search and filter.
    Row(usize),
    Record,
    Add,
    Clear,
    Reset,
    Where,
    Import,
    Export,
    Reassign,
    Keep,
    Ok,
    Cancel,
    Card,
}

/// A file the window asks the host for ([`KeyboardDialog::take_request`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Import,
    Export,
}

/// One line of the list: a command, and one of its shortcuts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub command: String,
    /// Index into the keymap's bindings; `None`: the command has no shortcut.
    pub binding: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Recording {
    /// The shortcut replaces the selected one.
    Replace,
    /// The command gets one more.
    Add,
}

#[derive(Debug)]
pub struct KeyboardDialog {
    keymap: KeymapDocument,
    platform: Platform,
    catalog: Vec<String>,
    pub search: String,
    pub filter: Filter,
    selected: Option<Row>,
    /// Rows above the first one drawn.
    scroll: usize,
    /// Rows that fit, from the last paint.
    fits: usize,
    recording: Option<Recording>,
    /// A recorded chord that others have, until Reassign or Keep.
    taken: Option<(Recording, KeyChord, Vec<usize>)>,
    pub message: String,
    request: Option<Request>,
    hover: Option<KeyboardHit>,
    hits: Vec<(Rect, KeyboardHit)>,
}

fn where_text(c: Context) -> &'static str {
    match c {
        Context::Global => "Always",
        Context::Viewport => "No command running",
        Context::ActiveCommand => "During a command",
    }
}

impl KeyboardDialog {
    /// The window on `keymap`; `catalog` holds the name of every command.
    pub fn new(keymap: KeymapDocument, mut catalog: Vec<String>, platform: Platform) -> Self {
        catalog.sort_by_key(|c| c.to_ascii_lowercase());
        catalog.dedup();
        Self {
            keymap,
            platform,
            catalog,
            search: String::new(),
            filter: Filter::All,
            selected: None,
            scroll: 0,
            fits: 1,
            recording: None,
            taken: None,
            message: String::new(),
            request: None,
            hover: None,
            hits: Vec::new(),
        }
    }

    /// The keymap as edited so far.
    pub fn keymap(&self) -> &KeymapDocument {
        &self.keymap
    }

    /// Shows an imported keymap. It is used only after OK.
    pub fn set_keymap(&mut self, keymap: KeymapDocument) {
        self.keymap = keymap;
        self.selected = None;
        self.taken = None;
        self.scroll = 0;
    }

    pub fn take_request(&mut self) -> Option<Request> {
        self.request.take()
    }

    /// The next key press is the new shortcut ([`Self::record`]).
    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    /// Where a part was last painted (list coordinates, y up).
    pub fn rect_of(&self, part: KeyboardHit) -> Option<Rect> {
        self.hits.iter().find(|(_, h)| *h == part).map(|(r, _)| *r)
    }

    /// The bindings that share their keys and context with another one.
    fn conflicting(&self) -> BTreeSet<usize> {
        self.keymap
            .conflicts(self.platform)
            .into_iter()
            .flat_map(|c| c.bindings)
            .collect()
    }

    fn keys_text(&self, binding: usize) -> String {
        self.keymap.bindings[binding]
            .chord
            .resolve(self.platform)
            .display(self.platform)
    }

    /// The list as search and filter leave it, in the order of the names.
    pub fn rows(&self) -> Vec<Row> {
        let conflicts = self.conflicting();
        let find = self.search.trim().to_ascii_lowercase();
        let mut names: Vec<&str> = self.catalog.iter().map(String::as_str).collect();
        for b in &self.keymap.bindings {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(&b.command)) {
                names.push(&b.command);
            }
        }
        names.sort_by_key(|n| n.to_ascii_lowercase());
        let mut out = Vec::new();
        for name in names {
            let mut any = false;
            for (k, b) in self.keymap.bindings.iter().enumerate() {
                if !b.command.eq_ignore_ascii_case(name) {
                    continue;
                }
                any = true;
                let shown = match self.filter {
                    Filter::All => true,
                    Filter::Unassigned => false,
                    Filter::Conflicts => conflicts.contains(&k),
                };
                if shown
                    && (b.line().to_ascii_lowercase().contains(&find)
                        || self.keys_text(k).to_ascii_lowercase().contains(&find))
                {
                    out.push(Row {
                        command: name.to_string(),
                        binding: Some(k),
                    });
                }
            }
            if !any && self.filter != Filter::Conflicts && name.to_ascii_lowercase().contains(&find)
            {
                out.push(Row {
                    command: name.to_string(),
                    binding: None,
                });
            }
        }
        out
    }

    pub fn selected(&self) -> Option<&Row> {
        self.selected.as_ref()
    }

    /// Selects row `k` of [`Self::rows`] and scrolls it into view.
    pub fn select(&mut self, k: usize) {
        let rows = self.rows();
        let Some(row) = rows.get(k) else { return };
        self.selected = Some(row.clone());
        if k < self.scroll {
            self.scroll = k;
        } else if k >= self.scroll + self.fits {
            self.scroll = k + 1 - self.fits;
        }
    }

    /// The wheel: `rows` down (negative: up).
    pub fn wheel(&mut self, rows: i64) {
        let last = self.rows().len().saturating_sub(self.fits) as i64;
        self.scroll = (self.scroll as i64 + rows).clamp(0, last) as usize;
    }

    fn step(&mut self, down: bool) {
        let rows = self.rows();
        let at = self
            .selected
            .as_ref()
            .and_then(|s| rows.iter().position(|r| r == s));
        let k = match (at, down) {
            (None, _) => 0,
            (Some(k), true) => (k + 1).min(rows.len().saturating_sub(1)),
            (Some(k), false) => k.saturating_sub(1),
        };
        self.select(k);
    }

    fn start_recording(&mut self, how: Recording) {
        self.taken = None;
        if self.selected.is_none() {
            self.message = "Select a command first".into();
            return;
        }
        self.recording = Some(how);
        self.message = "Press the new shortcut; Esc keeps the old one".into();
    }

    /// The key press while recording. Keys the command line needs are refused with the
    /// reason, and recording goes on.
    pub fn record(&mut self, pressed: ResolvedChord) {
        let (Some(how), Some(row)) = (self.recording, self.selected.clone()) else {
            return;
        };
        let chord = KeyChord::from_pressed(pressed, self.platform);
        if chord == KeyChord::parse("Escape").unwrap_or(chord) {
            self.recording = None;
            self.message.clear();
            return;
        }
        let shown = pressed.display(self.platform);
        if chord == KeyChord::parse("Enter").unwrap_or(chord) {
            self.message = "Enter always belongs to the command line; press another".into();
            return;
        }
        if let Err(KeymapError::BarePrintableKey { .. }) = chord.validate_binding() {
            self.message = format!(
                "{shown} alone types on the command line; hold {} with it",
                if self.platform == Platform::MacOs {
                    "Cmd, Control, Option or Shift"
                } else {
                    "Ctrl, Alt or Shift"
                }
            );
            return;
        }
        self.recording = None;
        let own = match how {
            Recording::Replace => row.binding,
            Recording::Add => None,
        };
        let others: Vec<usize> = self
            .keymap
            .conflicts_for(self.platform, self.context(&row), chord)
            .into_iter()
            .filter(|k| Some(*k) != own)
            .collect();
        if let Some(&first) = others.first() {
            self.message = format!("{shown} is {}", self.keymap.bindings[first].line());
            self.taken = Some((how, chord, others));
            return;
        }
        self.assign(how, chord);
    }

    /// Where a shortcut of `row` works: as it does now, else always.
    fn context(&self, row: &Row) -> Context {
        row.binding
            .map_or(Context::Global, |k| self.keymap.bindings[k].context)
    }

    fn assign(&mut self, how: Recording, chord: KeyChord) {
        let Some(row) = self.selected.clone() else {
            return;
        };
        let mut binding = Binding::new(self.context(&row), chord, row.command.clone());
        // A shortcut that carries arguments (SetDisplayMode Shaded) keeps them.
        binding.arguments = row
            .binding
            .and_then(|k| self.keymap.bindings[k].arguments.clone());
        let done = match (how, row.binding) {
            (Recording::Replace, Some(k)) => self.keymap.reassign(k, chord).map(|()| k),
            _ => self
                .keymap
                .add(binding)
                .map(|()| self.keymap.bindings.len() - 1),
        };
        match done {
            Ok(k) => {
                self.selected = Some(Row {
                    command: row.command,
                    binding: Some(k),
                });
                self.message = match os_reserved(chord, self.platform) {
                    Some(why) => format!(
                        "{} is {why}; it may not reach Narwhal 3D",
                        self.keys_text(k)
                    ),
                    None => format!(
                        "{} is now {}",
                        self.keys_text(k),
                        self.keymap.bindings[k].line()
                    ),
                };
            }
            Err(e) => self.message = e.to_string(),
        }
    }

    fn reassign(&mut self) {
        let Some((how, chord, others)) = self.taken.take() else {
            return;
        };
        for k in others.into_iter().rev() {
            self.remove(k);
        }
        self.assign(how, chord);
    }

    /// Removes binding `k`; the selection keeps its own.
    fn remove(&mut self, k: usize) {
        self.keymap.remove(k);
        if let Some(b) = self.selected.as_mut().and_then(|r| r.binding.as_mut()) {
            if *b > k {
                *b -= 1;
            }
        }
    }

    fn clear(&mut self) {
        let Some(row) = self.selected.clone() else {
            self.message = "Select a command first".into();
            return;
        };
        let Some(k) = row.binding else {
            self.message = format!("{} has no shortcut", row.command);
            return;
        };
        self.message = format!("{} is free now", self.keys_text(k));
        self.keymap.remove(k);
        let left = self
            .keymap
            .bindings
            .iter()
            .position(|b| b.command.eq_ignore_ascii_case(&row.command));
        self.selected = Some(Row {
            command: row.command,
            binding: left,
        });
    }

    /// The command's shortcuts as the keymap this one started from has them.
    fn reset(&mut self) {
        let Some(row) = self.selected.clone() else {
            self.message = "Select a command first".into();
            return;
        };
        let base = self.keymap.base.unwrap_or(Preset::NarwhalDefault);
        let Ok(original) = base.document() else {
            return;
        };
        let of = |b: &Binding| b.command.eq_ignore_ascii_case(&row.command);
        self.keymap.bindings.retain(|b| !of(b));
        self.keymap
            .bindings
            .extend(original.bindings.into_iter().filter(of));
        self.selected = Some(Row {
            binding: self.keymap.bindings.iter().position(of),
            command: row.command.clone(),
        });
        self.message = format!("{} is as in {}", row.command, base.name());
        let conflicts = self.conflicting();
        let taken = |(k, b): (usize, &Binding)| of(b) && conflicts.contains(&k);
        if self.keymap.bindings.iter().enumerate().any(taken) {
            self.message += "; another command has the same keys (see Conflicts)";
        }
    }

    /// Always, only with no command running, or only during one.
    fn next_context(&mut self) {
        let Some(k) = self.selected.as_ref().and_then(|r| r.binding) else {
            self.message = "Select a shortcut first".into();
            return;
        };
        let b = &mut self.keymap.bindings[k];
        b.context = match b.context {
            Context::Global => Context::Viewport,
            Context::Viewport => Context::ActiveCommand,
            Context::ActiveCommand => Context::Global,
        };
        self.message = if self.conflicting().contains(&k) {
            "Another command has the same keys there (see Conflicts)".into()
        } else {
            String::new()
        };
    }

    fn press(&mut self, hit: KeyboardHit) -> Outcome {
        self.recording = None;
        if !matches!(hit, KeyboardHit::Reassign) {
            self.taken = None;
        }
        self.message.clear();
        match hit {
            KeyboardHit::Filter(f) => {
                self.filter = f;
                self.scroll = 0;
            }
            KeyboardHit::Preset(p) => match p.document() {
                Ok(d) => {
                    self.set_keymap(d);
                    self.message = format!("{}; OK uses it", p.name());
                }
                Err(e) => self.message = e.to_string(),
            },
            KeyboardHit::Row(k) => self.select(k),
            KeyboardHit::Record => self.start_recording(Recording::Replace),
            KeyboardHit::Add => self.start_recording(Recording::Add),
            KeyboardHit::Clear => self.clear(),
            KeyboardHit::Reset => self.reset(),
            KeyboardHit::Where => self.next_context(),
            KeyboardHit::Import => self.request = Some(Request::Import),
            KeyboardHit::Export => self.request = Some(Request::Export),
            KeyboardHit::Reassign => self.reassign(),
            KeyboardHit::Keep | KeyboardHit::Card => {}
            KeyboardHit::Ok => return Outcome::Keymap(Box::new(self.keymap.clone())),
            KeyboardHit::Cancel => return Outcome::Cancelled,
        }
        Outcome::Pending
    }

    pub(crate) fn event(&mut self, input: &DialogInput, height: f64) -> Outcome {
        let hit = |x: f64, y: f64| {
            self.hits
                .iter()
                .rev()
                .find(|(r, _)| r[0] <= x && x < r[2] && r[1] <= y && y < r[3])
                .map(|(_, t)| *t)
        };
        match input {
            DialogInput::Move { x, y } => {
                self.hover = hit(*x, height - *y);
                Outcome::Pending
            }
            DialogInput::Down { .. } => Outcome::Pending,
            DialogInput::Up { x, y } => match hit(*x, height - *y) {
                Some(KeyboardHit::Card) | None => Outcome::Pending,
                Some(part) => self.press(part),
            },
            DialogInput::Key(k) => match k {
                DialogKey::Enter if self.taken.is_some() => self.press(KeyboardHit::Reassign),
                DialogKey::Escape if self.taken.is_some() => self.press(KeyboardHit::Keep),
                DialogKey::Enter => self.press(KeyboardHit::Ok),
                DialogKey::Escape => Outcome::Cancelled,
                DialogKey::Up | DialogKey::Down => {
                    self.step(*k == DialogKey::Down);
                    Outcome::Pending
                }
                DialogKey::Delete => self.press(KeyboardHit::Clear),
                // No command has a space in its name.
                DialogKey::Char(' ') => self.press(KeyboardHit::Record),
                DialogKey::Char(c) => {
                    self.search.push(*c);
                    self.scroll = 0;
                    Outcome::Pending
                }
                DialogKey::Backspace => {
                    self.search.pop();
                    self.scroll = 0;
                    Outcome::Pending
                }
                _ => Outcome::Pending,
            },
        }
    }

    pub(crate) fn paint(
        &mut self,
        l: &mut DrawList,
        w: f64,
        h: f64,
        t: ThemeId,
        s: f64,
        measure: &mut Measure,
    ) -> Result<(), DrawListError> {
        let (pad, line, gap, font) = (16.0 * s, 26.0 * s, 6.0 * s, 12.0 * s);
        let row = 20.0 * s;
        let cw = (640.0 * s).min(w - 2.0 * pad).max(1.0);
        let ch = (560.0 * s).min(h - 2.0 * pad).max(1.0);
        let card = [
            ((w - cw) / 2.0).round(),
            ((h - ch) / 2.0).round(),
            ((w + cw) / 2.0).round(),
            ((h + ch) / 2.0).round(),
        ];
        let mut hits = vec![([0.0, 0.0, w, h], KeyboardHit::Card)];
        l.rect([0.0, 0.0, w, h], super::dialog::modal_scrim(t))?;
        l.rect(card, rgba(t, "BORDER_STRONG"))?;
        let inside = |r: Rect| [r[0] + 1.0, r[1] + 1.0, r[2] - 1.0, r[3] - 1.0];
        l.rect(inside(card), rgba(t, "PANEL_BG"))?;
        let (x0, x1) = (card[0] + pad, card[2] - pad);
        let hover = self.hover;
        // A line of buttons from the left; the pressed look for the ones that are on.
        let mut buttons = |l: &mut DrawList,
                           hits: &mut Vec<(Rect, KeyboardHit)>,
                           mut x: f64,
                           y: f64,
                           list: &[(&str, KeyboardHit, bool)]|
         -> Result<f64, DrawListError> {
            for &(text, hit, on) in list {
                let b = [x, y, x + measure(text, font) + 16.0 * s, y + line];
                button(l, t, b, on, hover == Some(hit), text, font, s)?;
                hits.push((b, hit));
                x = b[2] + gap;
            }
            Ok(x)
        };
        let mut y = card[3] - pad - 18.0 * s;
        let strong = rgba(t, "TEXT_STRONG");
        l.text(x0, y, 15.0 * s, 0, strong, b"Keyboard shortcuts")?;
        // The keymaps to start from; the current one's name when it is none of them.
        y -= gap + line;
        let base = self.keymap.base;
        let presets = Preset::ALL.map(|p| (p.name(), KeyboardHit::Preset(p), base == Some(p)));
        buttons(l, &mut hits, x0, y, &presets)?;
        // Search, then the filters.
        y -= gap + line;
        let filters = Filter::ALL.map(|f| (f.name(), KeyboardHit::Filter(f), self.filter == f));
        let field = [x0, y, x0 + (260.0 * s).min((x1 - x0) / 2.0), y + line];
        buttons(l, &mut hits, field[2] + gap, y, &filters)?;
        l.rect(field, rgba(t, "ACCENT"))?;
        l.rect(inside(field), rgba(t, "FIELD_BG"))?;
        let (search, tone) = if self.search.is_empty() {
            ("| Search a command or keys".to_string(), "TEXT_MUTED")
        } else {
            (format!("{}|", self.search), "TEXT")
        };
        let base_line = |r: Rect| (r[1] + r[3]) / 2.0 - font * 0.35;
        l.text(
            field[0] + 7.0 * s,
            base_line(field),
            font,
            0,
            rgba(t, tone),
            search.as_bytes(),
        )?;
        // From the bottom: Import, Export, Cancel, OK; the actions; the message.
        let foot = card[1] + pad;
        let files = [
            ("Import...", KeyboardHit::Import, false),
            ("Export...", KeyboardHit::Export, false),
        ];
        buttons(l, &mut hits, x0, foot, &files)?;
        let bw = 84.0 * s;
        for (k, (text, hit)) in [("OK", KeyboardHit::Ok), ("Cancel", KeyboardHit::Cancel)]
            .into_iter()
            .enumerate()
        {
            let right = x1 - k as f64 * (bw + gap);
            let b = [right - bw, foot, right, foot + line];
            button(l, t, b, k == 0, hover == Some(hit), text, font, s)?;
            hits.push((b, hit));
        }
        let act = foot + line + gap;
        if self.taken.is_some() {
            let answer = [
                ("Reassign", KeyboardHit::Reassign, true),
                ("Keep", KeyboardHit::Keep, false),
            ];
            buttons(l, &mut hits, x0, act, &answer)?;
        } else {
            let place = match self.selected.as_ref().and_then(|r| r.binding) {
                Some(k) => format!("Works: {}", where_text(self.keymap.bindings[k].context)),
                None => "Works: Always".to_string(),
            };
            let actions = [
                ("Record", KeyboardHit::Record, self.recording.is_some()),
                ("Add", KeyboardHit::Add, false),
                ("Clear", KeyboardHit::Clear, false),
                ("Reset", KeyboardHit::Reset, false),
                (place.as_str(), KeyboardHit::Where, false),
            ];
            buttons(l, &mut hits, x0, act, &actions)?;
        }
        let note = act + line + gap;
        let conflicts = self.conflicting();
        let (message, tone) = match (self.message.is_empty(), conflicts.len()) {
            (false, _) => (self.message.clone(), "TEXT_STRONG"),
            (true, 0) => (
                "Space records the selected command's shortcut".into(),
                "TEXT_MUTED",
            ),
            (true, n) => (format!("{n} shortcuts share their keys"), "AXIS_X"),
        };
        l.text(x0, note, font, 0, rgba(t, tone), message.as_bytes())?;
        // The list between them.
        let list = [x0, note + 18.0 * s, x1, y - gap];
        l.rect(list, rgba(t, "BORDER"))?;
        l.rect(inside(list), rgba(t, "LIST_BG"))?;
        let rows = self.rows();
        self.fits = (((list[3] - list[1] - 2.0) / row) as usize).max(1);
        self.scroll = self.scroll.min(rows.len().saturating_sub(self.fits));
        let columns = [0.0, 0.52, 0.74].map(|f| x0 + 8.0 * s + f * (x1 - x0));
        for (k, r) in rows.iter().enumerate().skip(self.scroll).take(self.fits) {
            let top = list[3] - 1.0 - (k - self.scroll) as f64 * row;
            let b = [list[0] + 1.0, top - row, list[2] - 1.0, top];
            if self.selected.as_ref() == Some(r) {
                l.rect(b, rgba(t, "ACCENT_SOFT"))?;
            } else if hover == Some(KeyboardHit::Row(k)) {
                l.rect(b, rgba(t, "TOOL_HOVER"))?;
            }
            let tone = match r.binding {
                Some(i) if conflicts.contains(&i) => "AXIS_X",
                _ => "TEXT",
            };
            let (name, keys, place) = match r.binding {
                Some(i) => {
                    let b = &self.keymap.bindings[i];
                    (b.line(), self.keys_text(i), where_text(b.context))
                }
                None => (r.command.clone(), String::new(), ""),
            };
            for (x, text) in columns.into_iter().zip([name.as_str(), &keys, place]) {
                if !text.is_empty() {
                    l.text(x, base_line(b), font, 0, rgba(t, tone), text.as_bytes())?;
                }
            }
            hits.push((b, KeyboardHit::Row(k)));
        }
        if rows.is_empty() {
            let text = match self.filter {
                Filter::Conflicts if self.search.is_empty() => "No conflicts",
                _ => "No command found",
            };
            let y = list[3] - row;
            l.text(
                columns[0],
                y,
                font,
                0,
                rgba(t, "TEXT_MUTED"),
                text.as_bytes(),
            )?;
        }
        self.hits = hits;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window() -> KeyboardDialog {
        let names = ["Move", "Copy", "Join", "Undo", "Line", "SetDisplayMode"];
        let names = names.map(String::from).to_vec();
        let keymap = Preset::NarwhalDefault.document().unwrap();
        let mut d = KeyboardDialog::new(keymap, names, Platform::Windows);
        paint(&mut d);
        d
    }

    fn paint(d: &mut KeyboardDialog) {
        let mut measure = |t: &str, px: f64| t.chars().count() as f64 * px * 0.6;
        let mut l = DrawList::new(1280, 800, 0).unwrap();
        d.paint(&mut l, 1280.0, 800.0, ThemeId::Dark, 1.0, &mut measure)
            .unwrap();
        l.finish().unwrap();
    }

    fn click(d: &mut KeyboardDialog, part: KeyboardHit) -> Outcome {
        paint(d);
        let r = d.rect_of(part).unwrap_or_else(|| panic!("{part:?} drawn"));
        let (x, y) = ((r[0] + r[2]) / 2.0, 800.0 - (r[1] + r[3]) / 2.0);
        d.event(&DialogInput::Up { x, y }, 800.0)
    }

    fn typed(d: &mut KeyboardDialog, text: &str) {
        for c in text.chars() {
            d.event(&DialogInput::Key(DialogKey::Char(c)), 800.0);
        }
    }

    fn pressed(text: &str) -> ResolvedChord {
        KeyChord::parse(text).unwrap().resolve(Platform::Windows)
    }

    /// Finds `command` by typing its name and selects its first row.
    fn find(d: &mut KeyboardDialog, command: &str) {
        d.search.clear();
        typed(d, command);
        let k = d.rows().iter().position(|r| r.command == command).unwrap();
        d.select(k);
    }

    fn keys_of(d: &KeyboardDialog, command: &str) -> Vec<String> {
        let all = &d.keymap().bindings;
        let of = all.iter().filter(|b| b.line() == command);
        of.map(|b| b.chord.text()).collect()
    }

    #[test]
    fn a_recorded_shortcut_is_in_the_keymap_that_ok_gives() {
        let mut d = window();
        find(&mut d, "Line");
        assert_eq!(d.selected().unwrap().binding, None);
        click(&mut d, KeyboardHit::Record);
        assert!(d.is_recording());
        d.record(pressed("Ctrl+Shift+L"));
        assert!(!d.is_recording());
        assert_eq!(keys_of(&d, "Line"), ["Primary+Shift+KeyL"]);
        // A second Record replaces it, Add keeps it.
        click(&mut d, KeyboardHit::Record);
        d.record(pressed("Alt+L"));
        assert_eq!(keys_of(&d, "Line"), ["Alt+KeyL"]);
        click(&mut d, KeyboardHit::Add);
        d.record(pressed("F7"));
        assert_eq!(keys_of(&d, "Line"), ["Alt+KeyL", "F7"]);
        let Outcome::Keymap(k) = click(&mut d, KeyboardHit::Ok) else {
            panic!("OK gives the keymap");
        };
        assert_eq!(*k, *d.keymap());
    }

    #[test]
    fn a_taken_shortcut_asks_and_only_reassign_takes_it() {
        let mut d = window();
        let before = d.keymap().clone();
        find(&mut d, "Line");
        click(&mut d, KeyboardHit::Record);
        d.record(pressed("Ctrl+J"));
        assert!(d.message.contains("is Join"), "{}", d.message);
        assert_eq!(*d.keymap(), before, "nothing changes before the answer");
        click(&mut d, KeyboardHit::Keep);
        assert_eq!(*d.keymap(), before);
        click(&mut d, KeyboardHit::Record);
        d.record(pressed("Ctrl+J"));
        click(&mut d, KeyboardHit::Reassign);
        assert_eq!(keys_of(&d, "Line"), ["Primary+KeyJ"]);
        assert!(keys_of(&d, "Join").is_empty());
        assert!(d.keymap().conflicts(Platform::Windows).is_empty());
    }

    /// Reassign removes a binding that stands before the selected one: the selected one
    /// must still be the one that changes.
    #[test]
    fn reassign_changes_the_selected_shortcut_when_an_earlier_one_goes() {
        let mut d = window();
        let all = &d.keymap().bindings;
        let at = |c: &str| all.iter().position(|b| b.line() == c).unwrap();
        assert!(at("Undo") < at("Join"));
        find(&mut d, "Join");
        click(&mut d, KeyboardHit::Record);
        d.record(pressed("Ctrl+Z"));
        click(&mut d, KeyboardHit::Reassign);
        assert_eq!(keys_of(&d, "Join"), ["Primary+KeyZ"]);
        assert!(keys_of(&d, "Undo").is_empty());
    }

    #[test]
    fn keys_the_command_line_needs_are_refused_with_the_reason() {
        let mut d = window();
        let before = d.keymap().clone();
        find(&mut d, "Line");
        click(&mut d, KeyboardHit::Record);
        d.record(pressed("Enter"));
        assert!(d.message.contains("Enter always"), "{}", d.message);
        assert!(d.is_recording(), "recording goes on");
        let letter = ResolvedChord {
            ctrl: false,
            ..pressed("Ctrl+L")
        };
        d.record(letter);
        assert!(d.message.contains("types on the command"), "{}", d.message);
        assert!(d.is_recording());
        d.record(pressed("Escape"));
        assert!(!d.is_recording());
        assert_eq!(*d.keymap(), before);
    }

    #[test]
    fn clear_and_reset_change_only_the_selected_command() {
        let mut d = window();
        let before = d.keymap().clone();
        find(&mut d, "Join");
        click(&mut d, KeyboardHit::Clear);
        assert!(keys_of(&d, "Join").is_empty());
        assert_eq!(d.keymap().bindings.len(), before.bindings.len() - 1);
        d.search.clear();
        click(&mut d, KeyboardHit::Filter(Filter::Unassigned));
        assert!(d.rows().iter().any(|r| r.command == "Join"));
        click(&mut d, KeyboardHit::Reset);
        assert_eq!(keys_of(&d, "Join"), ["Primary+KeyJ"]);
        assert_eq!(d.keymap().bindings.len(), before.bindings.len());
    }

    #[test]
    fn search_finds_names_and_keys_and_the_filters_narrow_the_list() {
        let mut d = window();
        typed(&mut d, "ctrl+j");
        let names: Vec<String> = d.rows().into_iter().map(|r| r.command).collect();
        assert_eq!(names, ["Join"]);
        d.search.clear();
        d.filter = Filter::Conflicts;
        assert!(d.rows().is_empty());
        // An imported file may hold the same keys twice.
        let mut twice = d.keymap().clone();
        let keys = KeyChord::parse("Primary+J").unwrap();
        twice
            .bindings
            .push(Binding::new(Context::Global, keys, "Line"));
        d.set_keymap(twice);
        let names: Vec<String> = d.rows().into_iter().map(|r| r.command).collect();
        assert_eq!(names, ["Join", "Line"]);
        paint(&mut d);
    }

    #[test]
    fn a_preset_replaces_the_list_and_a_shortcut_with_arguments_keeps_them() {
        let mut d = window();
        find(&mut d, "SetDisplayMode");
        let shown = d.selected().unwrap().binding.unwrap();
        let line = d.keymap().bindings[shown].line();
        click(&mut d, KeyboardHit::Record);
        d.record(pressed("Ctrl+Alt+Shift+F2"));
        assert_eq!(keys_of(&d, &line), ["Primary+Alt+Shift+F2"]);
        for p in Preset::ALL {
            click(&mut d, KeyboardHit::Preset(p));
            assert_eq!(d.keymap().bindings, p.document().unwrap().bindings);
        }
    }

    #[test]
    fn the_wheel_and_the_arrows_stay_inside_the_list() {
        let mut d = window();
        let n = d.rows().len();
        assert!(d.fits >= 5 && d.fits < 100);
        d.wheel(1000);
        assert_eq!(d.scroll, n.saturating_sub(d.fits));
        d.wheel(-1000);
        assert_eq!(d.scroll, 0);
        for _ in 0..n + 5 {
            d.event(&DialogInput::Key(DialogKey::Down), 800.0);
        }
        assert_eq!(d.selected(), d.rows().last());
        assert!(d.scroll + d.fits >= n);
        d.search = "no such command".into();
        d.event(&DialogInput::Key(DialogKey::Down), 800.0);
        paint(&mut d);
    }
}
