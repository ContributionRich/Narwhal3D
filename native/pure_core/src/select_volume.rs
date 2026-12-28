//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `SelBox` and `SelVolumeSphere` (#95): which part of a thing lies in a box or a sphere.
//!
//! A [`Look`] is shown the pieces of one object. It keeps two facts: some of it is in the
//! volume, and some of it is not. Curves and surfaces are decided from their control
//! points, which enclose them: a piece that is neither in nor clear of the volume is
//! halved until it is straight, so nothing is missed between two samples.
//!
//! The volume is made larger by `slack` (the document tolerance), so what lies on its
//! boundary is in it.
use crate::single_span::convert_to_single_spans;
use crate::stl_export::closest_point_on_triangle;

type P3 = [f64; 3];
type H = [f64; 4];

/// A piece bent by less than this part of the slack is straight.
const STRAIGHT: f64 = 0.125;
/// Each halving divides the bend by about four, so this is never reached in practice.
const MAX_HALVINGS: u32 = 48;

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn length(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn between(a: P3, b: P3, t: f64) -> P3 {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

/// What to select: `half` is the half size of the box along its unit `axes`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Volume {
    Box { center: P3, axes: [P3; 3], half: P3 },
    Sphere { center: P3, radius: f64 },
}

impl Volume {
    /// The box on a rectangle from `a` to `b` in the plane of `axes[0]` and `axes[1]`
    /// through `a`, `height` along `axes[2]`. None when it has no volume.
    #[must_use]
    pub fn on_rectangle(a: P3, b: P3, height: f64, axes: [P3; 3]) -> Option<Self> {
        let d = sub(b, a);
        let size = [dot(d, axes[0]), dot(d, axes[1]), height];
        let center = [0, 1, 2].map(|i| {
            a[i] + (axes[0][i] * size[0] + axes[1][i] * size[1] + axes[2][i] * size[2]) / 2.0
        });
        let half = size.map(|s| s.abs() / 2.0);
        let good = half.iter().all(|h| h.is_finite() && *h > 0.0);
        (good && center.iter().all(|c| c.is_finite())).then_some(Self::Box { center, axes, half })
    }

    /// None when it has no volume.
    #[must_use]
    pub fn sphere(center: P3, radius: f64) -> Option<Self> {
        let good = radius.is_finite() && radius > 0.0 && center.iter().all(|c| c.is_finite());
        good.then_some(Self::Sphere { center, radius })
    }

    fn larger(self, by: f64) -> Self {
        match self {
            Self::Box { center, axes, half } => Self::Box {
                center,
                axes,
                half: half.map(|h| h + by),
            },
            Self::Sphere { center, radius } => Self::Sphere {
                center,
                radius: radius + by,
            },
        }
    }

    /// `p` from the centre, along the axes of the box.
    fn local(&self, p: P3) -> P3 {
        match self {
            Self::Box { center, axes, .. } => axes.map(|a| dot(sub(p, *center), a)),
            Self::Sphere { center, .. } => sub(p, *center),
        }
    }

    /// Is a [`Volume::local`] point in it?
    fn holds(&self, p: P3) -> bool {
        match self {
            Self::Box { half, .. } => (0..3).all(|i| p[i].abs() <= half[i]),
            Self::Sphere { radius, .. } => length(p) <= *radius,
        }
    }

    /// Is a plane found that has the volume on one side and every point on the other?
    fn clear_of(&self, points: &[P3]) -> bool {
        match self {
            Self::Box { half, .. } => (0..3).any(|i| {
                points.iter().all(|p| p[i] > half[i]) || points.iter().all(|p| p[i] < -half[i])
            }),
            Self::Sphere { radius, .. } => {
                let sum = (points.iter()).fold([0.0; 3], |s, p| [0, 1, 2].map(|i| s[i] + p[i]));
                let long = length(sum);
                long > 0.0 && points.iter().all(|p| dot(*p, sum) / long > *radius)
            }
        }
    }

    /// Does the line from `a` to `b` meet it?
    fn meets_line(&self, a: P3, b: P3) -> bool {
        let d = sub(b, a);
        match self {
            Self::Box { half, .. } => {
                let (mut from, mut to) = (0.0_f64, 1.0_f64);
                for i in 0..3 {
                    if d[i] == 0.0 {
                        if a[i].abs() > half[i] {
                            return false;
                        }
                        continue;
                    }
                    let (s, t) = ((-half[i] - a[i]) / d[i], (half[i] - a[i]) / d[i]);
                    from = from.max(s.min(t));
                    to = to.min(s.max(t));
                }
                from <= to
            }
            Self::Sphere { radius, .. } => {
                let square = dot(d, d);
                let t = if square > 0.0 {
                    (-dot(a, d) / square).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                length(between(a, b, t)) <= *radius
            }
        }
    }

    fn meets_triangle(&self, t: [P3; 3]) -> bool {
        match self {
            Self::Box { half, .. } => {
                // What is left of the triangle after a cut along each side of the box.
                let mut left = t.to_vec();
                for i in 0..3 {
                    for side in [1.0, -1.0] {
                        let over = |p: P3| p[i] * side - half[i];
                        let mut kept = Vec::with_capacity(left.len() + 1);
                        for (k, &p) in left.iter().enumerate() {
                            let q = left[(k + 1) % left.len()];
                            let (a, b) = (over(p), over(q));
                            if a <= 0.0 {
                                kept.push(p);
                            }
                            if (a <= 0.0) != (b <= 0.0) {
                                kept.push(between(p, q, a / (a - b)));
                            }
                        }
                        left = kept;
                    }
                }
                !left.is_empty()
            }
            Self::Sphere { radius, .. } => {
                length(closest_point_on_triangle([0.0; 3], t[0], t[1], t[2])) <= *radius
            }
        }
    }
}

/// How an object may lie to be selected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Wholly in the volume.
    #[default]
    Window,
    /// Wholly or partly in it.
    Crossing,
    /// Wholly outside it.
    InvertWindow,
    /// Wholly or partly outside it.
    InvertCrossing,
}

/// What is known of one object.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    volume: Volume,
    slack: f64,
    within: bool,
    beyond: bool,
}

