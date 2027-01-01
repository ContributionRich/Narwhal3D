// SPDX-License-Identifier: GPL-3.0-or-later
//! One half of a curve or surface joined to its exact mirror image (`Symmetry`, #1383).
//!
//! - A curve that crosses the plane once is cut there first. A surface is joined at an edge
//!   that lies on the plane; a surface is never cut.
//! - The mirror image is the reflected control points with the same weights and the knots run
//!   backwards, so both halves are the input's own shape. Nothing is fitted or sampled.
//! - For a smooth join the control points next to it are first moved along the plane, so that
//!   the half leaves the plane at a right angle. A straight degree is raised to 2 before that,
//!   exactly, so that the far end stays where it is.
//!
//! OURS: which part is kept, the case split and the numbers below. Knots are openNURBS's
//! (`order + count - 2` values), control points homogeneous `(x*w, y*w, z*w, w)`.

use crate::curvex::Curve as Clamping;
use crate::nearest::Nurbs;

type P3 = [f64; 3];
type H = [f64; 4];

/// Lengths this small, times the size of the coordinates when that is above 1, are zero.
const SAME: f64 = 1e-12;
/// Crossings closer than this part of the domain are one.
const APART: f64 = 1e-7;

/// The symmetry plane: the points `p` with `p . normal == offset`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    normal: P3,
    offset: f64,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

impl Plane {
    /// The plane through `a` and `b` that holds the direction `up`; `None` when they do not
    /// give one.
    pub fn through(a: P3, b: P3, up: P3) -> Option<Self> {
        let d = sub(b, a);
        let n = [
            d[1] * up[2] - d[2] * up[1],
            d[2] * up[0] - d[0] * up[2],
            d[0] * up[1] - d[1] * up[0],
        ];
        let length = dot(n, n).sqrt();
        let enough = 1e-9 * (dot(d, d) * dot(up, up)).sqrt();
        (length > enough).then(|| {
            let normal = n.map(|x| x / length);
            Self {
                normal,
                offset: dot(a, normal),
            }
        })
    }

    /// The signed distance of a control point, times its weight.
    fn weighted(&self, h: H) -> f64 {
        dot([h[0], h[1], h[2]], self.normal) - h[3] * self.offset
    }

    fn away(&self, h: H) -> f64 {
        self.weighted(h) / h[3]
    }

    /// `h` moved along the normal by `by` times its distance: 1 is onto the plane, 2 the
    /// mirror image.
    fn moved(&self, h: H, by: f64) -> H {
        let d = by * self.weighted(h);
        let n = self.normal;
        [h[0] - d * n[0], h[1] - d * n[1], h[2] - d * n[2], h[3]]
    }
}

/// Why there is no symmetrical result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    /// Data openNURBS would not accept.
    Invalid,
    /// The curve does not reach the plane; its end is this far from it.
    Short(f64),
    /// The curve crosses the plane this many times.
    Crosses(usize),
    /// Part of the curve lies in the plane.
    InPlane,
    /// The surface edge is not on the plane but up to this far from it.
    EdgeAway(f64),
    /// The half runs along the plane, or to both sides of it, where it should be smooth.
    Along,
    /// The weights change across the edge in different ways along it, so moving control
    /// points cannot make the join smooth.
    Weights,
}

/// What the join did.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Report {
    /// The curve was cut at the plane.
    pub cut: bool,
    /// How far the control points next to the join moved at most, for a smooth join.
    pub moved: f64,
}

/// A curve; a surface has one for each direction it is joined in, with a row of control
/// points in place of each one.
#[derive(Clone, Debug)]
struct Net {
    order: usize,
    knots: Vec<f64>,
    rows: Vec<Vec<H>>,
}

impl Net {
    fn reversed(mut self) -> Self {
        let ends = self.knots[0] + self.knots[self.knots.len() - 1];
        self.knots = self.knots.iter().rev().map(|k| ends - k).collect();
        self.rows.reverse();
        self
    }

    /// The control points across the rows, number `j` of each.
    fn column(&self, j: usize) -> Vec<f64> {
        self.rows.iter().flat_map(|r| r[j]).collect()
    }

