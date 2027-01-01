// SPDX-License-Identifier: GPL-3.0-or-later
//! AddGuide and RemoveGuide (#91), steps of `curves1`: endless straight construction
//! lines, drawn in every view, which the Near and Int object snaps also find
//! (`narwhal_host_snaps::Guide`).
//!
//! Guides are no objects: never selected, printed, exported, counted or part of a
//! bounding box. OURS: they last until another document takes this one's place and are not saved
//! with the file, placing or removing one is no Undo step, they are drawn over the model,
//! and the wording.
use super::*;
use crate::camera::Camera;
use crate::pick::CURVE_PICK_PX;
use crate::snap::snap_view;
use crate::ui::Marks;
use narwhal_host_snaps::Guide;

#[derive(Clone, Debug, Default)]
pub(in crate::app) struct Guides {
    pub lines: Vec<Guide>,
    /// The document they were placed in (`App::generation`).
    generation: u64,
}

pub(super) fn prompt(r: &Running) -> &'static str {
    if r.kind == Kind::AddGuide {
        match (r.points.is_empty(), r.reported) {
            (true, 0) => "First point of the guide:",
            (true, _) => "First point of the next guide. Press Enter when done:",
            (false, _) => "Second point of the guide:",
        }
    } else if r.guides.is_empty() {
        "Select guides to remove:"
    } else {
        "Select guides to remove. Press Enter when done:"
    }
}

fn count(n: usize) -> String {
    format!("{n} guide{}", if n == 1 { "" } else { "s" })
}

/// The drawn part of `g` in the view of `cam`, in window pixels.
fn drawn(g: &Guide, cam: &Camera) -> Option<[(f64, f64); 2]> {
    g.visible(&snap_view(cam)).map(|e| e.map(|[x, y]| (x, y)))
}

/// How far `(x, y)` is from the segment.
fn away([a, b]: [(f64, f64); 2], x: f64, y: f64) -> f64 {
    let d = (b.0 - a.0, b.1 - a.1);
    let len = d.0 * d.0 + d.1 * d.1;
    let t = if len > 0.0 {
        (((x - a.0) * d.0 + (y - a.1) * d.1) / len).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (a.0 + t * d.0 - x).hypot(a.1 + t * d.1 - y)
}

impl App {
    /// Another document has none of the last one's guides.
    pub(in crate::app) fn guides_refresh(&mut self) {
        if self.guides.generation != self.generation {
            self.guides = Guides {
                lines: Vec::new(),
                generation: self.generation,
            };
        }
    }

    /// The first point of the guide being placed: Ortho and the snaps that need an
    /// earlier point start there.
    pub(in crate::app) fn guide_base(&self) -> Option<P3> {
        let r = self.crv_tool.as_ref()?;
        (r.kind == Kind::AddGuide).then(|| r.points.first().copied())?
    }

    pub(super) fn add_guide_point(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let Some(&first) = r.points.first() else {
            r.points.push(q);
            self.ask_curve_tool();
            return quiet();
        };
        let Some(g) = Guide::through(first, q) else {
            return self.curve_tool_say(
                "AddGuide: both points are in the same place; no guide added".into(),
                false,
            );
        };
        r.points.clear();
        r.reported += 1;
        self.guides.lines.push(g);
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn add_guide_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.add_guide_end();
        }
        match typed_point(text) {
            Some(q) => self.add_guide_point(q),
            None => self.curve_tool_say(format!("Unknown answer \"{text}\""), false),
        }
    }

    pub(super) fn add_guide_end(&mut self) -> Changed {
        match self.crv_tool.as_ref().map_or(0, |r| r.reported) {
            0 => self.curve_tool_cancel(),
            n => self.curve_tool_end(format!("AddGuide: {} added", count(n)), false),
        }
    }

    /// A click takes the guide drawn nearest to it, or gives a taken one back.
    pub(super) fn remove_guide_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(cam) = self.view_camera(x, y).copied() else {
            return Changed::default();
        };
        let near = self
            .guides
            .lines
            .iter()
            .enumerate()
            .filter_map(|(k, g)| Some((k, away(drawn(g, &cam)?, x, y))))
            .filter(|(_, d)| *d <= CURVE_PICK_PX)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let Some((k, _)) = near else {
            return self.curve_tool_say("RemoveGuide: no guide there".into(), false);
        };
        let taken = &mut self.crv_tool.as_mut().expect("running").guides;
        match taken.iter().position(|t| *t == k) {
            Some(at) => {
                taken.remove(at);
            }
            None => taken.push(k),
        }
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn remove_guide_input(&mut self, text: &str) -> Changed {
        let all = match_option(text, &["All".into()]).is_some();
        if !all && !text.is_empty() {
            return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
        }
        let taken = &self.crv_tool.as_ref().expect("running").guides;
        let before = self.guides.lines.len();
        let mut k = 0;
        self.guides.lines.retain(|_| {
            k += 1;
            !all && !taken.contains(&(k - 1))
        });
        let n = before - self.guides.lines.len();
        let msg = match n {
            0 => "RemoveGuide: no guide selected; nothing removed".to_string(),
            n => format!("RemoveGuide: {} removed", count(n)),
        };
        self.curve_tool_end(msg, false)
    }

    /// The guides in every view, and the one being placed through the cursor.
    pub(in crate::app) fn guide_marks(
        &self,
        marks: &mut Marks,
        cams: &[&Camera],
        cursor: Option<P3>,
    ) {
        let taken = self.crv_tool.as_ref().map_or(&[][..], |r| &r.guides[..]);
        let placing = self
            .guide_base()
            .zip(cursor)
            .and_then(|(a, b)| Guide::through(a, b));
        for cam in cams {
            for (k, g) in self.guides.lines.iter().enumerate() {
                let Some(line) = drawn(g, cam) else {
                    continue;
                };
                let picked = taken.contains(&k);
                if line[0] == line[1] {
                    // Seen end on: a dot, since a line without length paints nothing.
                    let dot = narwhal_pure_core::pointdisplay::Style::RoundSimple;
                    marks
                        .points
                        .push((line[0], crate::ui::guide_color(picked), dot as u32));
                }
                marks.guides.push((line, picked));
            }
            marks.preview.extend(placing.and_then(|g| drawn(&g, cam)));
        }
    }
}
