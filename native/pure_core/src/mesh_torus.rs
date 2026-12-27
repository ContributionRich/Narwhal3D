//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MeshTorus` (#1454): a closed mesh of quads whose every vertex lies on the torus. A
//! base circle, given in one of several ways, and a second circle that is carried around
//! it. `A` faces around and `V` faces along the second circle give `A * V` shared vertices
//! and `A * V` quads, wound so that their normals point outward.
use crate::detmath::DetMath;
use std::f64::consts::TAU;

type P3 = [f64; 3];

/// The largest mesh this generator builds, in vertices.
pub const MAX_VERTICES: u64 = 1_048_576;
/// The least number of faces in each direction.
pub const MIN_FACES: u32 = 3;
/// Below this fraction of the lengths involved a direction is not known.
const SMALL: f64 = 1e-12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    NotFinite,
    /// The base circle has no size, or its points do not make one.
    NoCircle,
    NoTube,
    /// The second circle reaches the axis.
    SelfIntersecting,
    /// `FixInnerDimension`: the outer radius is not larger than the inner one.
    OuterInside,
    TooFewFaces,
    TooLarge,
}

impl Refused {
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            Self::NotFinite => "the torus is not finite",
            Self::NoCircle => "that gives no base circle",
            Self::NoTube => "the second radius must be above zero",
            Self::SelfIntersecting => {
                "the second radius must be smaller than the first, or the torus intersects itself"
            }
            Self::OuterInside => "the outer radius must be larger than the inner radius",
            Self::TooFewFaces => "at least 3 faces are needed in each direction",
            Self::TooLarge => "the face counts make too large a mesh",
        }
    }
}

/// A circle about `center` in the plane of the unit axes `x` and `y`, `z` its normal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Circle {
    pub center: P3,
    pub x: P3,
    pub y: P3,
    pub z: P3,
    pub radius: f64,
}

/// Shared vertices, ring after ring along the base circle, and outward quads.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshTorus {
    pub vertices: Vec<P3>,
    pub faces: Vec<[u32; 4]>,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// `a` with length one; `None` when it is not longer than `least`.
fn unit(a: P3, least: f64) -> Option<P3> {
    let l = length(a);
    (l.is_finite() && l > least).then(|| a.map(|v| v / l))
}

/// The part of `a` square to the unit vector `n`.
fn square_to(a: P3, n: P3) -> P3 {
    let h = dot(a, n);
    [0, 1, 2].map(|i| a[i] - h * n[i])
}

impl Circle {
    /// About `center` in the plane of `x` and `y`.
    pub fn around(center: P3, [x, y, z]: [P3; 3], radius: f64) -> Result<Self, Refused> {
        if !center.iter().chain([&radius]).all(|v| v.is_finite()) {
            return Err(Refused::NotFinite);
        }
        if radius <= 0.0 {
            return Err(Refused::NoCircle);
        }
        Ok(Self {
            center,
            x,
            y,
            z,
            radius,
        })
    }

    /// About `center` through `p`, upright on the plane with the axes `x`, `y` and `z`.
    pub fn upright(center: P3, [x, _, z]: [P3; 3], p: P3) -> Result<Self, Refused> {
        let d = sub(p, center);
        let radius = length(d);
        let across = unit(square_to(d, z), SMALL * radius).unwrap_or(x);
        Self::around(center, [across, z, cross(across, z)], radius)
    }

    /// With the diameter from `a` to `b`, as flat on the plane with the normal `z` as that
    /// allows.
    pub fn on_diameter(a: P3, b: P3, z: P3) -> Result<Self, Refused> {
        let d = sub(b, a);
        let x = unit(d, 0.0).ok_or(Refused::NoCircle)?;
        let normal = unit(square_to(z, x), SMALL).ok_or(Refused::NoCircle)?;
        let center = [0, 1, 2].map(|i| a[i] + d[i] / 2.0);
        Self::around(center, [x, cross(normal, x), normal], length(d) / 2.0)
    }

    /// Through three points, starting at the first and going on to the second.
    pub fn through(a: P3, b: P3, c: P3) -> Result<Self, Refused> {
        let (u, v) = (sub(b, a), sub(c, a));
        let n = cross(u, v);
        let normal = unit(n, SMALL * length(u) * length(v)).ok_or(Refused::NoCircle)?;
        let (p, q) = (cross(v, n), cross(n, u));
        let (s, t, w) = (dot(u, u), dot(v, v), 2.0 * dot(n, n));
        let to = [0, 1, 2].map(|i| (s * p[i] + t * q[i]) / w);
        let center = [0, 1, 2].map(|i| a[i] + to[i]);
        let x = unit(to, 0.0).ok_or(Refused::NoCircle)?.map(|v| -v);
        Self::around(center, [x, cross(normal, x), normal], length(to))
    }

    /// The distance of `p` from the circle itself.
    #[must_use]
    pub fn distance(&self, p: P3) -> f64 {
        let d = sub(p, self.center);
        let h = dot(d, self.z);
        let r = self.from_axis(p) - self.radius;
        (r * r + h * h).sqrt()
    }

