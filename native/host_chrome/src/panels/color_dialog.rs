// SPDX-License-Identifier: GPL-3.0-or-later
//! The layer colour dialog: an ARBITRARY colour (the Python app opens a full colour
//! picker from the layer swatch), not only the fixed swatch palette. A hue x shade
//! grid, a hex field (`#rrggbb`, any 24-bit colour) and a before/after preview;
//! OK applies, Cancel / Esc leave the document untouched (the draft lifecycle of
//! the Python `colordialog`: opening and cancelling change nothing). Layout is OURS.
//!
//! KNOWN DIFFERENCE (run9 popups/layer_menus 03): today's app opens Blender's colour
//! picker popup at the swatch -- an HSV wheel with a value strip and Hex/RGB fields --
//! where this dialog shows a swatch grid and a hex field. Both choose any 24-bit
//! colour with the same apply/cancel lifecycle; a wheel layout is not built yet.

use super::dialog::{button, DialogInput, DialogKey, Outcome};
use crate::{rgba, Measure, Rect};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::theme::ThemeId;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColorHit {
    Cell(usize),
    Hex,
    Ok,
    Cancel,
    Card,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColorDialog {
    /// The colour the layer has now (the "before" half of the preview).
    pub original: [u8; 3],
    /// The hex field text, without the '#'.
    pub hex: String,
    pub error: String,
    hover: Option<ColorHit>,
    hits: Vec<(Rect, ColorHit)>,
}

/// Grid size: 16 across; the top row is the layer swatch palette (ui_core
/// `layer_popup::PALETTE`), then 5 rows of hue tints/shades (first column greys). OURS.
pub const HUES: usize = 16;
pub const SHADES: usize = 6;

/// `"rrggbb"` -> rgb.
pub fn parse_hex(text: &str) -> Option<[u8; 3]> {
    let t = text.trim().trim_start_matches('#');
    if t.len() != 6 || !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(t, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn hsv(h: f64, s: f64, v: f64) -> [u8; 3] {
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - f * s), v * (1.0 - (1.0 - f) * s));
    let (r, g, b) = match (i as i64).rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
    ]
}

/// The grid cell `k` (row-major from the top-left) colour.
pub fn cell_color(k: usize) -> [u8; 3] {
    let (row, col) = (k / HUES, k % HUES);
    if row == 0 {
        return narwhal_ui_core::layer_popup::PALETTE[col];
    }
    if col == 0 {
        let g = (255.0 * (1.0 - (row - 1) as f64 / (SHADES - 2) as f64)).round() as u8;
        return [g, g, g];
    }
    let h = (col - 1) as f64 / (HUES - 1) as f64;
    // Rows: pale tints to deep shades.
    let (s, v) = [(0.3, 1.0), (0.65, 1.0), (1.0, 1.0), (1.0, 0.7), (1.0, 0.45)][row - 1];
    hsv(h, s, v)
}

impl ColorDialog {
    pub fn new(original: [u8; 3]) -> Self {
        Self {
            original,
            hex: format!("{:02x}{:02x}{:02x}", original[0], original[1], original[2]),
            error: String::new(),
            hover: None,
            hits: Vec::new(),
        }
    }

    /// The colour OK would apply (None while the hex text is not a colour).
    pub fn draft(&self) -> Option<[u8; 3]> {
        parse_hex(&self.hex)
    }

    /// Where a part was last painted (list coordinates, y up), for tests and tools.
    pub fn rect_of(&self, part: ColorHit) -> Option<Rect> {
        self.hits.iter().find(|(_, h)| *h == part).map(|(r, _)| *r)
    }

