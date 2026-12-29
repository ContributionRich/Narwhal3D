//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Control points moved along the shape they belong to (`MoveUVN`, #1533): along the unit
//! tangents or the unit normal at the parameters that belong to a control point, its Greville
//! abscissae. Knots, degree and weights stay.
//!
//! All directions are taken from the shape as it is before any point moves. A periodic
//! direction repeats its first control points at its end; those move together, once.
//!
//! OURS: a point whose direction has no length there (the pole of a sphere) stays and is
//! counted.
use crate::curvature::NurbsSurface;
use crate::cv_weights::{repeats, Net};
use crate::nearest::Nurbs;
use crate::offset_loose::greville_abscissae;

type P3 = [f64; 3];

/// A curve has only `U`, its tangent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    U,
    V,
    N,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Moved {
    /// The homogeneous control points.
    pub cvs: Vec<f64>,
    /// How many of the picked points stay because the direction has no length there.
    pub skipped: usize,
}

/// Below this part of the shape's size a derivative over the whole domain has no direction,
/// and below this sine two tangents have no normal.
const FLAT: f64 = 1e-9;

fn length(a: P3) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn unit(a: P3, least: f64) -> Option<P3> {
    let l = length(a);
    (l.is_finite() && l > least).then(|| a.map(|x| x / l))
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The largest extent of the control points along an axis.
fn size(cvs: &[f64]) -> f64 {
    (0..3)
        .map(|k| {
            let all = cvs.chunks_exact(4).map(|h| h[k] / h[3]);
            let (lo, hi) = all.fold((f64::MAX, f64::MIN), |(a, b), x| (a.min(x), b.max(x)));
            hi - lo
        })
        .fold(0.0, f64::max)
}

/// The parameter of every row (`d` 0) or column (1), those outside the domain of a periodic
/// direction brought back into it by its period.
fn parameters(net: &Net, d: usize, (a, b): (f64, f64)) -> Option<Vec<f64>> {
    let mut all = greville_abscissae(net.knots[d], net.count[d], net.order[d] - 1)?;
    for t in &mut all {
        if *t < a {
            *t += b - a;
        } else if *t > b {
            *t -= b - a;
        }
        *t = t.clamp(a, b);
    }
    Some(all)
}

enum Shape<'a> {
    Curve(Nurbs<'a>),
    Surface(NurbsSurface),
}

/// The control points numbered in `picked` moved by `distance`, or `None` for a direction a
/// curve does not have, a point that does not exist or malformed data. `net` is numbered as
/// in [`crate::cv_weights`].
pub fn moved(
    net: &Net,
    cvs: &[f64],
    picked: &[usize],
    direction: Direction,
    distance: f64,
) -> Option<Moved> {
    let [cu, cv] = net.count;
    let ok = |h: &[f64]| h[3] > 0.0 && h.iter().all(|x| x.is_finite());
    if !distance.is_finite()
        || cu.checked_mul(cv)?.checked_mul(4)? != cvs.len()
        || !cvs.chunks_exact(4).all(ok)
        || picked.iter().any(|k| *k >= cu * cv)
    {
        return None;
    }
    let curve = net.knots[1].is_empty();
    let (shape, domain) = if curve {
        let c = Nurbs::new(net.order[0], net.knots[0], cvs, true)?;
        let domain = [c.domain(), (0.0, 1.0)];
        (Shape::Curve(c), domain)
    } else {
        let [u, v] = net.knots.map(<[f64]>::to_vec);
        let s = NurbsSurface::new(net.order, u, v, cvs.to_vec(), true)?;
        let domain = [s.domain(0)?, s.domain(1)?];
        (Shape::Surface(s), domain)
    };
    let us = parameters(net, 0, domain[0])?;
    let vs = if curve {
        vec![0.0]
    } else {
        parameters(net, 1, domain[1])?
    };
    let least = FLAT * size(cvs);
    // A derivative over the whole domain has the size of the shape.
    let over = |d: P3, k: usize| unit(d.map(|x| x * (domain[k].1 - domain[k].0)), least);
    let along = |u: f64, v: f64| -> Option<Option<P3>> {
        Some(match (&shape, direction) {
            (Shape::Curve(c), Direction::U) => over(c.point_and_tangent(u)[1], 0),
            (Shape::Curve(_), _) => return None,
            (Shape::Surface(s), _) => {
                let [_, su, sv, ..] = s.derivatives(u, v).ok()?;
                match (direction, over(su, 0), over(sv, 1)) {
                    (Direction::U, su, _) => su,
                    (Direction::V, _, sv) => sv,
                    (Direction::N, Some(su), Some(sv)) => unit(cross(su, sv), FLAT),
                    (Direction::N, ..) => None,
                }
            }
        })
    };
    let steps = [
        repeats(net, cvs, 0),
        if curve { cv } else { repeats(net, cvs, 1) },
    ];
    let mut out = Moved {
        cvs: cvs.to_vec(),
        skipped: 0,
    };
    let mut done = vec![false; cu * cv];
    for k in picked {
        let (i, j) = (k / cv % steps[0], k % cv % steps[1]);
        if std::mem::replace(&mut done[i * cv + j], true) {
            continue;
        }
        let Some(d) = along(us[i], vs[j])? else {
            out.skipped += 1;
            continue;
        };
        for a in (i..cu).step_by(steps[0]) {
            for b in (j..cv).step_by(steps[1]) {
                let at = 4 * (a * cv + b);
                let w = cvs[at + 3];
                for (x, d) in out.cvs[at..at + 3].iter_mut().zip(d) {
                    *x += w * distance * d;
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;
    use Direction::{N, U, V};

    fn at(cvs: &[f64], k: usize) -> P3 {
        let h = &cvs[4 * k..][..4];
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    }

    fn gap(a: P3, b: P3) -> f64 {
        length([a[0] - b[0], a[1] - b[1], a[2] - b[2]])
    }

    fn plain(p: impl IntoIterator<Item = P3>) -> Vec<f64> {
        p.into_iter()
            .flat_map(|p| [p[0], p[1], p[2], 1.0])
            .collect()
    }

    const CUBIC: [f64; 6] = [0., 0., 0., 1., 1., 1.];

    fn cubic<'a>() -> Net<'a> {
        Net {
            order: [4, 4],
            count: [4, 4],
            knots: [&CUBIC, &CUBIC],
        }
    }

    /// By hand: a plane tilted 45 degrees about x. Its u is x, its v is (0, 1, 1) and its
    /// normal is (0, -1, 1).
    #[test]
    fn one_point_of_a_plane_moves_along_u_v_or_the_normal() {
        let s = 0.5f64.sqrt();
        let cvs = plain((0..16).map(|k| {
            let (u, v) = ((k / 4) as f64, (k % 4) as f64);
            [3.0 * u, 2.0 * v, 2.0 * v]
        }));
        for (d, want) in [(U, [1., 0., 0.]), (V, [0., s, s]), (N, [0., -s, s])] {
            let out = moved(&cubic(), &cvs, &[6], d, 2.0).unwrap();
            assert_eq!(out.skipped, 0);
            for k in 0..16 {
                let (a, b) = (at(&cvs, k), at(&out.cvs, k));
                if k == 6 {
                    let want = [0, 1, 2].map(|c| a[c] + 2.0 * want[c]);
                    assert!(gap(b, want) < 1e-14, "{d:?}: {b:?}");
                } else {
                    assert_eq!(a, b, "{d:?} {k}");
                }
            }
        }
    }

    /// A quarter cylinder of radius 5: the points of its arc belong to the angles 0, 45 and
    /// 90 degrees. The weights stay.
    #[test]
    fn a_cylinder_patch_moves_along_its_radii() {
        let w = 0.5f64.sqrt();
        let arc = [[5., 0., 1.], [5., 5., w], [0., 5., 1.]];
        let cvs: Vec<f64> = arc
            .iter()
            .flat_map(|[x, y, w]| [0.0, 8.0].map(|z| [x * w, y * w, z * w, *w]))
            .flatten()
            .collect();
        let net = Net {
            order: [3, 2],
            count: [3, 2],
            knots: [&[0., 0., 1., 1.], &[0., 1.]],
        };
        let all: Vec<usize> = (0..6).collect();
        let out = moved(&net, &cvs, &all, N, 0.5).unwrap();
        for (k, radial) in [[1., 0.], [w, w], [0., 1.]].iter().enumerate() {
            for j in [2 * k, 2 * k + 1] {
                let a = at(&cvs, j);
                let want = [a[0] + 0.5 * radial[0], a[1] + 0.5 * radial[1], a[2]];
                assert!(gap(at(&out.cvs, j), want) < 1e-14, "{j}");
                assert_eq!(out.cvs[4 * j + 3], cvs[4 * j + 3]);
            }
        }
    }

    /// All directions come from the shape before the move: one point after the other gives
    /// other places.
    #[test]
    fn the_directions_are_taken_before_any_point_moves() {
        let cvs = plain([[0., 0., 0.], [1., 3., 0.], [4., 3., 1.], [6., 0., 0.]]);
        let net = Net {
            order: [4, 1],
            count: [4, 1],
            knots: [&CUBIC, &[]],
        };
        let both = moved(&net, &cvs, &[1, 2], U, 1.5).unwrap().cvs;
        for k in [1, 2] {
            let one = moved(&net, &cvs, &[k], U, 1.5).unwrap().cvs;
            assert_eq!(at(&both, k), at(&one, k));
            let c = Nurbs::new(4, &CUBIC, &cvs, true).unwrap();
            let t = c.point_and_tangent(k as f64 / 3.0)[1];
            let want = [0, 1, 2].map(|i| at(&cvs, k)[i] + 1.5 * t[i] / length(t));
            assert!(gap(at(&both, k), want) < 1e-13);
        }
        assert!(moved(&net, &cvs, &[1], V, 1.0).is_none());
        assert!(moved(&net, &cvs, &[1], N, 1.0).is_none());
        assert!(moved(&net, &cvs, &[4], U, 1.0).is_none());
        assert!(moved(&net, &cvs, &[1], U, f64::NAN).is_none());
    }

    /// An eighth of a sphere: the row at the pole has no u direction and no normal.
    #[test]
    fn a_pole_stays_and_is_counted() {
        let w = 0.5f64.sqrt();
        let q = [[1., 0., 1.], [1., 1., w], [0., 1., 1.]];
        let mut cvs = Vec::new();
        for [x, y, wu] in q {
            for [r, z, wv] in q {
                let h = wu * wv;
                cvs.extend([3. * x * r * h, 3. * y * r * h, 3. * z * h, h]);
            }
        }
        let knots = [0., 0., 1., 1.];
        let net = Net {
            order: [3, 3],
            count: [3, 3],
            knots: [&knots, &knots],
        };
        let all: Vec<usize> = (0..9).collect();
        for (d, skipped) in [(N, 3), (U, 3), (V, 0)] {
            let out = moved(&net, &cvs, &all, d, 0.25).unwrap();
            assert_eq!(out.skipped, skipped, "{d:?}");
            for k in [2, 5, 8] {
                assert_eq!(gap(at(&out.cvs, k), at(&cvs, k)) < 1e-12, d != V);
            }
        }
        let out = moved(&net, &cvs, &all, N, 0.25).unwrap();
        assert!(gap(at(&out.cvs, 0), [3.25, 0., 0.]) < 1e-14);
    }

    /// A periodic curve stays closed, and a point picked twice (as itself and as the one
    /// that repeats it) moves once. Its first points belong to parameters before the domain.
    #[test]
    fn repeated_points_of_a_periodic_curve_move_together_once() {
        let ring: Vec<P3> = (0..6)
            .map(|k| {
                let a = f64::from(k) * std::f64::consts::TAU / 6.0;
                [4.0 * a.dcos(), 4.0 * a.dsin(), 0.0]
            })
            .collect();
        let cvs = plain((0..9).map(|k| ring[k % 6]));
        let knots: Vec<f64> = (0..11).map(|k| f64::from(k) - 2.0).collect();
        let net = Net {
            order: [4, 1],
            count: [9, 1],
            knots: [&knots, &[]],
        };
        for picked in [&[0][..], &[6], &[0, 6]] {
            let out = moved(&net, &cvs, picked, U, 1.0).unwrap();
            assert_eq!(out.cvs[..4], out.cvs[24..28]);
            assert!(gap(at(&out.cvs, 0), [4.0, 1.0, 0.0]) < 1e-12, "{picked:?}");
            assert_eq!(out.cvs[4..24], cvs[4..24]);
        }
    }
}