    /// The distance of `p` from the axis of the circle.
    #[must_use]
    pub fn from_axis(&self, p: P3) -> f64 {
        length(square_to(sub(p, self.center), self.z))
    }

    /// The point at `t` turns from `x` towards `y`, at `radius` and at `height` above.
    fn at(&self, t: f64, radius: f64, height: f64) -> P3 {
        let (s, c) = turns(t);
        [0, 1, 2]
            .map(|i| self.center[i] + radius * (c * self.x[i] + s * self.y[i]) + height * self.z[i])
    }

    /// The circle as `n` chords, for the display.
    #[must_use]
    pub fn drawn(&self, n: u32) -> Vec<P3> {
        (0..=n)
            .map(|k| self.at(f64::from(k % n) / f64::from(n), self.radius, 0.0))
            .collect()
    }
}

/// The sine and cosine of `t` turns, exact at the quarters.
fn turns(t: f64) -> (f64, f64) {
    let quarter = (t * 4.0).round();
    let a = (t - quarter / 4.0) * TAU;
    let (s, c) = (a.dsin(), a.dcos());
    match quarter as i64 % 4 {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

/// The base circle and second radius of a torus with the inner radius of `inner` and the
/// outer radius `outer` (`FixInnerDimension`).
pub fn from_inner(inner: Circle, outer: f64) -> Result<(Circle, f64), Refused> {
    if !outer.is_finite() {
        return Err(Refused::NotFinite);
    }
    if outer <= inner.radius {
        return Err(Refused::OuterInside);
    }
    let radius = (inner.radius + outer) / 2.0;
    Ok((Circle { radius, ..inner }, (outer - inner.radius) / 2.0))
}

/// The torus with the base circle `base` and the second radius `minor`: `around` faces
/// along the base circle, `vertical` along the second one.
pub fn mesh_torus(
    base: &Circle,
    minor: f64,
    around: u32,
    vertical: u32,
) -> Result<MeshTorus, Refused> {
    if !minor.is_finite() {
        return Err(Refused::NotFinite);
    }
    if minor <= 0.0 {
        return Err(Refused::NoTube);
    }
    if minor >= base.radius {
        return Err(Refused::SelfIntersecting);
    }
    if around.min(vertical) < MIN_FACES {
        return Err(Refused::TooFewFaces);
    }
    if u64::from(around) * u64::from(vertical) > MAX_VERTICES {
        return Err(Refused::TooLarge);
    }
    let mut out = MeshTorus {
        vertices: Vec::with_capacity((around * vertical) as usize),
        faces: Vec::with_capacity((around * vertical) as usize),
    };
    let share = |k: u32, n: u32| f64::from(k) / f64::from(n);
    for i in 0..around {
        for j in 0..vertical {
            let (s, c) = turns(share(j, vertical));
            let p = base.at(share(i, around), base.radius + minor * c, minor * s);
            out.vertices.push(p);
            let at = |i: u32, j: u32| (i % around) * vertical + j % vertical;
            out.faces
                .push([at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
        }
    }
    if !out.vertices.iter().flatten().all(|v| v.is_finite()) {
        return Err(Refused::NotFinite);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLAT: [P3; 3] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];

    fn near(a: P3, b: P3) {
        assert!(length(sub(a, b)) < 1e-12, "{a:?} {b:?}");
    }

    /// Closed, every edge once each way, no handle but one, no vertex unused, and the
    /// volume above zero: the quads look outward.
    fn check(m: &MeshTorus) {
        let mut edges = std::collections::BTreeMap::new();
        let mut volume = 0.0;
        for f in &m.faces {
            for k in 0..4 {
                *edges.entry((f[k], f[(k + 1) % 4])).or_insert(0) += 1;
            }
            let [a, b, c, d] = f.map(|i| m.vertices[i as usize]);
            volume += (dot(a, cross(b, c)) + dot(a, cross(c, d))) / 6.0;
        }
        assert!(edges
            .iter()
            .all(|((a, b), n)| *n == 1 && edges.contains_key(&(*b, *a))));
        let (v, e, f) = (m.vertices.len(), edges.len() / 2, m.faces.len());
        assert_eq!(v + f, e);
        assert!(m.faces.iter().flatten().max() == Some(&(v as u32 - 1)));
        assert!(volume > 0.0, "{volume}");
    }

    /// The acceptance torus: 32 vertices, 32 quads, each vertex 1 from the major circle.
    #[test]
    fn eight_by_four() {
        let base = Circle::around([0.; 3], FLAT, 5.0).unwrap();
        let m = mesh_torus(&base, 1.0, 8, 4).unwrap();
        assert_eq!((m.vertices.len(), m.faces.len()), (32, 32));
        check(&m);
        for p in &m.vertices {
            let rho = (p[0] * p[0] + p[1] * p[1]).sqrt();
            let d = ((rho - 5.0) * (rho - 5.0) + p[2] * p[2]).sqrt();
            assert!((d - 1.0).abs() < 1e-12 && (base.distance(*p) - 1.0).abs() < 1e-12);
        }
        // The quarters are exact.
        assert_eq!(
            m.vertices[..4],
            [[6., 0., 0.], [5., 0., 1.], [4., 0., 0.], [5., 0., -1.]]
        );
        assert_eq!(m.vertices[8], [0., 6., 0.]);
    }

    /// Uneven counts, a tilted circle through three points, away from the origin.
    #[test]
    fn a_tilted_torus_is_on_its_circle() {
        let (a, b, c) = ([3., 1., 2.], [4., 5., 1.], [0., 2., 6.]);
        let base = Circle::through(a, b, c).unwrap();
        for p in [a, b, c] {
            assert!(base.distance(p) < 1e-12);
        }
        near(base.at(0.0, base.radius, 0.0), a);
        // From the first point the second comes before the third.
        let turn = |p: P3| {
            let d = sub(p, base.center);
            (dot(d, base.y) < 0.0, -dot(d, base.x))
        };
        assert!(turn(b) < turn(c));
        near(cross(base.x, base.y), base.z);
        for (around, vertical) in [(3, 3), (7, 5), (10, 10)] {
            let m = mesh_torus(&base, 0.75, around, vertical).unwrap();
            assert_eq!(m.vertices.len(), (around * vertical) as usize);
            check(&m);
            assert!((m.vertices.iter()).all(|p| (base.distance(*p) - 0.75).abs() < 1e-12));
        }
    }

    #[test]
    fn circles_on_a_diameter_and_upright() {
        let c = Circle::on_diameter([1., 0., 0.], [5., 0., 0.], FLAT[2]).unwrap();
        assert_eq!((c.center, c.radius, c.z), ([3., 0., 0.], 2.0, [0., 0., 1.]));
        // A diameter that climbs tilts the circle no more than it has to.
        let c = Circle::on_diameter([0.; 3], [3., 0., 4.], FLAT[2]).unwrap();
        near(c.z, [-0.8, 0., 0.6]);
        assert!(c.distance([0.; 3]) < 1e-12 && c.distance([3., 0., 4.]) < 1e-12);
        let up = Circle::on_diameter([0.; 3], [0., 0., 4.], FLAT[2]);
        assert_eq!(up, Err(Refused::NoCircle));
        let c = Circle::upright([1., 1., 0.], FLAT, [1., 4., 0.]).unwrap();
        assert_eq!((c.radius, c.x, c.y), (3.0, [0., 1., 0.], [0., 0., 1.]));
        near(c.z, [1., 0., 0.]);
        let c = Circle::upright([0.; 3], FLAT, [0., 0., 2.]).unwrap();
        assert_eq!((c.radius, c.x), (2.0, [1., 0., 0.]));
        assert!(c.distance([0., 0., 2.]) < 1e-12);
        let d = Circle::around([0.; 3], FLAT, 2.0).unwrap().drawn(8);
        assert_eq!(
            (d.len(), d[0], d[2], d[8]),
            (9, [2., 0., 0.], [0., 2., 0.], d[0])
        );
    }

    #[test]
    fn inner_and_outer_radius() {
        let inner = Circle::around([0.; 3], FLAT, 4.0).unwrap();
        let (base, minor) = from_inner(inner, 6.0).unwrap();
        assert_eq!((base.radius, minor), (5.0, 1.0));
        assert_eq!(from_inner(inner, 4.0), Err(Refused::OuterInside));
        assert_eq!(from_inner(inner, f64::NAN), Err(Refused::NotFinite));
    }

    #[test]
    fn refusals() {
        let base = Circle::around([0.; 3], FLAT, 5.0).unwrap();
        let of = |r: f64, a: u32, v: u32| mesh_torus(&base, r, a, v).unwrap_err();
        assert_eq!(of(5.0, 8, 4), Refused::SelfIntersecting);
        assert_eq!(of(0.0, 8, 4), Refused::NoTube);
        assert_eq!(of(f64::NAN, 8, 4), Refused::NotFinite);
        assert_eq!(of(1.0, 2, 4), Refused::TooFewFaces);
        assert_eq!(of(1.0, 8, 2), Refused::TooFewFaces);
        assert_eq!(of(1.0, u32::MAX, 3), Refused::TooLarge);
        assert_eq!(Circle::around([0.; 3], FLAT, 0.0), Err(Refused::NoCircle));
        assert_eq!(
            Circle::around([0.; 3], FLAT, f64::INFINITY),
            Err(Refused::NotFinite)
        );
        let line = Circle::through([0.; 3], [1., 1., 1.], [3., 3., 3.]);
        assert_eq!(line, Err(Refused::NoCircle));
        // On a line but for the rounding of one coordinate.
        let line = Circle::through([0.; 3], [1., 1., 1.], [3., 3., 3.000_000_000_000_001]);
        assert_eq!(line, Err(Refused::NoCircle));
        assert!(Refused::SelfIntersecting
            .reason()
            .contains("intersects itself"));
    }
}
