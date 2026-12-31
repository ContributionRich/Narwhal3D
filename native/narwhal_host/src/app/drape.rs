//! SPDX-License-Identifier: GPL-3.0-or-later
//! Drape (#1770): a surface laid over the visible objects inside a rectangle drawn in the
//! active viewport.
//!
//! ONE untrimmed degree-3 NURBS surface over the whole rectangle. It passes through the
//! points where a grid of rays along the view direction first meets a surface,
//! polysurface, solid or mesh (the exact meetings of DrapePt, `drape_pt`), and lies at the
//! maximum depth where a ray meets none. Between those points it is a fit, so the message
//! tells how far it is from the objects, measured along the view at the points and midway
//! between them (`narwhal_pure_core::drape::drape`). Hidden and locked objects are ignored.
//!
//! OURS: `AutoSpacing=Yes` puts [`AUTO_STEPS`] steps on the longer side; `Spacing` is the
//! widest step, made a little smaller where it does not divide a side, with at least three
//! steps each way; `AutoDetectMaxDepth=Yes` takes the farthest place where a ray leaves the
//! objects under the rectangle, `No` asks for a point at the maximum depth, and what lies
//! deeper is not met; at most [`MOST`] points and [`MOST_ALONG`] along a side; the wording.
//! What DrapePt refuses by name is refused here too.
use super::drape_pt::frame;
use super::*;
use crate::app::mesh_extrude::yes_no;
use crate::document::{Face, NurbsSurface};
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::drape::{drape, Drape, Frame, Grid};

const NAME: &str = "Drape";
/// The steps along the longer side with AutoSpacing=Yes.
const AUTO_STEPS: f64 = 40.0;
/// More points than this ask for a wider spacing.
const MOST: usize = 10_000;
const MOST_ALONG: usize = 200;

#[derive(Clone, Debug)]
pub(super) struct Session {
    corners: Vec<P3>,
    spacing: f64,
    auto_spacing: bool,
    auto_depth: bool,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            corners: Vec::new(),
            spacing: 1.0,
            auto_spacing: true,
            auto_depth: true,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let yes = |b: bool| if b { "Yes" } else { "No" };
        vec![
            format!("AutoSpacing={}", yes(self.auto_spacing)),
            format!("Spacing={}", py_format_g(self.spacing)),
            format!("AutoDetectMaxDepth={}", yes(self.auto_depth)),
        ]
    }

    pub(super) fn prompt(&self) -> &'static str {
        match self.corners.len() {
            0 => "First corner of area to drape:",
            1 => "Opposite corner:",
            _ => "Point at the maximum depth:",
        }
    }

    /// The rectangle from the first corner to the second or the cursor, square to the view.
    pub(super) fn wires(&self, cam: &crate::camera::Camera, cursor: Option<P3>) -> Vec<Vec<P3>> {
        let Some(&a) = self.corners.first() else {
            return Vec::new();
        };
        let Some(b) = self.corners.get(1).copied().or(cursor) else {
            return Vec::new();
        };
        vec![drape_pt::rectangle(cam, a, b)]
    }
}

/// The surface as the document keeps it: one untrimmed face.
fn geometry(d: &Drape) -> Geometry {
    let s = &d.surface;
    let inner = |k: &[f64]| k[1..k.len() - 1].to_vec();
    Geometry::Brep {
        faces: vec![Face {
            surface: NurbsSurface {
                order: s.degree.map(|p| p + 1),
                count: s.count,
                knots: [inner(&s.knots[0]), inner(&s.knots[1])],
                cvs: s
                    .poles
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2], 1.0])
                    .collect(),
                rational: false,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }],
        edges: Vec::new(),
    }
}

impl App {
    fn drape_session(&mut self) -> &mut Session {
        &mut self.crv_tool.as_mut().expect("running").drape
    }

