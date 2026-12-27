//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MeshPolyline` (#1455): a closed polyline as a mesh of triangles on its own vertices.
//!
//! The polyline is seen along its area normal (Newell), for a planar one the normal of its
//! plane, and cut ear by ear there. `n` vertices give `n - 2` triangles, all wound as the
//! polyline runs. No vertex is added or left out, also not one in the middle of a straight
//! side, and no triangle is flat. A projection that crosses or touches itself is refused.

type P2 = [f64; 2];
type P3 = [f64; 3];

/// The largest polyline taken, in vertices (the work grows with the square of it).
pub const MAX_VERTICES: usize = 10_000;
/// Below this sine two directions count as one, and below this fraction of the size of the
/// polyline two places do.
const SMALL: f64 = 1e-12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    NotFinite,
    TooFew,
    TooMany,
    /// Two consecutive vertices in one place.
    Repeated,
    /// All vertices on a line, or an area that cancels out.
    NoArea,
    /// Seen along its normal the polyline crosses or touches itself.
    Crossing,
}

impl Refused {
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            Self::NotFinite => "is not finite",
            Self::TooFew => "has fewer than three corners",
            Self::TooMany => "has more than 10000 corners",
            Self::Repeated => "has two corners in one place",
            Self::NoArea => "encloses no area",
            Self::Crossing => "crosses or touches itself",
        }
    }
}

