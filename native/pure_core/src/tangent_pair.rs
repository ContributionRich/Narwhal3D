//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The circle that touches two curves at two picked places (`Circle Tangent` and
//! `Arc Tangent` with Enter at the third prompt, #467).
//!
//! A circle touching curve A at `a` and curve B at `b` exists when the chord `ab` makes
//! equal angles with both tangents:
//!
//! ```text
//! h = |d|^2 (n . B') - 2 (d . n)(d . B') = 0,   d = b - a,  n = A' turned by 90 degrees
//! ```
//!
//! That leaves one freedom, so many circles touch both curves. OURS: the one whose two
//! tangent points are nearest the two picks (least sum of squared distances) is taken, or,
//! with `fixed_first`, the one that touches A at the pick and B nearest the second pick.
//! `h` is solved by Newton's method on the exact curves; samples only choose where to start.

use crate::curve_fillet::{cross3, dist3, dot3, finite3, is_zero3, sub3, unit3};
use crate::nearest::{search, Nurbs};
use crate::tangent_circle::{
    TangentCircle2, ERR_INPUT, ERR_NOT_COPLANAR, ERR_NO_PLANE, ERR_NO_SOLUTION,
};

type P2 = [f64; 2];
type P3 = [f64; 3];

/// Samples along each curve that find the starts.
const SAMPLES: usize = 96;
/// Starts refined, best first.
const STARTS: usize = 12;
const STEPS: usize = 60;
/// Out of plane, times the size of the curves.
const FLAT: f64 = 1e-9;

fn dot(a: P2, b: P2) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn less(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}

fn turned(a: P2) -> P2 {
    [-a[1], a[0]]
}

/// A curve in the common plane.
struct Flat<'a> {
    curve: &'a Nurbs<'a>,
    closed: bool,
    origin: P3,
    x: P3,
    y: P3,
    domain: (f64, f64),
}

impl Flat<'_> {
    /// The point and the first two derivatives.
    fn at(&self, t: f64) -> [P2; 3] {
        let [p, d, e] = self.curve.derivatives(t);
        let flat = |v: P3| [dot3(v, self.x), dot3(v, self.y)];
        [flat(sub3(p, self.origin)), flat(d), flat(e)]
    }

    /// `t` moved by `by`, inside the domain.
    fn moved(&self, t: f64, by: f64) -> f64 {
        let (a, b) = self.domain;
        let t = t + by.clamp(-(b - a) / 8.0, (b - a) / 8.0);
        match self.closed {
            true if t > b => t - (b - a),
            true if t < a => t + (b - a),
            _ => t.clamp(a, b),
        }
    }

    /// Whether a step in this direction leaves an open curve's end.
    fn stuck(&self, t: f64, by: f64) -> bool {
        !self.closed && ((t <= self.domain.0 && by < 0.0) || (t >= self.domain.1 && by > 0.0))
    }

    fn samples(&self) -> Vec<f64> {
        let (a, b) = self.domain;
        (0..=SAMPLES)
            .map(|i| a + (b - a) * i as f64 / SAMPLES as f64)
            .collect()
    }
}

/// `h` and its derivatives along both curves.
fn condition(a: &[P2; 3], b: &[P2; 3]) -> [f64; 3] {
    let d = less(b[0], a[0]);
    let (n, dn) = (turned(a[1]), turned(a[2]));
    let (dd, dt, nt) = (dot(d, n), dot(d, b[1]), dot(n, b[1]));
    let size = dot(d, d);
    [
        size * nt - 2.0 * dd * dt,
        -2.0 * dot(d, a[1]) * nt + size * dot(dn, b[1]) - 2.0 * (dot(d, dn) - dot(a[1], n)) * dt
            + 2.0 * dd * dot(a[1], b[1]),
        2.0 * dt * nt + size * dot(n, b[2])
            - 2.0 * nt * dt
            - 2.0 * dd * (dot(b[1], b[1]) + dot(d, b[2])),
    ]
}

struct Problem<'a> {
    a: Flat<'a>,
    b: Flat<'a>,
    picks: [P2; 2],
    fixed_first: bool,
    size: f64,
}

