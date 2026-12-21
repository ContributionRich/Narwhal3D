// SPDX-License-Identifier: GPL-3.0-or-later
//! The Rebuild dialog: point count, degree and the Delete input / Current layer /
//! Preserve tangents checks for curves, or U/V counts and degrees for surfaces.
//!
//! The model, focus ring, field editing, count coupling, layout and hit tests are
//! ui_core `rebuild_popup` (the retired Python `rebuild_popup.py` state machine); this
//! file only feeds it window events and paints its layout. Labels are the Python
//! popup's. Layout text widths use ui_core's font estimate in both paint and input so
//! the hit boxes always match what was drawn.

use super::dialog::{DialogInput, DialogKey, Outcome};
use crate::rgba;
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::rebuild_popup::{
    self as rp, Draft, HostAction, RebuildPopup, RebuildPopupError, Rect as RRect,
};
use narwhal_ui_core::theme::ThemeId;
use narwhal_ui_core::ui_print_dialog::text_width;

const CURVE_FIELDS: [(&str, &str, i64); 2] = [("point", "Point count", 2), ("degree", "Degree", 1)];
const SURFACE_FIELDS: [(&str, &str, i64); 4] = [
    ("point_u", "Point count U", 2),
    ("degree_u", "Degree U", 1),
    ("point_v", "Point count V", 2),
    ("degree_v", "Degree V", 1),
];
const CHECKS: [(&str, &str); 3] = [
    ("delete", "Delete input"),
    ("create", "Create new object on current layer"),
    ("tangent", "Preserve end tangent directions"),
];
const SUBTITLE: &str = "Refine the selected curve's structure.";
const SURFACE_SUBTITLE: &str = "Refine the selected surface's U/V structure.";
const UNIMPLEMENTED: &str = "Master curve / SubD-friendly / trimmed surface rebuild";
const UNIMPLEMENTED_STATE: &str = "Not implemented yet";

/// The open Rebuild dialog.
#[derive(Debug)]
pub struct Rebuild {
    popup: RebuildPopup,
    /// Each selected object's own (point count, degree) pairs, for the "Current" hints.
    counts: Vec<(i64, i64)>,
    /// The window size and UI scale of the last paint (input lays out the same way).
    region: (f64, f64, f64),
}

/// The Python popup's ERROR_INK (light / dark).
fn colour(t: ThemeId, name: &str) -> [f64; 4] {
    if name != "ERROR" {
        return rgba(t, name);
    }
    let c: [u8; 3] = if matches!(t, ThemeId::Dark) {
        [0xF1, 0xB8, 0x78]
    } else {
        [0xAC, 0x57, 0x1E]
    };
    [
        c[0] as f64 / 255.0,
        c[1] as f64 / 255.0,
        c[2] as f64 / 255.0,
        1.0,
    ]
}

fn measure(t: &str, px: f64) -> Result<f64, RebuildPopupError> {
    Ok(text_width(t, px))
}

impl Rebuild {
    /// A dialog editing `draft`; `counts` are the selection's own counts (curves:
    /// `(points, degree)`; surfaces: `(points U, degree U)`, `(points V, degree V)`
    /// pairs flattened in that order).
    pub fn new(draft: Draft, counts: Vec<(i64, i64)>) -> Self {
        Rebuild {
            popup: RebuildPopup::new(draft),
            counts,
            region: (0.0, 0.0, 1.0),
        }
    }

    /// The settings as edited so far.
    pub fn draft(&self) -> &Draft {
        &self.popup.draft
    }

    fn counts(&self) -> Option<&[(i64, i64)]> {
        (!self.counts.is_empty()).then_some(self.counts.as_slice())
    }

    fn outcome(&self, actions: Vec<HostAction>) -> Outcome {
        for a in actions {
            match a {
                HostAction::ExecuteOk => return Outcome::Rebuild(self.popup.draft.clone()),
                HostAction::ExecuteCancel | HostAction::Close => return Outcome::Cancelled,
                _ => {}
            }
        }
        Outcome::Pending
    }

    /// An editing key the shared [`DialogKey`] cannot carry (P-H7): `kind` is the
    /// ui_core key kind ("select_all", "copy", "cut", "paste", or a caret key with
    /// `shift`); `text` is the pasted text. Returns the text for the clipboard.
    pub fn edit(&mut self, kind: &str, text: &str, shift: bool) -> Option<String> {
        let (w, h, s) = self.region;
        let counts = self.counts.clone();
        let counts = (!counts.is_empty()).then_some(counts.as_slice());
        let actions = self
            .popup
            .handle_key(
                w.max(1.0),
                h.max(1.0),
                s,
                counts,
                kind,
                text,
                shift,
                &mut measure,
            )
            .ok()?;
        actions.into_iter().find_map(|a| match a {
            HostAction::SetClipboard { text } => Some(text),
            _ => None,
        })
    }