    /// A typed answer that is no option: a point, a spacing, or Enter.
    pub(super) fn drape_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_cancel();
        }
        if text.parse::<f64>().is_ok() {
            return self.drape_option("Spacing", Some(text.into()));
        }
        match typed_point(text) {
            Some(q) => self.drape_point(q),
            None => self.curve_tool_say(format!("Unknown answer \"{text}\""), false),
        }
    }

    /// A Yes/No option without a value changes over. A Spacing turns AutoSpacing off.
    pub(super) fn drape_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let s = self.drape_session();
        if opt == "Spacing" {
            let spacing = value
                .and_then(|v| v.parse().ok())
                .filter(|v: &f64| v.is_finite() && *v > 0.0);
            let Some(spacing) = spacing else {
                let say = format!("{opt} needs a number above 0, as {opt}=2");
                return self.curve_tool_say(say, false);
            };
            (s.spacing, s.auto_spacing) = (spacing, false);
        } else {
            let depth = opt == "AutoDetectMaxDepth";
            let now = if depth { s.auto_depth } else { s.auto_spacing };
            let Some(on) = value.map_or(Some(!now), |v| yes_no(&v)) else {
                return self.curve_tool_say(format!("{opt} is Yes or No"), false);
            };
            if depth {
                s.auto_depth = on;
                // Nothing is left to ask once the depth is not picked any more.
                if on && s.corners.len() == 2 {
                    let b = s.corners.pop().expect("two corners");
                    return self.drape_point(b);
                }
            } else {
                s.auto_spacing = on;
            }
        }
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn drape_point(&mut self, q: P3) -> Changed {
        let s = self.drape_session();
        let Some(&first) = s.corners.first() else {
            s.corners.push(q);
            self.ask_curve_tool();
            return quiet();
        };
        let second = s.corners.get(1).copied();
        // What cannot be used is asked for again.
        let cam = self.scene.views[self.scene.active].camera;
        if !cam.parallel {
            return self.curve_tool_say(
                format!("{NAME} in a perspective view is not implemented yet; use a parallel view"),
                false,
            );
        }
        let f = frame(&cam);
        let corners = [first, second.unwrap_or(q)]
            .map(|p| f.local(p))
            .map(|p| [p[0], p[1]]);
        let s = self.drape_session();
        let longest = (0..2)
            .map(|k| (corners[1][k] - corners[0][k]).abs())
            .fold(0.0, f64::max);
        let spacing = if s.auto_spacing {
            longest / AUTO_STEPS
        } else {
            s.spacing
        };
        let Some(grid) = Grid::covering(corners[0], corners[1], spacing) else {
            return self.curve_tool_say(
                format!("{NAME}: the rectangle has no area; nothing added"),
                false,
            );
        };
        if grid.total() > MOST || grid.count.iter().any(|&n| n > MOST_ALONG) {
            return self.curve_tool_say(
                format!(
                    "{NAME}: more than {MOST} points, or {MOST_ALONG} along a side; use a \
                     wider Spacing"
                ),
                false,
            );
        }
        if second.is_none() && !self.drape_session().auto_depth {
            self.drape_session().corners.push(q);
            self.ask_curve_tool();
            return quiet();
        }
        let floor = second.map(|_| f.local(q)[2]);
        match self.drape_run(f, &grid, corners, floor) {
            Ok(Some(msg)) => self.curve_tool_end(msg, true),
            Ok(None) => {
                let above = floor.map_or("", |_| " nearer than the maximum depth");
                self.curve_tool_end(
                    format!("{NAME}: nothing to drape{above}; nothing added"),
                    false,
                )
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false),
        }
    }

    /// Adds the surface as ONE Undo step and tells about it; `None` with nothing to drape.
    fn drape_run(
        &mut self,
        front: Frame,
        grid: &Grid,
        corners: [[f64; 2]; 2],
        floor: Option<f64>,
    ) -> Result<Option<String>, String> {
        let half = grid.halved();
        let mut rays = vec![(front, half)];
        if floor.is_none() {
            // Rays from behind first meet each object where it is farthest.
            let Frame([right, up, into]) = front;
            rays.push((Frame([right, up, into.map(|x| -x)]), half));
        }
        let seen = self.drape_rays(corners, false, &rays)?;
        let depth = |p: &P3| front.local(*p)[2];
        let far = match (floor, seen.get(1)) {
            (None, Some(behind)) => {
                let d = behind.iter().flatten().map(depth);
                d.fold(f64::NEG_INFINITY, f64::max)
            }
            (f, _) => f.unwrap_or(f64::NEG_INFINITY),
        };
        let Some(d) = drape(front, grid, &seen[0], far) else {
            return Ok(None);
        };
        self.add_named(NAME, vec![geometry(&d)], vec![None])?;
        let [n, m] = grid.count;
        let off = if d.deviation < 1e-9 {
            "under 1e-09".into()
        } else {
            py_format_g(d.deviation)
        };
        let mut msg = format!(
            "{NAME}: surface added through {n} x {m} points; measured deviation {off} along the view"
        );
        if d.missed > 0 {
            msg += &format!(
                "; {} of the points are over no object, at the maximum depth",
                d.missed
            );
        }
        Ok(Some(msg))
    }
}

#[cfg(test)]
#[path = "drape_tests.rs"]
mod tests;