    /// Every column put through `f`, which gives all of them the same knots.
    fn each_column(
        &self,
        order: usize,
        f: impl Fn(&[f64], &[f64]) -> Option<(Vec<f64>, Vec<f64>)>,
    ) -> Option<Self> {
        let mut out = Self {
            order,
            knots: Vec::new(),
            rows: Vec::new(),
        };
        for j in 0..self.rows[0].len() {
            let (knots, cvs) = f(&self.knots, &self.column(j))?;
            out.knots = knots;
            out.rows.resize(cvs.len() / 4, Vec::new());
            for (row, h) in out.rows.iter_mut().zip(cvs.chunks_exact(4)) {
                row.push([h[0], h[1], h[2], h[3]]);
            }
        }
        Some(out)
    }

    /// Starting and ending on its first and last row.
    fn clamped(&self) -> Option<Self> {
        self.each_column(self.order, |knots, cvs| {
            let mut c = Clamping {
                order: self.order,
                cv_count: cvs.len() / 4,
                rational: true,
                cvs: cvs.to_vec(),
                knots: knots.to_vec(),
            };
            c.clamp_ends();
            Some((c.knots, c.cvs))
        })
    }

    fn size(&self) -> f64 {
        let of = |h: &H| (0..3).fold(0.0f64, |m, k| m.max((h[k] / h[3]).abs()));
        self.rows.iter().flatten().map(of).fold(1.0, f64::max)
    }

    /// Moves the row before the last so that every tangent there is square to the plane, the
    /// last row being on it; gives the largest move.
    fn square(&mut self, plane: &Plane, size: f64) -> Result<f64, Refused> {
        let last = self.rows.len() - 1;
        let (before, seam) = (&self.rows[last - 1], &self.rows[last]);
        let ratio = |j: usize| before[j][3] / seam[j][3];
        if (0..seam.len()).any(|j| (ratio(j) / ratio(0) - 1.0).abs() > 1e-9) {
            return Err(Refused::Weights);
        }
        let side: Vec<f64> = before.iter().map(|h| plane.away(*h)).collect();
        let least = 1e-9 * size;
        if !side.iter().all(|d| *d > least) && !side.iter().all(|d| *d < -least) {
            return Err(Refused::Along);
        }
        let mut most = 0.0f64;
        let squared = (0..seam.len())
            .map(|j| {
                let (h, w) = (seam[j], before[j][3]);
                let to = [0, 1, 2].map(|k| h[k] / h[3] + side[j] * plane.normal[k]);
                let d = sub(to, [0, 1, 2].map(|k| before[j][k] / w));
                most = most.max(dot(d, d).sqrt());
                [to[0] * w, to[1] * w, to[2] * w, w]
            })
            .collect();
        if most <= SAME * size {
            return Ok(0.0);
        }
        self.rows[last - 1] = squared;
        Ok(most)
    }

    /// The clamped half, whose last row is on the plane, and after it its mirror image.
    fn joined(mut self, plane: &Plane, smooth: bool) -> Result<(Self, f64), Refused> {
        let size = self.size();
        let last = self.rows.len() - 1;
        self.rows[last]
            .iter_mut()
            .for_each(|h| *h = plane.moved(*h, 1.0));
        let mut moved = 0.0;
        if smooth {
            let mut try_out = self.clone();
            moved = try_out.square(plane, size)?;
            if moved > 0.0 && self.order == 2 {
                self = self
                    .each_column(3, |k, c| {
                        crate::curve_degree_approx::increase_degree(2, k, c, 2)
                    })
                    .ok_or(Refused::Invalid)?;
                moved = self.square(plane, size)?;
            } else {
                self = try_out;
            }
        }
        let p = self.order - 1;
        let end = self.knots[self.knots.len() - 1];
        let knots: Vec<f64> = self.knots.iter().rev().map(|k| 2.0 * end - k).collect();
        self.knots.extend(&knots[p..]);
        let mirrored: Vec<Vec<H>> = (self.rows.iter().rev().skip(1))
            .map(|r| r.iter().map(|h| plane.moved(*h, 2.0)).collect())
            .collect();
        self.rows.extend(mirrored);
        Ok((self, moved))
    }
}