impl Look {
    #[must_use]
    pub fn new(volume: Volume, slack: f64) -> Self {
        // A slack of nothing would never let a curved piece count as straight.
        let slack = if slack > 0.0 { slack } else { 1e-9 };
        Self {
            volume: volume.larger(slack),
            slack,
            within: false,
            beyond: false,
        }
    }

    /// Nothing more can change: some of it is in the volume and some is not.
    #[must_use]
    pub fn settled(&self) -> bool {
        self.within && self.beyond
    }

    /// Is the object selected? One without any piece never is.
    #[must_use]
    pub fn selected(&self, mode: Mode) -> bool {
        match mode {
            Mode::Window => self.within && !self.beyond,
            Mode::Crossing => self.within,
            Mode::InvertWindow => self.beyond && !self.within,
            Mode::InvertCrossing => self.beyond,
        }
    }

    pub fn point(&mut self, p: P3) {
        let holds = self.volume.holds(self.volume.local(p));
        self.note(holds, !holds);
    }

    fn note(&mut self, within: bool, beyond: bool) {
        self.within |= within;
        self.beyond |= beyond;
    }

    /// Something enclosed by `points`: true when they alone decide where it is.
    pub fn enclosed(&mut self, points: impl Iterator<Item = P3>) -> bool {
        let local: Vec<P3> = points.map(|p| self.volume.local(p)).collect();
        self.enclosed_local(&local)
    }

    fn enclosed_local(&mut self, local: &[P3]) -> bool {
        if local.is_empty() {
            return true;
        }
        let within = local.iter().all(|p| self.volume.holds(*p));
        let beyond = !within && self.volume.clear_of(local);
        self.note(within, beyond);
        within || beyond
    }

