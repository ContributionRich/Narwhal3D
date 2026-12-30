//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `ApplyCrv` (#1555): curves and points of the world XY plane carried onto a surface. A
//! rectangle of the plane stands for the domain of the surface: x across it is u across the
//! domain, y is v. What lies outside the rectangle is cut off.
//!
//! The image of a curve is a NURBS curve: over one patch of the surface the point is a
//! polynomial of the homogeneous numbers of the plane. It is given exactly, with a knot
//! where the curve goes from one patch into the next, as long as its degree is not above
//! `MOST_DEGREE`; else it is fitted within the tolerance. Either way the largest distance
//! from the surface point at the same parameter is measured.
use crate::mapped_fit::{self, fit, image_of_degree, move_points, plane_breaks, Mapped, Net};
use crate::mapped_fit::{Refusal, Shape};
use crate::nurbs_trim::trimmed;

type P3 = [f64; 3];

/// The highest degree an exact image may have: a line on a surface of degree 3 by 3 has 6, a
/// circle on a cylinder 6, a cubic on a cylinder 9.
pub const MOST_DEGREE: usize = 9;

/// A crossing is looked for closer than what counts as no distance: the exact image has its
/// knots there.
const FINER: f64 = 1e-4;

/// The rectangle `from` of the plane and the domain `to` of the surface, each as its ranges
/// in the first and the second direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub from: [[f64; 2]; 2],
    pub to: [[f64; 2]; 2],
}

impl Frame {
    /// The parameters that stand for a point of the plane, never outside the domain.
    fn at(&self, p: [f64; 2]) -> [f64; 2] {
        std::array::from_fn(|d| {
            let ([a, b], [lo, hi]) = (self.from[d], self.to[d]);
            let s = (p[d] - a) / (b - a);
            ((1.0 - s) * lo + s * hi).clamp(lo, hi)
        })
    }

    /// The x (`d` 0) or y (1) that stands for a parameter.
    fn back(&self, d: usize, t: f64) -> f64 {
        let ([a, b], [lo, hi]) = (self.from[d], self.to[d]);
        a + (t - lo) / (hi - lo) * (b - a)
    }

    /// Does a point of the plane lie in the rectangle?
    pub fn holds(&self, p: [f64; 2], small: f64) -> bool {
        (0..2).all(|d| p[d] >= self.from[d][0] - small && p[d] <= self.from[d][1] + small)
    }
}

/// One curve of the result.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    pub net: Net,
    /// The largest distance found from the surface points it stands for.
    pub deviation: f64,
    /// The image itself; else a fit within the tolerance.
    pub exact: bool,
}

/// The ranges in x and y of a closed polyline of four sides along x and y in the world XY
/// plane, as `CreateUVCrv` draws one.
pub fn rectangle(net: &Net, small: f64) -> Option<[[f64; 2]; 2]> {
    if net.order != [2, 1] || net.count != [5, 1] || net.cvs.len() != 20 {
        return None;
    }
    let p: Vec<P3> = points(net).collect();
    let near = |a: f64, b: f64| (a - b).abs() <= small;
    let flat = p.iter().all(|q| q[2].abs() <= small);
    let closed = (0..2).all(|d| near(p[0][d], p[4][d]));
    // The sides go along one direction and the other by turns.
    let turns =
        |first: usize| (0..4).all(|i| near(p[i][(i + first) % 2], p[i + 1][(i + first) % 2]));
    let ranges: [[f64; 2]; 2] = std::array::from_fn(|d| {
        let over = |f: fn(f64, f64) -> f64, start| p.iter().map(|q| q[d]).fold(start, f);
        [
            over(f64::min, f64::INFINITY),
            over(f64::max, f64::NEG_INFINITY),
        ]
    });
    let wide = ranges.iter().all(|[a, b]| b - a > small);
    (flat && closed && wide && (turns(0) || turns(1))).then_some(ranges)
}

