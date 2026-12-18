// SPDX-License-Identifier: GPL-3.0-or-later
//! SmartTrack basics. MEASURED (help `options/modeling_aids_smarttrack`):
//! * smart points are captured automatically by hovering on an End, Point, Mid, Cen or
//!   Vertex snap; manually by tapping Ctrl; tapping Ctrl twice clears them all;
//! * at most "Max number of smart points" are held; the oldest disappear first;
//! * tracking lines are ortho lines through a smart point, shown when the cursor is
//!   along or near one; snapping goes to tracking-line intersections and to the lines.
//!
//! Built here: capture/clear/limit, ortho tracking lines along the CPlane X/Y axes,
//! and the intersection of tracking lines from two smart points. NOT built, refused by
//! name through [`SmartTrack::unsupported`]: OrthoAngle other than the CPlane axes,
//! tangent/perpendicular tracking lines, tracking-line x real-curve intersections,
//! construction guides, and typed distance / relative coordinates from a smart point.
//! The hover activation delay is the host's timer; neither delay nor max count has a
//! documented default, so both are caller-supplied (no invented value).
use crate::curve::{add, dot, scale, sub};
use crate::{CPlane, Mode, View, P3};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackUnsupported {
    OrthoAngle,
    TanPerpLines,
    LineCurveIntersections,
    Guides,
    TypedDistance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    /// On one tracking line through `points[from]`.
    Line { from: usize },
    /// Where tracking lines from two smart points cross.
    Crossing { a: usize, b: usize },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackSnap {
    pub kind: TrackKind,
    pub point: P3,
    pub screen: [f64; 2],
    pub distance_px: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SmartTrack {
    pub max_points: usize,
    points: Vec<P3>,
}

impl SmartTrack {
    pub fn new(max_points: usize) -> Self {
        SmartTrack {
            max_points,
            points: Vec::new(),
        }
    }
    pub fn points(&self) -> &[P3] {
        &self.points
    }
    /// Automatic capture after the host's hover delay; only End, Point, Mid, Cen and
    /// Vertex capture automatically. Returns whether it was captured.
    pub fn hover_capture(&mut self, p: P3, mode: Mode) -> bool {
        matches!(
            mode,
            Mode::End | Mode::Point | Mode::Mid | Mode::Cen | Mode::Vertex
        ) && self.capture(p)
    }
    /// Ctrl tap: a manual smart point anywhere.
    pub fn capture(&mut self, p: P3) -> bool {
        if self.max_points == 0 || !p.iter().all(|v| v.is_finite()) {
            return false;
        }
        if self.points.contains(&p) {
            return false;
        }
        if self.points.len() == self.max_points {
            self.points.remove(0); // the oldest disappears
        }
        self.points.push(p);
        true
    }
    /// Ctrl tapped twice.
    pub fn clear(&mut self) {
        self.points.clear()
    }
    pub fn unsupported() -> &'static [TrackUnsupported] {
        &[
            TrackUnsupported::OrthoAngle,
            TrackUnsupported::TanPerpLines,
            TrackUnsupported::LineCurveIntersections,
            TrackUnsupported::Guides,
            TrackUnsupported::TypedDistance,
        ]
    }

    /// The tracking snap near `mouse` within `radius_px`: a crossing of two smart
    /// points' ortho lines wins over a single line (it is the more specific point,
    /// OURS order); then the nearer on screen.
    pub fn track(
        &self,
        view: &View,
        cplane: &CPlane,
        mouse: [f64; 2],
        radius_px: f64,
    ) -> Option<TrackSnap> {
        let axes = [cplane.x, cplane.y];
        let mut best: Option<TrackSnap> = None;
        let mut consider = |kind: TrackKind, p: P3| {
            if let Some(s) = view.project(p) {
                let d = (s[0] - mouse[0]).hypot(s[1] - mouse[1]);
                let rank = |k: &TrackKind| matches!(k, TrackKind::Line { .. }) as u8;
                if d <= radius_px
                    && best.is_none_or(|b| (rank(&kind), d) < (rank(&b.kind), b.distance_px))
                {
                    best = Some(TrackSnap {
                        kind,
                        point: p,
                        screen: s,
                        distance_px: d,
                    });
                }
            }
        };
        for (i, &a) in self.points.iter().enumerate() {
            for (j, &b) in self.points.iter().enumerate() {
                if i == j {
                    continue;
                }
                // a's X line meets b's Y line at the cplane coordinates (a.x, b.y)
                let (ua, _) = local(cplane, a);
                let (_, vb) = local(cplane, b);
                let height = dot(sub(a, cplane.origin), normal(cplane));
                let height_b = dot(sub(b, cplane.origin), normal(cplane));
                if (height - height_b).abs() <= 1e-9 * (1.0 + height.abs()) {
                    let p = add(
                        add(cplane.origin, scale(normal(cplane), height)),
                        add(scale(cplane.x, ua), scale(cplane.y, vb)),
                    );
                    consider(TrackKind::Crossing { a: i, b: j }, p);
                }
            }
            for axis in axes {
                if let Some(p) = nearest_on_line(view, a, axis, mouse) {
                    consider(TrackKind::Line { from: i }, p);
                }
            }
        }
        best
    }
}

fn normal(c: &CPlane) -> P3 {
    crate::curve::cross(c.x, c.y)
}
fn local(c: &CPlane, p: P3) -> (f64, f64) {
    let d = sub(p, c.origin);
    (dot(d, c.x), dot(d, c.y))
}

/// The point of the infinite line p + s d whose projection is nearest `mouse`: the
/// nearest point on the projected 2-D line, mapped back exactly through the
/// projective parameterisation.
fn nearest_on_line(view: &View, p: P3, d: P3, mouse: [f64; 2]) -> Option<P3> {
    let s0 = view.project(p)?;
    let s1 = view
        .project(add(p, d))
        .or_else(|| view.project(sub(p, d)))?;
    let dir = [s1[0] - s0[0], s1[1] - s0[1]];
    let l2 = dir[0] * dir[0] + dir[1] * dir[1];
    if !(l2 > 0.0) {
        return None;
    }
    let k = ((mouse[0] - s0[0]) * dir[0] + (mouse[1] - s0[1]) * dir[1]) / l2;
    let q = [s0[0] + k * dir[0], s0[1] + k * dir[1]];
    // clip coordinates are affine in s: X(s) = X0 + s Xd, W(s) = W0 + s Wd
    let m = &view.matrix;
    let row = |r: usize, v: P3, w: f64| {
        m[r * 4] * v[0] + m[r * 4 + 1] * v[1] + m[r * 4 + 2] * v[2] + m[r * 4 + 3] * w
    };
    let (x0, xd, y0, yd) = (row(0, p, 1.), row(0, d, 0.), row(1, p, 1.), row(1, d, 0.));
    let (w0, wd) = (row(3, p, 1.), row(3, d, 0.));
    let nx = (q[0] - view.x0) / view.width * 2.0 - 1.0;
    let ny = 1.0 - (q[1] - view.y0) / view.height * 2.0;
    let (sx, sy) = (xd - nx * wd, yd - ny * wd);
    let s = if sx.abs() >= sy.abs() {
        (nx * w0 - x0) / sx
    } else {
        (ny * w0 - y0) / sy
    };
    s.is_finite().then(|| add(p, scale(d, s)))
}
