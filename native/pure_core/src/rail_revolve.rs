// SPDX-License-Identifier: GPL-3.0-or-later
//! A profile revolved about an axis while its end follows a rail curve (`RailRevolve`, #1376).
//!
//! With `e` the arm from the axis to the end of the profile, and `f` the arm at right angles
//! to it, every profile point has an arm `a * e + b * f`. Turning and scaling the section so
//! that `e` becomes the arm `r` of a rail point gives `a * r + b * (axis x r)`: linear in the
//! profile and linear in the rail. So the result is the product of the two NURBS curves,
//! exactly, for every rail; a circle about the axis gives a plain revolve.
//!
//! OURS: along the axis the section moves with the rail, or with `scale_height` is stretched
//! from the start of the axis, so that its end stays on the rail either way.
//!
//! Knots are openNURBS's (`order + count - 2` values), control points homogeneous
//! `(x*w, y*w, z*w, w)`.

use crate::curvex::Curve as Clamping;
use crate::nearest::{search, Nurbs};

type P3 = [f64; 3];

/// Lengths this small, times the size of the coordinates when that is above 1, are zero.
const SAME: f64 = 1e-12;

#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    pub order: usize,
    pub knots: Vec<f64>,
    pub cvs: Vec<f64>,
    pub rational: bool,
}

/// Direction 0 is the profile and 1 the rail; control point `(i, j)` starts at
/// `(i * count[1] + j) * 4`.
#[derive(Clone, Debug, PartialEq)]
pub struct Surface {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    pub cvs: Vec<f64>,
    pub rational: bool,
}

/// Why there is no surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    /// Data openNURBS would not accept.
    Invalid,
    /// The two axis points are one.
    NoAxis,
    /// The nearest end of the profile is this far from the rail.
    Apart(f64),
    /// That end is on the axis.
    EndOnAxis,
    /// The rail touches the axis, or comes this near to it.
    RailOnAxis(f64),
    /// The end is at the height of the axis start, so its height cannot be stretched.
    NoHeight,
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

impl Curve {
    /// Clamped at both ends, with weights.
    fn clamped(&self) -> Option<Self> {
        let n = self.cvs.len() / 4;
        let k = &self.knots;
        if self.order < 2
            || n < self.order
            || self.cvs.len() != n * 4
            || k.len() != n + self.order - 2
            || k.windows(2).any(|w| w[0] > w[1])
            || k[self.order - 2] >= k[n - 1]
        {
            return None;
        }
        let mut cvs = self.cvs.clone();
        for h in cvs.chunks_exact_mut(4) {
            if !self.rational {
                h[3] = 1.0;
            }
            if !h.iter().all(|x| x.is_finite()) {
                return None;
            }
        }
        let mut c = Clamping {
            order: self.order,
            cv_count: n,
            rational: true,
            cvs,
            knots: k.clone(),
        };
        c.clamp_ends();
        Some(Self {
            order: self.order,
            knots: c.knots,
            cvs: c.cvs,
            rational: self.rational,
        })
    }

    fn nurbs(&self) -> Option<Nurbs<'_>> {
        Nurbs::new(self.order, &self.knots, &self.cvs, true)
    }

    fn points(&self) -> impl Iterator<Item = (P3, f64)> + '_ {
        let point = |h: &[f64]| ([h[0] / h[3], h[1] / h[3], h[2] / h[3]], h[3]);
        self.cvs.chunks_exact(4).map(point)
    }
}