    pub fn polyline(&mut self, points: &[P3]) {
        if let [p] = points {
            self.point(*p);
        }
        for w in points.windows(2) {
            self.line_local(self.volume.local(w[0]), self.volume.local(w[1]));
        }
    }

    fn line_local(&mut self, a: P3, b: P3) {
        let both = self.volume.holds(a) && self.volume.holds(b);
        self.note(both || self.volume.meets_line(a, b), !both);
    }

    pub fn triangle(&mut self, t: [P3; 3]) {
        self.triangle_local(t.map(|p| self.volume.local(p)));
    }

    fn triangle_local(&mut self, t: [P3; 3]) {
        let all = t.iter().all(|p| self.volume.holds(*p));
        self.note(all || self.volume.meets_triangle(t), !all);
    }

    /// A curve as openNURBS stores it, with homogeneous control points. False when it is
    /// not looked at: no curve, or a weight that is not positive.
    #[must_use]
    pub fn curve(&mut self, order: usize, knots: &[f64], cvs: &[f64]) -> bool {
        if order < 2 || !encloses(cvs) {
            return false;
        }
        if self.enclosed(cvs.chunks_exact(4).map(place)) {
            return true;
        }
        let Ok(spans) = convert_to_single_spans(order - 1, knots, cvs) else {
            return false;
        };
        for s in &spans {
            let net = self.local_net(&s.cvs);
            self.piece(net, MAX_HALVINGS);
        }
        true
    }

    /// Halving works on the local points: the map to them is a motion.
    fn local_net(&self, cvs: &[f64]) -> Vec<H> {
        let to = |c: &[f64]| {
            let p = self.volume.local(place(c));
            [p[0] * c[3], p[1] * c[3], p[2] * c[3], c[3]]
        };
        cvs.chunks_exact(4).map(to).collect()
    }

    /// An untrimmed surface as openNURBS stores it: `cvs` has the points of one u after
    /// those of the other. False when it is not looked at, as for [`Look::curve`].
    #[must_use]
    pub fn surface(
        &mut self,
        order: [usize; 2],
        count: [usize; 2],
        knots: [&[f64]; 2],
        cvs: &[f64],
    ) -> bool {
        let size = count[0]
            .checked_mul(count[1])
            .and_then(|n| n.checked_mul(4));
        if order.iter().chain(&count).any(|n| *n < 2) || size != Some(cvs.len()) || !encloses(cvs) {
            return false;
        }
        if self.enclosed(cvs.chunks_exact(4).map(place)) {
            return true;
        }
        let Some(strips) = strips(order[1], knots[1], cvs, count[1]) else {
            return false;
        };
        let mut patches = Vec::new();
        for strip in strips {
            // The points of one v after those of the other, for the cuts along u.
            let turned = turn(&strip, order[1]);
            let Some(cut) = self::strips(order[0], knots[0], turned.as_flattened(), count[0])
            else {
                return false;
            };
            patches.extend(cut);
        }
        for p in patches {
            let net = self.local_net(p.as_flattened());
            self.patch(net, order[0], MAX_HALVINGS);
        }
        true
    }

    /// A Bezier patch in rows of `row` points.
    fn patch(&mut self, net: Vec<H>, row: usize, halvings: u32) {
        if self.settled() {
            return;
        }
        let points: Vec<P3> = net.iter().map(|c| place(c)).collect();
        if self.enclosed_local(&points) {
            return;
        }
        let n = points.len();
        let (a, b, c, d) = (points[0], points[row - 1], points[n - row], points[n - 1]);
        let by = self.slack * STRAIGHT;
        let bent = |rows: &[P3], row: usize| {
            let all = rows.chunks_exact(row).map(bend);
            all.fold(0.0, f64::max)
        };
        let turned = turn(&points, row);
        let (along, across) = (bent(&points, row), bent(&turned, n / row));
        let twist = length(sub(sub(b, a), sub(d, c))) / 4.0;
        if halvings == 0 || (along <= by && across <= by && twist <= by) {
            self.triangle_local([a, b, d]);
            return self.triangle_local([a, d, c]);
        }
        // Across the direction that bends most; a twist alone, across the longer one.
        let long = |p: P3, q: P3, r: P3, s: P3| length(sub(q, p)).max(length(sub(s, r)));
        let first = if along.max(across) > by {
            along >= across
        } else {
            long(a, b, c, d) >= long(a, c, b, d)
        };
        if !first {
            return self.patch_halves(&turn(&net, row), n / row, halvings);
        }
        self.patch_halves(&net, row, halvings);
    }

