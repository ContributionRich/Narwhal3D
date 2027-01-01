// SPDX-License-Identifier: GPL-3.0-or-later
//! The Options window: the application settings that exist (the Python app's
//! `NARWHAL_OT_options_dialog`). Built: Files > AutoSave -- "Save every (minutes,
//! 0 = off)" (0..=1440) and "Recovery copies to keep" (1..=1000), View > Viewports --
//! "Axis gizmo in perspective views" (a check box, the `view_gizmo` preference) and
//! "Axis gizmo in parallel views too" (the opt-in `view_gizmo_all_panes` preference,
//! #1617), Appearance --
//! "Compact layout" (`compact_layout`) and "Show toolbar labels" (`toolbar_labels`)
//! check boxes (#1815), and the button of the
//! keyboard shortcuts (`keyboard_dialog`). No other Options page is built or shown. Tab moves between the fields; Enter / OK applies; Esc /
//! Cancel changes nothing. Layout is OURS.

use super::dialog::{button, DialogInput, DialogKey, Outcome};
use crate::{rgba, Measure, Rect};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::theme::ThemeId;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OptionsHit {
    Field(usize),
    /// The View > Viewports "Axis gizmo" check box.
    Gizmo,
    /// OURS (#1617): "Axis gizmo in parallel views too" (opt-in; default
    /// perspective panes only).
    GizmoAllPanes,
    /// Appearance: the compact layout preset.
    Compact,
    /// Appearance: category names under the toolbar icons.
    Labels,
    Keyboard,
    Ok,
    Cancel,
    Card,
}

pub const LABELS: [&str; 2] = ["Save every (minutes, 0 = off)", "Recovery copies to keep"];
const RANGES: [(i64, i64); 2] = [(0, 1440), (1, 1000)];

#[derive(Clone, Debug, PartialEq)]
pub struct OptionsDialog {
    /// The two fields' text.
    pub fields: [String; 2],
    pub focus: usize,
    pub error: String,
    /// A note under the fields (e.g. the environment overrides the interval).
    pub note: String,
    /// The axis gizmo check box.
    pub gizmo: bool,
    /// OURS (#1617): also show the gizmo in parallel panes (opt-in, off by default).
    pub gizmo_all_panes: bool,
    /// The compact layout check box.
    pub compact: bool,
    /// The toolbar labels check box.
    pub labels: bool,
    hover: Option<OptionsHit>,
    hits: Vec<(Rect, OptionsHit)>,
}

impl OptionsDialog {
    pub fn new(minutes: i64, keep: i64, note: &str) -> Self {
        Self {
            fields: [minutes.to_string(), keep.to_string()],
            focus: 0,
            error: String::new(),
            note: note.into(),
            gizmo: true,
            gizmo_all_panes: false,
            compact: true,
            labels: false,
            hover: None,
            hits: Vec::new(),
        }
    }

    /// Where a part was last painted (list coordinates, y up).
    pub fn rect_of(&self, part: OptionsHit) -> Option<Rect> {
        self.hits.iter().find(|(_, h)| *h == part).map(|(r, _)| *r)
    }