/// Which of the rectangles stands for the domain: one as wide and as high as it. The last
/// one that holds all of the selection, whose ranges are `selection`, comes before the last
/// one that only meets it.
pub fn choose(
    rectangles: &[[[f64; 2]; 2]],
    selection: [[f64; 2]; 2],
    domain: [[f64; 2]; 2],
    small: f64,
) -> Option<[[f64; 2]; 2]> {
    let fits = |r: &&[[f64; 2]; 2]| {
        (0..2).all(|d| ((r[d][1] - r[d][0]) - (domain[d][1] - domain[d][0])).abs() <= small)
    };
    let of = |s: usize| [selection[0][s], selection[1][s]];
    let holds = |r: &[[f64; 2]; 2]| {
        let f = Frame { from: *r, to: *r };
        f.holds(of(0), small) && f.holds(of(1), small)
    };
    let meets = |r: &[[f64; 2]; 2]| {
        (0..2).all(|d| r[d][0] <= selection[d][1] + small && selection[d][0] <= r[d][1] + small)
    };
    let all: Vec<_> = rectangles.iter().filter(fits).copied().collect();
    let last = |f: &dyn Fn(&[[f64; 2]; 2]) -> bool| all.iter().rev().find(|r| f(r)).copied();
    last(&holds).or_else(|| last(&meets))
}

/// The point of the surface for a point of the plane, `None` outside the rectangle.
pub fn point(p: P3, frame: &Frame, surface: &Net, small: f64) -> Option<P3> {
    let p = [p[0], p[1]];
    frame.holds(p, small).then_some(())?;
    mapped_fit::point(surface, frame.at(p))
}

/// The parts of a curve of the plane that lie in the rectangle, on the surface. `small` is no
/// distance in the plane. No curve: it lies outside.
pub fn curve(
    net: &Net,
    frame: &Frame,
    surface: &Net,
    tolerance: f64,
    small: f64,
) -> Result<Vec<Applied>, Refusal> {
    let on = Shape::new(surface).ok_or(Refusal::Invalid)?;
    inside(net, frame, small)?
        .iter()
        .map(|part| carried(part, frame, surface, &on, tolerance, small))
        .collect()
}

fn points(net: &Net) -> impl Iterator<Item = P3> + '_ {
    let place = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
    net.cvs.chunks_exact(4).map(place)
}

fn domain(net: &Net, d: usize) -> [f64; 2] {
    [
        net.knots[d][net.order[d] - 2],
        net.knots[d][net.count[d] - 1],
    ]
}

fn part(net: &Net, a: f64, b: f64) -> Result<Net, Refusal> {
    let (knots, cvs) =
        trimmed(net.order[0], true, &net.knots[0], &net.cvs, a, b).ok_or(Refusal::Invalid)?;
    Ok(Net {
        order: net.order,
        count: [cvs.len() / 4, 1],
        knots: [knots, Vec::new()],
        cvs,
    })
}

/// Two curves of one degree with clamped ends that meet, as one.
fn joined(mut a: Net, b: &Net) -> Net {
    let order = a.order[0];
    let shift = domain(&a, 0)[1] - domain(b, 0)[0];
    a.knots[0].extend(b.knots[0][order - 1..].iter().map(|k| k + shift));
    let scale = a.cvs[a.cvs.len() - 1] / b.cvs[3];
    a.cvs.extend(b.cvs[4..].iter().map(|x| x * scale));
    a.count[0] = a.cvs.len() / 4;
    a
}

