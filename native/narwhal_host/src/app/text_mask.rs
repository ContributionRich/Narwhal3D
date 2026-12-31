// SPDX-License-Identifier: GPL-3.0-or-later
//! TextMask (#1839): a mask behind the text of the selected texts, leaders and dimensions,
//! or none. The mask is openNURBS' own (`ON_TextMask`, an override of the annotation's
//! dimension style), so it is saved with the file. No text, size or measurement changes, and
//! a run that changes something is one Undo step.
//!
//! `Mask=None`, `Mask=Background` (the view's background) or `Mask=Solid` (`Color`), with
//! `Margin` beyond the text in model units. An option that is not given stays as each
//! annotation has it.
//!
//! OURS: Enter at the prompt toggles: no mask when all have one, else one in the background
//! colour (or what the options given ask for); leaders have a mask too, as in the file; the
//! first `Solid` is white; `Color` alone means Solid.
use super::{App, Changed};
use narwhal_command_core::selection::{parse_color, ColorQuery};
use narwhal_host_document::annotation::{AnnotationKind, TextMask};
use narwhal_host_document::Id;

const NAME: &str = "TextMask";
const OPTIONS: &str = "Mask=None|Background|Solid, Color=R,G,B, Margin=distance";
const WHITE: [u8; 3] = [255; 3];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fill {
    None,
    Background,
    Solid,
}

/// What the options given so far ask for, and the option whose value is asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Ask {
    fill: Option<Fill>,
    color: Option<[u8; 3]>,
    margin: Option<f64>,
    value_of: Option<&'static str>,
}

impl Ask {
    /// Takes one word: an option with its value, a mask, or an option alone (it then asks
    /// for the value).
    fn take(&mut self, word: &str) -> Result<(), String> {
        let (option, value) = match word.split_once('=') {
            Some((option, value)) => (option.trim(), Some(value.trim())),
            None => (word.trim(), None),
        };
        let is = |name: &str| option.eq_ignore_ascii_case(name);
        match value {
            None if is("Color") => self.value_of = Some("Color"),
            None if is("Margin") => self.value_of = Some("Margin"),
            Some(v) if is("Color") => self.color = Some(color(v)?),
            Some(v) if is("Margin") => self.margin = Some(margin(v)?),
            Some(v) if is("Mask") => self.fill = Some(fill(v).ok_or_else(|| unknown(word))?),
            None => self.fill = Some(fill(option).ok_or_else(|| unknown(word))?),
            Some(_) => return Err(unknown(word)),
        }
        Ok(())
    }

    /// The mask of an annotation that has `now`, when all of the selection have one (or not).
    fn mask(&self, now: &TextMask, all_masked: bool) -> TextMask {
        let asked = match (self.fill, self.color, self.margin) {
            (Some(fill), ..) => fill,
            (None, Some(_), _) => Fill::Solid,
            (None, None, None) if all_masked => Fill::None,
            // Only the margin of a mask changes.
            (None, None, Some(_)) if now.on && now.color.is_some() => Fill::Solid,
            _ => Fill::Background,
        };
        if asked == Fill::None {
            return TextMask { on: false, ..*now };
        }
        TextMask {
            on: true,
            color: (asked == Fill::Solid).then(|| self.color.or(now.color).unwrap_or(WHITE)),
            margin: self.margin.unwrap_or(now.margin),
        }
    }
}

fn unknown(word: &str) -> String {
    format!("unknown option \"{word}\" (options: {OPTIONS})")
}

fn fill(text: &str) -> Option<Fill> {
    let is = |name: &str| text.eq_ignore_ascii_case(name);
    if is("None") {
        Some(Fill::None)
    } else if is("Background") {
        Some(Fill::Background)
    } else if is("Solid") || is("SolidColor") || is("SolidColour") {
        Some(Fill::Solid)
    } else {
        None
    }
}

fn margin(text: &str) -> Result<f64, String> {
    match text.parse::<f64>() {
        Ok(m) if m.is_finite() && m >= 0.0 => Ok(m),
        _ => Err(format!("Margin must be zero or more, not \"{text}\"")),
    }
}

fn color(text: &str) -> Result<[u8; 3], String> {
    match parse_color(text)? {
        ColorQuery::Rgb(c) | ColorQuery::Rgba([c @ .., 255]) => Ok(c),
        ColorQuery::Rgba(_) => Err("a mask you can see through is not implemented yet".into()),
    }
}

impl App {
    pub(super) fn text_mask_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.split_whitespace();
        let first = words.next()?.trim_start_matches(['_', '-', '!']);
        if !first.eq_ignore_ascii_case(NAME) {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        let mut ask = Ask::default();
        for w in words {
            if let Err(e) = ask.take(w) {
                return Some(self.text_mask_say(&e));
            }
        }
        if let Err(e) = self.masks_selected() {
            return Some(self.text_mask_say(&e));
        }
        if ask.fill.is_some() && ask.value_of.is_none() {
            return Some(self.set_text_masks(ask));
        }
        self.prop_prompt = Some(NAME);
        Some(self.text_mask_ask(ask))
    }

