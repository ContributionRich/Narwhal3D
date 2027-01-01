//! SPDX-License-Identifier: GPL-3.0-or-later
//! FilletEdge `FromTwoPoints` (#1704): two picked (or typed) points; their distance becomes
//! `NextRadius`, fed to the running FilletEdge exactly as a typed radius, so the fillet is
//! the same exact OCCT rolling-ball fillet. Enter cancels the two-point pick and keeps the
//! radius; nothing is recorded until the fillet itself is made (ONE Undo step).
//!
//! OURS: the prompts ("First point of radius", "Second point of radius") and the option
//! being offered at the edge prompt only.
use super::{App, Changed};
use crate::tess::P3;
use narwhal_command_core::engine::Input;

const NAME: &str = "FilletEdge";
pub(super) const OPTION: &str = "FromTwoPoints";

/// The radius two picked points show: their distance, or None where they coincide (or are
/// not finite). Shared with the Variable*Srf handle step's FromTwoPoints (`var_handles`).
pub(super) fn two_point_distance(a: P3, b: P3) -> Option<f64> {
    let d = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
    (d > 0.0 && d.is_finite()).then_some(d)
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// FromTwoPoints is taking its points.
    pub(super) fn fillet_two_live(&self) -> bool {
        self.fillet_two.is_some() && self.runner.active_name() == Some(NAME)
    }

    pub(super) fn fillet_two_prompt(&self) -> Option<String> {
        if !self.fillet_two_live() {
            return None;
        }
        Some(match self.fillet_two.as_ref().map_or(0, Vec::len) {
            0 => "First point of radius:".into(),
            _ => "Second point of radius:".into(),
        })
    }

    /// A line typed while a command runs: the option itself at FilletEdge's edge prompt,
    /// or a point / Enter while the two points are asked. None passes the line on.
    pub(super) fn fillet_two_typed(&mut self, line: &str) -> Option<Changed> {
        let word = line.trim();
        if self.fillet_two_live() {
            if word.is_empty() {
                self.fillet_two = None;
                self.hud.cmd.message(format!("{NAME}: {OPTION} cancelled"));
                return Some(redraw());
            }
            return Some(match super::curves1::typed_point(word) {
                Some(p) => self.fillet_two_point(p),
                None => {
                    self.hud
                        .cmd
                        .message(format!("{NAME}: type a point, or press Enter to cancel"));
                    redraw()
                }
            });
        }
        self.fillet_two = None;
        if self.runner.active_name() == Some(NAME)
            && self.picking_edges()
            && word.eq_ignore_ascii_case(OPTION)
        {
            self.fillet_two = Some(Vec::new());
            return Some(redraw());
        }
        None
    }

    pub(super) fn fillet_two_click(&mut self, x: f64, y: f64) -> Changed {
        match self.snapped(x, y).map(|s| s.point) {
            Some(p) => self.fillet_two_point(p),
            None => Changed::default(),
        }
    }

    fn fillet_two_point(&mut self, p: P3) -> Changed {
        let pts = self.fillet_two.get_or_insert_with(Vec::new);
        pts.push(p);
        if pts.len() < 2 {
            return redraw();
        }
        let (a, b) = (pts[0], pts[1]);
        let Some(d) = two_point_distance(a, b) else {
            pts.pop();
            self.hud
                .cmd
                .message(format!("{NAME}: the two points are the same; pick another"));
            return redraw();
        };
        self.fillet_two = None;
        let step = self.runner.feed(Input::Text(&format!("NextRadius={d}")));
        self.log(step)
    }
}