/// The curve cut where it leaves the rectangle.
fn inside(net: &Net, frame: &Frame, small: f64) -> Result<Vec<Net>, Refusal> {
    let shape = Shape::new(net).ok_or(Refusal::Invalid)?;
    let [a, b] = domain(net, 0);
    let mut cuts = vec![a, b];
    for d in 0..2 {
        let normal = std::array::from_fn(|k| f64::from(u8::from(k == d)));
        let [found, _] =
            plane_breaks(net, normal, &frame.from[d], FINER * small).ok_or(Refusal::Invalid)?;
        cuts.extend(found);
    }
    cuts.sort_by(f64::total_cmp);
    cuts.dedup();
    let at = |t: f64| shape.point([t, 0.5]);
    let mut kept: Vec<[f64; 2]> = Vec::new();
    for w in cuts.windows(2) {
        let p = at(0.5 * (w[0] + w[1]));
        if !frame.holds([p[0], p[1]], small) {
            continue;
        }
        match kept.last_mut() {
            Some(last) if last[1] == w[0] => last[1] = w[1],
            _ => kept.push([w[0], w[1]]),
        }
    }
    if kept == [[a, b]] {
        return Ok(vec![net.clone()]);
    }
    let mut parts = kept
        .iter()
        .map(|k| part(net, k[0], k[1]))
        .collect::<Result<Vec<_>, _>>()?;
    // What a closed curve has on both sides of its start is one part.
    let around = kept.len() > 1 && kept[0][0] == a && kept[kept.len() - 1][1] == b;
    if around && mapped_fit::apart(at(a), at(b)) <= small {
        let first = parts.remove(0);
        let last = parts.pop().expect("two parts or more");
        parts.insert(0, joined(last, &first));
    }
    Ok(parts)
}

/// Is the point of the surface linear in its parameters?
fn linear(s: &Net) -> bool {
    let mean = |d: usize, i: usize| {
        let p = s.order[d] - 1;
        s.knots[d][i..i + p].iter().sum::<f64>() / p as f64
    };
    let p: Vec<P3> = points(s).collect();
    let [m, n] = s.count;
    let (first, u, v) = (p[0], p[(m - 1) * n], p[n - 1]);
    let part = |d: usize, i: usize| {
        let (lo, hi) = (mean(d, 0), mean(d, s.count[d] - 1));
        (mean(d, i) - lo) / (hi - lo)
    };
    let size = p
        .iter()
        .map(|q| mapped_fit::apart(*q, first))
        .fold(0.0, f64::max);
    s.cvs.chunks_exact(4).all(|h| h[3] == s.cvs[3])
        && (0..m * n).all(|k| {
            let (x, y) = (part(0, k / n), part(1, k % n));
            let want =
                std::array::from_fn(|c| first[c] + x * (u[c] - first[c]) + y * (v[c] - first[c]));
            mapped_fit::apart(p[k], want) <= 1e-14 * size
        })
}

/// The knots inside the domain that at least `times` of the knots share.
fn knots_of(s: &Net, d: usize, times: usize) -> Vec<f64> {
    let [lo, hi] = domain(s, d);
    let k = &s.knots[d];
    let mut out: Vec<f64> = k.iter().copied().filter(|t| *t > lo && *t < hi).collect();
    out.dedup();
    out.retain(|t| k.iter().filter(|x| *x == t).count() >= times);
    out
}