    fn hit(&self, x: f64, y: f64) -> Option<ColorHit> {
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| r[0] <= x && x < r[2] && r[1] <= y && y < r[3])
            .map(|(_, t)| *t)
    }

    fn ok(&mut self) -> Outcome {
        match self.draft() {
            Some(c) => Outcome::Color(c),
            None => {
                self.error = "Type a colour as six hex digits, e.g. ff8000".into();
                Outcome::Pending
            }
        }
    }

    pub(crate) fn event(&mut self, input: &DialogInput, height: f64) -> Outcome {
        match input {
            DialogInput::Move { x, y } => {
                self.hover = self.hit(*x, height - *y);
                Outcome::Pending
            }
            DialogInput::Down { .. } => Outcome::Pending,
            DialogInput::Up { x, y } => match self.hit(*x, height - *y) {
                Some(ColorHit::Cell(k)) => {
                    let c = cell_color(k);
                    self.hex = format!("{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
                    self.error.clear();
                    Outcome::Pending
                }
                Some(ColorHit::Ok) => self.ok(),
                Some(ColorHit::Cancel) => Outcome::Cancelled,
                _ => Outcome::Pending,
            },
            DialogInput::Key(k) => match k {
                DialogKey::Enter => self.ok(),
                DialogKey::Escape => Outcome::Cancelled,
                DialogKey::Backspace => {
                    self.hex.pop();
                    self.error.clear();
                    Outcome::Pending
                }
                DialogKey::Char(c) if c.is_ascii_hexdigit() && self.hex.len() < 6 => {
                    self.hex.push(c.to_ascii_lowercase());
                    self.error.clear();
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
        let (pad, row, gap, font) = (18.0 * s, 28.0 * s, 6.0 * s, 12.0 * s);
        let cw = (420.0 * s).min(w - 2.0 * pad).max(1.0);
        let cell = ((cw - 2.0 * pad) / HUES as f64).floor();
        let ch =
            pad * 2.0 + 22.0 * s + cell * SHADES as f64 + gap + row + gap + row + 18.0 * s + row;
        let card = [
            ((w - cw) / 2.0).round(),
            ((h - ch) / 2.0).round(),
            ((w + cw) / 2.0).round(),
            ((h + ch) / 2.0).round(),
        ];
        let mut hits = vec![([0.0, 0.0, w, h], ColorHit::Card)];
        let scrim = super::dialog::modal_scrim(t);
        l.rect([0.0, 0.0, w, h], scrim)?;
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
            15.0 * s,
            0,
            rgba(t, "TEXT_STRONG"),
            b"Layer Color",
        )?;
        let rgb = |c: [u8; 3]| {
            [
                c[0] as f64 / 255.0,
                c[1] as f64 / 255.0,
                c[2] as f64 / 255.0,
                1.0,
            ]
        };
        for k in 0..HUES * SHADES {
            let (r, c) = (k / HUES, k % HUES);
            let b = [
                x0 + c as f64 * cell,
                y - (r + 1) as f64 * cell,
                x0 + (c + 1) as f64 * cell,
                y - r as f64 * cell,
            ];
            let on = self.draft() == Some(cell_color(k));
            if on || self.hover == Some(ColorHit::Cell(k)) {
                l.rect(b, rgba(t, if on { "ACCENT" } else { "BORDER_STRONG" }))?;
            }
            l.rect(
                [b[0] + 2.0, b[1] + 2.0, b[2] - 2.0, b[3] - 2.0],
                rgb(cell_color(k)),
            )?;
            hits.push((b, ColorHit::Cell(k)));
        }
        y -= cell * SHADES as f64 + gap;
        // Preview: before | after.
        let pv = [x0, y - row, x0 + 2.0 * row, y];
        l.rect(pv, rgba(t, "BORDER_STRONG"))?;
        let mid = (pv[0] + pv[2]) / 2.0;
        l.rect(
            [pv[0] + 1.0, pv[1] + 1.0, mid, pv[3] - 1.0],
            rgb(self.original),
        )?;
        let after = self.draft().map_or(rgba(t, "PANEL_BG"), rgb);
        l.rect([mid, pv[1] + 1.0, pv[2] - 1.0, pv[3] - 1.0], after)?;
        let field = [pv[2] + gap, y - row, x1, y];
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
        let shown = format!("Hex  #{}|", self.hex);
        l.text(
            field[0] + 7.0 * s,
            (field[1] + field[3]) / 2.0 - font * 0.35,
            font,
            0,
            rgba(t, "TEXT"),
            shown.as_bytes(),
        )?;
        hits.push((field, ColorHit::Hex));
        y -= row + gap;
        if let Some(c) = self.draft() {
            let line = format!("R {}  G {}  B {}", c[0], c[1], c[2]);
            l.text(
                x0,
                y - row / 2.0,
                font,
                0,
                rgba(t, "TEXT_MUTED"),
                line.as_bytes(),
            )?;
        }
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
            self.hover == Some(ColorHit::Cancel),
            "Cancel",
            font,
            s,
        )?;
        button(
            l,
            t,
            ok,
            true,
            self.hover == Some(ColorHit::Ok),
            "OK",
            font,
            s,
        )?;
        hits.push((cancel, ColorHit::Cancel));
        hits.push((ok, ColorHit::Ok));
        self.hits = hits;
        Ok(())
    }
}
