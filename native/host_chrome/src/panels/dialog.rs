// SPDX-License-Identifier: GPL-3.0-or-later
//! Modal dialogs the native host shows over everything:
//!
//! * [`Dialog::Question`]: the in-app question ("Save changes to ...?"), laid out,
//!   driven and drawn by ui_core `question_dialog` (Cancel / No / Yes, Yes primary;
//!   Enter answers the focused button, Esc cancels, Y / N answer directly).
//! * [`Dialog::Units`]: model units and absolute tolerance (MEASURED Units help:
//!   "Model units", "Absolute tolerance"; when the unit system changes the reference
//!   application asks whether to scale the geometry -- the host asks that with a
//!   Question). Layout is OURS.
//!
//! A dialog owns its interaction state and returns an [`Outcome`]; the host applies it
//! through its document services. Input takes WINDOW coordinates (y down), as
//! [`crate::Input`] does; painting uses list coordinates (y up).

use crate::{rgba, Measure, Rect};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::question_dialog as qd;
use narwhal_ui_core::rebuild_popup::{RebuildPopupError, Rect as QRect};
use narwhal_ui_core::theme::ThemeId;
use serde_json::Value;

/// A key a dialog reacts to.
#[derive(Clone, Debug, PartialEq)]
pub enum DialogKey {
    Enter,
    Escape,
    Tab {
        shift: bool,
    },
    Left,
    Right,
    /// Caret keys for multi-line text (the Bug Report box).
    Up,
    Down,
    Home,
    End,
    Delete,
    Backspace,
    /// A typed character (no Ctrl/Cmd held).
    Char(char),
}

/// Dialog input in WINDOW coordinates (origin top-left, y down).
#[derive(Clone, Debug, PartialEq)]
pub enum DialogInput {
    Move { x: f64, y: f64 },
    Down { x: f64, y: f64 },
    Up { x: f64, y: f64 },
    Key(DialogKey),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    Cancel,
}

/// What the dialog decided.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Still open (repaint if it changed).
    Pending,
    /// A question was answered (Cancel included).
    Answer(Answer),
    /// The Units dialog's OK: the unit system (openNURBS `ON::LengthUnitSystem`) and
    /// the absolute tolerance in those units.
    Units { units: u32, tolerance: f64 },
    /// The Rebuild dialog's OK: the settings to rebuild with.
    Rebuild(narwhal_ui_core::rebuild_popup::Draft),
    /// The Print dialog's Print: the settings to print with.
    Print(super::print_dialog::PrintSettings),
    /// The colour dialog's OK: the colour to apply.
    Color([u8; 3]),
    /// The Options window's OK: AutoSave minutes (0 = off) and recovery copies kept.
    Options {
        minutes: i64,
        keep: i64,
        gizmo: bool,
        /// OURS (#1617): also show the axis gizmo in parallel panes (opt-in).
        gizmo_all_panes: bool,
        /// The compact layout preset (#1815).
        compact: bool,
        /// Category names under the toolbar icons (#1815).
        labels: bool,
    },
    /// The Options window's Keyboard button: the keyboard shortcuts instead.
    Keyboard,
    /// The keyboard shortcuts' OK: the keymap to save and use.
    Keymap(Box<narwhal_ui_core::user_keymap::KeymapDocument>),
    /// The Document Notes window's OK: the text when it was edited, and the lock.
    Notes { text: Option<String>, locked: bool },
    /// A one-field value dialog's OK: the field's text.
    Value(String),
    /// The Units, Rebuild or Print dialog was cancelled.
    Cancelled,
}

/// The unit systems the Units dialog offers: `(name, ON::LengthUnitSystem)`, MEASURED
/// opennurbs_defines.h; names as the Units help's distance-unit list spells them.
pub const UNITS: [(&str, u32); 10] = [
    ("Microns", 1),
    ("Millimeters", 2),
    ("Centimeters", 3),
    ("Meters", 4),
    ("Kilometers", 5),
    ("Microinches", 6),
    ("Mils", 7),
    ("Inches", 8),
    ("Feet", 9),
    ("Miles", 10),
];

/// The name of a unit system, or None for one the dialog does not offer.
pub fn unit_name(units: u32) -> Option<&'static str> {
    UNITS.iter().find(|(_, u)| *u == units).map(|(n, _)| *n)
}