/// A curve inside the rectangle, on the surface.
fn carried(
    net: &Net,
    frame: &Frame,
    surface: &Net,
    on: &Shape,
    tolerance: f64,
    small: f64,
) -> Result<Applied, Refusal> {
    let map = |p: P3| on.point(frame.at([p[0], p[1]]));
    let as_applied = |m: Mapped, exact| Applied {
        net: m.net,
        deviation: m.deviation,
        exact,
    };
    if linear(surface) {
        return Ok(as_applied(move_points(net, map)?, true));
    }
    // Along x or y only one direction of the surface counts.
    let first = points(net).next().ok_or(Refusal::Invalid)?;
    let still = [0, 1].map(|d| points(net).all(|p| (p[d] - first[d]).abs() <= FINER * small));
    let held = |p: [f64; 2]| -> [f64; 2] {
        std::array::from_fn(|d| if still[d] { first[d] } else { p[d] })
    };
    let times: usize = (0..2)
        .filter(|d| !still[*d])
        .map(|d| surface.order[d] - 1)
        .sum();
    // Where the curve goes over these lines of the surface.
    let over = |lines: [Vec<f64>; 2]| -> Result<Vec<f64>, Refusal> {
        let mut out = Vec::new();
        for d in (0..2).filter(|d| !still[*d]) {
            let normal = std::array::from_fn(|k| f64::from(u8::from(k == d)));
            let at: Vec<f64> = lines[d].iter().map(|t| frame.back(d, *t)).collect();
            let [found, _] =
                plane_breaks(net, normal, &at, FINER * small).ok_or(Refusal::Invalid)?;
            out.extend(found);
        }
        out.sort_by(f64::total_cmp);
        out.dedup();
        Ok(out)
    };
    if times == 0 {
        return Err(Refusal::Invalid);
    }
    if times * (net.order[0] - 1) <= MOST_DEGREE {
        let breaks = [over([0, 1].map(|d| knots_of(surface, d, 1)))?, Vec::new()];
        let image = |h: [f64; 4]| {
            let q = on.homogeneous(frame.at(held([h[0] / h[3], h[1] / h[3]])));
            let w = (0..times).fold(1.0, |w, _| w * h[3]);
            q.map(|x| x * w)
        };
        if let Ok(m) = image_of_degree(net, times, &breaks, image) {
            if m.deviation <= tolerance {
                return Ok(as_applied(m, true));
            }
        }
    }
    // A fit is smooth between its corners, so it is cut where the surface has a kink.
    let mut cuts = over([0, 1].map(|d| knots_of(surface, d, surface.order[d] - 1)))?;
    let [a, b] = domain(net, 0);
    cuts.insert(0, a);
    cuts.push(b);
    let mut whole: Option<Mapped> = None;
    for w in cuts.windows(2) {
        let piece = match cuts.len() {
            2 => net.clone(),
            _ => part(net, w[0], w[1])?,
        };
        let m = fit(&piece, map, tolerance)?;
        whole = Some(match whole {
            None => m,
            Some(before) if before.net.order == m.net.order => Mapped {
                net: joined(before.net, &m.net),
                deviation: before.deviation.max(m.deviation),
            },
            Some(_) => return Err(Refusal::Invalid),
        });
    }
    Ok(as_applied(whole.ok_or(Refusal::Invalid)?, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;

    const SMALL: f64 = 1e-9;
    const TOLERANCE: f64 = 1e-3;

    fn line(p: &[[f64; 2]]) -> Net {
        Net {
            order: [2, 1],
            count: [p.len(), 1],
            knots: [(0..p.len()).map(|k| k as f64).collect(), Vec::new()],
            cvs: p.iter().flat_map(|q| [q[0], q[1], 0.0, 1.0]).collect(),
        }
    }

    fn circle(c: [f64; 2], r: f64) -> Net {
        let h = 0.5f64.sqrt();
        let around = [
            (1., 0., 1.),
            (1., 1., h),
            (0., 1., 1.),
            (-1., 1., h),
            (-1., 0., 1.),
            (-1., -1., h),
            (0., -1., 1.),
            (1., -1., h),
            (1., 0., 1.),
        ];
        let place = |(x, y, w): (f64, f64, f64)| [(c[0] + r * x) * w, (c[1] + r * y) * w, 0.0, w];
        Net {
            order: [3, 1],
            count: [9, 1],
            knots: [vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.], Vec::new()],
            cvs: around.into_iter().flat_map(place).collect(),
        }
    }

    /// (u, v) to (u, v, 0) over [0, 10] x [0, 5].
    fn plane() -> Net {
        Net {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0., 10.], vec![0., 5.]],
            cvs: vec![
                0., 0., 0., 1., 0., 5., 0., 1., 10., 0., 0., 1., 10., 5., 0., 1.,
            ],
        }
    }

    /// The cylinder of radius 2 about z, u around in four arcs, v up from 0 to 3.
    fn cylinder() -> Net {
        let ring = circle([0., 0.], 2.0);
        let cvs = ring
            .cvs
            .chunks(4)
            .flat_map(|h| [[h[0], h[1], 0.0, h[3]], [h[0], h[1], 3.0 * h[3], h[3]]].concat());
        Net {
            order: [3, 2],
            count: [9, 2],
            cvs: cvs.collect(),
            knots: [ring.knots[0].clone(), vec![0., 3.]],
        }
    }

    /// Two by two patches of degree 3 by 3, smooth over their knots at 1.
    fn waves() -> Net {
        let cvs = (0..25).flat_map(|k| {
            let (i, j) = ((k / 5) as f64, (k % 5) as f64);
            [i, 2.0 * j, 0.4 * ((i * j) % 3.0) + 0.1 * i, 1.0]
        });
        let knots = vec![0., 0., 0., 1., 2., 2., 2.];
        Net {
            order: [4, 4],
            count: [5, 5],
            cvs: cvs.collect(),
            knots: [knots.clone(), knots],
        }
    }

    fn own(s: &Net) -> Frame {
        let d = [domain(s, 0), domain(s, 1)];
        Frame { from: d, to: d }
    }

    /// The largest distance of a result over [a, b] from the surface at the same parameter.
    fn worst(net: &Net, made: &Net, f: &Frame, s: &Net) -> f64 {
        let (on, from, to) = (
            Shape::new(s).unwrap(),
            Shape::new(net).unwrap(),
            Shape::new(made).unwrap(),
        );
        let [a, b] = domain(made, 0);
        (0..=500)
            .map(|i| a + (b - a) * f64::from(i) / 500.0)
            .map(|t| {
                let p = from.point([t, 0.5]);
                mapped_fit::apart(to.point([t, 0.5]), on.point(f.at([p[0], p[1]])))
            })
            .fold(0.0, f64::max)
    }

    fn one(net: &Net, f: &Frame, s: &Net) -> Applied {
        let mut made = curve(net, f, s, TOLERANCE, SMALL).unwrap();
        assert_eq!(made.len(), 1);
        made.remove(0)
    }

    /// The corners of the rectangle are those of the domain, x along u and y along v.
    #[test]
    fn the_rectangle_stands_for_the_domain() {
        let f = Frame {
            from: [[2., 4.], [-1., 3.]],
            to: [[0., 10.], [0., 5.]],
        };
        let s = plane();
        let at = |x, y| point([x, y, 0.0], &f, &s, SMALL);
        assert_eq!(at(2., -1.), Some([0., 0., 0.]));
        assert_eq!(at(4., -1.), Some([10., 0., 0.]));
        assert_eq!(at(2., 3.), Some([0., 5., 0.]));
        assert_eq!(at(2.5, 1.0), Some([2.5, 2.5, 0.]));
        for (x, y) in [(1.9, 0.), (4.1, 0.), (3., -1.1), (3., 3.1)] {
            assert_eq!(at(x, y), None);
        }
    }

    /// On a plane a curve keeps its degree, its knots and its weights.
    #[test]
    fn on_a_plane_only_the_control_points_move() {
        let ring = circle([5., 2.5], 2.0);
        let made = one(&ring, &own(&plane()), &plane());
        assert!(made.exact && made.deviation < 1e-14, "{}", made.deviation);
        assert_eq!((made.net.order, &made.net.knots), (ring.order, &ring.knots));
        let edge = one(&line(&[[0., 0.], [10., 0.]]), &own(&plane()), &plane());
        assert_eq!(edge.net.cvs, [0., 0., 0., 1., 10., 0., 0., 1.]);
    }

    /// A circle on a cylinder is a curve of the cylinder itself, over the lines between its
    /// arcs too.
    #[test]
    fn a_circle_on_a_cylinder_lies_on_it() {
        let (s, ring) = (cylinder(), circle([1.2, 1.5], 1.0));
        let made = one(&ring, &own(&s), &s);
        assert!(
            made.exact && made.net.order == [7, 1],
            "{:?}",
            made.net.order
        );
        assert!(worst(&ring, &made.net, &own(&s), &s) < 1e-11);
        let shape = Shape::new(&made.net).unwrap();
        for i in 0..=400 {
            let p = shape.point([f64::from(i) / 100.0, 0.5]);
            assert!((p[0].dhypot(p[1]) - 2.0).abs() < 1e-11, "{p:?}");
        }
    }

    /// Along u or along v the image is a line of the surface, of its own degree.
    #[test]
    fn along_one_direction_only_that_degree_counts() {
        let s = cylinder();
        let up = one(&line(&[[0.5, 0.], [0.5, 3.]]), &own(&s), &s);
        assert_eq!((up.net.order, up.net.count), ([2, 1], [2, 1]));
        let around = one(&line(&[[0., 1.], [4., 1.]]), &own(&s), &s);
        assert_eq!((around.net.order, around.net.count), ([3, 1], [9, 1]));
        assert!(up.exact && around.exact && around.deviation < 1e-13);
        let across = line(&[[0.3, 0.1], [3.9, 2.9]]);
        let made = one(&across, &own(&s), &s);
        assert!(made.exact && made.net.order == [4, 1]);
        let off = worst(&across, &made.net, &own(&s), &s);
        assert!(off < 1e-12, "{off}");
    }

    /// Too high a degree is fitted, and says how far it is off.
    #[test]
    fn a_high_degree_is_fitted_within_the_tolerance() {
        let s = waves();
        let slant = line(&[[0.1, 0.2], [1.9, 1.7]]);
        let made = one(&slant, &own(&s), &s);
        assert!(made.exact && made.net.order == [7, 1]);
        assert!(worst(&slant, &made.net, &own(&s), &s) < 1e-11);
        let ring = circle([1., 1.], 0.7);
        let made = one(&ring, &own(&s), &s);
        assert!(!made.exact && made.net.order == [4, 1]);
        let off = worst(&ring, &made.net, &own(&s), &s);
        assert!(off <= 1.1 * TOLERANCE && made.deviation <= TOLERANCE);
        assert!(made.deviation > 0.5 * off, "{off} {}", made.deviation);
    }

    /// A fit keeps the corner that a kink of the surface gives it.
    #[test]
    fn a_fit_has_a_corner_at_a_kink_of_the_surface() {
        let mut s = waves();
        // Degree 3 in v, two flat halves with a ridge between them in u.
        s.order[0] = 2;
        s.count[0] = 3;
        s.knots[0] = vec![0., 1., 2.];
        s.cvs = (0..15)
            .flat_map(|k| {
                let (i, j) = ((k / 5) as f64, (k % 5) as f64);
                [
                    i,
                    j + 0.2 * (j % 2.0),
                    if i == 1.0 { 2.0 } else { 0.0 },
                    1.0,
                ]
            })
            .collect();
        let six = Net {
            order: [4, 1],
            count: [4, 1],
            knots: [vec![0., 0., 0., 1., 1., 1.], Vec::new()],
            cvs: [[0.1, 0.2], [0.7, 1.9], [1.2, 0.1], [1.9, 1.5]]
                .iter()
                .flat_map(|p| [p[0], p[1], 0., 1.])
                .collect(),
        };
        let made = one(&six, &own(&s), &s);
        assert!(!made.exact);
        assert!(worst(&six, &made.net, &own(&s), &s) <= 1.1 * TOLERANCE);
        let mut k = made.net.knots[0].clone();
        k.dedup();
        let full = |t: &f64| made.net.knots[0].iter().filter(|x| *x == t).count() == 3;
        assert_eq!(k.iter().filter(|t| full(t)).count(), 3, "{k:?}");
        assert!(k.len() < 40, "{}", k.len());
    }

    /// The parts inside the rectangle, each its own curve; a touch is no part.
    #[test]
    fn what_is_outside_is_cut_off() {
        let (s, f) = (plane(), own(&plane()));
        let of = |n: &Net| curve(n, &f, &s, TOLERANCE, SMALL).unwrap();
        let ends = |n: &Net| {
            let p: Vec<P3> = points(n).collect();
            [p[0], p[p.len() - 1]]
        };
        let half = of(&line(&[[5., 1.], [15., 1.]]));
        assert_eq!(half.len(), 1);
        assert_eq!(ends(&half[0].net), [[5., 1., 0.], [10., 1., 0.]]);
        let zigzag = of(&line(&[[1., 1.], [1., 9.], [3., 9.], [3., 1.]]));
        assert_eq!(zigzag.len(), 2);
        for (is, want) in ends(&zigzag[1].net)
            .iter()
            .zip([[3., 5., 0.], [3., 1., 0.]])
        {
            assert!(mapped_fit::apart(*is, want) < 1e-14, "{is:?}");
        }
        assert!(of(&line(&[[11., 1.], [15., 1.]])).is_empty());
        assert!(of(&line(&[[8., 7.], [12., 3.]])).is_empty());
        // Along the side it stays whole.
        assert_eq!(of(&line(&[[0., 5.], [10., 5.]])).len(), 1);
    }

    /// A closed curve that starts inside gives one part there, not two.
    #[test]
    fn the_start_of_a_closed_curve_is_no_cut() {
        let (s, f) = (plane(), own(&plane()));
        // It starts at (1.5, 2.5) and goes out over x = 0.
        let made = curve(&circle([-0.5, 2.5], 2.0), &f, &s, TOLERANCE, SMALL).unwrap();
        assert_eq!(made.len(), 1);
        let shape = Shape::new(&made[0].net).unwrap();
        let [a, b] = domain(&made[0].net, 0);
        for i in 0..=200 {
            let p = shape.point([a + (b - a) * f64::from(i) / 200.0, 0.5]);
            let off = (p[0] + 0.5).dhypot(p[1] - 2.5) - 2.0;
            assert!(p[0] > -1e-9 && off.abs() < 1e-12, "{p:?} {off}");
        }
        assert!(shape.point([a, 0.5])[0].abs() < 1e-9);
    }

    #[test]
    fn a_rectangle_is_four_sides_along_x_and_y() {
        let r = |p: &[[f64; 2]]| rectangle(&line(p), SMALL);
        let good = [[1., 2.], [4., 2.], [4., 7.], [1., 7.], [1., 2.]];
        assert_eq!(r(&good), Some([[1., 4.], [2., 7.]]));
        let mut back = good;
        back.reverse();
        assert_eq!(r(&back), Some([[1., 4.], [2., 7.]]));
        let mut slanted = good;
        slanted[2] = [4.5, 7.];
        assert_eq!(r(&slanted), None);
        let mut open = good;
        open[4] = [1., 3.];
        assert_eq!(r(&open), None);
        assert_eq!(r(&good[..4]), None);
        assert_eq!(r(&[[1., 2.], [4., 2.], [1., 2.], [4., 2.], [1., 2.]]), None);
        let mut high = line(&good);
        high.cvs[2] = 1.0;
        assert_eq!(rectangle(&high, SMALL), None);
    }

    /// The rectangle has the size of the domain; one round all of the selection comes first.
    #[test]
    fn the_rectangle_that_holds_the_selection_is_chosen() {
        let domain = [[0., 2.], [0., 1.]];
        let at = |x: f64, y: f64| [[x, x + 2.0], [y, y + 1.0]];
        let all = [at(0., 0.), at(5., 0.), at(6., 0.), [[4., 9.], [-1., 3.]]];
        let choose = |s| choose(&all, s, domain, SMALL);
        assert_eq!(choose([[5.1, 6.9], [0.2, 0.8]]), Some(at(5., 0.)));
        assert_eq!(choose([[6.1, 6.9], [0.2, 0.8]]), Some(at(6., 0.)));
        // Partly outside: the last that it meets.
        assert_eq!(choose([[1., 3.], [0., 0.]]), Some(at(0., 0.)));
        assert_eq!(choose([[3., 4.], [0., 1.]]), None);
    }

    #[test]
    fn bad_numbers_are_refused() {
        let s = plane();
        let mut bad = line(&[[0., 0.], [1., 1.]]);
        bad.cvs[3] = 0.0;
        let made = curve(&bad, &own(&s), &s, TOLERANCE, SMALL);
        assert_eq!(made, Err(Refusal::Invalid));
        let mut s = cylinder();
        s.cvs.pop();
        let made = curve(
            &line(&[[0., 0.], [1., 1.]]),
            &own(&plane()),
            &s,
            TOLERANCE,
            SMALL,
        );
        assert_eq!(made, Err(Refusal::Invalid));
    }
}