/// The Bernstein coefficients of the two halves of a polynomial.
fn halves(c: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let mut c = c.to_vec();
    let (mut left, mut right) = (Vec::new(), Vec::new());
    while let (Some(a), Some(b)) = (c.first(), c.last()) {
        left.push(*a);
        right.push(*b);
        c = c.windows(2).map(|w| (w[0] + w[1]) / 2.0).collect();
    }
    right.reverse();
    (left, right)
}

/// Where the polynomial with the Bernstein coefficients `c` over `a..b` is zero, within
/// `zero`: intervals no longer than 2^-48 of the whole, or longer ones where it stays zero.
fn zeros(c: &[f64], a: f64, b: f64, zero: f64, depth: u32, out: &mut Vec<(f64, f64)>) {
    if c.iter().all(|x| *x > zero) || c.iter().all(|x| *x < -zero) {
        return;
    }
    if depth == 48 || c.iter().all(|x| x.abs() <= zero) {
        out.push((a, b));
        return;
    }
    let (left, right) = halves(c);
    let m = a + (b - a) / 2.0;
    zeros(&left, a, m, zero, depth + 1, out);
    zeros(&right, m, b, zero, depth + 1, out);
}

/// The parameters where the curve meets the plane, in ascending order.
fn meets(c: &Net, plane: &Plane) -> Result<Vec<f64>, Refused> {
    let cvs = c.column(0);
    let spans = crate::single_span::convert_to_single_spans(c.order - 1, &c.knots, &cvs)
        .map_err(|_| Refused::Invalid)?;
    let heaviest = c.rows.iter().map(|r| r[0][3]).fold(0.0, f64::max);
    let zero = SAME * c.size() * heaviest;
    let mut found = Vec::new();
    for s in &spans {
        let away: Vec<f64> = (s.cvs.chunks_exact(4))
            .map(|h| plane.weighted([h[0], h[1], h[2], h[3]]))
            .collect();
        let (a, b) = (s.knots[0], s.knots[s.knots.len() - 1]);
        zeros(&away, a, b, zero, 0, &mut found);
    }
    let width = APART * (c.knots[c.knots.len() - 1] - c.knots[0]);
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (a, b) in found {
        match merged.last_mut() {
            Some(m) if a - m.1 <= width => m.1 = b,
            _ => merged.push((a, b)),
        }
    }
    if merged.iter().any(|m| m.1 - m.0 > 100.0 * width) {
        return Err(Refused::InPlane);
    }
    Ok(merged.iter().map(|m| m.0 + (m.1 - m.0) / 2.0).collect())
}

/// The parameters where a curve meets `plane`, in ascending order, each once: every root of
/// the curve's own polynomial pieces. `Refused::InPlane` when part of it lies in the plane.
pub fn crossings(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    plane: &Plane,
) -> Result<Vec<f64>, Refused> {
    Nurbs::new(order, knots, cvs, rational).ok_or(Refused::Invalid)?;
    let net = Net {
        order,
        knots: knots.to_vec(),
        rows: rows_of(cvs, rational).map(|h| vec![h]).collect(),
    };
    meets(&net.clamped().ok_or(Refused::Invalid)?, plane)
}

/// The part of the clamped curve from its start to the plane, for its end to be joined, and
/// whether something was cut off.
fn cut(c: Net, plane: &Plane, tolerance: f64) -> Result<(Net, bool), Refused> {
    let (t0, t1) = (c.knots[0], c.knots[c.knots.len() - 1]);
    let part = |a: f64, b: f64| -> Option<Net> {
        if a <= t0 && b >= t1 {
            return Some(c.clone());
        }
        c.each_column(c.order, |k, cvs| {
            crate::nurbs_trim::trimmed(c.order, true, k, cvs, a, b)
        })
    };
    // Whether the curve stays on the plane from `a` to `b`, as beside an end that touches it.
    let stays = |a: f64, b: f64| {
        let near = |n: Net| n.rows.iter().all(|r| plane.away(r[0]).abs() <= tolerance);
        b - a <= APART * (t1 - t0) || part(a, b).is_some_and(near)
    };
    let mut at = meets(&c, plane)?;
    at.retain(|t| !stays(t0, *t));
    let end = plane.away(c.rows[c.rows.len() - 1][0]).abs();
    if end <= tolerance {
        at.retain(|t| !stays(*t, t1));
        return match at.len() {
            0 => Ok((c, false)),
            n => Err(Refused::Crosses(n)),
        };
    }
    match at[..] {
        [] => Err(Refused::Short(end)),
        [t] => part(t0, t).map(|n| (n, true)).ok_or(Refused::Invalid),
        _ => Err(Refused::Crosses(at.len())),
    }
}