    pub(crate) fn event(&mut self, input: &DialogInput, height: f64) -> Outcome {
        let (w, h, s) = self.region;
        if w <= 0.0 || h <= 0.0 {
            // Not painted yet: only the keyboard can answer.
            if !matches!(input, DialogInput::Key(_)) {
                return Outcome::Pending;
            }
        }
        let counts = self.counts.clone();
        let counts = (!counts.is_empty()).then_some(counts.as_slice());
        let r = match input {
            DialogInput::Move { x, y } => self.popup.handle_pointer(
                w,
                h,
                s,
                counts,
                "MOUSEMOVE",
                "NOTHING",
                *x,
                height - *y,
                false,
                &mut measure,
            ),
            DialogInput::Down { x, y } => self.popup.handle_pointer(
                w,
                h,
                s,
                counts,
                "LEFTMOUSE",
                "PRESS",
                *x,
                height - *y,
                false,
                &mut measure,
            ),
            DialogInput::Up { x, y } => self.popup.handle_pointer(
                w,
                h,
                s,
                counts,
                "LEFTMOUSE",
                "RELEASE",
                *x,
                height - *y,
                false,
                &mut measure,
            ),
            DialogInput::Key(k) => {
                let mut ch = String::new();
                let (kind, shift) = match k {
                    DialogKey::Enter => {
                        // Enter in a field commits it; then OK (the dialog's default).
                        let focus = self.popup.focus.clone();
                        if self.popup.active_fields().contains(&focus.as_str()) {
                            let mut a = Vec::new();
                            if !self.popup.commit(&focus, &mut a) {
                                return Outcome::Pending;
                            }
                            self.popup.focus = "ok".into();
                        }
                        ("enter", false)
                    }
                    DialogKey::Escape => ("esc", false),
                    DialogKey::Tab { shift } => ("tab", *shift),
                    DialogKey::Left => ("left", false),
                    DialogKey::Right => ("right", false),
                    DialogKey::Up => ("up", false),
                    DialogKey::Down => ("down", false),
                    DialogKey::Home => ("home", false),
                    DialogKey::End => ("end", false),
                    DialogKey::Delete => ("delete", false),
                    DialogKey::Backspace => ("back", false),
                    DialogKey::Char(' ') => ("space", false),
                    DialogKey::Char(c) => {
                        ch.push(*c);
                        ("char", false)
                    }
                };
                self.popup.handle_key(
                    w.max(1.0),
                    h.max(1.0),
                    s,
                    counts,
                    kind,
                    &ch,
                    shift,
                    &mut measure,
                )
            }
        };
        match r {
            Ok(actions) => self.outcome(actions),
            Err(_) => Outcome::Pending,
        }
    }