#[derive(Debug)]
pub struct Question {
    spec: qd::Spec,
    state: qd::State,
    buttons: [QRect; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Units {
    /// Index into [`UNITS`].
    pub choice: usize,
    /// The tolerance field's text.
    pub tolerance: String,
    /// Why OK was refused ("" when it was not).
    pub error: String,
    hover: Option<UnitsHit>,
    hits: Vec<(Rect, UnitsHit)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UnitsHit {
    Unit(usize),
    Field,
    Ok,
    Cancel,
    Card,
}

#[derive(Debug)]
pub enum Dialog {
    Question(Question),
    Units(Units),
    Rebuild(Box<super::rebuild_dialog::Rebuild>),
    Print(Box<super::print_dialog::Print>),
    Color(super::color_dialog::ColorDialog),
    Options(super::options_dialog::OptionsDialog),
    Keyboard(Box<super::keyboard_dialog::KeyboardDialog>),
    Value(ValueDialog),
    Notes(Box<super::notes_dialog::NotesDialog>),
}

/// A one-field dialog (Blender `invoke_props_dialog` with a label and one property, as
/// today's status-bar "Absolute Tolerance > Custom…"): heading, a line of text, the
/// field and OK. Enter is OK, Escape or a click outside the card cancels.
#[derive(Clone, Debug, PartialEq)]
pub struct ValueDialog {
    pub heading: String,
    pub note: String,
    pub label: String,
    pub text: String,
    hits: Vec<(Rect, ValueHit)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ValueHit {
    Ok,
    Card,
    Outside,
}

const UNITS_W: f64 = 360.0; // OURS
const UNITS_PAD: f64 = 18.0; // OURS
const UNITS_ROW: f64 = 28.0; // OURS
const UNITS_GAP: f64 = 6.0; // OURS
const UNITS_FONT: f64 = 12.0; // OURS

impl Dialog {
    /// Rebuild only (P-H7): Ctrl+A/C/X/V and Shift-selection keys for its fields.
    /// Some(text): put it on the clipboard. Other dialogs ignore these.
    pub fn edit_key(&mut self, kind: &str, text: &str, shift: bool) -> Option<String> {
        match self {
            Dialog::Rebuild(r) => r.edit(kind, text, shift),
            _ => None,
        }
    }

    /// A question with its own button labels (Cancel, No, Yes order).
    pub fn question_labelled(heading: &str, body: &str, labels: [&str; 3]) -> Self {
        let mut d = Self::question(heading, body);
        if let Dialog::Question(q) = &mut d {
            q.spec.labels = labels.map(str::to_owned);
        }
        d
    }

    /// A question with Cancel / No / Yes (Yes is the primary, rightmost button).
    pub fn question(heading: &str, body: &str) -> Self {
        Dialog::Question(Question {
            spec: qd::Spec {
                w: 1.0,
                h: 1.0,
                scale: 1.0,
                heading: heading.to_string(),
                body: body.to_string(),
                labels: ["Cancel".into(), "No".into(), "Yes".into()],
            },
            state: qd::State::default(),
            buttons: [QRect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            }; 3],
        })
    }

    /// A question whose Yes / No buttons carry the given labels (Cancel stays Cancel);
    /// Y / N / Esc still answer it.
    pub fn question_labeled(heading: &str, body: &str, yes: &str, no: &str) -> Self {
        let mut d = Dialog::question(heading, body);
        if let Dialog::Question(q) = &mut d {
            q.spec.labels = ["Cancel".into(), no.into(), yes.into()];
        }
        d
    }

    /// The Units dialog showing the document's unit system and tolerance. A unit
    /// system the dialog does not list opens on Millimeters (OURS) -- the field and
    /// the list then show what OK would set.
    pub fn units(units: u32, tolerance: f64) -> Self {
        let choice = UNITS.iter().position(|(_, u)| *u == units).unwrap_or(1);
        Dialog::Units(Units {
            choice,
            tolerance: format!("{tolerance}"),
            error: String::new(),
            hover: None,
            hits: Vec::new(),
        })
    }

    /// A one-field value dialog with `text` prefilled.
    pub fn value(heading: &str, note: &str, label: &str, text: &str) -> Self {
        Dialog::Value(ValueDialog {
            heading: heading.into(),
            note: note.into(),
            label: label.into(),
            text: text.into(),
            hits: Vec::new(),
        })
    }

    /// A question's body text and its Cancel / No / Yes labels (None: not a question).
    pub fn question_text(&self) -> Option<(&str, &[String; 3])> {
        match self {
            Dialog::Question(q) => Some((&q.spec.body, &q.spec.labels)),
            Dialog::Units(_)
            | Dialog::Rebuild(_)
            | Dialog::Print(_)
            | Dialog::Color(_)
            | Dialog::Options(_)
            | Dialog::Keyboard(_)
            | Dialog::Value(_)
            | Dialog::Notes(_) => None,
        }
    }

    /// The question's heading, for the host's log and tests.
    pub fn heading(&self) -> &str {
        match self {
            Dialog::Question(q) => &q.spec.heading,
            Dialog::Units(_) => "Units and tolerances",
            Dialog::Rebuild(_) => "Rebuild",
            Dialog::Print(_) => "Print",
            Dialog::Color(_) => "Layer Color",
            Dialog::Options(_) => "Options",
            Dialog::Keyboard(_) => "Keyboard shortcuts",
            Dialog::Value(v) => &v.heading,
            Dialog::Notes(_) => super::notes_dialog::HEADING,
        }
    }

    /// Paints the dialog (a scrim over the whole window, then the card) and records
    /// its boxes for input.
    pub fn paint(
        &mut self,
        l: &mut DrawList,
        width: u32,
        height: u32,
        theme: ThemeId,
        scale: f64,
        measure: &mut Measure,
    ) -> Result<(), DrawListError> {
        let (w, h) = (width as f64, height as f64);
        match self {
            Dialog::Question(q) => {
                q.spec.w = w.max(1.0);
                q.spec.h = h.max(1.0);
                q.spec.scale = scale;
                let mut m =
                    |t: &str, px: f64| -> Result<f64, RebuildPopupError> { Ok(measure(t, px)) };
                let Ok(lay) = qd::layout(&q.spec, &mut m) else {
                    return Ok(());
                };
                q.buttons = lay.buttons;
                let dark = matches!(theme, ThemeId::Dark);
                let mut card = false;
                for op in qd::draw_list(&q.spec, &lay, q.state, dark) {
                    paint_op(l, theme, &op, &mut card)?;
                }
                Ok(())
            }
            Dialog::Units(u) => u.paint(l, w, h, theme, scale, measure),
            Dialog::Rebuild(r) => r.paint(l, w, h, theme, scale),
            Dialog::Print(p) => p.paint(l, w, h, theme, scale),
            Dialog::Color(c) => c.paint(l, w, h, theme, scale, measure),
            Dialog::Options(o) => o.paint(l, w, h, theme, scale, measure),
            Dialog::Keyboard(k) => k.paint(l, w, h, theme, scale, measure),
            Dialog::Value(v) => v.paint(l, w, h, theme, scale, measure),
            Dialog::Notes(n) => n.paint(l, w, h, theme, scale, measure),
        }
    }

    /// One input event. `height` is the window height (to flip y).
    pub fn event(&mut self, input: &DialogInput, height: f64) -> Outcome {
        match self {
            Dialog::Question(q) => q.event(input, height),
            Dialog::Units(u) => u.event(input, height),
            Dialog::Rebuild(r) => r.event(input, height),
            Dialog::Print(p) => p.event(input, height),
            Dialog::Color(c) => c.event(input, height),
            Dialog::Options(o) => o.event(input, height),
            Dialog::Keyboard(k) => k.event(input, height),
            Dialog::Value(v) => v.event(input, height),
            Dialog::Notes(n) => n.event(input, height),
        }
    }
}

impl Question {
    fn event(&mut self, input: &DialogInput, height: f64) -> Outcome {
        let mut text = String::new();
        let (kind, value, x, y, shift) = match input {
            DialogInput::Move { x, y } => ("MOUSEMOVE", "NOTHING", *x, height - *y, false),
            DialogInput::Down { x, y } => ("LEFTMOUSE", "PRESS", *x, height - *y, false),
            DialogInput::Up { x, y } => ("LEFTMOUSE", "RELEASE", *x, height - *y, false),
            DialogInput::Key(k) => {
                let (kind, shift) = match k {
                    DialogKey::Enter => ("RET", false),
                    DialogKey::Escape => ("ESC", false),
                    DialogKey::Tab { shift } => ("TAB", *shift),
                    DialogKey::Left => ("LEFT_ARROW", false),
                    DialogKey::Right => ("RIGHT_ARROW", false),
                    DialogKey::Up => ("UP_ARROW", false),
                    DialogKey::Down => ("DOWN_ARROW", false),
                    DialogKey::Home => ("HOME", false),
                    DialogKey::End => ("END", false),
                    DialogKey::Delete => ("DEL", false),
                    DialogKey::Backspace => ("BACK_SPACE", false),
                    DialogKey::Char(c) => {
                        text.push(*c);
                        ("TEXTINPUT", false)
                    }
                };
                (kind, "PRESS", -1.0, -1.0, shift)
            }
        };
        let event = qd::Event {
            kind,
            value,
            text: &text,
            x,
            y,
            shift,
            modifier: false,
            repeat: false,
        };
        let (next, answer, _) = qd::handle(self.state, &event, &self.buttons, &self.spec.labels);
        self.state = next;
        match answer {
            Some("yes") => Outcome::Answer(Answer::Yes),
            Some("no") => Outcome::Answer(Answer::No),
            Some(_) => Outcome::Answer(Answer::Cancel),
            None => Outcome::Pending,
        }
    }
}

impl ValueDialog {
    fn event(&mut self, input: &DialogInput, height: f64) -> Outcome {
        let hit = |x: f64, y: f64| {
            self.hits
                .iter()
                .rev()
                .find(|(r, _)| r[0] <= x && x < r[2] && r[1] <= y && y < r[3])
                .map(|(_, t)| *t)
        };
        match input {
            DialogInput::Up { x, y } => match hit(*x, height - *y) {
                Some(ValueHit::Ok) => Outcome::Value(self.text.clone()),
                Some(ValueHit::Outside) => Outcome::Cancelled,
                _ => Outcome::Pending,
            },
            DialogInput::Key(DialogKey::Enter) => Outcome::Value(self.text.clone()),
            DialogInput::Key(DialogKey::Escape) => Outcome::Cancelled,
            DialogInput::Key(DialogKey::Backspace) => {
                self.text.pop();
                Outcome::Pending
            }
            DialogInput::Key(DialogKey::Char(c)) => {
                self.text.push(*c);
                Outcome::Pending
            }
            _ => Outcome::Pending,
        }
    }

    fn paint(
        &mut self,
        l: &mut DrawList,
        w: f64,
        h: f64,
        t: ThemeId,
        s: f64,
        measure: &mut Measure,
    ) -> Result<(), DrawListError> {
        // MEASURED ui.py: `invoke_props_dialog(self, width=280)`.
        let (pad, row, font) = (UNITS_PAD * s, UNITS_ROW * s, UNITS_FONT * s);
        let cw = (280.0 * s).min(w - 2.0 * pad).max(1.0);
        let ch = pad * 2.0 + 22.0 * s + 20.0 * s + row + UNITS_GAP * s + row;
        let card = [
            ((w - cw) / 2.0).round(),
            ((h - ch) / 2.0).round(),
            ((w + cw) / 2.0).round(),
            ((h + ch) / 2.0).round(),
        ];
        let mut hits = vec![
            ([0.0, 0.0, w, h], ValueHit::Outside),
            (card, ValueHit::Card),
        ];
        l.rect(card, rgba(t, "BORDER_STRONG"))?;
        l.rect(
            [card[0] + 1.0, card[1] + 1.0, card[2] - 1.0, card[3] - 1.0],
            rgba(t, "PANEL_BG"),
        )?;
        let (x0, x1) = (card[0] + pad, card[2] - pad);
        let mut y = card[3] - pad - 22.0 * s;
        l.text(
            x0,
            y + 4.0 * s,
            13.0 * s,
            0,
            rgba(t, "TEXT_STRONG"),
            self.heading.as_bytes(),
        )?;
        y -= 20.0 * s;
        l.text(
            x0,
            y + 5.0 * s,
            font,
            0,
            rgba(t, "TEXT_MUTED"),
            self.note.as_bytes(),
        )?;
        y -= row;
        let lw = measure(&self.label, font) + 10.0 * s;
        l.text(
            x0,
            y + 8.0 * s,
            font,
            0,
            rgba(t, "TEXT"),
            self.label.as_bytes(),
        )?;
        let field = [x0 + lw, y, x1, y + row - 4.0 * s];
        l.rect(field, rgba(t, "BORDER"))?;
        l.rect(
            [
                field[0] + 1.0,
                field[1] + 1.0,
                field[2] - 1.0,
                field[3] - 1.0,
            ],
            rgba(t, "FIELD_BG"),
        )?;
        l.text(
            field[0] + 6.0 * s,
            y + 8.0 * s,
            font,
            0,
            rgba(t, "TEXT"),
            self.text.as_bytes(),
        )?;
        y -= UNITS_GAP * s + row;
        let ok = [x0, y, x1, y + row - 4.0 * s];
        l.rect(ok, rgba(t, "ACCENT"))?;
        let tw = measure("OK", font);
        l.text(
            (ok[0] + ok[2] - tw) / 2.0,
            y + 8.0 * s,
            font,
            0,
            rgba(t, "BAR_TEXT_STRONG"),
            b"OK",
        )?;
        hits.push((ok, ValueHit::Ok));
        self.hits = hits;
        Ok(())
    }
}

impl Units {
    fn hit(&self, x: f64, y: f64) -> Option<UnitsHit> {
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| r[0] <= x && x < r[2] && r[1] <= y && y < r[3])
            .map(|(_, t)| *t)
    }

    /// OK: the tolerance must be a positive number (as the document requires).
    fn ok(&mut self) -> Outcome {
        match self.tolerance.trim().parse::<f64>() {
            Ok(t) if t > 0.0 && t.is_finite() => Outcome::Units {
                units: UNITS[self.choice].1,
                tolerance: t,
            },
            _ => {
                self.error = "The tolerance must be a positive number".into();
                Outcome::Pending
            }
        }
    }

    fn event(&mut self, input: &DialogInput, height: f64) -> Outcome {
        match input {
            DialogInput::Move { x, y } => {
                self.hover = self.hit(*x, height - *y);
                Outcome::Pending
            }
            DialogInput::Down { .. } => Outcome::Pending,
            DialogInput::Up { x, y } => match self.hit(*x, height - *y) {
                Some(UnitsHit::Unit(k)) => {
                    self.choice = k;
                    Outcome::Pending
                }
                Some(UnitsHit::Ok) => self.ok(),
                Some(UnitsHit::Cancel) => Outcome::Cancelled,
                _ => Outcome::Pending,
            },
            DialogInput::Key(k) => match k {
                DialogKey::Enter => self.ok(),
                DialogKey::Escape => Outcome::Cancelled,
                DialogKey::Backspace => {
                    self.tolerance.pop();
                    self.error.clear();
                    Outcome::Pending
                }
                DialogKey::Char(c)
                    if c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '-' | '+') =>
                {
                    self.tolerance.push(*c);
                    self.error.clear();
                    Outcome::Pending
                }
                DialogKey::Left | DialogKey::Tab { shift: true } => {
                    self.choice = self.choice.saturating_sub(1);
                    Outcome::Pending
                }
                DialogKey::Right | DialogKey::Tab { shift: false } => {
                    self.choice = (self.choice + 1).min(UNITS.len() - 1);
                    Outcome::Pending
                }
                DialogKey::Char(_)
                | DialogKey::Up
                | DialogKey::Down
                | DialogKey::Home
                | DialogKey::End
                | DialogKey::Delete => Outcome::Pending,
            },
        }
    }

    fn paint(
        &mut self,
        l: &mut DrawList,
        w: f64,
        h: f64,
        t: ThemeId,
        s: f64,
        measure: &mut Measure,
    ) -> Result<(), DrawListError> {
        let pad = UNITS_PAD * s;
        let row = UNITS_ROW * s;
        let gap = UNITS_GAP * s;
        let font = UNITS_FONT * s;
        let cw = (UNITS_W * s).min(w - 2.0 * pad).max(1.0);
        let cols = 2usize;
        let unit_rows = UNITS.len().div_ceil(cols);
        let ch = pad * 2.0
            + 22.0 * s // heading
            + 20.0 * s // "Model units"
            + unit_rows as f64 * (row + gap)
            + 20.0 * s // "Absolute tolerance"
            + row
            + 18.0 * s // error line
            + row; // buttons
        let card = [
            ((w - cw) / 2.0).round(),
            ((h - ch) / 2.0).round(),
            ((w + cw) / 2.0).round(),
            ((h + ch) / 2.0).round(),
        ];
        let mut hits = vec![([0.0, 0.0, w, h], UnitsHit::Card)];
        let scrim = modal_scrim(t);
        l.rect([0.0, 0.0, w, h], scrim)?;
        l.rect(card, rgba(t, "BORDER_STRONG"))?;
        l.rect(
            [card[0] + 1.0, card[1] + 1.0, card[2] - 1.0, card[3] - 1.0],
            rgba(t, "PANEL_BG"),
        )?;
        let x0 = card[0] + pad;
        let x1 = card[2] - pad;
        let mut y = card[3] - pad;
        y -= 22.0 * s;
        l.text(
            x0,
            y + 4.0 * s,
            15.0 * s,
            0,
            rgba(t, "TEXT_STRONG"),
            b"Units and tolerances",
        )?;
        y -= 20.0 * s;
        l.text(
            x0,
            y + 5.0 * s,
            font,
            0,
            rgba(t, "TEXT_MUTED"),
            b"Model units",
        )?;
        let cell = (x1 - x0 - gap) / cols as f64;
        for (k, (name, _)) in UNITS.iter().enumerate() {
            let (r, c) = (k / cols, k % cols);
            let bx = x0 + c as f64 * (cell + gap);
            let by1 = y - r as f64 * (row + gap);
            let b = [bx, by1 - row, bx + cell, by1];
            let on = k == self.choice;
            let hover = self.hover == Some(UnitsHit::Unit(k));
            button(l, t, b, on, hover, name, font, s)?;
            hits.push((b, UnitsHit::Unit(k)));
        }
        y -= unit_rows as f64 * (row + gap);
        y -= 20.0 * s;
        l.text(
            x0,
            y + 5.0 * s,
            font,
            0,
            rgba(t, "TEXT_MUTED"),
            b"Absolute tolerance",
        )?;
        let field = [x0, y - row, x1, y];
        l.rect(field, rgba(t, "ACCENT"))?;
        l.rect(
            [
                field[0] + 1.0,
                field[1] + 1.0,
                field[2] - 1.0,
                field[3] - 1.0,
            ],
            rgba(t, "FIELD_BG"),
        )?;
        let shown = format!("{}|", self.tolerance);
        l.text(
            field[0] + 7.0 * s,
            (field[1] + field[3]) / 2.0 - font * 0.35,
            font,
            0,
            rgba(t, "TEXT"),
            shown.as_bytes(),
        )?;
        hits.push((field, UnitsHit::Field));
        y -= row + 18.0 * s;
        if !self.error.is_empty() {
            l.text(
                x0,
                y + 4.0 * s,
                11.0 * s,
                0,
                rgba(t, "AXIS_X"),
                self.error.as_bytes(),
            )?;
        }
        let bw = (84.0 * s).max(measure("Cancel", font) + 24.0 * s);
        let ok = [x1 - bw, card[1] + pad, x1, card[1] + pad + row];
        let cancel = [ok[0] - gap - bw, ok[1], ok[0] - gap, ok[3]];
        button(
            l,
            t,
            cancel,
            false,
            self.hover == Some(UnitsHit::Cancel),
            "Cancel",
            font,
            s,
        )?;
        button(
            l,
            t,
            ok,
            true,
            self.hover == Some(UnitsHit::Ok),
            "OK",
            font,
            s,
        )?;
        hits.push((cancel, UnitsHit::Cancel));
        hits.push((ok, UnitsHit::Ok));
        self.hits = hits;
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn button(
    l: &mut DrawList,
    t: ThemeId,
    b: Rect,
    on: bool,
    hover: bool,
    text: &str,
    font: f64,
    s: f64,
) -> Result<(), DrawListError> {
    l.rect(b, rgba(t, if on { "ACCENT" } else { "BORDER" }))?;
    l.rect(
        [b[0] + 1.0, b[1] + 1.0, b[2] - 1.0, b[3] - 1.0],
        rgba(
            t,
            if on {
                "ACCENT_SOFT"
            } else if hover {
                "TOOL_HOVER"
            } else {
                "LIST_BG"
            },
        ),
    )?;
    l.text(
        b[0] + 8.0 * s,
        (b[1] + b[3]) / 2.0 - font * 0.35,
        font,
        0,
        rgba(t, if on { "RAIL_ACTIVE_TEXT" } else { "TEXT" }),
        text.as_bytes(),
    )
}

/// MEASURED today's modal scrim (rebuild_popup.py `_palette`, a Save-changes pair:
/// viewport 240 -> 171): rgb(18, 27, 41) at 31 % in Light, black at 56 % in Dark.
pub(crate) fn modal_scrim(t: ThemeId) -> [f64; 4] {
    match t {
        ThemeId::Light => [18.0 / 255.0, 27.0 / 255.0, 41.0 / 255.0, 0.31],
        _ => [0.0, 0.0, 0.0, 0.56],
    }
}

/// A ui_core palette name (`question_dialog::draw_list`) as a theme colour.
fn colour(t: ThemeId, v: &Value) -> Option<[f64; 4]> {
    let (name, alpha) = match v {
        Value::String(s) => (s.as_str(), 1.0),
        Value::Array(a) => (a.first()?.as_str()?, a.get(1)?.as_f64()?),
        _ => return None,
    };
    let mut c = match name {
        "scrim" => return Some(modal_scrim(t)),
        "panel" => rgba(t, "PANEL_BG"),
        "border_strong" => rgba(t, "BORDER_STRONG"),
        "text_strong" => rgba(t, "TEXT_STRONG"),
        "text_muted" => rgba(t, "TEXT_MUTED"),
        "accent" => rgba(t, "ACCENT"),
        "on_accent" => [1.0, 1.0, 1.0, 1.0],
        "chip" => rgba(t, "CHIP_BG"),
        "white" => [1.0, 1.0, 1.0, 1.0],
        "shadow" => [0.0, 0.0, 0.0, 1.0],
        _ => rgba(t, "TEXT"),
    };
    c[3] = alpha;
    Some(c)
}

/// One `question_dialog::draw_list` command into the draw list. Rounded boxes paint
/// as plain boxes (the list has no rounded primitive yet). `card`: the card was drawn.
fn paint_op(
    l: &mut DrawList,
    t: ThemeId,
    op: &Value,
    card: &mut bool,
) -> Result<(), DrawListError> {
    let Some(a) = op.as_array() else {
        return Ok(());
    };
    let f = |k: usize| a.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    match a.first().and_then(Value::as_str) {
        Some("rect") => {
            if let Some(c) = a.get(5).and_then(|v| colour(t, v)) {
                l.rect([f(1), f(2), f(3), f(4)], c)?;
            }
        }
        Some("round") => {
            let r = [f(1), f(2), f(3), f(4)];
            let border = a.get(7).and_then(|v| colour(t, v));
            let fill = a.get(6).and_then(|v| colour(t, v));
            // The soft shadow rings before the card are decoration (alpha rings a
            // plain box cannot soften); the hover shades after it are kept.
            if !*card {
                if a.get(6).and_then(Value::as_str) == Some("panel") {
                    *card = true;
                } else {
                    return Ok(());
                }
            }
            match (fill, border) {
                (Some(fl), Some(b)) => {
                    l.rect(r, b)?;
                    l.rect([r[0] + 1.0, r[1] + 1.0, r[2] - 1.0, r[3] - 1.0], fl)?;
                }
                (Some(fl), None) => l.rect(r, fl)?,
                _ => {}
            }
        }
        Some("text") => {
            let text = a.get(3).and_then(Value::as_str).unwrap_or("");
            if let Some(c) = a.get(5).and_then(|v| colour(t, v)) {
                l.text(f(1), f(2), f(4), 0, c, text.as_bytes())?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The text a dialog draws on its primary (accent) button must read: WCAG contrast
/// of its ink against the button's fill (painted list, by label).
#[cfg(test)]
pub(crate) fn primary_label_contrast(list: DrawList, label: &str, t: ThemeId) -> f64 {
    let ops = narwhal_ui_paint_wgpu::decode_v4(&list.finish().unwrap())
        .unwrap()
        .ops;
    // The last text with this label (a title may share it; buttons paint later).
    let ink = ops
        .iter()
        .rev()
        .find_map(|o| match o {
            narwhal_ui_paint_wgpu::PaintOp::Text { text, color, .. } if text == label => {
                Some(*color)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("{label} drawn"));
    let lum = |c: [f64; 4]| {
        let f = |v: f64| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2])
    };
    let a = lum(ink.map(|v| v as f64));
    let b = lum(rgba(t, "ACCENT"));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