fn rows_of(cvs: &[f64], rational: bool) -> impl Iterator<Item = H> + '_ {
    cvs.chunks_exact(4)
        .map(move |h| [h[0], h[1], h[2], if rational { h[3] } else { 1.0 }])
}

/// The curve joined to its mirror image at its end (`end` 1) or start (`end` 0): the order,
/// knots and control points. It runs the way the input does.
#[allow(clippy::too_many_arguments)]
pub fn curve(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    end: usize,
    plane: &Plane,
    smooth: bool,
    tolerance: f64,
) -> Result<(usize, Vec<f64>, Vec<f64>, Report), Refused> {
    Nurbs::new(order, knots, cvs, rational).ok_or(Refused::Invalid)?;
    let net = Net {
        order,
        knots: knots.to_vec(),
        rows: rows_of(cvs, rational).map(|h| vec![h]).collect(),
    };
    let turned = |n: Net| if end == 0 { n.reversed() } else { n };
    let net = turned(net.clamped().ok_or(Refused::Invalid)?);
    let (half, cut) = cut(net, plane, tolerance)?;
    let (out, moved) = half.joined(plane, smooth)?;
    let out = turned(out);
    let cvs = out.column(0);
    Ok((out.order, out.knots, cvs, Report { cut, moved }))
}

/// An untrimmed surface; control point `(i, j)` starts at `(i * count[1] + j) * 4`.
#[derive(Clone, Debug, PartialEq)]
pub struct Surface {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    pub cvs: Vec<f64>,
    pub rational: bool,
}

