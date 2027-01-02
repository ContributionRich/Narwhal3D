// SPDX-License-Identifier: GPL-3.0-or-later
//! Construction guides: endless straight lines that only help to pick points (#91,
//! AddGuide). A guide offers Near and Int, nothing else; it is not document geometry.
//!
//! Every answer is exact: the nearest place is solved on the projected line (a straight
//! line in every view, perspective too), and a guide meets a curve on the curve itself.
use crate::curve::{add, cross, dist, dot, norm, scale, sub, Curve, P3};
use crate::{CPlane, View};

/// How near two guides, or a guide and a curve, must come to meet: the tolerance of
/// every other Int.
const MEET: f64 = 1e-6;

/// An endless straight line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guide {
    origin: P3,
    /// Unit length.
    dir: P3,
}

impl Guide {
    /// The line through two places; None when they are the same place or not finite.
    pub fn through(a: P3, b: P3) -> Option<Guide> {
        let d = sub(b, a);
        let len = norm(d);
        let size = 1.0 + norm(a).max(norm(b));
        (len.is_finite() && len > 1e-12 * size).then(|| Guide {
            origin: a,
            dir: scale(d, 1.0 / len),
        })
    }

    pub fn origin(&self) -> P3 {
        self.origin
    }

    pub fn direction(&self) -> P3 {
        self.dir
    }

    fn at(&self, t: f64) -> P3 {
        add(self.origin, scale(self.dir, t))
    }

    /// Whether the guide, whose place and direction are `p` and `d` in homogeneous pixels,
    /// is drawn as one dot: it runs along the view direction or through the eye.
    fn end_on(view: &View, p: P3, d: P3) -> bool {
        let [a, b, _] = cross(p, d);
        !(a.hypot(b) > 1e-9 * view.pixel_scale() * p[2].abs().max(d[2].abs()))
    }

    /// The place drawn nearest to `mouse`. A guide seen end on is drawn as one dot: then
    /// it is where the guide meets the construction plane, if it does.
    pub fn near_screen(&self, view: &View, mouse: [f64; 2], cplane: &CPlane) -> Option<P3> {
        let (p, d) = (
            view.homogeneous(self.origin, 1.0),
            view.homogeneous(self.dir, 0.0),
        );
        if Self::end_on(view, p, d) {
            let z = cross(cplane.x, cplane.y);
            let slope = dot(self.dir, z);
            let t = dot(sub(cplane.origin, self.origin), z) / slope;
            return (slope.abs() > 1e-9).then(|| self.at(t));
        }
        // The drawn line a x + b y + c = 0.
        let [a, b, c] = cross(p, d);
        let n = a.hypot(b);
        let off = (a * mouse[0] + b * mouse[1] + c) / n;
        let foot = [mouse[0] - off * a / n, mouse[1] - off * b / n];
        // The parameter that is drawn at the foot, measured along the drawn line.
        let u = [-b / n, a / n];
        let s = foot[0] * u[0] + foot[1] * u[1];
        let t = (s * p[2] - (p[0] * u[0] + p[1] * u[1])) / (d[0] * u[0] + d[1] * u[1] - s * d[2]);
        let q = self.at(t);
        q.iter().all(|v| v.is_finite()).then_some(q)
    }

    /// The drawn part of the guide in the pane of `view`, in pixels: None when none of it
    /// is in the picture.
    pub fn visible(&self, view: &View) -> Option<[[f64; 2]; 2]> {
        let (p, d) = (
            view.homogeneous(self.origin, 1.0),
            view.homogeneous(self.dir, 0.0),
        );
        let (x1, y1) = (view.x0 + view.width, view.y0 + view.height);
        if Self::end_on(view, p, d) {
            // Any place of it in front of the eye.
            let h = if p[2] > 1e-12 {
                p
            } else {
                scale(d, d[2].signum())
            };
            let dot = [h[0] / h[2], h[1] / h[2]];
            let inside = (view.x0..=x1).contains(&dot[0]) && (view.y0..=y1).contains(&dot[1]);
            return inside.then_some([dot, dot]);
        }
        // Each side of the pane keeps the parameters with f + t g >= 0.
        let sides = [
            (p[0] - view.x0 * p[2], d[0] - view.x0 * d[2]),
            (x1 * p[2] - p[0], x1 * d[2] - d[0]),
            (p[1] - view.y0 * p[2], d[1] - view.y0 * d[2]),
            (y1 * p[2] - p[1], y1 * d[2] - d[1]),
        ];
        let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
        for (f, g) in sides {
            if g == 0.0 {
                if f < 0.0 {
                    return None;
                }
            } else if g > 0.0 {
                lo = lo.max(-f / g);
            } else {
                hi = hi.min(-f / g);
            }
        }
        if !(lo <= hi) {
            return None;
        }
        // Towards the vanishing point the line has no last place in the world, only on
        // the screen.
        let drawn = |t: f64| {
            let h = if t.is_finite() {
                add(p, scale(d, t))
            } else {
                scale(d, t.signum())
            };
            (h[2] > 1e-12).then(|| [h[0] / h[2], h[1] / h[2]])
        };
        let ends = [drawn(lo)?, drawn(hi)?];
        ends.iter().flatten().all(|v| v.is_finite()).then_some(ends)
    }

    /// Where two guides cross.
    pub(crate) fn meets(&self, other: &Guide) -> Option<P3> {
        let n = cross(self.dir, other.dir);
        let nn = dot(n, n);
        if !(nn > 1e-18) {
            return None; // the same direction
        }
        let w = sub(other.origin, self.origin);
        let t = dot(cross(w, other.dir), n) / nn;
        let u = dot(cross(w, self.dir), n) / nn;
        let (p, q) = (self.at(t), other.at(u));
        (dist(p, q) <= MEET).then_some(p)
    }

    /// Where the guide meets `curve`, on the curve, with the curve's parameter there. The
    /// guide's stretch beside the curve's box holds every such place.
    pub(crate) fn meets_curve(&self, curve: &Curve) -> Option<Vec<(P3, f64, f64)>> {
        let [lo, hi] = curve.cv_box();
        let (mut a, mut b) = (f64::INFINITY, f64::NEG_INFINITY);
        for i in 0..8 {
            let c = [
                [lo[0], hi[0]][i & 1],
                [lo[1], hi[1]][(i >> 1) & 1],
                [lo[2], hi[2]][(i >> 2) & 1],
            ];
            let t = dot(sub(c, self.origin), self.dir);
            a = a.min(t);
            b = b.max(t);
        }
        let room = 0.01 * dist(lo, hi) + 0.001;
        let stretch = Curve::line(self.at(a - room), self.at(b + room)).ok()?;
        let mut hits = curve.intersections(&stretch).ok()?;
        // Where the curve runs along the guide they have no one place in common: the ends
        // of that piece are no Int.
        let [t0, t1] = curve.domain();
        let step = 1e-3 * (t1 - t0);
        let near = 1e-9 * (1.0 + dist(lo, hi));
        let on = |t: f64| {
            let d = sub(curve.point_at(t), self.origin);
            (t0..=t1).contains(&t) && norm(cross(d, self.dir)) <= near
        };
        hits.retain(|h| !on(h.1 - step) && !on(h.1 + step));
        Some(hits)
    }
}