    fn patch_halves(&mut self, net: &[H], row: usize, halvings: u32) {
        let mut halves = [Vec::new(), Vec::new()];
        for r in net.chunks_exact(row) {
            let (first, second) = halve(r.to_vec());
            halves[0].extend(first);
            halves[1].extend(second);
        }
        for h in halves {
            self.patch(h, row, halvings - 1);
        }
    }

    fn piece(&mut self, net: Vec<H>, halvings: u32) {
        if self.settled() {
            return;
        }
        let points: Vec<P3> = net.iter().map(|c| place(c)).collect();
        if self.enclosed_local(&points) {
            return;
        }
        let (a, b) = (points[0], points[points.len() - 1]);
        if halvings == 0 || bend(&points) <= self.slack * STRAIGHT {
            return self.line_local(a, b);
        }
        let (first, second) = halve(net);
        self.piece(first, halvings - 1);
        self.piece(second, halvings - 1);
    }
}

/// The point of a homogeneous control point.
fn place(c: &[f64]) -> P3 {
    [c[0] / c[3], c[1] / c[3], c[2] / c[3]]
}

/// Do these control points enclose what they make?
fn encloses(cvs: &[f64]) -> bool {
    let good = |c: &[f64]| c[3] > 0.0 && c.iter().all(|v| v.is_finite());
    cvs.len().is_multiple_of(4) && cvs.chunks_exact(4).all(good)
}

/// A net in rows of `row` points with rows and columns exchanged.
fn turn<T: Copy>(net: &[T], row: usize) -> Vec<T> {
    let column = |j: usize| net.iter().skip(j).step_by(row).copied();
    (0..row).flat_map(column).collect()
}

/// A net in rows of `row` points, cut at the knots along the rows.
fn strips(order: usize, knots: &[f64], cvs: &[f64], row: usize) -> Option<Vec<Vec<H>>> {
    let mut out: Vec<Vec<H>> = Vec::new();
    for r in cvs.chunks_exact(row * 4) {
        let spans = convert_to_single_spans(order - 1, knots, r).ok()?;
        out.resize(spans.len(), Vec::new());
        for (to, s) in out.iter_mut().zip(&spans) {
            to.extend(s.cvs.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]));
        }
    }
    Some(out)
}

/// The two halves of a Bezier curve (de Casteljau at the middle).
fn halve(net: Vec<H>) -> (Vec<H>, Vec<H>) {
    let n = net.len();
    let (mut row, mut first, mut second) = (net, Vec::with_capacity(n), Vec::with_capacity(n));
    while let (Some(&p), Some(&q)) = (row.first(), row.last()) {
        first.push(p);
        second.push(q);
        let middle = |w: &[H]| [0, 1, 2, 3].map(|i| (w[0][i] + w[1][i]) / 2.0);
        row = row.windows(2).map(middle).collect();
    }
    second.reverse();
    (first, second)
}

