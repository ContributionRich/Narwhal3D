// SPDX-License-Identifier: GPL-3.0-or-later
//! A single- or multi-line text box over ui_core's `editor::TextField` (the Python app's
//! `textfield.TextField` semantics): caret, Shift-selection, Ctrl+A, cut/copy/paste,
//! mid-text insert/delete, and a press that places the caret under the pointer.
//!
//! The panels (Library search and forms, Bug Report, AI composer) own one each; the
//! host turns window keys into [`TextKey`]s and the panel draws with [`draw`].

use crate::{rgba, Measure, Rect};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::editor::TextField;

/// One editing key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextKey {
    Char(char),
    Backspace,
    Delete,
    Left {
        shift: bool,
    },
    Right {
        shift: bool,
    },
    Home {
        shift: bool,
    },
    End {
        shift: bool,
    },
    SelectAll,
    /// Ctrl+C / Ctrl+X: the host puts [`TextOutcome::Copy`] on the clipboard.
    Copy,
    Cut,
    Paste(String),
}

/// What a key did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextOutcome {
    /// The text changed.
    Edited,
    /// Only the caret/selection moved (or nothing happened).
    Moved,
    /// Copy / Cut: this text goes to the clipboard.
    Copy(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextBox {
    field: TextField,
}

impl Default for TextBox {
    fn default() -> Self {
        Self::new("", false, Some(256))
    }
}

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(|c| c as u32).collect()
}

fn selected(f: &TextField) -> String {
    f.selection()
        .map(|(a, z)| string(&f.text()[a..z]))
        .unwrap_or_default()
}

fn string(v: &[u32]) -> String {
    v.iter().filter_map(|&c| char::from_u32(c)).collect()
}

impl TextBox {
    pub fn new(text: &str, multiline: bool, max_chars: Option<i64>) -> Self {
        Self {
            field: TextField::new(&cps(text), multiline, max_chars),
        }
    }

    /// A multi-line box holding `text` exactly, characters that cannot be typed included
    /// (no-break spaces, joiners); the caret at the start.
    pub fn verbatim(text: &str) -> Self {
        let mut field = TextField::new(&[], true, None);
        field.assign_text(&cps(text));
        Self { field }
    }

    /// Puts the caret at character `k`; `shift` extends the selection.
    pub fn place(&mut self, k: usize, shift: bool) {
        self.field.set_caret(k as i64, shift);
    }

    pub fn text(&self) -> String {
        string(self.field.text())
    }

    pub fn is_empty(&self) -> bool {
        self.field.text().is_empty()
    }

    /// Replaces the text, caret at the end.
    pub fn set(&mut self, text: &str) {
        self.field.set_text(&cps(text));
    }

    /// The caret in characters.
    pub fn caret(&self) -> usize {
        self.field.caret()
    }

    /// The selected character range.
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.field.selection()
    }

    pub fn key(&mut self, key: TextKey) -> TextOutcome {
        let before = self.field.text().to_vec();
        let f = &mut self.field;
        match key {
            TextKey::Char(c) => {
                f.insert(&[c as u32]);
            }
            TextKey::Backspace => f.backspace(),
            TextKey::Delete => f.delete(),
            TextKey::Left { shift } => f.r#move(-1, shift),
            TextKey::Right { shift } => f.r#move(1, shift),
            TextKey::Home { shift } => f.home(shift),
            TextKey::End { shift } => f.end(shift),
            TextKey::SelectAll => f.select_all(),
            TextKey::Copy => {
                let s = selected(f);
                let s = if s.is_empty() { string(f.text()) } else { s };
                return TextOutcome::Copy(s);
            }
            TextKey::Cut => {
                // Read, then delete (the editor's read-then-delete protocol).
                let s = selected(f);
                f.delete_selection();
                return TextOutcome::Copy(s);
            }
            TextKey::Paste(s) => {
                f.insert(&cps(&s));
            }
        }
        if self.field.text() != before.as_slice() {
            TextOutcome::Edited
        } else {
            TextOutcome::Moved
        }
    }

    /// The text from character `start` on, one line (newlines shown as spaces), with
    /// the caret and selection shifted to match: a horizontally scrolled view.
    pub fn view(&self, start: usize) -> TextBox {
        let flat: String = self
            .text()
            .chars()
            .skip(start)
            .map(|c| if c == '\n' { ' ' } else { c })
            .collect();
        let mut v = TextBox::new(&flat, false, None);
        v.field.assign_caret(self.caret().saturating_sub(start));
        v.field
            .assign_anchor(self.field.anchor().map(|a| a.saturating_sub(start)));
        v
    }

    /// The first character to show so the caret fits `room` (window units).
    pub fn scroll_start(&self, room: f64, px: f64, measure: &mut Measure) -> usize {
        let text: Vec<char> = self.text().chars().collect();
        let caret = self.caret().min(text.len());
        let mut start = 0;
        while start < caret {
            let seg: String = text[start..caret].iter().collect();
            if measure(&seg, px) <= room {
                break;
            }
            start += 1;
        }
        start
    }

    /// A press at `x` (window units) over a box whose text starts at `x0`: the caret
    /// goes to the nearest character boundary; `shift` extends the selection.
    pub fn press(&mut self, x: f64, x0: f64, px: f64, shift: bool, measure: &mut Measure) {
        let text = self.text();
        let mut best = (0usize, f64::INFINITY);
        let mut prefix = String::new();
        for (k, c) in std::iter::once(None)
            .chain(text.chars().map(Some))
            .enumerate()
        {
            if let Some(c) = c {
                prefix.push(c);
            }
            let w = if prefix.is_empty() {
                0.0
            } else {
                measure(&prefix, px)
            };
            let d = (x0 + w - x).abs();
            if d < best.1 {
                best = (k, d);
            }
        }
        self.field.set_caret(best.0 as i64, shift);
    }
}