    fn hit(&self, x: f64, y: f64) -> Option<OptionsHit> {
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| r[0] <= x && x < r[2] && r[1] <= y && y < r[3])
            .map(|(_, t)| *t)
    }

    fn ok(&mut self) -> Outcome {
        let mut v = [0i64; 2];
        for k in 0..2 {
            let (lo, hi) = RANGES[k];
            match self.fields[k].trim().parse::<i64>() {
                Ok(n) if (lo..=hi).contains(&n) => v[k] = n,
                _ => {
                    self.error = format!("{}: a whole number from {lo} to {hi}", LABELS[k]);
                    self.focus = k;
                    return Outcome::Pending;
                }
            }
        }
        Outcome::Options {
            minutes: v[0],
            keep: v[1],
            gizmo: self.gizmo,
            gizmo_all_panes: self.gizmo_all_panes,
            compact: self.compact,
            labels: self.labels,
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
                Some(OptionsHit::Field(k)) => {
                    self.focus = k;
                    Outcome::Pending
                }
                Some(OptionsHit::Gizmo) => {
                    self.gizmo = !self.gizmo;
                    Outcome::Pending
                }
                Some(OptionsHit::GizmoAllPanes) => {
                    self.gizmo_all_panes = !self.gizmo_all_panes;
                    Outcome::Pending
                }
                Some(OptionsHit::Compact) => {
                    self.compact = !self.compact;
                    Outcome::Pending
                }
                Some(OptionsHit::Labels) => {
                    self.labels = !self.labels;
                    Outcome::Pending
                }
                Some(OptionsHit::Ok) => self.ok(),
                Some(OptionsHit::Keyboard) => Outcome::Keyboard,
                Some(OptionsHit::Cancel) => Outcome::Cancelled,
                _ => Outcome::Pending,
            },
            DialogInput::Key(k) => match k {
                DialogKey::Enter => self.ok(),
                DialogKey::Escape => Outcome::Cancelled,
                DialogKey::Tab { .. } | DialogKey::Up | DialogKey::Down => {
                    self.focus = 1 - self.focus;
                    Outcome::Pending
                }
                DialogKey::Backspace => {
                    self.fields[self.focus].pop();
                    self.error.clear();
                    Outcome::Pending
                }
                DialogKey::Char(c) if c.is_ascii_digit() && self.fields[self.focus].len() < 5 => {
                    self.fields[self.focus].push(*c);
                    self.error.clear();
                    Outcome::Pending
                }
                _ => Outcome::Pending,
            },
        }
    }

    /// One check box row under `y`; returns the next row's `y`.
    #[allow(clippy::too_many_arguments)]
    fn check_box(
        &self,
        l: &mut DrawList,
        t: ThemeId,
        s: f64,
        font: f64,
        x0: f64,
        x1: f64,
        y: f64,
        row: f64,
        gap: f64,
        part: OptionsHit,
        hits: &mut Vec<(Rect, OptionsHit)>,
    ) -> Result<f64, DrawListError> {
        let (on, label): (bool, &[u8]) = match part {
            OptionsHit::Compact => (self.compact, b"Compact layout (smaller toolbars)"),
            OptionsHit::Labels => (self.labels, b"Show toolbar labels"),
            OptionsHit::GizmoAllPanes => {
                (self.gizmo_all_panes, b"Axis gizmo in parallel views too")
            }
            _ => (self.gizmo, b"Axis gizmo in perspective views"),
        };
        let bx = [x0, y - row + 6.0 * s, x0 + row - 12.0 * s, y - 6.0 * s];
        let hot = self.hover == Some(part);
        l.rect(bx, rgba(t, if hot { "ACCENT" } else { "BORDER" }))?;
        l.rect(
            [bx[0] + 1.0, bx[1] + 1.0, bx[2] - 1.0, bx[3] - 1.0],
            rgba(t, if on { "ACCENT" } else { "FIELD_BG" }),
        )?;
        l.text(
            bx[2] + 8.0 * s,
            (bx[1] + bx[3]) / 2.0 - font * 0.35,
            font,
            0,
            rgba(t, "TEXT"),
            label,
        )?;
        hits.push(([x0, y - row, x1, y], part));
        Ok(y - row - gap)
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
        let cw = (380.0 * s).min(w - 2.0 * pad).max(1.0);
        let ch = pad * 2.0
            + 22.0 * s
            + 20.0 * s
            + 2.0 * (20.0 * s + row + gap)
            + 2.0 * 18.0 * s
            + 2.0 * row
            + gap
            + 20.0 * s
            + 2.0 * (row + gap)
            + 20.0 * s
            + row
            + gap;
        let card = [
            ((w - cw) / 2.0).round(),
            ((h - ch) / 2.0).round(),
            ((w + cw) / 2.0).round(),
            ((h + ch) / 2.0).round(),
        ];
        let mut hits = vec![([0.0, 0.0, w, h], OptionsHit::Card)];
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
            b"Options",
        )?;
        y -= 20.0 * s;
        l.text(
            x0,
            y + 5.0 * s,
            font,
            0,
            rgba(t, "TEXT_STRONG"),
            b"Files: AutoSave",
        )?;
        for k in 0..2 {
            y -= 20.0 * s;
            l.text(
                x0,
                y + 5.0 * s,
                font,
                0,
                rgba(t, "TEXT_MUTED"),
                LABELS[k].as_bytes(),
            )?;
            let f = [x0, y - row, x1, y];
            let on = self.focus == k;
            l.rect(f, rgba(t, if on { "ACCENT" } else { "BORDER" }))?;
            l.rect(
                [f[0] + 1.0, f[1] + 1.0, f[2] - 1.0, f[3] - 1.0],
                rgba(t, "FIELD_BG"),
            )?;
            let shown = if on {
                format!("{}|", self.fields[k])
            } else {
                self.fields[k].clone()
            };
            l.text(
                f[0] + 7.0 * s,
                (f[1] + f[3]) / 2.0 - font * 0.35,
                font,
                0,
                rgba(t, "TEXT"),
                shown.as_bytes(),
            )?;
            hits.push((f, OptionsHit::Field(k)));
            y -= row + gap;
        }
        // View > Viewports: the axis gizmo check box.
        l.text(
            x0,
            y + 5.0 * s - 20.0 * s,
            font,
            0,
            rgba(t, "TEXT_STRONG"),
            b"View: Viewports",
        )?;
        y -= 20.0 * s;
        y = self.check_box(
            l,
            t,
            s,
            font,
            x0,
            x1,
            y,
            row,
            gap,
            OptionsHit::Gizmo,
            &mut hits,
        )?;
        y = self.check_box(
            l,
            t,
            s,
            font,
            x0,
            x1,
            y,
            row,
            gap,
            OptionsHit::GizmoAllPanes,
            &mut hits,
        )?;
        // Appearance (#1815): the compact layout preset and the toolbar labels.
        l.text(
            x0,
            y + 5.0 * s - 20.0 * s,
            font,
            0,
            rgba(t, "TEXT_STRONG"),
            b"Appearance",
        )?;
        y -= 20.0 * s;
        y = self.check_box(
            l,
            t,
            s,
            font,
            x0,
            x1,
            y,
            row,
            gap,
            OptionsHit::Compact,
            &mut hits,
        )?;
        y = self.check_box(
            l,
            t,
            s,
            font,
            x0,
            x1,
            y,
            row,
            gap,
            OptionsHit::Labels,
            &mut hits,
        )?;
        y -= 14.0 * s;
        if !self.note.is_empty() {
            l.text(
                x0,
                y + 4.0 * s,
                11.0 * s,
                0,
                rgba(t, "TEXT_MUTED"),
                self.note.as_bytes(),
            )?;
        }
        y -= 18.0 * s;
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
            self.hover == Some(OptionsHit::Cancel),
            "Cancel",
            font,
            s,
        )?;
        button(
            l,
            t,
            ok,
            true,
            self.hover == Some(OptionsHit::Ok),
            "OK",
            font,
            s,
        )?;
        let kw = measure("Keyboard...", font) + 20.0 * s;
        let keys = [x0, ok[1], x0 + kw, ok[3]];
        button(
            l,
            t,
            keys,
            false,
            self.hover == Some(OptionsHit::Keyboard),
            "Keyboard...",
            font,
            s,
        )?;
        hits.push((keys, OptionsHit::Keyboard));
        hits.push((cancel, OptionsHit::Cancel));
        hits.push((ok, OptionsHit::Ok));
        self.hits = hits;
        Ok(())
    }
}