impl Problem<'_> {
    fn away(&self, s: f64, t: f64) -> f64 {
        let (p, q) = (
            less(self.a.at(s)[0], self.picks[0]),
            less(self.b.at(t)[0], self.picks[1]),
        );
        dot(p, p) + dot(q, q)
    }

    /// The nearest place where both are touched, by Newton steps square to the condition.
    fn touching(&self, mut s: f64, mut t: f64) -> Option<(f64, f64)> {
        for _ in 0..STEPS {
            let (a, b) = (self.a.at(s), self.b.at(t));
            let [h, hs, ht] = condition(&a, &b);
            let d = less(b[0], a[0]);
            let (va, vb) = (dot(a[1], a[1]), dot(b[1], b[1]));
            if va == 0.0 || vb == 0.0 {
                return None;
            }
            // `h` as an angle: chord and speeds taken out.
            if h.abs() <= 1e-15 * dot(d, d) * (va * vb).sqrt() {
                return Some((s, t));
            }
            // Steps of equal length along the curves count the same.
            let (mut gs, mut gt) = (hs / va, ht / vb);
            if self.fixed_first || self.a.stuck(s, -h * gs) {
                gs = 0.0;
            }
            if self.b.stuck(t, -h * gt) {
                gt = 0.0;
            }
            let slope = hs * gs + ht * gt;
            if slope == 0.0 || !slope.is_finite() {
                return None;
            }
            let (s1, t1) = (
                self.a.moved(s, -h / slope * gs),
                self.b.moved(t, -h / slope * gt),
            );
            if (s1, t1) == (s, t) {
                break;
            }
            (s, t) = (s1, t1);
        }
        let (a, b) = (self.a.at(s), self.b.at(t));
        let d = less(b[0], a[0]);
        let scale = dot(d, d) * (dot(a[1], a[1]) * dot(b[1], b[1])).sqrt();
        (condition(&a, &b)[0].abs() <= 1e-12 * scale).then_some((s, t))
    }

    /// From there along the condition to the place nearest the picks.
    fn nearest(&self, s: f64, t: f64) -> Option<(f64, f64)> {
        let (mut s, mut t) = self.touching(s, t)?;
        if self.fixed_first {
            return Some((s, t));
        }
        let mut far = self.away(s, t);
        for _ in 0..STEPS {
            let (a, b) = (self.a.at(s), self.b.at(t));
            let [_, hs, ht] = condition(&a, &b);
            let along = [-ht, hs];
            let (p, q) = (less(a[0], self.picks[0]), less(b[0], self.picks[1]));
            let pull = dot(p, a[1]) * along[0] + dot(q, b[1]) * along[1];
            let speed =
                dot(a[1], a[1]) * along[0] * along[0] + dot(b[1], b[1]) * along[1] * along[1];
            if speed == 0.0 || !speed.is_finite() {
                break;
            }
            let mut step = -pull / speed;
            let mut better = false;
            for _ in 0..30 {
                let (ds, dt) = (step * along[0], step * along[1]);
                if let Some(to) = self.touching(self.a.moved(s, ds), self.b.moved(t, dt)) {
                    let now = self.away(to.0, to.1);
                    if now < far {
                        (s, t) = to;
                        better = far - now > 1e-16 * (self.size * self.size);
                        far = now;
                        break;
                    }
                }
                step /= 2.0;
            }
            if !better {
                break;
            }
        }
        Some((s, t))
    }

    /// The circle that touches at `s` and `t`, where the condition holds.
    fn circle(&self, s: f64, t: f64, normal: P3) -> Option<TangentCircle2> {
        let (a, b) = (self.a.at(s), self.b.at(t));
        let d = less(b[0], a[0]);
        let n = turned(a[1]).map(|x| x / dot(a[1], a[1]).sqrt());
        let (long, across) = (dot(d, d).sqrt(), dot(d, n));
        // One place, or one tangent line for both: no circle.
        if long <= 1e-9 * self.size || across.abs() <= 1e-9 * long {
            return None;
        }
        let r = long * long / (2.0 * across);
        let c = [a[0][0] + r * n[0], a[0][1] + r * n[1]];
        if !r.is_finite() {
            return None;
        }
        let (o, x, y) = (self.a.origin, self.a.x, self.a.y);
        Some(TangentCircle2 {
            center: [0, 1, 2].map(|k| o[k] + c[0] * x[k] + c[1] * y[k]),
            radius: r.abs(),
            normal,
            tan_a: self.a.curve.point(s),
            tan_b: self.b.curve.point(t),
        })
    }

    fn solve(&self, feet: [f64; 2], normal: P3) -> Option<TangentCircle2> {
        let (ts, tt) = (
            if self.fixed_first {
                vec![feet[0]]
            } else {
                self.a.samples()
            },
            self.b.samples(),
        );
        let on_a: Vec<_> = ts.iter().map(|&s| self.a.at(s)).collect();
        let on_b: Vec<_> = tt.iter().map(|&t| self.b.at(t)).collect();
        // A start wherever the condition changes sign from one sample to the next.
        let mut starts = vec![(self.away(feet[0], feet[1]), feet[0], feet[1])];
        for (i, a) in on_a.iter().enumerate() {
            let h: Vec<f64> = on_b.iter().map(|b| condition(a, b)[0]).collect();
            let p = less(a[0], self.picks[0]);
            for j in 1..h.len() {
                if h[j - 1] * h[j] <= 0.0 {
                    let q = less(on_b[j][0], self.picks[1]);
                    starts.push((dot(p, p) + dot(q, q), ts[i], (tt[j - 1] + tt[j]) / 2.0));
                }
            }
        }
        starts[1..].sort_by(|a, b| a.0.total_cmp(&b.0));
        starts.truncate(STARTS + 1);
        let mut best: Option<(f64, TangentCircle2)> = None;
        for (_, s, t) in starts {
            let Some((s, t)) = self.nearest(s, t) else {
                continue;
            };
            let far = self.away(s, t);
            if best.as_ref().is_none_or(|b| far < b.0) {
                if let Some(c) = self.circle(s, t, normal) {
                    best = Some((far, c));
                }
            }
        }
        best.map(|b| b.1)
    }
}