/// The surface that `profile` sweeps about the axis from `axis[0]` to `axis[1]` while its end
/// follows `rail`; the end is the one on the rail within `tolerance`.
pub fn revolve(
    profile: &Curve,
    rail: &Curve,
    axis: [P3; 2],
    scale_height: bool,
    tolerance: f64,
) -> Result<Surface, Refused> {
    let profile = profile.clamped().ok_or(Refused::Invalid)?;
    let rail = rail.clamped().ok_or(Refused::Invalid)?;
    let (p, r) = (
        profile.nurbs().ok_or(Refused::Invalid)?,
        rail.nurbs().ok_or(Refused::Invalid)?,
    );
    let size = (profile.points().chain(rail.points()))
        .flat_map(|(p, _)| p)
        .fold(1.0f64, |m, x| m.max(x.abs()));
    let least = SAME * size;

    let along = sub(axis[1], axis[0]);
    let length = dot(along, along).sqrt();
    if !(length.is_finite() && length > least) {
        return Err(Refused::NoAxis);
    }
    let up = along.map(|x| x / length);
    // The arm from the axis, and the height above the axis start.
    let split = |q: P3| {
        let d = sub(q, axis[0]);
        let h = dot(d, up);
        ([0, 1, 2].map(|k| d[k] - h * up[k]), h)
    };

    let near = |c: &Nurbs, q: P3| {
        let (t0, t1) = c.domain();
        let gap = sub(c.point(t0), c.point(t1));
        search(c, q, dot(gap, gap).sqrt() <= least)
    };
    let (t0, t1) = p.domain();
    let [start, end] = [t0, t1].map(|t| {
        let q = p.point(t);
        (q, near(&r, q))
    });
    let (end, on) = if start.1.distance < end.1.distance {
        start
    } else {
        end
    };
    // A distance that is no number is refused too.
    if on.distance.is_nan() || on.distance > tolerance {
        return Err(Refused::Apart(on.distance));
    }
    let (e, height) = split(end);
    let square = dot(e, e);
    if square.sqrt() <= tolerance.max(least) {
        return Err(Refused::EndOnAxis);
    }
    // The rail seen along the axis: its nearest point to the axis.
    let mut flat = rail.clone();
    for h in flat.cvs.chunks_exact_mut(4) {
        let q = split([h[0] / h[3], h[1] / h[3], h[2] / h[3]]).0;
        (0..3).for_each(|k| h[k] = q[k] * h[3]);
    }
    let away = near(&flat.nurbs().ok_or(Refused::Invalid)?, [0.0; 3]).distance;
    if away.is_nan() || away <= tolerance.max(least) {
        return Err(Refused::RailOnAxis(away));
    }
    if scale_height && height.abs() <= tolerance.max(least) {
        return Err(Refused::NoHeight);
    }

    let f = cross(up, e);
    let mut cvs = Vec::new();
    for (q, w) in profile.points() {
        let (arm, h) = split(q);
        let (a, b) = (dot(arm, e) / square, dot(arm, f) / square);
        for (q, v) in rail.points() {
            let (r, to) = split(q);
            let side = cross(up, r);
            let h = if scale_height {
                h * to / height
            } else {
                h + to - height
            };
            let w = w * v;
            cvs.extend([0, 1, 2].map(|k| (axis[0][k] + a * r[k] + b * side[k] + h * up[k]) * w));
            cvs.push(w);
        }
    }
    Ok(Surface {
        order: [profile.order, rail.order],
        count: [profile.cvs.len() / 4, rail.cvs.len() / 4],
        knots: [profile.knots, rail.knots],
        cvs,
        rational: profile.rational || rail.rational,
    })
}

// ---------------------------------------------------------------------------
// Dome over a round rim: close an open end of a surface of revolution with a
// dome, G0, G1 or G2 to it. The profile is a Bezier from the rim to the axis
// that leaves the rim along the surface (G1: tangent; G2: tangent and the
// same curvature, degree 5) and reaches the axis level, so the top is
// smooth. It is revolved with the rational circle (9 CVs round, starting at
// the rim's own seam), so the dome meets the rim exactly. Height (x the
// round height) and Fullness shape the profile. A rim that is not round
// (an ellipse, a rounded rectangle) needs the rim's own curve as the profile
// basis and is not part of this section.
// ---------------------------------------------------------------------------

/// Continuity held at the rim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DomeCont {
    /// A cap along the sphere through the rim; the surface is not looked at.
    G0,
    /// The profile leaves the rim along the surface's tangent.
    G1,
    /// Tangent and profile-plane curvature both match the surface at the rim.
    G2,
}

/// A round rim: its radius, the surface's leaving direction in the profile
/// plane (radial, axial), and the surface's curvature in that plane at the
/// rim (signed so positive bends toward (-u_axial, u_radial)).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DomeRim {
    pub radius: f64,
    pub tangent: [f64; 2],
    pub kappa: f64,
}

