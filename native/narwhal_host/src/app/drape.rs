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
//! The surface has one control point for each of those points. `AutoSpacing=Yes` spaces them
//! evenly, `Spacing` apart; `No` takes `U` of them along the view's right direction and `V`
//! along its up direction.
//!
//! OURS: the spacing is made a little smaller where it does not divide a side, with at least
//! three steps each way; `U` and `V` are 10 at the start and go from [`LEAST_ALONG`] to
//! [`MOST_ALONG`]; `AutoDetectMaxDepth=Yes` takes the farthest place where a ray leaves the
//! objects under the rectangle, `No` asks for a point at the maximum depth, and what lies
//! deeper is not met; at most [`MOST`] points; the wording.
//! What DrapePt refuses by name is refused here too.
use super::drape_pt::{frame, Places};
use super::*;
use crate::app::mesh_extrude::yes_no;
use crate::document::{Face, NurbsSurface};
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::drape::{drape, Drape, Frame, Grid};

const NAME: &str = "Drape";
/// More points than this, or along one side, are refused.
const MOST: usize = 10_000;
const MOST_ALONG: usize = 200;
/// The fewest points along a side: a cubic needs four.
const LEAST_ALONG: usize = 4;

#[derive(Clone, Debug)]
pub(super) struct Session {
    corners: Vec<P3>,
    places: Places,
    auto_depth: bool,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            corners: Vec::new(),
            places: Places::default(),
            auto_depth: true,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let depth = if self.auto_depth { "Yes" } else { "No" };
        let mut out = self.places.options();
        out.push(format!("AutoDetectMaxDepth={depth}"));
        out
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

    /// A typed answer that is no option: a point, a spacing with AutoSpacing, or Enter.
    pub(super) fn drape_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_cancel();
        }
        let places = self.drape_session().places;
        if places.auto && text.parse::<f64>().is_ok() {
            return self.drape_option("Spacing", Some(text.into()));
        }
        match typed_point(text) {
            Some(q) => self.drape_point(q),
            None => self.curve_tool_say(places.unknown(text), false),
        }
    }

    /// A Yes/No option without a value changes over.
    pub(super) fn drape_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let s = self.drape_session();
        if opt == "AutoDetectMaxDepth" {
            let Some(on) = value.map_or(Some(!s.auto_depth), |v| yes_no(&v)) else {
                return self.curve_tool_say(format!("{opt} is Yes or No"), false);
            };
            s.auto_depth = on;
            // Nothing is left to ask once the depth is not picked any more.
            if on && s.corners.len() == 2 {
                let b = s.corners.pop().expect("two corners");
                return self.drape_point(b);
            }
        } else if let Err(say) = s.places.set(opt, value, LEAST_ALONG..=MOST_ALONG) {
            return self.curve_tool_say(say, false);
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
        let places = self.drape_session().places;
        let grid = if places.auto {
            Grid::covering(corners[0], corners[1], places.spacing)
        } else {
            // From the lower left corner, so that the surface looks at the viewer.
            let end =
                |pick: fn(f64, f64) -> f64| [0, 1].map(|k| pick(corners[0][k], corners[1][k]));
            Grid::counted(end(f64::min), end(f64::max), places.count)
        };
        let Some(grid) = grid else {
            return self.curve_tool_say(
                format!("{NAME}: the rectangle has no area; nothing added"),
                false,
            );
        };
        if grid.total() > MOST || grid.count.iter().any(|&n| n > MOST_ALONG) {
            return self.curve_tool_say(
                format!(
                    "{NAME}: more than {MOST} points, or {MOST_ALONG} along a side; use {}",
                    places.fewer()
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