/// Draws `b` (one text line, clipped) at baseline `y`: selection highlight, the text,
/// and a caret bar when `focused`. `placeholder` shows muted when empty and unfocused.
#[allow(clippy::too_many_arguments)]
/// [`draw`] with explicit text, placeholder and caret colours (the Library panel
/// draws its placeholder in the text ink and an accent caret, like today's panel).
#[allow(clippy::too_many_arguments)]
pub fn draw_with(
    l: &mut DrawList,
    b: &TextBox,
    x: f64,
    y: f64,
    px: f64,
    focused: bool,
    placeholder: &str,
    ink: [f64; 4],
    placeholder_ink: [f64; 4],
    caret: [f64; 4],
    theme: narwhal_ui_core::theme::ThemeId,
    measure: &mut Measure,
) -> Result<(), DrawListError> {
    let text = b.text();
    if text.is_empty() && !focused {
        return l.text(x, y, px, 0, placeholder_ink, placeholder.as_bytes());
    }
    let at = |k: usize, measure: &mut Measure| {
        let s: String = text.chars().take(k).collect();
        if s.is_empty() {
            0.0
        } else {
            measure(&s, px)
        }
    };
    if let (true, Some((a, z))) = (focused, b.selection()) {
        let (xa, xz) = (x + at(a, measure), x + at(z, measure));
        l.rect(
            [xa, y - px * 0.35, xz, y + px * 0.95],
            rgba(theme, "ACCENT_SOFT"),
        )?;
    }
    l.text(x, y, px, 0, ink, text.as_bytes())?;
    if focused {
        let cx = x + at(b.caret(), measure);
        l.rect([cx, y - px * 0.3, cx + px / 11.0, y + px * 0.95], caret)?;
    }
    Ok(())
}

pub fn draw(
    l: &mut DrawList,
    b: &TextBox,
    x: f64,
    y: f64,
    px: f64,
    focused: bool,
    placeholder: &str,
    theme: narwhal_ui_core::theme::ThemeId,
    measure: &mut Measure,
) -> Result<(), DrawListError> {
    let text = b.text();
    if text.is_empty() && !focused {
        return l.text(
            x,
            y,
            px,
            0,
            rgba(theme, "TEXT_MUTED"),
            placeholder.as_bytes(),
        );
    }
    let at = |k: usize, measure: &mut Measure| {
        let s: String = text.chars().take(k).collect();
        if s.is_empty() {
            0.0
        } else {
            measure(&s, px)
        }
    };
    if let (true, Some((a, z))) = (focused, b.selection()) {
        let (xa, xz) = (x + at(a, measure), x + at(z, measure));
        let sel: Rect = [xa, y - px * 0.35, xz, y + px * 0.95];
        l.rect(sel, rgba(theme, "ACCENT_SOFT"))?;
    }
    l.text(x, y, px, 0, rgba(theme, "TEXT"), text.as_bytes())?;
    if focused {
        let cx = x + at(b.caret(), measure);
        l.rect(
            [cx, y - px * 0.3, cx + 1.0, y + px * 0.95],
            rgba(theme, "TEXT"),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mid_text_edit_selection_and_clipboard() {
        let mut b = TextBox::new("chair", false, Some(256));
        assert_eq!(b.caret(), 5);
        b.key(TextKey::Left { shift: false });
        b.key(TextKey::Left { shift: false });
        assert_eq!(b.key(TextKey::Char('X')), TextOutcome::Edited);
        assert_eq!(b.text(), "chaXir", "inserted mid-text, not appended");
        b.key(TextKey::Home { shift: false });
        b.key(TextKey::Right { shift: true });
        b.key(TextKey::Right { shift: true });
        assert_eq!(b.selection(), Some((0, 2)));
        assert_eq!(b.key(TextKey::Cut), TextOutcome::Copy("ch".into()));
        assert_eq!(b.text(), "aXir");
        b.key(TextKey::End { shift: false });
        b.key(TextKey::Paste("ch".into()));
        assert_eq!(b.text(), "aXirch");
        b.key(TextKey::SelectAll);
        b.key(TextKey::Char('z'));
        assert_eq!(b.text(), "z", "typing replaces the selection");
        b.key(TextKey::Home { shift: false });
        b.key(TextKey::Delete);
        assert_eq!(b.text(), "");
    }

    #[test]
    fn press_places_the_caret_under_the_pointer() {
        let mut b = TextBox::new("abcd", false, None);
        let mut m = |t: &str, _: f64| t.chars().count() as f64 * 10.0;
        b.press(100.0 + 21.0, 100.0, 12.0, false, &mut m);
        assert_eq!(b.caret(), 2);
        b.press(100.0 + 39.0, 100.0, 12.0, true, &mut m);
        assert_eq!(b.selection(), Some((2, 4)));
    }
}