fn dome_unit2(v: [f64; 2]) -> Option<[f64; 2]> {
    let l = (v[0] * v[0] + v[1] * v[1]).sqrt();
    (l.is_finite() && l > 0.0).then_some([v[0] / l, v[1] / l])
}

/// Height of the round dome on a rim of radius `r` that the surface runs into
/// along unit `u = (radial, axial)`: the sphere tangent to it there, centred
/// on the axis (a vertical wall: a hemisphere, r; leaning in, lower).
pub fn dome_round_height(r: f64, u: [f64; 2]) -> Option<f64> {
    if !r.is_finite() || r <= 0.0 || u.iter().any(|x| !x.is_finite()) || u[1] <= 0.0 {
        return None;
    }
    Some(r * (1.0 + u[0]) / u[1])
}

fn dome_arc_k(u: [f64; 2]) -> f64 {
    let th = (-u[0])
        .clamp(-1.0, 1.0)
        .acos()
        .clamp(0.05, std::f64::consts::PI - 0.05);
    (4.0 / 3.0) * (th / 4.0).tan() / (th / 2.0).tan()
}

fn dome_sphere_dir(r: f64, h: f64) -> [f64; 2] {
    let big_r = (r * r + h * h) / (2.0 * h);
    [(h - big_r) / big_r, r / big_r]
}

fn dome_elevate(c: &[[f64; 2]; 4]) -> Vec<[f64; 2]> {
    let mix =
        |a: [f64; 2], b: [f64; 2], f: f64| [a[0] + f * (b[0] - a[0]), a[1] + f * (b[1] - a[1])];
    let q = [
        c[0],
        mix(c[0], c[1], 3.0 / 4.0),
        mix(c[1], c[2], 0.5),
        mix(c[2], c[3], 3.0 / 4.0),
        c[3],
    ];
    vec![
        q[0],
        mix(q[0], q[1], 4.0 / 5.0),
        mix(q[1], q[2], 0.5),
        mix(q[2], q[3], 3.0 / 5.0),
        mix(q[3], q[4], 4.0 / 5.0),
        q[4],
    ]
}

/// The dome's profile: Bezier rows as (radius, height above the rim).
/// `height` 1 is the round dome ([`dome_round_height`]); less is flatter.
/// G0 does not look at the surface at all: a cap along the sphere through
/// the rim and the top, height 1 a hemisphere. `None` for a bad rim, a
/// non-positive/non-finite fullness, or a leaving direction that never
/// reaches the top's height (axial component <= 0 when G1/G2).
pub fn dome_profile(
    rim: &DomeRim,
    cont: DomeCont,
    height: f64,
    fullness: f64,
) -> Option<Vec<[f64; 2]>> {
    let r = rim.radius;
    if !r.is_finite()
        || r <= 0.0
        || !rim.kappa.is_finite()
        || !height.is_finite()
        || !fullness.is_finite()
        || fullness <= 0.0
    {
        return None;
    }
    let u = dome_unit2(rim.tangent)?;
    let factor = height.max(0.02);
    let (hgt, u) = match cont {
        DomeCont::G0 => {
            let h = factor * r;
            (h, dome_sphere_dir(r, h))
        }
        _ => (factor * dome_round_height(r, u)?, u),
    };
    let p0 = [r, 0.0];
    let top = [0.0, hgt];
    let reach = hgt / u[1];
    let x = [p0[0] + reach * u[0], reach * u[1]];
    let l0 = ((x[0] - p0[0]).powi(2) + (x[1] - p0[1]).powi(2)).sqrt();
    let xr = (p0[0] + reach * u[0]).max(0.25 * r);
    let k = dome_arc_k(u) * fullness;
    let cubic = [
        p0,
        [p0[0] + k * l0 * u[0], p0[1] + k * l0 * u[1]],
        [top[0] + k * xr, top[1]],
        top,
    ];
    let mut cv = match cont {
        DomeCont::G2 => {
            // The round arc as degree 5 (its top keeps the arc's own
            // curvature, so the dome stays round there), with only the rim
            // end made G2: the third CV on the rim's tangent, offset by the
            // surface's curvature.
            let mut rows = dome_elevate(&cubic);
            let al = (rows[1][0] - rows[0][0]).hypot(rows[1][1] - rows[0][1]);
            let n2 = [-u[1], u[0]];
            let h2 = rim.kappa * 5.0 * al * al / 4.0;
            rows[2] = [
                rows[0][0] + 2.0 * al * u[0] + h2 * n2[0],
                rows[0][1] + 2.0 * al * u[1] + h2 * n2[1],
            ];
            rows
        }
        _ => cubic.to_vec(),
    };
    for row in &mut cv {
        row[0] = row[0].max(0.0);
    }
    Some(cv)
}