/// The circle that touches `a` near `pick_a` and `b` near `pick_b` (see the module), or an
/// error code of [`crate::tangent_circle`].
pub fn tangent_circle_at_picks(
    a: &Nurbs,
    closed_a: bool,
    b: &Nurbs,
    closed_b: bool,
    pick_a: P3,
    pick_b: P3,
    fixed_first: bool,
) -> Result<TangentCircle2, i32> {
    if !finite3(pick_a) || !finite3(pick_b) {
        return Err(ERR_INPUT);
    }
    let feet = [search(a, pick_a, closed_a), search(b, pick_b, closed_b)];
    let origin = feet[0].point;
    let x = unit3(a.point_and_tangent(feet[0].t)[1]);
    if is_zero3(x) {
        return Err(ERR_NO_PLANE);
    }
    // The plane through the first tangent and the sample that stands out most from it.
    let mut points = Vec::with_capacity(2 * SAMPLES + 2);
    for c in [a, b] {
        let (t0, t1) = c.domain();
        points.extend(
            (0..=SAMPLES)
                .map(|i| sub3(c.point(t0 + (t1 - t0) * i as f64 / SAMPLES as f64), origin)),
        );
    }
    let size = points
        .iter()
        .map(|p| dot3(*p, *p).sqrt())
        .fold(0.0, f64::max);
    let normal = points
        .iter()
        .map(|p| cross3(x, *p))
        .max_by(|p, q| dot3(*p, *p).total_cmp(&dot3(*q, *q)))
        .filter(|n| dot3(*n, *n).sqrt() > FLAT * size)
        .map(unit3)
        .ok_or(ERR_NO_PLANE)?;
    if points
        .iter()
        .any(|p| dot3(*p, normal).abs() > FLAT * size.max(1.0))
    {
        return Err(ERR_NOT_COPLANAR);
    }
    let y = cross3(normal, x);
    let flat = |curve, closed| Flat {
        curve,
        closed,
        origin,
        x,
        y,
        domain: Nurbs::domain(curve),
    };
    let place = |p: P3| [dot3(sub3(p, origin), x), dot3(sub3(p, origin), y)];
    Problem {
        a: flat(a, closed_a),
        b: flat(b, closed_b),
        picks: [place(pick_a), place(pick_b)],
        fixed_first,
        size: size.max(dist3(pick_a, origin)),
    }
    .solve(feet.map(|f| f.t), normal)
    .ok_or(ERR_NO_SOLUTION)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Curve {
        order: usize,
        knots: Vec<f64>,
        cvs: Vec<f64>,
        closed: bool,
    }

    impl Curve {
        fn view(&self) -> Nurbs<'_> {
            Nurbs::new(self.order, &self.knots, &self.cvs, true).unwrap()
        }
    }

    fn line(p: P3, q: P3) -> Curve {
        Curve {
            order: 2,
            knots: vec![0.0, dist3(p, q)],
            cvs: [p, q]
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 1.0])
                .collect(),
            closed: false,
        }
    }

    /// A whole circle in the plane z = `c[2]`.
    fn circle(c: P3, r: f64) -> Curve {
        let half = std::f64::consts::FRAC_1_SQRT_2;
        let ring = [
            [1., 0.],
            [1., 1.],
            [0., 1.],
            [-1., 1.],
            [-1., 0.],
            [-1., -1.],
            [0., -1.],
            [1., -1.],
            [1., 0.],
        ];
        Curve {
            order: 3,
            knots: vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.],
            cvs: ring
                .iter()
                .enumerate()
                .flat_map(|(i, p)| {
                    let w = if i % 2 == 0 { 1.0 } else { half };
                    [(c[0] + r * p[0]) * w, (c[1] + r * p[1]) * w, c[2] * w, w]
                })
                .collect(),
            closed: true,
        }
    }

    fn wave(y: f64) -> Curve {
        let p = [[0., y], [3., y + 4.], [6., y - 3.], [10., y + 1.]];
        Curve {
            order: 4,
            knots: vec![0., 0., 0., 1., 1., 1.],
            cvs: p.iter().flat_map(|p| [p[0], p[1], 0.0, 1.0]).collect(),
            closed: false,
        }
    }

    fn solved(a: &Curve, b: &Curve, p: P3, q: P3, fixed: bool) -> Result<TangentCircle2, i32> {
        tangent_circle_at_picks(&a.view(), a.closed, &b.view(), b.closed, p, q, fixed)
    }

    fn near(p: P3, q: P3, by: f64) -> bool {
        dist3(p, q) < by
    }

    /// Both tangent points on the circle and on their curves, and both tangents square to
    /// the radius there.
    fn touches(c: &TangentCircle2, a: &Curve, b: &Curve) {
        for (at, on) in [(c.tan_a, a), (c.tan_b, b)] {
            let hit = search(&on.view(), at, on.closed);
            assert!(hit.distance < 1e-9);
            assert!((dist3(at, c.center) - c.radius).abs() < 1e-9 * c.radius.max(1.0));
            let along = unit3(on.view().point_and_tangent(hit.t)[1]);
            let out = unit3(sub3(at, c.center));
            assert!(dot3(along, out).abs() < 1e-7, "square to the radius");
            assert!(dot3(sub3(c.center, at), c.normal).abs() < 1e-9);
        }
    }

    fn squared(x: f64) -> f64 {
        x * x
    }

    #[test]
    fn parallel_lines_four_apart_give_radius_two() {
        let (a, b) = (
            line([0.; 3], [10., 0., 0.]),
            line([0., 4., 0.], [10., 4., 0.]),
        );
        // Picked near x = 3: the tangent points meet halfway between the picks.
        for (q, x) in [(3.0, 3.0), (3.5, 3.25)] {
            let c = solved(&a, &b, [3., 0., 0.], [q, 4., 0.], false).unwrap();
            assert!((c.radius - 2.0).abs() < 1e-12, "{c:?}");
            assert!(near(c.center, [x, 2., 0.], 1e-9), "{c:?}");
            assert!((c.center[1] - 2.0).abs() < 1e-12);
            touches(&c, &a, &b);
        }
        let c = solved(&a, &b, [3., 0., 0.], [3.5, 4., 0.], true).unwrap();
        assert!(
            near(c.center, [3., 2., 0.], 1e-12),
            "touches at the first pick"
        );
        // One way or the other.
        let back = line([10., 4., 0.], [0., 4., 0.]);
        let c = solved(&a, &back, [3., 0., 0.], [3.5, 4., 0.], false).unwrap();
        assert!(near(c.center, [3.25, 2., 0.], 1e-9));
    }

    #[test]
    fn a_corner_is_rounded_between_the_picks() {
        let (a, b) = (line([0.; 3], [10., 0., 0.]), line([0.; 3], [0., 10., 0.]));
        let c = solved(&a, &b, [3., 0., 0.], [0., 5., 0.], false).unwrap();
        assert!(
            (c.radius - 4.0).abs() < 1e-9 && near(c.center, [4., 4., 0.], 1e-9),
            "{c:?}"
        );
        let c = solved(&a, &b, [3., 0., 0.], [0., 5., 0.], true).unwrap();
        assert!((c.radius - 3.0).abs() < 1e-12 && near(c.tan_b, [0., 3., 0.], 1e-12));
        // The second line ends before the place nearest the picks: its end is used.
        let short = line([0.; 3], [0., 3.5, 0.]);
        let c = solved(&a, &short, [6., 0., 0.], [0., 3., 0.], false).unwrap();
        assert!(
            near(c.tan_b, [0., 3.5, 0.], 1e-9) && (c.radius - 3.5).abs() < 1e-9,
            "{c:?}"
        );
        touches(&c, &a, &short);
    }

    #[test]
    fn a_line_and_a_circle_touch_outside_and_inside() {
        let a = line([-20., 0., 3.], [20., 0., 3.]);
        let b = circle([0., 10., 3.], 4.0);
        // Straight between them, and round the far side of the circle.
        let c = solved(&a, &b, [0., 0., 3.], [0., 6., 3.], false).unwrap();
        assert!(
            (c.radius - 3.0).abs() < 1e-9 && near(c.center, [0., 3., 3.], 1e-9),
            "{c:?}"
        );
        let c = solved(&a, &b, [0., 0., 3.], [0., 14., 3.], false).unwrap();
        assert!(
            (c.radius - 7.0).abs() < 1e-9 && near(c.center, [0., 7., 3.], 1e-9),
            "{c:?}"
        );
        touches(&c, &a, &b);
        // Off the axis no circle is given in advance; it must touch both.
        for (p, q, fixed) in [
            ([5., 0., 3.], [3., 7., 3.], false),
            ([5., 0., 3.], [3., 7., 3.], true),
            ([-9., 0., 3.], [-4., 10., 3.], false),
            ([-2., 0., 3.], [0., 14., 3.], true),
        ] {
            let c = solved(&a, &b, p, q, fixed).unwrap();
            touches(&c, &a, &b);
            let between = dist3(c.center, [0., 10., 3.]);
            assert!(
                (between - (c.radius + 4.0)).abs() < 1e-9
                    || (between - (c.radius - 4.0).abs()).abs() < 1e-9,
                "{c:?}"
            );
            assert!((c.center[1] - c.radius).abs() < 1e-9);
            assert!(!fixed || near(c.tan_a, p, 1e-9));
        }
    }

    /// Least sum of squared distances from the picks to two places one circle touches, by
    /// looking everywhere: at each point of `a` the circle through each point of `b` is
    /// square to `b` where its lean changes sign.
    fn looked_up(a: &Curve, b: &Curve, p: P3, q: P3) -> f64 {
        const N: u32 = 400;
        let at = |c: &Curve| -> Vec<[P3; 2]> {
            (0..=N)
                .map(|i| c.view().point_and_tangent(f64::from(i) / f64::from(N)))
                .collect()
        };
        let (on_a, on_b) = (at(a), at(b));
        let mut least = f64::INFINITY;
        for [x, along] in on_a {
            let out = unit3([-along[1], along[0], 0.0]);
            let lean = |[y, t]: &[P3; 2]| {
                let d = sub3(*y, x);
                let r = dot3(d, d) / (2.0 * dot3(d, out));
                (
                    r,
                    dot3([0, 1, 2].map(|k| d[k] - r * out[k]), unit3(*t)) / r.abs(),
                )
            };
            for w in on_b.windows(2) {
                let (u, v) = (lean(&w[0]), lean(&w[1]));
                if u.0 * v.0 > 0.0 && u.1 * v.1 <= 0.0 {
                    let f = u.1 / (u.1 - v.1);
                    let y = [0, 1, 2].map(|k| w[0][0][k] + f * (w[1][0][k] - w[0][0][k]));
                    least = least.min(squared(dist3(x, p)) + squared(dist3(y, q)));
                }
            }
        }
        least
    }

    #[test]
    fn free_curves_take_the_circle_nearest_the_picks() {
        let (a, b) = (wave(0.0), wave(3.0));
        let far =
            |c: &TangentCircle2, p, q| squared(dist3(c.tan_a, p)) + squared(dist3(c.tan_b, q));
        for i in 0..=5 {
            for j in 0..=5 {
                let p = a.view().point(f64::from(i) / 5.0);
                let q = b.view().point(f64::from(j) / 5.0);
                let c = solved(&a, &b, p, q, false).unwrap();
                touches(&c, &a, &b);
                let least = looked_up(&a, &b, p, q);
                assert!(
                    far(&c, p, q) <= least + 1e-3,
                    "{i} {j}: {} {least}",
                    far(&c, p, q)
                );
            }
        }
    }

    #[test]
    fn what_no_circle_can_touch_is_refused() {
        let a = line([0.; 3], [10., 0., 0.]);
        let on = line([12., 0., 0.], [20., 0., 0.]);
        let up = line([0., 4., 0.], [10., 4., 1.]);
        let past = line([30., 4., 0.], [40., 4., 0.]);
        let at = |b: &Curve, q| solved(&a, b, [3., 0., 0.], q, false).unwrap_err();
        assert_eq!(at(&on, [13., 0., 0.]), ERR_NO_PLANE, "one line");
        assert_eq!(at(&up, [3., 4., 0.]), ERR_NOT_COPLANAR);
        assert_eq!(at(&past, [31., 4., 0.]), ERR_NO_SOLUTION, "never opposite");
        assert_eq!(at(&past, [f64::NAN, 4., 0.]), ERR_INPUT);
    }
}