    fn text_mask_say(&mut self, text: &str) -> Changed {
        self.hud.cmd.message(format!("{NAME}: {text}"));
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The selected annotations that have text, with their masks now, and how many other
    /// objects are selected.
    fn masks_selected(&self) -> Result<(Vec<(Id, TextMask)>, usize), String> {
        let a = self.history.authority.as_ref().ok_or("no document")?;
        let ids = self.selected_ids();
        let found: Vec<_> = (ids.iter())
            .filter_map(|&id| a.doc.annotation_info(id).ok())
            .filter(|i| i.kind != AnnotationKind::Hatch)
            .map(|i| (i.id, i.mask))
            .collect();
        match (found.len(), ids.len()) {
            (_, 0) => Err("select text or dimensions first".into()),
            (0, n) => Err(format!("{n} object(s) without a text to mask skipped")),
            (k, n) => Ok((found, n - k)),
        }
    }

    fn text_mask_ask(&mut self, ask: Ask) -> Changed {
        self.text_mask = ask;
        let (found, _) = self.masks_selected().unwrap_or_default();
        let first = found.first().map(|f| f.1).unwrap_or_default();
        let all = found.iter().all(|f| f.1.on);
        let next = ask.mask(&first, all);
        let [r, g, b] = (ask.color.or(first.color)).unwrap_or(WHITE);
        let margin = ask.margin.unwrap_or(first.margin);
        self.hud.cmd.message(match ask.value_of {
            Some("Color") => format!("Mask color (R,G,B or #RRGGBB) <{r},{g},{b}>:"),
            Some(_) => format!("Margin beyond the text <{margin}>:"),
            None => {
                let next = match (next.on, next.color) {
                    (false, _) => "None",
                    (true, None) => "Background",
                    (true, Some(_)) => "Solid",
                };
                format!(
                    "Text mask ( None  Background  Solid  Color={r},{g},{b}  Margin={margin} ) <{next}>:"
                )
            }
        });
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The typed or clicked answer to the prompt: a mask or Enter runs, an option changes
    /// what will run. What is not understood is refused, and the prompt stays.
    pub(super) fn text_mask_input(&mut self, line: &str) -> Changed {
        self.hud.cmd.clear();
        let mut ask = self.text_mask;
        let line = line.trim();
        let run = line.is_empty() && ask.value_of.is_none();
        let taken = match ask.value_of.take() {
            // Enter keeps the value shown.
            Some(_) if line.is_empty() => Ok(()),
            Some(option) => ask.take(&format!("{option}={line}")),
            None => line.split_whitespace().try_for_each(|w| ask.take(w)),
        };
        if let Err(e) = taken {
            self.hud.cmd.message(format!("{NAME}: {e}"));
            return self.text_mask_ask(self.text_mask);
        }
        if ask.value_of.is_none() && (run || ask.fill.is_some()) {
            self.prop_prompt = None;
            return self.set_text_masks(ask);
        }
        self.text_mask_ask(ask)
    }

    fn set_text_masks(&mut self, ask: Ask) -> Changed {
        let done = self.try_set_text_masks(ask).unwrap_or_else(|e| (e, false));
        let (text, changed) = done;
        if !changed {
            return self.text_mask_say(&text);
        }
        self.after_layer_edit(Ok(format!("{NAME}: {text}")))
    }

    fn try_set_text_masks(&mut self, ask: Ask) -> Result<(String, bool), String> {
        let (found, others) = self.masks_selected()?;
        let all = found.iter().all(|f| f.1.on);
        let edits: Vec<_> = (found.iter())
            .map(|(id, now)| (*id, *now, ask.mask(now, all)))
            .filter(|(_, now, new)| now != new && (now.on || new.on))
            .collect();
        let skipped = match others {
            0 => String::new(),
            n => format!("; {n} object(s) without a text to mask skipped"),
        };
        let Some((_, _, first)) = edits.first() else {
            return Ok((format!("nothing to change{skipped}"), false));
        };
        let what = match (first.on, first.color) {
            (false, _) => "mask removed from".to_string(),
            (true, None) => "background mask behind".to_string(),
            (true, Some([r, g, b])) => format!("mask in color {r},{g},{b} behind"),
        };
        let text = format!("{what} {} text(s){skipped}", edits.len());
        let a = self.history.authority.as_mut().ok_or("no document")?;
        a.step(NAME, |tx| {
            for (id, _, new) in &edits {
                tx.set_text_mask(*id, new)?;
            }
            Ok(())
        })?;
        Ok((text, true))
    }
}

#[cfg(test)]
#[path = "text_mask_tests.rs"]
mod tests;