/// The profile turned round the rim's axis, as one rational surface:
/// direction 0 is the profile (rim to top), direction 1 the rational circle
/// (9 CVs from the seam at `radial`). `axis` and `radial` are orthonormalised
/// against each other; `None` when either is zero or they are parallel.
pub fn dome_surface(
    center: P3,
    axis: P3,
    radial: P3,
    rim: &DomeRim,
    cont: DomeCont,
    height: f64,
    fullness: f64,
) -> Option<Surface> {
    let finite = |v: P3| v.iter().all(|x| x.is_finite());
    if !finite(center) || !finite(axis) || !finite(radial) {
        return None;
    }
    let la = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
    if !(la.is_finite() && la > 0.0) {
        return None;
    }
    let a = [axis[0] / la, axis[1] / la, axis[2] / la];
    let along = radial[0] * a[0] + radial[1] * a[1] + radial[2] * a[2];
    let x0u = [
        radial[0] - along * a[0],
        radial[1] - along * a[1],
        radial[2] - along * a[2],
    ];
    let lx = (x0u[0] * x0u[0] + x0u[1] * x0u[1] + x0u[2] * x0u[2]).sqrt();
    if !(lx.is_finite() && lx > 0.0) {
        return None;
    }
    let x0 = [x0u[0] / lx, x0u[1] / lx, x0u[2] / lx];
    let y0 = [
        a[1] * x0[2] - a[2] * x0[1],
        a[2] * x0[0] - a[0] * x0[2],
        a[0] * x0[1] - a[1] * x0[0],
    ];
    let cv = dome_profile(rim, cont, height, fullness)?;
    let degree = cv.len() - 1;
    let s2 = std::f64::consts::FRAC_1_SQRT_2;
    let mut cvs = Vec::with_capacity(cv.len() * 9 * 4);
    for &[rho, z] in &cv {
        for k in 0..9 {
            let ang = k as f64 * std::f64::consts::FRAC_PI_4;
            let (w, rr) = if k % 2 == 0 {
                (1.0, rho)
            } else {
                (s2, rho / s2)
            };
            let q = [
                center[0] + z * a[0] + rr * (ang.cos() * x0[0] + ang.sin() * y0[0]),
                center[1] + z * a[1] + rr * (ang.cos() * x0[1] + ang.sin() * y0[1]),
                center[2] + z * a[2] + rr * (ang.cos() * x0[2] + ang.sin() * y0[2]),
            ];
            cvs.extend([q[0] * w, q[1] * w, q[2] * w, w]);
        }
    }
    let mut knots1 = vec![0.0, 0.0];
    for j in 1..4 {
        knots1.push(j as f64 / 4.0);
        knots1.push(j as f64 / 4.0);
    }
    knots1.extend([1.0, 1.0]);
    Some(Surface {
        order: [degree + 1, 3],
        count: [cv.len(), 9],
        knots: [[vec![0.0; degree], vec![1.0; degree]].concat(), knots1],
        cvs,
        rational: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_1_SQRT_2;

    const TOL: f64 = 0.001;
    const UP: [P3; 2] = [[0., 0., 0.], [0., 0., 7.]];

    fn curve(order: usize, knots: &[f64], points: &[P3]) -> Curve {
        let cvs = points.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]);
        Curve {
            order,
            knots: knots.to_vec(),
            cvs: cvs.collect(),
            rational: false,
        }
    }

    /// A full circle about the z axis.
    fn circle(radius: f64, z: f64) -> Curve {
        let corners = [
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
        let mut cvs = Vec::new();
        for (k, [x, y]) in corners.into_iter().enumerate() {
            let w = if k % 2 == 1 { FRAC_1_SQRT_2 } else { 1.0 };
            cvs.extend([x * radius * w, y * radius * w, z * w, w]);
        }
        Curve {
            order: 3,
            knots: vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.],
            cvs,
            rational: true,
        }
    }

    /// A bent profile that is not in one plane with the axis; its end is at (2, 0, 5).
    fn profile() -> Curve {
        let points = [[0.5, 1., 0.], [3., 1.5, 1.], [1., -1., 3.], [2., 0., 5.]];
        curve(3, &[0., 0., 1., 3., 3.], &points)
    }

    /// An open rail of changing height through (2, 0, 5), which it reaches at 1.
    fn rail() -> Curve {
        let points = [
            [3., -4., 4.],
            [2., -2., 5.],
            [2., 2., 5.],
            [-1., 4., 9.],
            [-3., 1., 6.],
        ];
        curve(3, &[0., 0., 1., 2., 3., 3.], &points)
    }

    fn at(s: &Surface, u: f64, v: f64) -> P3 {
        let row = |r: &[f64]| {
            let of = |c: Vec<f64>| {
                Nurbs::new(s.order[1], &s.knots[1], &c, false)
                    .unwrap()
                    .point(v)
            };
            let [x, y, z] = of(r.to_vec());
            let [w, ..] = of(r.chunks(4).flat_map(|h| [h[3], 0., 0., 1.]).collect());
            [x, y, z, w]
        };
        let c: Vec<f64> = s.cvs.chunks(s.count[1] * 4).flat_map(row).collect();
        Nurbs::new(s.order[0], &s.knots[0], &c, true)
            .unwrap()
            .point(u)
    }

    fn dist(a: P3, b: P3) -> f64 {
        let d = sub(a, b);
        dot(d, d).sqrt()
    }

    fn steps(from: f64, to: f64) -> impl Iterator<Item = f64> {
        (0..=20).map(move |k| from + (to - from) * f64::from(k) / 20.0)
    }

    /// Each section is the profile turned about the axis by the angle of the rail point.
    #[test]
    fn a_circle_gives_a_plain_revolve() {
        let (p, r) = (profile(), circle(2.0, 5.0));
        let s = revolve(&p, &r, UP, false, TOL).unwrap();
        assert_eq!((s.order, s.count, s.rational), ([3, 3], [4, 9], true));
        assert_eq!(s.knots, [p.knots.clone(), r.knots.clone()]);
        for scaled in [false, true] {
            let s = revolve(&p, &r, UP, scaled, TOL).unwrap();
            for v in steps(0.0, 4.0) {
                let [x, y, _] = r.nurbs().unwrap().point(v);
                let (c, d) = (x / 2.0, y / 2.0);
                for u in steps(0.0, 3.0) {
                    let q = p.nurbs().unwrap().point(u);
                    let turned = [c * q[0] - d * q[1], d * q[0] + c * q[1], q[2]];
                    assert!(dist(at(&s, u, v), turned) < 1e-12);
                }
            }
        }
    }

    /// Both curves lie on the surface at their own parameters, whichever end of the profile
    /// is on the rail and wherever the axis is; each section keeps its shape seen along the
    /// axis.
    #[test]
    fn the_surface_contains_the_profile_and_the_rail() {
        // A turn that takes z to a slanted axis, and a move.
        let moved = |q: P3| {
            let [x, y, z] = q;
            let (c, s) = (0.6, 0.8);
            let [x, y, z] = [c * x + s * z, y, c * z - s * x];
            [x + 10.0, c * y - s * z - 3.0, s * y + c * z + 1.0]
        };
        let put = |c: &Curve| {
            let points: Vec<P3> = c.points().map(|(q, _)| moved(q)).collect();
            curve(c.order, &c.knots, &points)
        };
        let mut back = profile();
        back.cvs = back.cvs.chunks(4).rev().flatten().copied().collect();
        back.knots = back.knots.iter().rev().map(|k| 3.0 - k).collect();
        let r = rail();
        for (p, end) in [(profile(), 3.0), (back, 0.0)] {
            for scaled in [false, true] {
                let axis = UP.map(moved);
                let s = revolve(&put(&p), &put(&r), axis, scaled, TOL).unwrap();
                assert!(!s.rational);
                for v in steps(0.0, 3.0) {
                    let [x, y, z] = r.nurbs().unwrap().point(v);
                    assert!(dist(at(&s, end, v), moved([x, y, z])) < 1e-12);
                    for u in steps(0.0, 3.0) {
                        let q = p.nurbs().unwrap().point(u);
                        assert!(dist(at(&s, u, 1.0), moved(q)) < 1e-12);
                        // The end of the profile is at (2, 0, 5).
                        let (a, b) = (q[0] / 2.0, q[1] / 2.0);
                        let h = if scaled {
                            q[2] * z / 5.0
                        } else {
                            q[2] + z - 5.0
                        };
                        let want = moved([a * x - b * y, a * y + b * x, h]);
                        assert!(dist(at(&s, u, v), want) < 1e-12);
                    }
                }
            }
        }
    }

    /// Only the shape of the curves counts, not how their ends are written.
    #[test]
    fn unclamped_knots_are_clamped() {
        let free = curve(
            3,
            &[-1., 0., 1., 2.],
            &[[2., -2., 5.], [2., 2., 5.], [2., 6., 5.]],
        );
        let s = revolve(&profile(), &free, UP, false, TOL).unwrap();
        assert_eq!(s.knots[1], [0., 0., 1., 1.]);
        for v in steps(0.0, 1.0) {
            assert!(dist(at(&s, 3.0, v), free.nurbs().unwrap().point(v)) < 1e-12);
        }
    }

    #[test]
    fn what_cannot_be_revolved_is_refused() {
        let (p, r) = (profile(), rail());
        let line = |a: P3, b: P3| curve(2, &[0., 1.], &[a, b]);
        let made = |p: &Curve, r: &Curve, scaled| revolve(p, r, UP, scaled, TOL);
        let one = [[1., 1., 1.]; 2];
        assert_eq!(revolve(&p, &r, one, false, TOL), Err(Refused::NoAxis));
        assert_eq!(made(&p, &circle(2.5, 5.0), false), Err(Refused::Apart(0.5)));
        assert!(revolve(&p, &circle(2.5, 5.0), UP, false, 0.6).is_ok());
        // The profile ends on the axis, where the rail begins.
        let to_axis = line([3., 1., 0.], [0., 0., 5.]);
        let from_axis = line([0., 0., 5.], [4., 0., 5.]);
        assert_eq!(made(&to_axis, &from_axis, false), Err(Refused::EndOnAxis));
        // The rail goes through the axis between its ends, at another height.
        let through = line([2., 0., 5.], [-2., 0., 8.]);
        let Err(Refused::RailOnAxis(d)) = made(&p, &through, false) else {
            panic!("not refused");
        };
        assert!(d < 1e-9);
        // The end at the height of the axis start.
        let low = line([1., 0., 4.], [2., 0., 0.]);
        assert_eq!(made(&low, &circle(2.0, 0.0), true), Err(Refused::NoHeight));
        assert!(made(&low, &circle(2.0, 0.0), false).is_ok());
        let mut bad = p.clone();
        bad.cvs.pop();
        assert_eq!(made(&bad, &r, false), Err(Refused::Invalid));
        assert_eq!(made(&p, &bad, false), Err(Refused::Invalid));
        for w in [0.0, -1.0, f64::NAN] {
            let mut weight = circle(2.0, 5.0);
            weight.cvs[7] = w;
            assert_eq!(made(&p, &weight, false), Err(Refused::Invalid), "{w}");
        }
    }

    fn rim() -> DomeRim {
        DomeRim {
            radius: 2.0,
            tangent: [0.0, 1.0],
            kappa: 0.0,
        }
    }

    fn curvature2(rows: &[[f64; 2]], u: f64) -> f64 {
        let ev = |p: &[[f64; 2]]| -> [f64; 2] {
            let n = p.len() - 1;
            let mut out = [0.0, 0.0];
            for (i, c) in p.iter().enumerate() {
                let b = (1.0 - u).powi((n - i) as i32)
                    * u.powi(i as i32)
                    * ((n as f64).factorial_coef(i));
                out[0] += b * c[0];
                out[1] += b * c[1];
            }
            out
        };
        let d1 = ev(&rows
            .windows(2)
            .map(|w| [w[1][0] - w[0][0], w[1][1] - w[0][1]])
            .collect::<Vec<_>>());
        let dd: Vec<[f64; 2]> = rows
            .windows(3)
            .map(|w| {
                [
                    w[2][0] - 2.0 * w[1][0] + w[0][0],
                    w[2][1] - 2.0 * w[1][1] + w[0][1],
                ]
            })
            .collect();
        let d2raw = ev(&dd);
        let m = (rows.len() - 1) as f64;
        let d1v = [m * d1[0], m * d1[1]];
        let d2v = [m * (m - 1.0) * d2raw[0], m * (m - 1.0) * d2raw[1]];
        let sp = (d1v[0] * d1v[0] + d1v[1] * d1v[1]).sqrt();
        (d1v[0] * d2v[1] - d1v[1] * d2v[0]) / sp.powi(3)
    }

    trait FactorialCoef {
        fn factorial_coef(self, k: usize) -> f64;
    }
    impl FactorialCoef for f64 {
        fn factorial_coef(self, k: usize) -> f64 {
            // Binomial coefficient C(self, k) for small integer self.
            let n = self as usize;
            let (mut num, mut den) = (1.0f64, 1.0f64);
            for i in 0..k {
                num *= (n - i) as f64;
                den *= (i + 1) as f64;
            }
            num / den
        }
    }

    #[test]
    fn dome_profile_g1_on_a_vertical_wall_is_a_hemisphere() {
        let cv = dome_profile(&rim(), DomeCont::G1, 1.0, 1.0).unwrap();
        assert_eq!(cv.len(), 4);
        assert_eq!(cv[0], [2.0, 0.0]);
        assert_eq!(cv[3], [0.0, 2.0], "height 1 on a vertical wall: H = r");
        // Leaves the rim along the wall (axial), arrives level at the top.
        assert!((cv[1][0] - cv[0][0]).abs() < 1e-12 && cv[1][1] > cv[0][1]);
        assert!((cv[3][1] - cv[2][1]).abs() < 1e-12 && cv[2][0] > cv[3][0]);
    }

    #[test]
    fn dome_profile_g2_matches_the_rims_curvature() {
        let rim2 = DomeRim {
            radius: 2.0,
            tangent: [-0.4472136, 0.8944272],
            kappa: 0.3,
        };
        let cv = dome_profile(&rim2, DomeCont::G2, 1.0, 1.0).unwrap();
        assert_eq!(cv.len(), 6);
        let k0 = curvature2(&cv, 0.0);
        assert!((k0 - 0.3).abs() < 1e-6, "rim curvature {k0}, want 0.3");
        // Second CV stays on the rim tangent line; only the third leaves it.
        let u = rim2.tangent;
        let cross = |a: [f64; 2], b: [f64; 2]| a[0] * b[1] - a[1] * b[0];
        let v1 = [cv[1][0] - cv[0][0], cv[1][1] - cv[0][1]];
        assert!(cross(v1, u).abs() < 1e-12);
        let v2 = [cv[2][0] - cv[0][0], cv[2][1] - cv[0][1]];
        assert!(cross(v2, u).abs() > 1e-3, "third CV carries the curvature");
        // G2 keeps the round arc at the top: same height as the G1 profile.
        let g1 = dome_profile(&rim2, DomeCont::G1, 1.0, 1.0).unwrap();
        assert!((cv[5][1] - g1[3][1]).abs() < 1e-12);
    }

    #[test]
    fn dome_profile_g0_is_the_sphere_cap() {
        let cv = dome_profile(&rim(), DomeCont::G0, 0.5, 1.0).unwrap();
        assert_eq!(cv[3], [0.0, 1.0], "half height on r = 2");
        // Leaves along the sphere direction for R = (r² + H²) / 2H.
        let big_r = (4.0 + 1.0) / 2.0;
        let dir = [(1.0 - big_r) / big_r, 2.0 / big_r];
        let v = [cv[1][0] - cv[0][0], cv[1][1] - cv[0][1]];
        let cross = v[0] * dir[1] - v[1] * dir[0];
        assert!(
            cross.abs() < 1e-9,
            "tangent off the sphere direction: {cross}"
        );
    }

    #[test]
    fn dome_surface_meets_the_rim_and_closes_on_the_axis() {
        let s = dome_surface(
            [0., 0., 0.],
            [0., 0., 1.],
            [1., 0., 0.],
            &rim(),
            DomeCont::G2,
            1.0,
            1.0,
        )
        .unwrap();
        assert_eq!(s.count, [6, 9]);
        assert_eq!(s.order, [6, 3]);
        assert!(s.rational);
        let pt = |i: usize, j: usize| -> ([f64; 3], f64) {
            let h = &s.cvs[4 * (i * 9 + j)..][..4];
            ([h[0] / h[3], h[1] / h[3], h[2] / h[3]], h[3])
        };
        // Rim row: even CVs on the circle of radius 2 in the z = 0 plane,
        // odd CVs at the 45-degree tangent points (|x| = |y| = rho).
        for j in 0..9 {
            let (p, w) = pt(0, j);
            if j % 2 == 0 {
                assert!(
                    (p[0] * p[0] + p[1] * p[1] - 4.0).abs() < 1e-12,
                    "rim CV {j}: {p:?}"
                );
            } else {
                assert!(
                    (p[0].abs() - 2.0).abs() < 1e-12 && (p[1].abs() - 2.0).abs() < 1e-12,
                    "rim CV {j}: {p:?}"
                );
            }
            assert!(p[2].abs() < 1e-12);
            let want = if j % 2 == 0 { 1.0 } else { FRAC_1_SQRT_2 };
            assert!((w - want).abs() < 1e-15, "weight {j}: {w}");
        }
        // Top row: the whole row is the axis point.
        for j in 0..9 {
            let (p, _) = pt(5, j);
            assert!(
                (p[0]).abs() < 1e-12 && (p[1]).abs() < 1e-12 && (p[2] - 2.0).abs() < 1e-12,
                "top CV {j}: {p:?}"
            );
        }
        // Knot vectors are openNURBS-sized for the counts/orders.
        assert_eq!(s.knots[0].len(), s.order[0] + s.count[0] - 2);
        assert_eq!(s.knots[1].len(), s.order[1] + s.count[1] - 2);
    }

    #[test]
    fn dome_refuses_bad_rims() {
        assert!(dome_profile(
            &DomeRim {
                radius: 0.0,
                tangent: [0., 1.],
                kappa: 0.
            },
            DomeCont::G1,
            1.,
            1.
        )
        .is_none());
        assert!(dome_profile(
            &DomeRim {
                radius: 2.0,
                tangent: [0., 0.],
                kappa: 0.
            },
            DomeCont::G1,
            1.,
            1.
        )
        .is_none());
        assert!(dome_profile(
            &DomeRim {
                radius: 2.0,
                tangent: [1., 0.],
                kappa: 0.
            },
            DomeCont::G1,
            1.,
            1.
        )
        .is_none());
        assert!(dome_profile(&rim(), DomeCont::G1, 1., 0.0).is_none());
        assert!(dome_profile(&rim(), DomeCont::G1, f64::NAN, 1.).is_none());
        assert!(dome_surface(
            [0., 0., 0.],
            [0., 0., 0.],
            [1., 0., 0.],
            &rim(),
            DomeCont::G1,
            1.,
            1.
        )
        .is_none());
        assert!(dome_surface(
            [0., 0., 0.],
            [0., 0., 1.],
            [0., 0., 2.],
            &rim(),
            DomeCont::G1,
            1.,
            1.
        )
        .is_none());
    }
}
