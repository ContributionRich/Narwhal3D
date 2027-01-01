// SPDX-License-Identifier: GPL-3.0-or-later
//! The document's display toggles (LinetypeDisplay, PrintDisplay). Display only: they
//! record no Undo step and no Undo changes them, but the document is marked modified so
//! a save keeps them. OURS: reserved document text, one JSON object.
use crate::{Document, Error, Result};
const KEY: &str = "Narwhal3D:ViewportDisplay";

/// How the viewports draw linetypes and print widths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayToggles {
    /// Dashed linetypes are drawn (else every curve draws continuous).
    pub linetypes: bool,
    /// Print widths are drawn.
    pub print_widths: bool,
    /// PrintDisplay's Thickness: the drawn width is the print width times this.
    pub print_thickness: f64,
    /// PrintDisplay's Color: Print (true) draws objects in their print colours while print
    /// display is on; Display (false) keeps the normal colours.
    pub print_colors: bool,
}

impl Default for DisplayToggles {
    fn default() -> Self {
        Self {
            linetypes: true,
            print_widths: false,
            print_thickness: 1.0,
            print_colors: true,
        }
    }
}

impl DisplayToggles {
    fn to_json(self) -> String {
        serde_json::json!({
            "linetypes": self.linetypes,
            "print_widths": self.print_widths,
            "print_thickness": self.print_thickness,
            "print_colors": self.print_colors,
        })
        .to_string()
    }
    fn from_json(s: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        let d = Self::default();
        let t = v["print_thickness"].as_f64().unwrap_or(d.print_thickness);
        Some(Self {
            linetypes: v["linetypes"].as_bool().unwrap_or(d.linetypes),
            print_widths: v["print_widths"].as_bool().unwrap_or(d.print_widths),
            print_colors: v["print_colors"].as_bool().unwrap_or(d.print_colors),
            print_thickness: if t.is_finite() && t > 0.0 {
                t
            } else {
                d.print_thickness
            },
        })
    }
}

impl Document {
    /// The display toggles (defaults when the file stores none).
    pub fn display_toggles(&self) -> DisplayToggles {
        self.document_text
            .iter()
            .find(|(k, _)| k == KEY)
            .and_then(|(_, v)| DisplayToggles::from_json(v))
            .unwrap_or_default()
    }

    /// Store the toggles WITHOUT an Undo step; the document is marked modified only
    /// when they change. True when they changed.
    pub fn bind_display_toggles(&mut self, t: DisplayToggles) -> Result<bool> {
        if !(t.print_thickness.is_finite() && t.print_thickness > 0.0) {
            return Err(Error::new("refused: Thickness must be above 0"));
        }
        if self.display_toggles() == t {
            return Ok(false);
        }
        let json = t.to_json();
        if let Some((_, v)) = self.document_text.iter_mut().find(|(k, _)| k == KEY) {
            *v = json;
        } else {
            self.document_text.push((KEY.into(), json));
        }
        self.modified = true;
        Ok(true)
    }

    /// An Undo / Redo restores the document text: the toggles are kept as they are.
    pub(crate) fn keep_display_toggles(&mut self, before: Option<String>) {
        self.document_text.retain(|(k, _)| k != KEY);
        if let Some(v) = before {
            self.document_text.push((KEY.into(), v));
        }
    }

    pub(crate) fn display_toggles_text(&self) -> Option<String> {
        self.document_text
            .iter()
            .find(|(k, _)| k == KEY)
            .map(|(_, v)| v.clone())
    }
}