/// The largest distance of a point from the line between the first and the last.
fn bend(points: &[P3]) -> f64 {
    let (a, b) = (points[0], points[points.len() - 1]);
    let d = sub(b, a);
    let square = dot(d, d);
    let from_line = |&p: &P3| {
        let t = if square > 0.0 {
            (dot(sub(p, a), d) / square).clamp(0.0, 1.0)
        } else {
            0.0
        };
        length(sub(p, between(a, b, t)))
    };
    points.iter().map(from_line).fold(0.0, f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORLD: [P3; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    const TOL: f64 = 1e-3;

    /// The box from 0,0,0 to 10,10,10.
    fn cube() -> Volume {
        Volume::on_rectangle([0.0; 3], [10.0, 10.0, 0.0], 10.0, WORLD).unwrap()
    }

    fn ball() -> Volume {
        Volume::sphere([0.0; 3], 5.0).unwrap()
    }

    /// In the order Window, Crossing, InvertWindow, InvertCrossing.
    fn modes(v: Volume, show: impl Fn(&mut Look)) -> [bool; 4] {
        let mut look = Look::new(v, TOL);
        show(&mut look);
        [
            Mode::Window,
            Mode::Crossing,
            Mode::InvertWindow,
            Mode::InvertCrossing,
        ]
        .map(|m| look.selected(m))
    }

    const IN: [bool; 4] = [true, true, false, false];
    const OUT: [bool; 4] = [false, false, true, true];
    const PART: [bool; 4] = [false, true, false, true];

    /// A full circle of nine control points about `c` in the plane of `x` and `y`.
    fn circle(v: Volume, c: P3, r: f64, x: P3, y: P3) -> [bool; 4] {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let around: [[f64; 2]; 9] = [
            [1.0, 0.0],
            [1.0, 1.0],
            [0.0, 1.0],
            [-1.0, 1.0],
            [-1.0, 0.0],
            [-1.0, -1.0],
            [0.0, -1.0],
            [1.0, -1.0],
            [1.0, 0.0],
        ];
        let mut cvs = Vec::new();
        for (k, [a, b]) in around.into_iter().enumerate() {
            let w = if k % 2 == 1 { s } else { 1.0 };
            let p: P3 = [0, 1, 2].map(|i| c[i] + r * (a * x[i] + b * y[i]));
            cvs.extend([p[0] * w, p[1] * w, p[2] * w, w]);
        }
        let knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
        modes(v, |l| assert!(l.curve(3, &knots, &cvs)))
    }

    #[test]
    fn points_and_lines_are_in_out_or_both() {
        for (p, want) in [
            ([5.0, 5.0, 5.0], IN),
            ([10.0005, 5.0, 5.0], IN),
            ([10.002, 5.0, 5.0], OUT),
            ([5.0, 5.0, -1.0], OUT),
        ] {
            assert_eq!(modes(cube(), |l| l.point(p)), want, "{p:?}");
        }
        let line = |v, a, b| modes(v, |l: &mut Look| l.polyline(&[a, b]));
        assert_eq!(line(cube(), [1.0; 3], [9.0; 3]), IN);
        assert_eq!(line(cube(), [1.0; 3], [19.0; 3]), PART);
        // Through the volume with both ends outside, and past a corner of it.
        assert_eq!(line(cube(), [-5.0, 5.0, 5.0], [15.0, 5.0, 5.0]), PART);
        assert_eq!(line(cube(), [-5.0, 6.0, 5.0], [6.0, 17.0, 5.0]), OUT);
        assert_eq!(line(ball(), [-9.0, 4.9, 0.0], [9.0, 4.9, 0.0]), PART);
        assert_eq!(line(ball(), [-9.0, 5.1, 0.0], [9.0, 5.1, 0.0]), OUT);
        assert_eq!(line(ball(), [6.0, 0.0, 0.0], [9.0, 0.0, 0.0]), OUT);
        // Nothing seen, nothing selected.
        assert_eq!(modes(cube(), |_| ()), [false; 4]);
    }

    #[test]
    fn curves_are_decided_between_their_samples() {
        let [x, y, z] = WORLD;
        let c = [5.0, 5.0, 5.0];
        assert_eq!(circle(cube(), c, 4.0, x, y), IN);
        // Its control points are at the corners of a square larger than the circle.
        assert_eq!(circle(cube(), c, 5.0, x, y), IN);
        let turned = [[0.8, 0.6, 0.0], [-0.6, 0.8, 0.0]];
        assert_eq!(circle(cube(), c, 5.0, turned[0], turned[1]), IN);
        // Only a cap of a hundredth is out, between knots and samples.
        assert_eq!(circle(cube(), c, 5.01, turned[0], turned[1]), PART);
        // Round the box without touching it; its corners are 7.07 away.
        assert_eq!(circle(cube(), c, 7.08, x, y), OUT);
        assert_eq!(circle(cube(), c, 7.06, x, y), PART);
        // On the sphere, just outside it and a touch.
        assert_eq!(circle(ball(), [0.0; 3], 5.0, x, z), IN);
        assert_eq!(circle(ball(), [0.0; 3], 5.01, x, z), OUT);
        assert_eq!(circle(ball(), [8.0, 0.0, 0.0], 3.01, x, z), PART);
        assert_eq!(circle(ball(), [8.0, 0.0, 0.0], 2.99, x, z), OUT);
    }

    /// A half cylinder of radius `r` along y from -20 to 20, over its axis through `c`,
    /// with a knot in the middle of its length; `turned` exchanges u and v.
    fn roof(v: Volume, c: P3, r: f64, turned: bool) -> [bool; 4] {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let arc = [
            [r, 0.0, 1.0],
            [r, r, s],
            [0.0, r, 1.0],
            [-r, r, s],
            [-r, 0.0, 1.0],
        ];
        let mut net: Vec<H> = Vec::new();
        for y in [-20.0, 0.0, 20.0] {
            for [x, z, w] in arc {
                net.push([(c[0] + x) * w, (c[1] + y) * w, (c[2] + z) * w, w]);
            }
        }
        let (line, round) = ([0.0, 1.0, 2.0], [0.0, 0.0, 1.0, 1.0, 2.0, 2.0]);
        let look = |l: &mut Look| {
            assert!(if turned {
                l.surface(
                    [3, 2],
                    [5, 3],
                    [&round, &line],
                    turn(&net, 5).as_flattened(),
                )
            } else {
                l.surface([2, 3], [3, 5], [&line, &round], net.as_flattened())
            });
        };
        modes(v, look)
    }

    #[test]
    fn surfaces_are_decided_between_their_samples() {
        for turned in [false, true] {
            let at = |v, c, r| roof(v, c, r, turned);
            let around = Volume::on_rectangle([-6.0, -20.0, 0.0], [6.0, 20.0, 0.0], 5.0, WORLD);
            assert_eq!(at(around.unwrap(), [0.0; 3], 5.0), IN);
            // The top of it is a hundredth higher than the box.
            assert_eq!(at(around.unwrap(), [0.0; 3], 5.01), PART);
            // The sphere stands on the roof, near it, or fits under it.
            let ball = |z| Volume::sphere([0.0, 7.0, z], 2.0).unwrap();
            assert_eq!(at(ball(6.99), [0.0; 3], 5.0), PART);
            assert_eq!(at(ball(7.01), [0.0; 3], 5.0), OUT);
            assert_eq!(at(ball(2.99), [0.0; 3], 5.0), OUT);
            assert_eq!(at(ball(3.01), [0.0; 3], 5.0), PART);
        }
    }

    #[test]
    fn a_twisted_surface_is_followed() {
        // z = x * y over the square from -10 to 10.
        let net = [
            [-10.0, -10.0, 100.0, 1.0],
            [-10.0, 10.0, -100.0, 1.0],
            [10.0, -10.0, -100.0, 1.0],
            [10.0, 10.0, 100.0, 1.0],
        ];
        let k = [0.0, 1.0];
        let ball = |p| Volume::sphere(p, 0.1).unwrap();
        let at = |p| {
            modes(ball(p), |l| {
                assert!(l.surface([2, 2], [2, 2], [&k, &k], net.as_flattened()))
            })
        };
        assert_eq!(at([3.0, 4.0, 12.0]), PART);
        assert_eq!(at([-3.0, 4.0, -12.0]), PART);
        assert_eq!(at([3.0, 4.0, 13.0]), OUT);
        assert_eq!(at([5.0, 5.0, 26.0]), OUT);
    }

    #[test]
    fn a_surface_that_is_none_is_not_looked_at() {
        let k = [0.0, 1.0];
        let mut net = [0.0, 0.0, 0.0, 1.0].repeat(4);
        let mut look = Look::new(cube(), TOL);
        assert!(!look.surface([2, 2], [2, 3], [&k, &k], &net));
        assert!(!look.surface([1, 2], [2, 2], [&k, &k], &net));
        net[7] = -1.0;
        assert!(!look.surface([2, 2], [2, 2], [&k, &k], &net));
        assert!(!look.selected(Mode::Crossing) && !look.selected(Mode::InvertCrossing));
    }

    #[test]
    fn a_curve_that_is_none_is_not_looked_at() {
        let mut l = Look::new(cube(), TOL);
        let line = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0];
        assert!(l.curve(2, &[0.0, 1.0], &line));
        let mut l = Look::new(cube(), TOL);
        let turned = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, -1.0];
        assert!(!l.curve(2, &[0.0, 1.0], &turned));
        assert!(!l.curve(1, &[], &line));
        assert!(!l.selected(Mode::Crossing) && !l.selected(Mode::InvertCrossing));
    }

    #[test]
    fn triangles_meet_the_volume_with_their_inside_too() {
        let tri = |v, t| modes(v, |l: &mut Look| l.triangle(t));
        let small = [[1.0, 1.0, 1.0], [2.0, 1.0, 1.0], [1.0, 2.0, 1.0]];
        assert_eq!(tri(cube(), small), IN);
        assert_eq!(tri(ball(), small), IN);
        // Every corner and every side is far outside.
        let large = |z: f64| [[-90.0, -90.0, z], [90.0, -90.0, z], [0.0, 90.0, z]];
        assert_eq!(tri(cube(), large(5.0)), PART);
        assert_eq!(tri(cube(), large(10.1)), OUT);
        assert_eq!(tri(ball(), large(4.9)), PART);
        assert_eq!(tri(ball(), large(5.1)), OUT);
        // Beside an edge of the box, on no side of a face of it.
        let beside = [[21.0, 0.0, 5.0], [0.0, 21.0, 5.0], [21.0, 21.0, 5.0]];
        assert_eq!(tri(cube(), beside), OUT);
    }

    #[test]
    fn the_box_follows_its_plane() {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let axes = [[s, s, 0.0], [-s, s, 0.0], [0.0, 0.0, 1.0]];
        // From the top corner of a square on its point, down and along -z.
        let v = Volume::on_rectangle([0.0, 10.0, 0.0], [0.0; 3], -4.0, axes).unwrap();
        let at = |p| modes(v, |l: &mut Look| l.point(p));
        assert_eq!(at([4.9, 5.0, -2.0]), IN);
        assert_eq!(at([-4.9, 5.0, -3.9]), IN);
        assert_eq!(at([4.0, 9.0, -2.0]), OUT);
        assert_eq!(at([0.0, 5.0, 1.0]), OUT);
    }

    #[test]
    fn no_volume_is_refused() {
        let flat = |b, h| Volume::on_rectangle([0.0; 3], b, h, WORLD);
        assert_eq!(flat([1.0, 0.0, 0.0], 1.0), None);
        assert_eq!(flat([1.0, 1.0, 0.0], 0.0), None);
        assert_eq!(flat([1.0, f64::NAN, 0.0], 1.0), None);
        assert_eq!(Volume::sphere([0.0; 3], 0.0), None);
        assert_eq!(Volume::sphere([0.0; 3], f64::INFINITY), None);
        assert_eq!(Volume::sphere([f64::NAN, 0.0, 0.0], 1.0), None);
    }
}