/// The plane a polyline is seen in: an origin, two axes and the normal.
#[derive(Clone, Copy, Debug)]
struct View {
    origin: P3,
    x: P3,
    y: P3,
    normal: P3,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Meshed {
    pub triangles: Vec<[u32; 3]>,
    /// The largest distance of a vertex from the plane through the middle of the polyline.
    pub off_plane: f64,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(a: P3) -> P3 {
    let l = dot(a, a).sqrt();
    a.map(|v| v / l)
}

fn minus(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}

fn cross(a: P2, b: P2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn along(a: P2, b: P2) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn length(a: P2) -> f64 {
    along(a, a).sqrt()
}

/// The sine of the turn from `a` to `b` and on to `c`: above zero to the left.
fn turn(a: P2, b: P2, c: P2) -> f64 {
    let (u, v) = (minus(b, a), minus(c, b));
    let s = cross(u, v) / (length(u) * length(v));
    if s.abs() <= SMALL {
        0.0
    } else {
        s
    }
}

impl View {
    /// The largest side of the box around the vertices, and the view along the area normal.
    fn of(p: &[P3]) -> Result<(f64, Self), Refused> {
        if p.len() < 3 {
            return Err(Refused::TooFew);
        }
        if p.len() > MAX_VERTICES {
            return Err(Refused::TooMany);
        }
        if !p.iter().flatten().all(|v| v.is_finite()) {
            return Err(Refused::NotFinite);
        }
        let n = p.len() as f64;
        let origin = [0, 1, 2].map(|i| p.iter().map(|q| q[i] / n).sum());
        let size = (0..3)
            .map(|i| {
                let v = || p.iter().map(|q| q[i]);
                v().fold(f64::NEG_INFINITY, f64::max) - v().fold(f64::INFINITY, f64::min)
            })
            .fold(0.0, f64::max);
        let mut area = [0.0; 3];
        for (a, b) in sides(p) {
            let c = cross3(sub(a, origin), sub(b, origin));
            (0..3).for_each(|i| area[i] += c[i]);
        }
        let twice = dot(area, area).sqrt();
        if !twice.is_finite() {
            return Err(Refused::NotFinite);
        }
        if twice <= SMALL * size * size {
            return Err(Refused::NoArea);
        }
        let normal = unit(area);
        // The axis least along the normal gives the steadiest frame.
        let k = (0..3).fold(0, |k, i| {
            if normal[i].abs() < normal[k].abs() {
                i
            } else {
                k
            }
        });
        let mut axis = [0.0; 3];
        axis[k] = 1.0;
        let y = unit(cross3(normal, axis));
        let view = Self {
            origin,
            x: cross3(y, normal),
            y,
            normal,
        };
        Ok((size, view))
    }

    fn flat(&self, p: P3) -> P2 {
        let d = sub(p, self.origin);
        [dot(d, self.x), dot(d, self.y)]
    }

    fn height(&self, p: P3) -> f64 {
        dot(sub(p, self.origin), self.normal).abs()
    }
}

fn sides<T: Copy>(p: &[T]) -> impl Iterator<Item = (T, T)> + '_ {
    p.iter().copied().zip(p.iter().copied().cycle().skip(1))
}

/// The distance of `p` from the segment `a`-`b`.
fn from_side(p: P2, (a, b): (P2, P2)) -> f64 {
    let d = minus(b, a);
    let t = (along(minus(p, a), d) / along(d, d)).clamp(0.0, 1.0);
    length(minus(p, [a[0] + t * d[0], a[1] + t * d[1]]))
}

/// Do two sides cross, or come nearer than `near`?
fn meet(s: (P2, P2), t: (P2, P2), near: f64) -> bool {
    // The ends of `t` on either side of the line through `s`. Ends on that line are left to
    // the distances: two sides of one straight line do not cross because of rounding.
    let parts = |(a, b): (P2, P2), t: (P2, P2)| {
        let d = minus(b, a);
        let off = |p: P2| cross(d, minus(p, a)) / length(d);
        let (u, v) = (off(t.0), off(t.1));
        u.min(v) < -near && u.max(v) > near
    };
    (parts(s, t) && parts(t, s))
        || from_side(s.0, t).min(from_side(s.1, t)) <= near
        || from_side(t.0, s).min(from_side(t.1, s)) <= near
}

/// No side meets another one than its neighbours. A side straight back over its neighbour
/// touches the next one.
fn check_simple(q: &[P2], size: f64) -> Result<(), Refused> {
    let near = SMALL * size;
    let n = q.len();
    let sides: Vec<_> = sides(q).collect();
    if sides.iter().any(|(a, b)| length(minus(*b, *a)) <= near) {
        return Err(Refused::Repeated);
    }
    for i in 0..n {
        let last = if i == 0 { n - 1 } else { n };
        if (i + 2..last).any(|j| meet(sides[i], sides[j], near)) {
            return Err(Refused::Crossing);
        }
    }
    Ok(())
}

/// How good an ear the vertex at `k` of `ring` is: the least sine of its corners, or `None`
/// when it is no ear. Another vertex inside it or on its border forbids it.
fn ear(q: &[P2], ring: &[u32], k: usize) -> Option<f64> {
    let n = ring.len();
    let ids = [ring[(k + n - 1) % n], ring[k], ring[(k + 1) % n]];
    let [a, b, c] = ids.map(|i| q[i as usize]);
    let least = turn(a, b, c).min(turn(b, c, a)).min(turn(c, a, b));
    if least <= 0.0 {
        return None;
    }
    let left = |a: P2, b: P2, p: P2| p == a || p == b || turn(a, b, p) >= 0.0;
    let free = ring.iter().all(|&i| {
        let p = q[i as usize];
        ids.contains(&i) || !(left(a, b, p) && left(b, c, p) && left(c, a, p))
    });
    free.then_some(least)
}

/// The triangles of the closed polyline through `p` (its first vertex is not repeated).
pub fn mesh_polyline(p: &[P3]) -> Result<Meshed, Refused> {
    let (size, view) = View::of(p)?;
    // Repeated places are told by the polyline itself, not by its projection.
    let apart = |(a, b): (P3, P3)| dot(sub(b, a), sub(b, a)).sqrt() > SMALL * size;
    if !sides(p).all(apart) {
        return Err(Refused::Repeated);
    }
    let q: Vec<P2> = p.iter().map(|p| view.flat(*p)).collect();
    check_simple(&q, size).map_err(|_| Refused::Crossing)?;
    let mut ring: Vec<u32> = (0..p.len() as u32).collect();
    let mut ears: Vec<Option<f64>> = (0..ring.len()).map(|k| ear(&q, &ring, k)).collect();
    let mut triangles = Vec::with_capacity(p.len() - 2);
    while ring.len() > 2 {
        // The best shaped ear; a simple polyline always has one.
        let best = (0..ring.len())
            .filter_map(|k| Some((k, ears[k]?)))
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
        let Some((k, _)) = best else {
            return Err(Refused::Crossing);
        };
        let n = ring.len();
        triangles.push([ring[(k + n - 1) % n], ring[k], ring[(k + 1) % n]]);
        ring.remove(k);
        ears.remove(k);
        // Only the two neighbours can have changed: what lies in the way of another ear goes
        // last when that ear is a neighbour itself.
        let n = ring.len();
        for k in [(k + n - 1) % n, k % n] {
            ears[k] = ear(&q, &ring, k);
        }
    }
    let off_plane = p.iter().map(|p| view.height(*p)).fold(0.0, f64::max);
    Ok(Meshed {
        triangles,
        off_plane,
    })
}

/// Does `outer` go around `inner` in its own plane, `tolerance` away from it at most?
#[must_use]
pub fn surrounds(outer: &[P3], inner: &[P3], tolerance: f64) -> bool {
    let Ok((_, view)) = View::of(outer) else {
        return false;
    };
    let q: Vec<P2> = outer.iter().map(|p| view.flat(*p)).collect();
    inner.iter().all(|p| {
        let at = view.flat(*p);
        let crossings = sides(&q)
            .filter(|(a, b)| {
                (a[1] > at[1]) != (b[1] > at[1])
                    && a[0] + (at[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) > at[0]
            })
            .count();
        view.height(*p) <= tolerance && crossings % 2 == 1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_plane(p: &[P2]) -> Vec<P3> {
        p.iter().map(|p| [p[0], p[1], 0.0]).collect()
    }

    /// Tilted and moved, so that nothing lies along an axis.
    fn tilted(p: &[P2]) -> Vec<P3> {
        let (x, y) = (
            [2.0 / 3.0, 2.0 / 3.0, 1.0 / 3.0],
            [-2.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0],
        );
        let at = |p: &P2| [0, 1, 2].map(|i| 7.0 + p[0] * x[i] + p[1] * y[i]);
        p.iter().map(at).collect()
    }

    fn shoelace(p: &[P2]) -> f64 {
        sides(p).map(|(a, b)| cross(a, b)).sum::<f64>() / 2.0
    }

    /// The triangles are a mesh of the polygon: its sides are the only edges used once, each
    /// as the polyline runs, every other edge is used once each way, none is flat or turned,
    /// and the area is that of the polygon, so nothing lies outside.
    fn check(p: &[P2], triangles: &[[u32; 3]]) {
        let n = p.len();
        assert_eq!(triangles.len(), n - 2);
        let mut edges = std::collections::BTreeMap::new();
        let mut area = 0.0;
        for t in triangles {
            let [a, b, c] = t.map(|i| p[i as usize]);
            let twice = cross(minus(b, a), minus(c, a));
            assert!(twice > 1e-9, "{t:?} {twice}");
            area += twice / 2.0;
            for k in 0..3 {
                *edges.entry((t[k], t[(k + 1) % 3])).or_insert(0) += 1;
            }
        }
        assert!(edges.values().all(|c| *c == 1), "{edges:?}");
        let border: Vec<_> = (edges.keys())
            .filter(|(a, b)| !edges.contains_key(&(*b, *a)))
            .copied()
            .collect();
        let sides: Vec<_> = (0..n as u32).map(|i| (i, (i + 1) % n as u32)).collect();
        assert_eq!(border, sides);
        assert!((area - shoelace(p)).abs() < 1e-9 * area, "{area}");
    }

    fn meshed(p: &[P2]) -> Vec<[u32; 3]> {
        let m = mesh_polyline(&tilted(p)).unwrap();
        assert!(m.off_plane < 1e-12);
        check(p, &m.triangles);
        check(p, &mesh_polyline(&in_plane(p)).unwrap().triangles);
        m.triangles
    }

    /// A wavy star: many reflex corners.
    fn star(n: usize) -> Vec<P2> {
        (0..n)
            .map(|k| {
                // Points on the circle without a sine: the rational half-angle form.
                let t = -1.0 + 2.0 * (k as f64 + 0.5) / n as f64;
                let u = t / (1.0 - t * t);
                let r = [5.0, 2.0, 4.0, 1.5][k % 4] / (1.0 + u * u);
                [r * (1.0 - u * u), r * 2.0 * u]
            })
            .collect()
    }

    #[test]
    fn a_square_and_an_l_shape() {
        let square = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
        assert_eq!(meshed(&square).len(), 2);
        let l = [[0., 0.], [4., 0.], [4., 1.], [1., 1.], [1., 3.], [0., 3.]];
        assert_eq!(meshed(&l).len(), 4);
        assert_eq!(shoelace(&l), 6.0);
        // The other way round the mesh looks the other way.
        let mut back = in_plane(&square);
        back.reverse();
        let t = mesh_polyline(&back).unwrap().triangles[0];
        let [a, b, c] = t.map(|i| back[i as usize]);
        assert!(cross3(sub(b, a), sub(c, a))[2] < 0.0);
    }

    /// Vertices in the middle of straight sides stay, and no triangle is flat.
    #[test]
    fn straight_sides_keep_their_vertices() {
        meshed(&[[0., 0.], [1., 0.], [2., 0.], [4., 0.], [0., 3.]]);
        meshed(&[
            [0., 0.],
            [1., 0.],
            [3., 0.],
            [3., 1.],
            [3., 3.],
            [2., 3.],
            [0., 3.],
            [0., 2.],
        ]);
        // A comb: the ends of its teeth lie on lines through other vertices.
        meshed(&[
            [0., 0.],
            [5., 0.],
            [5., 3.],
            [4., 3.],
            [4., 1.],
            [3., 1.],
            [3., 3.],
            [2., 3.],
            [2., 1.],
            [1., 1.],
            [1., 3.],
            [0., 3.],
        ]);
    }

    #[test]
    fn many_reflex_corners() {
        for n in [8, 40, 200] {
            meshed(&star(n));
        }
    }

    /// Each triangle is the best shaped ear of what is left at that moment, also where an ear
    /// becomes free only after others are cut.
    #[test]
    fn the_best_ear_of_all_each_time() {
        // A tooth from the left reaches far into the corner on the right.
        let tooth: &[P2] = &[
            [0., 0.],
            [10., -6.],
            [10., 6.],
            [0., 1.],
            [0.5, 0.7],
            [9., 0.4],
            [0.6, 0.3],
        ];
        for p in [&star(12)[..], &star(40), tooth] {
            let mut ring: Vec<u32> = (0..p.len() as u32).collect();
            for t in meshed(p) {
                let k = ring.iter().position(|i| *i == t[1]).unwrap();
                let all: Vec<f64> = (0..ring.len()).filter_map(|k| ear(p, &ring, k)).collect();
                let best = all.iter().fold(0.0, |m: f64, v| m.max(*v));
                assert!(ear(p, &ring, k).unwrap() > best - 1e-9, "{t:?}");
                ring.remove(k);
            }
        }
    }

    /// The best shaped ear goes first: a regular strip has no slivers.
    #[test]
    fn triangles_are_well_shaped() {
        let mut p: Vec<P2> = (0..=10).map(|k| [f64::from(k), 0.]).collect();
        p.extend((0..=10).rev().map(|k| [f64::from(k), 1.]));
        for t in meshed(&p) {
            let [a, b, c] = t.map(|i| p[i as usize]);
            let least = turn(a, b, c).min(turn(b, c, a)).min(turn(c, a, b));
            assert!(least > 0.4, "{t:?} {least}");
        }
    }

    #[test]
    fn a_polyline_that_is_not_planar() {
        let p = [[0., 0., 0.], [4., 0., 1.], [4., 4., 0.], [0., 4., 1.]];
        let m = mesh_polyline(&p).unwrap();
        assert_eq!(m.triangles.len(), 2);
        assert!((m.off_plane - 0.5).abs() < 1e-12);
    }

    #[test]
    fn refusals() {
        let of = |p: &[P2]| mesh_polyline(&in_plane(p)).unwrap_err();
        assert_eq!(of(&[[0., 0.], [1., 0.]]), Refused::TooFew);
        assert_eq!(
            of(&[[0., 0.], [1., 0.], [f64::NAN, 1.]]),
            Refused::NotFinite
        );
        assert_eq!(of(&[[0., 0.], [1., 0.], [2., 0.]]), Refused::NoArea);
        assert_eq!(
            of(&[[0., 0.], [2., 0.], [2., 0.], [0., 2.]]),
            Refused::Repeated
        );
        // Two sides that cross; a corner on another side; back over the side before.
        assert_eq!(
            of(&[[0., 0.], [4., 4.], [4., 0.], [0., 3.]]),
            Refused::Crossing
        );
        // A band once around and over its own start: cut ear by ear it would overlap itself.
        let band = [
            [-5., -0.5],
            [10.5, -0.5],
            [10.5, 10.5],
            [-0.5, 10.5],
            [-0.5, -5.],
            [0.5, -5.],
            [0.5, 9.5],
            [9.5, 9.5],
            [9.5, 0.5],
            [-5., 0.5],
        ];
        assert_eq!(of(&band), Refused::Crossing);
        let touching = [[0., 0.], [4., 0.], [4., 4.], [2., 0.], [0., 4.]];
        assert_eq!(of(&touching), Refused::Crossing);
        // A tip that touches a side from outside, so that it can be cut off as an ear.
        let hook = [
            [0., 0.],
            [6., 0.],
            [6., 1.],
            [1., 1.],
            [1., 4.],
            [3., 1.],
            [5., 5.],
            [0., 5.],
        ];
        assert_eq!(of(&hook), Refused::Crossing);
        // Back over the side before, inside the outline.
        let slit = [
            [0., 0.],
            [0., 4.],
            [0., 2.],
            [2., 2.],
            [2., 6.],
            [-5., 6.],
            [-5., 0.],
        ];
        assert_eq!(of(&slit), Refused::Crossing);
        let spike = [[0., 0.], [4., 0.], [4., 4.], [4., 2.], [0., 2.]];
        assert_eq!(of(&spike), Refused::Crossing);
        let last = [[4., 0.], [4., 4.], [0., 4.], [0., 0.], [6., 0.]];
        assert_eq!(of(&last), Refused::Crossing);
        assert_eq!(
            mesh_polyline(&vec![[0.; 3]; MAX_VERTICES + 1]),
            Err(Refused::TooMany)
        );
        assert_eq!(Refused::Crossing.reason(), "crosses or touches itself");
    }

    #[test]
    fn one_inside_the_other() {
        let square =
            |lo: f64, hi: f64, z: f64| [[lo, lo, z], [hi, lo, z], [hi, hi, z], [lo, hi, z]];
        let outer = square(0., 10., 0.);
        assert!(surrounds(&outer, &square(2., 4., 0.), 1e-3));
        assert!(!surrounds(&square(2., 4., 0.), &outer, 1e-3));
        assert!(!surrounds(&outer, &square(8., 12., 0.), 1e-3));
        assert!(!surrounds(&outer, &square(2., 4., 1.), 1e-3));
        assert!(!surrounds(&outer, &square(12., 14., 0.), 1e-3));
    }
}