    pub(crate) fn paint(
        &mut self,
        l: &mut DrawList,
        w: f64,
        h: f64,
        t: ThemeId,
        s: f64,
    ) -> Result<(), DrawListError> {
        self.region = (w, h, s);
        let snap = self.popup.snapshot();
        let (c0, c1) = rp::current_labels(self.counts());
        let Ok(lay) = rp::compute_layout_for_kind(
            w,
            h,
            s,
            &snap.feedback_text,
            self.popup.scroll,
            (&c0, &c1),
            snap.draft.surface.is_some(),
            &mut measure,
        ) else {
            return Ok(());
        };
        self.popup.scroll = lay.scroll;
        let b = |r: &RRect| [r.x, r.y, r.x + r.w, r.y + r.h];
        let label = |l: &mut DrawList, r: &RRect, text: &str, px: f64, c: &str| {
            l.text(
                r.x,
                r.y + (r.h - px) / 2.0 + 0.2 * px,
                px,
                0,
                rgba(t, c),
                text.as_bytes(),
            )
        };
        let mut scrim = rgba(t, "APP_BG");
        scrim[3] = 0.55;
        l.rect([0.0, 0.0, w, h], scrim)?;
        let d = b(&lay.dialog);
        l.rect(d, rgba(t, "BORDER_STRONG"))?;
        l.rect(
            [d[0] + 1.0, d[1] + 1.0, d[2] - 1.0, d[3] - 1.0],
            rgba(t, "PANEL_BG"),
        )?;
        // Header.
        let surface = snap.draft.surface.is_some();
        label(
            l,
            &lay.rects["title"],
            "Rebuild",
            rp::FS_TITLE * s,
            "TEXT_STRONG",
        )?;
        let sub = if surface { SURFACE_SUBTITLE } else { SUBTITLE };
        label(l, &lay.rects["subtitle"], sub, rp::FS_SUB * s, "TEXT_MUTED")?;
        let close = b(&lay.rects["close"]);
        if snap.hover.as_deref() == Some("close") || snap.focus == "close" {
            l.rect(close, rgba(t, "TOOL_HOVER"))?;
        }
        let (cx, cy, k) = (
            ((close[0] + close[2]) / 2.0) as f32,
            ((close[1] + close[3]) / 2.0) as f32,
            (4.5 * s) as f32,
        );
        l.lines(
            &[
                cx - k,
                cy - k,
                cx + k,
                cy + k,
                cx - k,
                cy + k,
                cx + k,
                cy - k,
            ],
            rgba(t, "TEXT_MUTED"),
        )?;
        // Body (clipped to its box: it scrolls).
        let body = &lay.body;
        l.clip_push(
            body.x as i32,
            body.y as i32,
            body.w.max(0.0) as i32,
            body.h.max(0.0) as i32,
        )?;
        let mini = if surface {
            "SURFACE SETTINGS"
        } else {
            "CURVE SETTINGS"
        };
        label(l, &lay.rects["mini"], mini, rp::FS_MINI * s, "TEXT_MUTED")?;
        let fields: &[(&str, &str, i64)] = if surface {
            &SURFACE_FIELDS
        } else {
            &CURVE_FIELDS
        };
        let current = [lay.current.0.as_str(), lay.current.1.as_str()];
        for (i, (rid, name, min)) in fields.iter().enumerate() {
            let title = &lay.rects[&format!("{rid}_title")];
            label(l, title, name, rp::FS_LABEL * s, "TEXT_STRONG")?;
            let hint = format!("Min. {min}");
            let hw = text_width(&hint, rp::FS_HINT * s);
            let hr = RRect {
                x: title.x + title.w - hw,
                ..*title
            };
            label(l, &hr, &hint, rp::FS_HINT * s, "TEXT_MUTED")?;
            let bx = b(&lay.rects[&format!("{rid}_box")]);
            let field = if surface {
                snap.surface_fields.get(*rid)
            } else if *rid == "point" {
                Some(&snap.point)
            } else {
                Some(&snap.degree)
            };
            let bad = snap.field_error.as_ref().is_some_and(|(r, _)| r == rid);
            let focused = snap.focus == *rid;
            let edge = if bad {
                "ERROR"
            } else if focused || snap.hover.as_deref() == Some(rid) {
                "ACCENT"
            } else {
                "BORDER_STRONG"
            };
            l.rect(bx, colour(t, edge))?;
            l.rect(
                [bx[0] + 1.0, bx[1] + 1.0, bx[2] - 1.0, bx[3] - 1.0],
                rgba(t, "LIST_BG"),
            )?;
            let px = rp::FS_FIELD * s;
            let tx = bx[0] + 9.0 * s;
            if let Some(f) = field {
                let ty = (bx[1] + bx[3]) / 2.0 - 0.36 * px;
                l.text(tx, ty, px, 0, rgba(t, "TEXT_STRONG"), f.text.as_bytes())?;
                if focused {
                    let pre: String = f.text.chars().take(f.caret).collect();
                    let c = tx + text_width(&pre, px);
                    l.rect(
                        [c, bx[1] + 5.0 * s, c + 1.5 * s, bx[3] - 5.0 * s],
                        rgba(t, "TEXT_STRONG"),
                    )?;
                }
            }
            if let Some(text) = current.get(i).filter(|c| !c.is_empty() && !surface) {
                let r = &lay.rects[&format!("{rid}_current")];
                label(l, r, text, rp::FS_HINT * s, "TEXT_MUTED")?;
            }
        }
        let checks: &[(&str, &str)] = if surface { &CHECKS[..2] } else { &CHECKS };
        for (rid, name) in checks {
            let Some(row) = lay.rects.get(*rid) else {
                continue;
            };
            let on = match *rid {
                "delete" => snap.draft.delete_input,
                "create" => snap.draft.current_layer,
                _ => snap.draft.preserve_tangents,
            };
            let c = 15.0 * s;
            let bx = [
                row.x,
                row.y + (row.h - c) / 2.0,
                row.x + c,
                row.y + (row.h + c) / 2.0,
            ];
            let edge = if snap.focus == *rid {
                "ACCENT"
            } else {
                "BORDER_STRONG"
            };
            l.rect(bx, colour(t, edge))?;
            l.rect(
                [bx[0] + 1.0, bx[1] + 1.0, bx[2] - 1.0, bx[3] - 1.0],
                rgba(t, if on { "ACCENT" } else { "LIST_BG" }),
            )?;
            let colour = if snap.hover.as_deref() == Some(rid) {
                "TEXT_STRONG"
            } else {
                "TEXT"
            };
            let lr = RRect {
                x: row.x + 24.0 * s,
                w: row.w - 24.0 * s,
                ..*row
            };
            label(l, &lr, name, rp::FS_LABEL * s, colour)?;
        }
        if let Some(r) = lay.rects.get("feedback") {
            let px = rp::FS_FEEDBACK * s;
            let lh = px * rp::LINE;
            let ink = if snap.feedback_is_error {
                "ERROR"
            } else {
                "TEXT_MUTED"
            };
            for (i, line) in lay.feedback.iter().enumerate() {
                let top = r.y + r.h - 9.0 * s - i as f64 * lh;
                l.text(
                    r.x + 10.0 * s,
                    top - lh / 2.0 - 0.36 * px,
                    px,
                    0,
                    colour(t, ink),
                    line.as_bytes(),
                )?;
            }
        }
        if let Some(r) = lay.rects.get("advanced") {
            let px = rp::FS_ADV_TITLE * s;
            let top = r.y + r.h - 11.0 * s - px * rp::LINE;
            l.text(
                r.x + 11.0 * s,
                top,
                px,
                0,
                rgba(t, "TEXT_STRONG"),
                UNIMPLEMENTED.as_bytes(),
            )?;
            let px2 = rp::FS_ADV_STATE * s;
            let y2 = top - 5.0 * s - px2 * rp::LINE;
            l.text(
                r.x + 11.0 * s,
                y2,
                px2,
                0,
                rgba(t, "TEXT_MUTED"),
                UNIMPLEMENTED_STATE.as_bytes(),
            )?;
        }
        l.clip_pop()?;
        // Footer buttons.
        for (rid, text) in [("cancel", "Cancel"), ("ok", "OK")] {
            let r = b(&lay.rects[rid]);
            let primary = rid == "ok";
            let ring = snap.focus == rid || snap.hover.as_deref() == Some(rid);
            l.rect(
                r,
                rgba(
                    t,
                    if primary || ring {
                        "ACCENT"
                    } else {
                        "BORDER_STRONG"
                    },
                ),
            )?;
            l.rect(
                [r[0] + 1.0, r[1] + 1.0, r[2] - 1.0, r[3] - 1.0],
                rgba(t, if primary { "ACCENT" } else { "LIST_BG" }),
            )?;
            let px = 12.0 * s;
            let tw = text_width(text, px);
            l.text(
                (r[0] + r[2] - tw) / 2.0,
                (r[1] + r[3]) / 2.0 - 0.36 * px,
                px,
                0,
                rgba(
                    t,
                    if primary {
                        "ACTIVE_TITLE_TEXT"
                    } else {
                        "TEXT_STRONG"
                    },
                ),
                text.as_bytes(),
            )?;
        }
        Ok(())
    }