/// The surface joined to its mirror image at the edge where direction `dir` ends (`end` 1)
/// or starts (`end` 0).
pub fn surface(
    s: &Surface,
    dir: usize,
    end: usize,
    plane: &Plane,
    smooth: bool,
    tolerance: f64,
) -> Result<(Surface, Report), Refused> {
    let ok = |d: usize| {
        let (n, p, k) = (s.count[d], s.order[d], &s.knots[d]);
        p >= 2 && n >= p && k.len() == n + p - 2 && k.windows(2).all(|w| w[0] <= w[1])
    };
    let [m, n] = s.count;
    let points: Vec<H> = rows_of(&s.cvs, s.rational).collect();
    let good = |h: &H| h[3] > 0.0 && h.iter().all(|x| x.is_finite());
    if !(ok(0) && ok(1)) || points.len() != m * n || !points.iter().all(good) {
        return Err(Refused::Invalid);
    }
    let across = s.count[1 - dir];
    let at = |i: usize, j: usize| points[if dir == 0 { i * n + j } else { j * n + i }];
    let net = Net {
        order: s.order[dir],
        knots: s.knots[dir].clone(),
        rows: (0..s.count[dir])
            .map(|i| (0..across).map(|j| at(i, j)).collect())
            .collect(),
    };
    let turned = |n: Net| if end == 0 { n.reversed() } else { n };
    let net = turned(net.clamped().ok_or(Refused::Invalid)?);
    let edge = &net.rows[net.rows.len() - 1];
    let away = edge.iter().fold(0.0f64, |m, h| m.max(plane.away(*h).abs()));
    if away > tolerance {
        return Err(Refused::EdgeAway(away));
    }
    let (out, moved) = net.joined(plane, smooth)?;
    let out = turned(out);
    let mut made = s.clone();
    made.order[dir] = out.order;
    made.count[dir] = out.rows.len();
    made.cvs = if dir == 0 {
        out.rows.iter().flatten().flatten().copied().collect()
    } else {
        (0..across).flat_map(|j| out.column(j)).collect()
    };
    made.knots[dir] = out.knots;
    Ok((made, Report { cut: false, moved }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_1_SQRT_2;

    const TOL: f64 = 0.001;
    const UP: P3 = [0.0, 0.0, 1.0];

    /// The plane x = `x`.
    fn at_x(x: f64) -> Plane {
        Plane::through([x, 0.0, 0.0], [x, 5.0, 0.0], UP).unwrap()
    }

    fn near(a: P3, b: P3, by: f64) -> bool {
        let d = sub(a, b);
        dot(d, d).sqrt() <= by
    }

    type Made = (usize, Vec<f64>, Vec<f64>, Report);

    /// Halves of `made` are mirror images at x = `x`; gives the join.
    fn mirrored(made: &Made, x: f64) -> P3 {
        let c = Nurbs::new(made.0, &made.1, &made.2, true).unwrap();
        let (t0, t1) = c.domain();
        for i in 0..=100 {
            let t = (t1 - t0) * f64::from(i) / 200.0;
            let (p, q) = (c.point(t0 + t), c.point(t1 - t));
            assert!(near([2.0 * x - p[0], p[1], p[2]], q, 1e-12), "{p:?} {q:?}");
        }
        c.point(t0 + (t1 - t0) / 2.0)
    }

    /// Directions into and out of the join.
    fn turn(made: &Made) -> f64 {
        let c = Nurbs::new(made.0, &made.1, &made.2, true).unwrap();
        let (t0, t1) = c.domain();
        let (m, h) = (t0 + (t1 - t0) / 2.0, (t1 - t0) * 1e-9);
        let [a, b] = [m - h, m + h].map(|t| c.point_and_tangent(t)[1]);
        dot(a, b) / (dot(a, a) * dot(b, b)).sqrt()
    }

    /// A cubic from (0, 0) to (6, 2) that crosses x = 5 on the way.
    fn cubic() -> (usize, Vec<f64>, Vec<f64>) {
        let points = [
            [0., 0., 0.],
            [1., 3., 1.],
            [2., 4., 0.],
            [4., 4., 2.],
            [6., 2., 1.],
        ];
        let cvs = points
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 1.0])
            .collect();
        (4, vec![0., 0., 0., 1., 2., 2., 2.], cvs)
    }

    #[test]
    fn crossings_are_every_place_on_the_plane_once() {
        let (order, knots, cvs) = cubic();
        let c = Nurbs::new(order, &knots, &cvs, false).unwrap();
        let on = |plane: &Plane| crossings(order, &knots, &cvs, false, plane);
        // y = 3 on the way up and on the way down, in order.
        let level = Plane::through([0., 3., 0.], [1., 3., 0.], UP).unwrap();
        let ts = on(&level).unwrap();
        assert!(ts.len() == 2 && ts[0] < ts[1], "{ts:?}");
        assert!(ts.iter().all(|t| (c.point(*t)[1] - 3.0).abs() < 1e-12));
        let end = on(&at_x(0.0)).unwrap();
        assert!(
            end.len() == 1 && end[0].abs() < 1e-11,
            "an end counts: {end:?}"
        );
        assert_eq!(on(&at_x(7.0)).unwrap(), []);
        let flat = Plane::through([0.; 3], [1., 0., 0.], UP).unwrap();
        let line = [0., 0., 0., 1., 2., 0., 1., 1.];
        assert_eq!(
            crossings(2, &[0., 1.], &line, false, &flat),
            Err(Refused::InPlane)
        );
        assert_eq!(
            crossings(2, &[0.], &line, false, &flat),
            Err(Refused::Invalid)
        );
    }

    #[test]
    fn a_curve_is_cut_at_the_plane_and_mirrored() {
        let (order, knots, cvs) = cubic();
        let whole = Nurbs::new(order, &knots, &cvs, false).unwrap();
        for smooth in [false, true] {
            let made = curve(order, &knots, &cvs, false, 1, &at_x(5.0), smooth, TOL).unwrap();
            assert!(made.3.cut);
            let join = mirrored(&made, 5.0);
            assert!((join[0] - 5.0).abs() < 1e-12);
            assert_eq!(made.3.moved > 0.1, smooth, "{:?}", made.3);
            assert_eq!((turn(&made) - 1.0).abs() < 1e-6, smooth, "{}", turn(&made));
            let c = Nurbs::new(made.0, &made.1, &made.2, true).unwrap();
            assert_eq!(c.point(0.0), [0.0; 3], "the far end stays");
            if !smooth {
                for i in 0..=100 {
                    let t = f64::from(i) / 60.0;
                    assert!(near(c.point(t), whole.point(t), 1e-12), "{t}");
                }
            }
        }
        // From the other side the piece past the plane is kept, and it runs the same way.
        let made = curve(order, &knots, &cvs, false, 0, &at_x(5.0), false, TOL).unwrap();
        let join = mirrored(&made, 5.0);
        assert!((join[0] - 5.0).abs() < 1e-12);
        let c = Nurbs::new(made.0, &made.1, &made.2, true).unwrap();
        assert!(near(c.point(c.domain().1), [6., 2., 1.], 1e-12));
        assert!(near(c.point(c.domain().0), [4., 2., 1.], 1e-12));
    }

    /// Worked by hand: a line that reaches x = 4 at (4, 2) gets a corner, or degree 2 with
    /// its middle control point moved from (2, 1) to (2, 2).
    #[test]
    fn a_line_keeps_its_far_end() {
        let (knots, cvs) = (vec![0.0, 1.0], vec![0., 0., 0., 1., 4., 2., 0., 1.]);
        let made = |smooth| curve(2, &knots, &cvs, false, 1, &at_x(4.0), smooth, TOL).unwrap();
        let (order, k, c, report) = made(false);
        assert_eq!((order, k), (2, vec![0.0, 1.0, 2.0]));
        assert_eq!(c, [0., 0., 0., 1., 4., 2., 0., 1., 8., 0., 0., 1.]);
        assert_eq!(report, Report::default());
        let (order, k, c, report) = made(true);
        assert_eq!((order, k), (3, vec![0., 0., 1., 1., 2., 2.]));
        let want = [
            [0., 0., 0., 1.],
            [2., 2., 0., 1.],
            [4., 2., 0., 1.],
            [6., 2., 0., 1.],
            [8., 0., 0., 1.],
        ];
        assert_eq!(c, want.concat());
        assert_eq!((report.cut, report.moved), (false, 1.0));
        // Square already: nothing moves and the degree stays.
        let flat = vec![0., 2., 0., 1., 4., 2., 0., 1.];
        let made = curve(2, &knots, &flat, false, 1, &at_x(4.0), true, TOL).unwrap();
        assert_eq!((made.0, made.3), (2, Report::default()));
    }

    /// A quarter circle joined at each end: weights are kept, both halves are round.
    #[test]
    fn an_arc_becomes_half_a_circle() {
        let w = FRAC_1_SQRT_2;
        let cvs = vec![3., 0., 0., 1., 3. * w, 3. * w, 0., w, 0., 3., 0., 1.];
        let knots = vec![0., 0., 2., 2.];
        let made = curve(3, &knots, &cvs, true, 1, &at_x(0.0), true, TOL).unwrap();
        assert!(made.3.moved < 1e-12, "{:?}", made.3);
        assert!(near(mirrored(&made, 0.0), [0., 3., 0.], 1e-12));
        let ground = Plane::through([0.; 3], [1., 0., 0.], UP).unwrap();
        let other = curve(3, &knots, &cvs, true, 0, &ground, true, TOL).unwrap();
        for m in [&made, &other] {
            let c = Nurbs::new(m.0, &m.1, &m.2, true).unwrap();
            let (t0, t1) = c.domain();
            for i in 0..=100 {
                let p = c.point(t0 + (t1 - t0) * f64::from(i) / 100.0);
                assert!((dot(p, p).sqrt() - 3.0).abs() < 1e-12, "{p:?}");
            }
        }
        // It started at (3, 0) and ran to (0, 3): it still ends there.
        let c = Nurbs::new(other.0, &other.1, &other.2, true).unwrap();
        assert!(near(c.point(c.domain().1), [0., 3., 0.], 1e-12));
        assert!(near(c.point(c.domain().0), [0., -3., 0.], 1e-12));
    }

    /// Knots that go on past the curve's ends: it ends at (2, 1), not at (2, 2).
    #[test]
    fn the_true_end_is_used() {
        let cvs = vec![0., 0., 0., 1., 2., 0., 0., 1., 2., 2., 0., 1.];
        let plane = Plane::through([0., 1., 0.], [1., 1., 0.], UP).unwrap();
        let knots = vec![0., 1., 2., 3.];
        let made = curve(3, &knots, &cvs, false, 1, &plane, true, TOL).unwrap();
        let c = Nurbs::new(made.0, &made.1, &made.2, true).unwrap();
        let (t0, t1) = c.domain();
        assert!(near(c.point(t0), [1., 0., 0.], 1e-12));
        assert!(near(c.point(t1), [1., 2., 0.], 1e-12));
        assert!(near(c.point((t0 + t1) / 2.0), [2., 1., 0.], 1e-12));
        assert_eq!(made.3, Report::default());
    }

    #[test]
    fn curves_that_give_no_two_halves_are_refused() {
        let polyline = |points: &[[f64; 2]], x: f64, smooth: bool| {
            let knots: Vec<f64> = (0..points.len()).map(|k| k as f64).collect();
            let cvs: Vec<f64> = points.iter().flat_map(|p| [p[0], p[1], 0., 1.]).collect();
            curve(2, &knots, &cvs, false, 1, &at_x(x), smooth, TOL).map(|m| m.3)
        };
        assert_eq!(
            polyline(&[[0., 0.], [3., 1.]], 5.0, true),
            Err(Refused::Short(2.0))
        );
        // Over, back and over again.
        let wave = [[0., 0.], [4., 1.], [0., 2.], [4., 3.]];
        assert_eq!(polyline(&wave, 2.0, false), Err(Refused::Crosses(3)));
        // It ends on the plane but crosses it before.
        let back = [[0., 0.], [4., 1.], [2., 2.]];
        assert_eq!(polyline(&back, 2.0, false), Err(Refused::Crosses(1)));
        let along = [[0., 0.], [2., 0.], [2., 3.], [5., 3.]];
        assert_eq!(polyline(&along, 2.0, false), Err(Refused::InPlane));
        // From the plane and back to it: a closed result.
        let bow = [[2., 0.], [0., 1.], [2., 2.]];
        assert_eq!(polyline(&bow, 2.0, false), Ok(Report::default()));
        // A touch short of the plane, or past it, within the tolerance: moved onto it.
        for x in [2.0004, 1.9996] {
            assert_eq!(polyline(&bow, x, false), Ok(Report::default()));
        }
        for x in [2.0004, 1.9996] {
            let cvs = [0., 1., 0., 1., 2., 2., 0., 1.];
            let made = curve(2, &[0., 1.], &cvs, false, 1, &at_x(x), false, TOL).unwrap();
            assert!((made.2[4] - x).abs() < 1e-12, "the join is on the plane");
            mirrored(&made, x);
        }
        // The curve leaves its end along the plane.
        let cvs = [0., 0., 0., 1., 2., 0., 0., 1., 2., 2., 0., 1.];
        let made = curve(3, &[0., 0., 1., 1.], &cvs, false, 1, &at_x(2.0), true, TOL);
        assert_eq!(made, Err(Refused::Along));
        assert!(Plane::through([1.; 3], [1., 1., 4.], UP).is_none());
        assert!(Plane::through([1.; 3], [1.; 3], UP).is_none());
        let bad = curve(3, &[0., 1.], &cvs, false, 1, &at_x(2.0), true, TOL);
        assert_eq!(bad, Err(Refused::Invalid));
    }

    /// A bent sheet, 3 x 2 control points, whose edge at the end of u is on x = 4.
    fn sheet() -> Surface {
        let points = [
            [0., 0., 0.],
            [0., 3., 1.],
            [2., 0., 2.],
            [2., 4., 0.],
            [4., 1., 1.],
            [4., 5., 1.],
        ];
        Surface {
            order: [3, 2],
            count: [3, 2],
            knots: [vec![0., 0., 1., 1.], vec![0., 1.]],
            cvs: points
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 1.0])
                .collect(),
            rational: false,
        }
    }

    /// The same sheet with u and v exchanged.
    fn exchanged(s: &Surface) -> Surface {
        let [m, n] = s.count;
        let mut t = s.clone();
        t.order.reverse();
        t.count.reverse();
        t.knots.reverse();
        t.cvs = (0..n)
            .flat_map(|j| (0..m).flat_map(move |i| (0..4).map(move |k| (i * n + j) * 4 + k)))
            .map(|k| s.cvs[k])
            .collect();
        t
    }

    fn control(s: &Surface, i: usize, j: usize) -> H {
        let k = (i * s.count[1] + j) * 4;
        [s.cvs[k], s.cvs[k + 1], s.cvs[k + 2], s.cvs[k + 3]]
    }

    #[test]
    fn a_surface_is_joined_at_the_edge_on_the_plane() {
        let s = sheet();
        let (corner, report) = surface(&s, 0, 1, &at_x(4.0), false, TOL).unwrap();
        assert_eq!(report, Report::default());
        assert_eq!((corner.order, corner.count), ([3, 2], [5, 2]));
        assert_eq!(corner.knots[0], [0., 0., 1., 1., 2., 2.]);
        assert_eq!(corner.cvs[..24], s.cvs[..], "the first half is the input");
        let (smooth, report) = surface(&s, 0, 1, &at_x(4.0), true, TOL).unwrap();
        // (2, 0, 2) to (2, 1, 1) and (2, 4, 0) to (2, 5, 1).
        assert!((report.moved - 2f64.sqrt()).abs() < 1e-12);
        for made in [&corner, &smooth] {
            for i in 0..5 {
                for j in 0..2 {
                    let (p, q) = (control(made, i, j), control(made, 4 - i, j));
                    assert_eq!([8.0 - p[0], p[1], p[2], p[3]], q);
                }
            }
        }
        for j in 0..2 {
            let [a, b, c] = [1, 2, 3].map(|i| control(&smooth, i, j));
            assert_eq!([a[1], a[2]], [b[1], b[2]], "square to the plane");
            assert_eq!([c[1], c[2]], [b[1], b[2]]);
        }
        // The other direction, and an edge where the parameter starts.
        let t = exchanged(&s);
        let (made, _) = surface(&t, 1, 1, &at_x(4.0), true, TOL).unwrap();
        assert_eq!(made, exchanged(&smooth));
        let (made, _) = surface(&s, 0, 0, &at_x(0.0), false, TOL).unwrap();
        assert_eq!(made.cvs[16..], s.cvs[..], "the second half is the input");
        assert_eq!(control(&made, 0, 1), [-4., 5., 1., 1.]);
    }

    #[test]
    fn surfaces_that_cannot_be_joined_are_refused() {
        let s = sheet();
        assert_eq!(
            surface(&s, 0, 1, &at_x(4.5), false, TOL).unwrap_err(),
            Refused::EdgeAway(0.5)
        );
        // An edge across the plane.
        assert_eq!(
            surface(&s, 1, 0, &at_x(4.0), false, TOL).unwrap_err(),
            Refused::EdgeAway(4.0)
        );
        // Twice the weight at one end of the row before the edge only.
        let mut heavy = s.clone();
        heavy.rational = true;
        heavy.cvs[8..12].iter_mut().for_each(|x| *x *= 2.0);
        let made = |smooth| surface(&heavy, 0, 1, &at_x(4.0), smooth, TOL).map(|m| m.1);
        assert_eq!(made(true), Err(Refused::Weights));
        assert_eq!(made(false), Ok(Report::default()));
        // One end of that row on the other side of the plane.
        let mut twisted = s.clone();
        twisted.cvs[8] = 6.0;
        assert_eq!(
            surface(&twisted, 0, 1, &at_x(4.0), true, TOL).unwrap_err(),
            Refused::Along
        );
        let mut bad = s;
        bad.cvs.pop();
        assert_eq!(
            surface(&bad, 0, 1, &at_x(4.0), true, TOL).unwrap_err(),
            Refused::Invalid
        );
    }
}
