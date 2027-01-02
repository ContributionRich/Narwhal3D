// SPDX-License-Identifier: GPL-3.0-or-later
//! The Viewport Properties dialog (#99): what a viewport looks at and how. Layout OURS.
//!
//! It knows numbers and nothing about cameras: OK hands the host what was edited, and the
//! host says in [`ViewportDialog::error`] why it cannot be. A value that was not edited is
//! `None`, so that the rounded number shown never replaces the exact one.
//!
//! Tab and Shift+Tab go through the values. The first key typed into a field replaces its
//! text. Space or an arrow key changes the projection.

use super::dialog::{button, modal_scrim, DialogInput, DialogKey, Outcome};
use crate::{rgba, Measure, Rect};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::theme::ThemeId;

/// What the dialog sets; `None`: as it was.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewportEdit {
    pub parallel: bool,
    /// In mm. Not read for a parallel view.
    pub lens: Option<f64>,
    pub camera: [Option<f64>; 3],
    pub target: [Option<f64>; 3],
}

/// The text fields, in the order Tab visits them.
pub const FIELDS: [&str; 7] = [
    "Lens length",
    "Camera X",
    "Camera Y",
    "Camera Z",
    "Target X",
    "Target Y",
    "Target Z",
];
const LENS: usize = 0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spot {
    Projection,
    Field(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Parallel(bool),
    Field(usize),
    Ok,
    Cancel,
    Card,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewportDialog {
    /// The line under the heading: title and size.
    pub about: String,
    pub parallel: bool,
    /// Each field's text and the one it was opened with.
    fields: [(String, String); 7],
    focus: Spot,
    /// The focused field was not typed into yet: a key replaces its text.
    fresh: bool,
    /// Why OK was refused ("" when it was not).
    pub error: String,
    hover: Option<Hit>,
    hits: Vec<(Rect, Hit)>,
}

const WIDTH: f64 = 400.0;
const PAD: f64 = 18.0;
const ROW: f64 = 28.0;
const GAP: f64 = 6.0;
const FONT: f64 = 12.0;

impl ViewportDialog {
    /// `values`: the texts of [`FIELDS`].
    pub fn new(about: String, parallel: bool, values: [String; 7]) -> Self {
        Self {
            about,
            parallel,
            fields: values.map(|v| (v.clone(), v)),
            focus: Spot::Projection,
            fresh: true,
            error: String::new(),
            hover: None,
            hits: Vec::new(),
        }
    }

    pub fn text(&self, field: usize) -> &str {
        &self.fields[field].0
    }

    pub fn focus(&self) -> Spot {
        self.focus
    }

    /// A parallel view has no lens.
    fn usable(&self, field: usize) -> bool {
        field != LENS || !self.parallel
    }

    fn go(&mut self, spot: Spot) {
        self.focus = spot;
        self.fresh = true;
    }

    fn tab(&mut self, back: bool) {
        let mut stops = vec![Spot::Projection];
        stops.extend((0..7).filter(|f| self.usable(*f)).map(Spot::Field));
        let at = stops.iter().position(|s| *s == self.focus).unwrap_or(0);
        let step = if back { stops.len() - 1 } else { 1 };
        self.go(stops[(at + step) % stops.len()]);
    }

    fn set_parallel(&mut self, parallel: bool) {
        self.parallel = parallel;
        self.error.clear();
        self.go(Spot::Projection);
    }

    fn ok(&mut self) -> Outcome {
        let mut read = [None; 7];
        for (k, (text, was)) in self.fields.iter().enumerate() {
            if text == was || !self.usable(k) {
                continue;
            }
            match text.trim().parse::<f64>() {
                Ok(v) if v.is_finite() => read[k] = Some(v),
                _ => {
                    self.error = format!("{} must be a number", FIELDS[k]);
                    self.go(Spot::Field(k));
                    return Outcome::Pending;
                }
            }
        }
        let [lens, cx, cy, cz, tx, ty, tz] = read;
        Outcome::Viewport(ViewportEdit {
            parallel: self.parallel,
            lens,
            camera: [cx, cy, cz],
            target: [tx, ty, tz],
        })
    }

    fn hit(&self, x: f64, y: f64) -> Option<Hit> {
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| r[0] <= x && x < r[2] && r[1] <= y && y < r[3])
            .map(|(_, h)| *h)
    }

    fn key(&mut self, key: &DialogKey) -> Outcome {
        match (key, self.focus) {
            (DialogKey::Enter, _) => return self.ok(),
            (DialogKey::Escape, _) => return Outcome::Cancelled,
            (DialogKey::Tab { shift }, _) => self.tab(*shift),
            (DialogKey::Left | DialogKey::Right | DialogKey::Char(' '), Spot::Projection) => {
                self.set_parallel(!self.parallel);
            }
            (DialogKey::Backspace, Spot::Field(f)) => {
                let text = &mut self.fields[f].0;
                if self.fresh {
                    text.clear();
                } else {
                    text.pop();
                }
                self.fresh = false;
                self.error.clear();
            }
            (DialogKey::Char(c), Spot::Field(f))
                if c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E') =>
            {
                let text = &mut self.fields[f].0;
                if self.fresh {
                    text.clear();
                }
                text.push(*c);
                self.fresh = false;
                self.error.clear();
            }
            _ => {}
        }
        Outcome::Pending
    }

    pub(crate) fn event(&mut self, input: &DialogInput, height: f64) -> Outcome {
        match input {
            DialogInput::Move { x, y } => self.hover = self.hit(*x, height - *y),
            DialogInput::Down { x, y } => match self.hit(*x, height - *y) {
                Some(Hit::Field(f)) if self.usable(f) => self.go(Spot::Field(f)),
                _ => {}
            },
            DialogInput::Up { x, y } => match self.hit(*x, height - *y) {
                Some(Hit::Parallel(p)) => self.set_parallel(p),
                Some(Hit::Ok) => return self.ok(),
                Some(Hit::Cancel) => return Outcome::Cancelled,
                _ => {}
            },
            DialogInput::Key(k) => return self.key(k),
        }
        Outcome::Pending
    }

    fn field(
        &self,
        l: &mut DrawList,
        t: ThemeId,
        s: f64,
        b: Rect,
        f: usize,
    ) -> Result<(), DrawListError> {
        let here = self.focus == Spot::Field(f);
        l.rect(b, rgba(t, if here { "ACCENT" } else { "BORDER" }))?;
        let inner = [b[0] + 1.0, b[1] + 1.0, b[2] - 1.0, b[3] - 1.0];
        let back = if here && self.fresh {
            "ACCENT_SOFT"
        } else {
            "FIELD_BG"
        };
        l.rect(inner, rgba(t, back))?;
        let caret = if here && !self.fresh { "|" } else { "" };
        let (shown, ink) = if self.usable(f) {
            (format!("{}{caret}", self.fields[f].0), "TEXT")
        } else {
            (self.fields[f].0.clone(), "TEXT_MUTED")
        };
        let font = FONT * s;
        l.text(
            b[0] + 7.0 * s,
            (b[1] + b[3]) / 2.0 - font * 0.35,
            font,
            0,
            rgba(t, ink),
            shown.as_bytes(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint(
        &mut self,
        l: &mut DrawList,
        w: f64,
        h: f64,
        t: ThemeId,
        s: f64,
        measure: &mut Measure,
    ) -> Result<(), DrawListError> {
        let (pad, row, gap, font) = (PAD * s, ROW * s, GAP * s, FONT * s);
        let line = 20.0 * s;
        let cw = (WIDTH * s).min(w - 2.0 * pad).max(1.0);
        // Heading, title and size, projection, lens, two points, the error and the buttons.
        let ch =
            pad * 2.0 + 22.0 * s + line + 2.0 * (row + gap) + 2.0 * (line + row + gap) + line + row;
        let card = [
            ((w - cw) / 2.0).round(),
            ((h - ch) / 2.0).round(),
            ((w + cw) / 2.0).round(),
            ((h + ch) / 2.0).round(),
        ];
        let mut hits = vec![([0.0, 0.0, w, h], Hit::Card)];
        l.rect([0.0, 0.0, w, h], modal_scrim(t))?;
        l.rect(card, rgba(t, "BORDER_STRONG"))?;
        l.rect(
            [card[0] + 1.0, card[1] + 1.0, card[2] - 1.0, card[3] - 1.0],
            rgba(t, "PANEL_BG"),
        )?;
        let (x0, x1) = (card[0] + pad, card[2] - pad);
        let mut y = card[3] - pad - 22.0 * s;
        let strong = rgba(t, "TEXT_STRONG");
        l.text(x0, y + 4.0 * s, 15.0 * s, 0, strong, b"Viewport properties")?;
        y -= line;
        let muted = rgba(t, "TEXT_MUTED");
        l.text(x0, y + 5.0 * s, font, 0, muted, self.about.as_bytes())?;
        // The labels' column.
        let lw = measure("Lens length (mm)", font) + 12.0 * s;
        let label = |l: &mut DrawList, y: f64, text: &str| {
            let at = y - row / 2.0 - font * 0.35;
            l.text(x0, at, font, 0, rgba(t, "TEXT"), text.as_bytes())
        };
        label(l, y, "Projection")?;
        let half = (x1 - x0 - lw - gap) / 2.0;
        for (k, (name, parallel)) in [("Parallel", true), ("Perspective", false)]
            .into_iter()
            .enumerate()
        {
            let bx = x0 + lw + k as f64 * (half + gap);
            let b = [bx, y - row, bx + half, y];
            if self.focus == Spot::Projection && parallel == self.parallel {
                let o = 2.0 * s;
                let ring = [b[0] - o, b[1] - o, b[2] + o, b[3] + o];
                l.rect(ring, strong)?;
            }
            let hit = Hit::Parallel(parallel);
            let on = parallel == self.parallel;
            button(l, t, b, on, self.hover == Some(hit), name, font, s)?;
            hits.push((b, hit));
        }
        y -= row + gap;
        label(l, y, "Lens length (mm)")?;
        let b = [x0 + lw, y - row, x1, y];
        self.field(l, t, s, b, LENS)?;
        hits.push((b, Hit::Field(LENS)));
        y -= row + gap;
        let third = (x1 - x0 - 2.0 * gap) / 3.0;
        for (name, first) in [
            ("Camera location (world X, Y, Z)", 1),
            ("Target location (world X, Y, Z)", 4),
        ] {
            y -= line;
            l.text(x0, y + 5.0 * s, font, 0, rgba(t, "TEXT"), name.as_bytes())?;
            for k in 0..3 {
                let bx = x0 + k as f64 * (third + gap);
                let b = [bx, y - row, bx + third, y];
                self.field(l, t, s, b, first + k)?;
                hits.push((b, Hit::Field(first + k)));
            }
            y -= row + gap;
        }
        y -= line;
        if !self.error.is_empty() {
            let red = rgba(t, "AXIS_X");
            l.text(x0, y + 5.0 * s, 11.0 * s, 0, red, self.error.as_bytes())?;
        }
        let bw = (84.0 * s).max(measure("Cancel", font) + 24.0 * s);
        let ok = [x1 - bw, card[1] + pad, x1, card[1] + pad + row];
        let cancel = [ok[0] - gap - bw, ok[1], ok[0] - gap, ok[3]];
        for (b, on, hit, name) in [
            (cancel, false, Hit::Cancel, "Cancel"),
            (ok, true, Hit::Ok, "OK"),
        ] {
            button(l, t, b, on, self.hover == Some(hit), name, font, s)?;
            hits.push((b, hit));
        }
        self.hits = hits;
        Ok(())
    }

    /// The middle of what is drawn for `name` (a field, a projection, OK or Cancel), in
    /// window coordinates: for tests.
    pub fn point(&self, name: &str, height: f64) -> Option<(f64, f64)> {
        let want = match name {
            "Parallel" => Hit::Parallel(true),
            "Perspective" => Hit::Parallel(false),
            "OK" => Hit::Ok,
            "Cancel" => Hit::Cancel,
            _ => Hit::Field(FIELDS.iter().position(|f| *f == name)?),
        };
        let (r, _) = self.hits.iter().find(|(_, h)| *h == want)?;
        Some(((r[0] + r[2]) / 2.0, height - (r[1] + r[3]) / 2.0))
    }
}
