// SPDX-License-Identifier: GPL-3.0-or-later
//! CurvatureAnalysis / CurvatureAnalysisOff (#94), run by the host (`shape_cmds` picks the
//! objects). Surfaces and polysurfaces are false-coloured by the curvature of their exact
//! surfaces (`crate::curvature_colors`), next to DraftAngleAnalysis and in the same way.
//! Display only: no geometry change and no Undo step.
//!
//! OURS: curvature counts as positive where a solid is convex (an open surface: where it
//! bends away from its normal); the colours run from red at Min to blue at Max; AutoRange
//! takes both from the objects shown, and typing Min or Max turns it off. An object has one
//! analysis at a time, the later one.

use super::{App, Changed};
use crate::curvature_colors::{span, Curvature, Style};
use narwhal_host_document as hd;
use std::sync::Arc;

const NAME: &str = "CurvatureAnalysis";

/// The analysis' options and objects.
pub(super) struct CurvatureAnalysis {
    style: Style,
    auto: bool,
    /// The colour range: typed, or the last one AutoRange found.
    min: f64,
    max: f64,
    ids: Vec<hd::Id>,
    /// The document revision the shapes were read at (None: read them again).
    stamp: Option<u64>,
}

impl Default for CurvatureAnalysis {
    fn default() -> Self {
        Self {
            style: Style::default(),
            auto: true,
            min: 0.0,
            max: 1.0,
            ids: Vec::new(),
            stamp: None,
        }
    }
}

/// Four significant digits: curvatures of large objects are small numbers.
fn number(n: f64) -> String {
    if n.is_infinite() {
        return "infinite".into();
    }
    let n: f64 = format!("{n:.3e}").parse().unwrap_or(n);
    if n == 0.0 {
        "0".into()
    } else {
        n.to_string()
    }
}

impl CurvatureAnalysis {
    /// Whether colours are shown.
    pub(super) fn on(&self) -> bool {
        !self.ids.is_empty()
    }

    fn options(&self) -> String {
        format!(
            "Style={} AutoRange={} Min={} Max={}",
            self.style.word(),
            if self.auto { "Yes" } else { "No" },
            number(self.min),
            number(self.max)
        )
    }
}

impl App {
    pub(super) fn curvature_analysis_prompt(&self) -> String {
        format!(
            "Select surfaces or polysurfaces for curvature analysis ( {} ). \
             Press Enter when done",
            self.curvature_analysis.options()
        )
    }

    /// A typed option; Err is the message.
    pub(super) fn curvature_analysis_option(&mut self, word: &str) -> Result<(), String> {
        let (name, value) = word.split_once('=').unwrap_or((word, ""));
        let (name, value) = (name.trim(), value.trim());
        let c = &mut self.curvature_analysis;
        match name.to_ascii_lowercase().as_str() {
            "style" => {
                let now = Style::ALL.iter().position(|s| *s == c.style).unwrap_or(0);
                c.style = match value {
                    "" => Style::ALL[(now + 1) % Style::ALL.len()],
                    v => Style::ALL
                        .into_iter()
                        .find(|s| s.word().eq_ignore_ascii_case(v))
                        .ok_or_else(|| {
                            format!("{NAME}: Style is Gaussian, Mean, MinRadius or MaxRadius")
                        })?,
                };
            }
            "autorange" => {
                c.auto = match value.to_ascii_lowercase().as_str() {
                    "" => !c.auto,
                    "yes" => true,
                    "no" => false,
                    _ => return Err(format!("{NAME}: AutoRange is Yes or No")),
                };
            }
            end @ ("min" | "max") => {
                let Some(v) = value.parse::<f64>().ok().filter(|v| v.is_finite()) else {
                    return Err(format!("{NAME}: type a number, as {name}=0.5"));
                };
                *(if end == "min" { &mut c.min } else { &mut c.max }) = v;
                c.auto = false;
            }
            _ => return Err(format!("{NAME}: unknown option {word:?}")),
        }
        Ok(())
    }

    /// The analysis on `names` (added to those already shown), or why not: any object
    /// that cannot be analysed refuses the whole run by name. The message.
    pub(super) fn curvature_analysis_add(&mut self, names: &[String]) -> String {
        let c = &self.curvature_analysis;
        if !c.auto && c.min >= c.max {
            return format!("{NAME}: Min must be below Max");
        }
        let mut added = Vec::new();
        for n in names {
            match self.analysis_target(NAME, n) {
                Ok(id) => added.push(id),
                Err(e) => return e,
            }
        }
        self.draft_angle_leave(&added);
        for id in added {
            if !self.curvature_analysis.ids.contains(&id) {
                self.curvature_analysis.ids.push(id);
            }
        }
        self.curvature_analysis.stamp = None;
        self.curvature_analysis_refresh();
        let k = self.curvature_analysis.ids.len();
        let mut msg = format!("{NAME}: {k} object{} shown", if k == 1 { "" } else { "s" });
        if let Some(shown) = &self.scene.curvature {
            let values = shown.values(&self.scene.doc.objects, &self.scene.shaded);
            let finite = span(&values);
            let flat = values.contains(&Some(f64::INFINITY));
            if finite.is_some() || flat {
                let lo = finite.map_or(f64::INFINITY, |r| r.0);
                let hi = match finite {
                    Some(r) if !flat => r.1,
                    _ => f64::INFINITY,
                };
                msg += &format!("; {} {} to {}", shown.style.label(), number(lo), number(hi));
            }
            if let (true, Some((lo, hi))) = (self.curvature_analysis.auto, finite) {
                self.curvature_analysis.min = lo;
                self.curvature_analysis.max = hi;
            }
        }
        msg + &format!(
            " ({}; colours in shaded views)",
            self.curvature_analysis.options()
        )
    }

    /// CurvatureAnalysisOff: the colours are removed.
    pub(super) fn curvature_analysis_off(&mut self) -> Changed {
        self.hud.cmd.set_last("CurvatureAnalysisOff");
        let msg = if self.curvature_analysis.on() {
            "CurvatureAnalysisOff: curvature colours off"
        } else {
            "CurvatureAnalysisOff: no curvature analysis is on"
        };
        self.curvature_analysis.ids.clear();
        self.curvature_analysis_refresh();
        self.hud.cmd.message(msg);
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// Another analysis takes `ids` over.
    pub(super) fn curvature_analysis_leave(&mut self, ids: &[hd::Id]) {
        self.curvature_analysis.ids.retain(|id| !ids.contains(id));
        self.curvature_analysis.stamp = None;
        self.curvature_analysis_refresh();
    }

    /// The scene's analysis, re-made from the document when it changed.
    pub(super) fn curvature_analysis_refresh(&mut self) {
        let c = &self.curvature_analysis;
        if c.ids.is_empty() {
            self.scene.curvature = None;
            return;
        }
        let revision = self
            .history
            .authority
            .as_ref()
            .map_or(0, |a| a.doc.revision());
        if c.stamp == Some(revision) {
            return;
        }
        let objects = c
            .ids
            .iter()
            .filter_map(|&id| Some((id.0, self.exact_shape(id).ok()?)))
            .collect();
        self.scene.curvature = Some(Arc::new(Curvature {
            style: c.style,
            range: (!c.auto).then_some((c.min, c.max)),
            objects,
        }));
        self.curvature_analysis.stamp = Some(revision);
    }
}

#[cfg(test)]
#[path = "curvature_analysis_tests.rs"]
mod tests;