    /// The centre of a layout box (`"ok"`, `"cancel"`, `"point"`, `"delete"` ...) in
    /// WINDOW coordinates (y down), as last painted. For tests and automation.
    pub fn point_of(&self, name: &str) -> Option<(f64, f64)> {
        let (w, h, s) = self.region;
        let snap = self.popup.snapshot();
        let (c0, c1) = rp::current_labels(self.counts());
        let lay = rp::compute_layout_for_kind(
            w,
            h,
            s,
            &snap.feedback_text,
            self.popup.scroll,
            (&c0, &c1),
            snap.draft.surface.is_some(),
            &mut measure,
        )
        .ok()?;
        let r = lay.targets.get(name).or_else(|| lay.rects.get(name))?;
        Some((r.x + r.w / 2.0, h - (r.y + r.h / 2.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Visual check finding: OK's label was the accent's own blue on the accent fill
    /// (invisible). It is the Python popup's on_accent ink and reads in both themes.
    #[test]
    fn the_ok_label_reads_on_its_button() {
        for t in [ThemeId::Light, ThemeId::Dark] {
            let mut r = Rebuild::new(Draft::default(), vec![(8, 2)]);
            let mut l = DrawList::new(1280, 800, 1).unwrap();
            r.paint(&mut l, 1280.0, 800.0, t, 1.0).unwrap();
            let c = super::super::dialog::primary_label_contrast(l, "OK", t);
            assert!(c >= 4.5, "{t:?}: contrast {c:.2}");
        }
    }
}
