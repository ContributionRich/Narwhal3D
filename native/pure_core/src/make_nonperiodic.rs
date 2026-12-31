//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! A periodic NURBS curve or surface as a clamped one of the same shape
//! (`MakeNonPeriodic`, #1207).
//!
//! A periodic curve's knots run past both ends of its domain, so it starts and ends at no
//! control point. Raising each end knot to full multiplicity (openNURBS `ClampEnd(2)`, the
//! exact arithmetic already ported in `curvex`) makes the first and last control points the
//! curve's own ends. Only the `degree - 1` control points at each end move; the degree, the
//! domain, the parameterisation, the weights' meaning and the number of control points stay.
//! Nothing is fitted or sampled.
//!
//! A surface is clamped in each direction it is periodic in. A direction's rows of control
//! points share its knots, so clamping every row as a curve is the exact surface; the other
//! direction, the domains and the degrees stay.

use crate::curvex::Curve;
use crate::nearest::Nurbs;
use crate::surface_offset::curve_is_periodic;

/// The clamped curve's knots and control points; the degree is the input's.
#[derive(Debug, Clone, PartialEq)]
pub struct Clamped {
    pub knots: Vec<f64>,
    /// Four doubles per control point, homogeneous when the input is rational.
    pub cvs: Vec<f64>,
}

/// The clamped surface's knots and control points; degrees and counts are the input's.
#[derive(Debug, Clone, PartialEq)]
pub struct ClampedSurface {
    pub knots: [Vec<f64>; 2],
    /// Laid out as the input's control points.
    pub cvs: Vec<f64>,
}

/// The curve could not be read: its degree, knots or control points are inconsistent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidCurve;

/// Clamp both ends of a periodic curve, or `None` when the curve is not periodic (openNURBS
/// `ON_NurbsCurve::IsPeriodic`: periodic knots, and the last `degree` control points repeat
/// the first). `knots` are in openNURBS form and `cvs` hold four doubles per control point.
pub fn make_nonperiodic(
    degree: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
) -> Result<Option<Clamped>, InvalidCurve> {
    if !is_periodic(degree, knots, cvs, rational)? {
        return Ok(None);
    }
    Ok(Some(clamp(degree, knots, cvs, rational)))
}

fn is_periodic(
    degree: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
) -> Result<bool, InvalidCurve> {
    let order = degree + 1;
    Nurbs::new(order, knots, cvs, rational).ok_or(InvalidCurve)?;
    // `curve_is_periodic` reads only the doubles a control point really has.
    let dim = 3 + usize::from(rational);
    let rows: Vec<f64> = cvs
        .chunks_exact(4)
        .flat_map(|p| p[..dim].to_vec())
        .collect();
    Ok(curve_is_periodic(order, dim, rational, knots, &rows))
}

fn clamp(degree: usize, knots: &[f64], cvs: &[f64], rational: bool) -> Clamped {
    let mut curve = Curve {
        order: degree + 1,
        cv_count: cvs.len() / 4,
        rational,
        cvs: cvs.to_vec(),
        knots: knots.to_vec(),
    };
    curve.clamp_ends();
    Clamped {
        knots: curve.knots,
        cvs: curve.cvs,
    }
}

/// Clamp a surface in every direction it is periodic in, or `None` when it is periodic in
/// neither (openNURBS `ON_NurbsSurface::IsPeriodic`: periodic knots, and EVERY row of
/// control points along the direction repeats). `order`, `count` and `knots` are per
/// direction; `cvs` holds four doubles per control point at index `(i * count[1] + j) * 4`.
pub fn make_nonperiodic_surface(
    order: [usize; 2],
    count: [usize; 2],
    knots: &[Vec<f64>; 2],
    cvs: &[f64],
    rational: bool,
) -> Result<Option<ClampedSurface>, InvalidCurve> {
    let total = count[0]
        .checked_mul(count[1])
        .and_then(|n| n.checked_mul(4));
    if order.contains(&0) || count.contains(&0) || total != Some(cvs.len()) {
        return Err(InvalidCurve);
    }
    // The index of control point `k` in row `r` along `dir`.
    let at = |dir: usize, r: usize, k: usize| {
        let (i, j) = if dir == 0 { (k, r) } else { (r, k) };
        (i * count[1] + j) * 4
    };
    let row = |cvs: &[f64], dir: usize, r: usize| -> Vec<f64> {
        (0..count[dir])
            .flat_map(|k| cvs[at(dir, r, k)..][..4].to_vec())
            .collect()
    };
    // Both directions are judged on the input, before either is changed.
    let mut periodic = [true; 2];
    for dir in 0..2 {
        for r in 0..count[1 - dir] {
            periodic[dir] &= is_periodic(order[dir] - 1, &knots[dir], &row(cvs, dir, r), rational)?;
        }
    }
    if periodic == [false; 2] {
        return Ok(None);
    }
    let mut out = ClampedSurface {
        knots: knots.clone(),
        cvs: cvs.to_vec(),
    };
    for dir in (0..2).filter(|&d| periodic[d]) {
        for r in 0..count[1 - dir] {
            let made = clamp(
                order[dir] - 1,
                &knots[dir],
                &row(&out.cvs, dir, r),
                rational,
            );
            for (k, p) in made.cvs.chunks_exact(4).enumerate() {
                out.cvs[at(dir, r, k)..][..4].copy_from_slice(p);
            }
            out.knots[dir] = made.knots;
        }
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A uniform periodic curve on `0..points.len()` through the given homogeneous points,
    /// the first `degree` repeated at the end.
    fn periodic(degree: usize, points: &[[f64; 4]]) -> (Vec<f64>, Vec<f64>) {
        let n = points.len() + degree;
        let knots = (0..n + degree - 1).map(|i| i as f64 - (degree as f64 - 1.0));
        let cvs = points.iter().cycle().take(n).flatten().copied();
        (knots.collect(), cvs.collect())
    }

    const SQUARE: [[f64; 4]; 4] = [
        [0.0, 0.0, 0.0, 1.0],
        [6.0, 0.0, 0.0, 1.0],
        [6.0, 6.0, 0.0, 1.0],
        [0.0, 6.0, 0.0, 1.0],
    ];

    fn assert_near(got: &[f64], want: &[f64]) {
        assert_eq!(got.len(), want.len());
        for (i, (g, w)) in got.iter().zip(want).enumerate() {
            assert!((g - w).abs() < 1e-12, "value {i}: {g} is not {w}");
        }
    }

    /// Both curves give the same point at 101 parameters across the one shared domain.
    fn assert_same_shape(degree: usize, rational: bool, before: (&[f64], &[f64]), after: &Clamped) {
        let a = Nurbs::new(degree + 1, before.0, before.1, rational).unwrap();
        let b = Nurbs::new(degree + 1, &after.knots, &after.cvs, rational).unwrap();
        assert_eq!(a.domain(), b.domain());
        let (t0, t1) = a.domain();
        for i in 0..=100 {
            let t = t0 + (t1 - t0) * i as f64 / 100.0;
            let (p, q) = (a.point(t), b.point(t));
            assert!(
                (0..3).all(|k| (p[k] - q[k]).abs() < 1e-9),
                "{t}: {p:?} {q:?}"
            );
        }
    }

    // Expected control points are worked out by hand from the B-spline's knot averages. With
    // unit knots a cubic's end point is (P0 + 4 P1 + P2) / 6 and the control points next to
    // it are (2 P1 + P2) / 3 after the start and (P4 + 2 P5) / 3 before the end.
    #[test]
    fn a_periodic_cubic_gets_hand_derived_clamped_ends() {
        let (knots, cvs) = periodic(3, &SQUARE);
        assert_eq!(knots, [-2.0, -1.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        let got = make_nonperiodic(3, &knots, &cvs, false).unwrap().unwrap();
        assert_eq!(got.knots, [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0, 4.0]);
        let want = [
            [5.0, 1.0, 0.0, 1.0],
            [6.0, 2.0, 0.0, 1.0],
            [6.0, 6.0, 0.0, 1.0],
            [0.0, 6.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
            [4.0, 0.0, 0.0, 1.0],
            [5.0, 1.0, 0.0, 1.0],
        ];
        assert_near(&got.cvs, &want.concat());
        assert_same_shape(3, false, (&knots, &cvs), &got);
    }

    // A quadratic with unit knots starts halfway between its first two control points.
    #[test]
    fn a_periodic_quadratic_starts_halfway_along_its_first_leg() {
        let (knots, cvs) = periodic(2, &SQUARE);
        let got = make_nonperiodic(2, &knots, &cvs, false).unwrap().unwrap();
        assert_eq!(got.knots, [0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0]);
        assert_near(&got.cvs[..4], &[3.0, 0.0, 0.0, 1.0]);
        assert_near(
            &got.cvs[4..20],
            &SQUARE[1..]
                .iter()
                .chain(&SQUARE[..1])
                .copied()
                .collect::<Vec<_>>()
                .concat(),
        );
        assert_near(&got.cvs[20..], &[3.0, 0.0, 0.0, 1.0]);
        assert_same_shape(2, false, (&knots, &cvs), &got);
    }

    // The averages act on x*w, y*w, z*w and w alike: with weights 1, 4, 1 at the start the
    // end weight is (1 + 16 + 1) / 6 = 3, and x*w is (0 + 4 * 24 + 6) / 6 = 17.
    #[test]
    fn a_rational_curve_averages_its_weights_too() {
        let points = [SQUARE[0], [24.0, 0.0, 0.0, 4.0], SQUARE[2], SQUARE[3]];
        let (knots, cvs) = periodic(3, &points);
        let got = make_nonperiodic(3, &knots, &cvs, true).unwrap().unwrap();
        assert_near(&got.cvs[..4], &[17.0, 1.0, 0.0, 3.0]);
        assert_same_shape(3, true, (&knots, &cvs), &got);
    }

    #[test]
    fn uneven_knots_and_a_high_degree_keep_the_shape() {
        // The knot steps 1, 2, 0.5, 3 repeat, as a periodic knot vector must.
        let (_, cvs) = periodic(3, &SQUARE);
        let knots = [-3.5, -3.0, 0.0, 1.0, 3.0, 3.5, 6.5, 7.5, 9.5];
        let got = make_nonperiodic(3, &knots, &cvs, false).unwrap().unwrap();
        assert_eq!(got.knots, [0.0, 0.0, 0.0, 1.0, 3.0, 3.5, 6.5, 6.5, 6.5]);
        assert_same_shape(3, false, (&knots, &cvs), &got);
        let ring: Vec<[f64; 4]> = (0..7)
            .map(|i| {
                [
                    f64::from(i * i % 7),
                    f64::from(i % 3),
                    f64::from(i % 2),
                    1.0,
                ]
            })
            .collect();
        let (knots, cvs) = periodic(5, &ring);
        let got = make_nonperiodic(5, &knots, &cvs, false).unwrap().unwrap();
        assert_eq!(got.knots[..5], [0.0; 5]);
        assert_eq!(got.knots[got.knots.len() - 5..], [7.0; 5]);
        assert_same_shape(5, false, (&knots, &cvs), &got);
    }

    #[test]
    fn a_curve_that_is_not_periodic_is_left_alone() {
        let (knots, mut cvs) = periodic(3, &SQUARE);
        let clamped = make_nonperiodic(3, &knots, &cvs, false).unwrap().unwrap();
        let again = make_nonperiodic(3, &clamped.knots, &clamped.cvs, false);
        assert_eq!(again, Ok(None), "clamping twice changes nothing");
        // Periodic knots alone do not make a curve periodic: its ends must repeat too.
        let last = cvs.len() - 4;
        cvs[last] += 1.0;
        assert_eq!(make_nonperiodic(3, &knots, &cvs, false), Ok(None));
        // A rational curve's weights must repeat as well.
        let (knots, mut cvs) = periodic(3, &SQUARE);
        cvs[last + 3] = 2.0;
        assert_eq!(make_nonperiodic(3, &knots, &cvs, true), Ok(None));
    }

    #[test]
    fn inconsistent_curve_data_is_refused() {
        let (knots, cvs) = periodic(3, &SQUARE);
        for (degree, knots, cvs) in [
            (0, &knots[..], &cvs[..]),
            (3, &knots[1..], &cvs[..]),
            (3, &knots[..], &cvs[4..]),
        ] {
            assert_eq!(
                make_nonperiodic(degree, knots, cvs, false),
                Err(InvalidCurve)
            );
        }
    }
    /// Rows (control points along V) of a surface: `f(i, j)` homogeneous.
    fn grid(count: [usize; 2], f: impl Fn(usize, usize) -> [f64; 4]) -> Vec<f64> {
        (0..count[0])
            .flat_map(|i| (0..count[1]).map(move |j| (i, j)))
            .flat_map(|(i, j)| f(i, j))
            .collect()
    }

    /// The surface point at `(u, v)`: the curve along V whose control points are the points
    /// at `u` of the homogeneous curves along U.
    fn surface_point(
        order: [usize; 2],
        count: [usize; 2],
        knots: &[Vec<f64>; 2],
        cvs: &[f64],
        (u, v): (f64, f64),
    ) -> [f64; 3] {
        // Cox-de Boor basis, written out here so the check shares no code with the clamping.
        fn basis(i: usize, p: usize, full: &[f64], t: f64) -> f64 {
            if p == 0 {
                return f64::from(u8::from(full[i] <= t && t < full[i + 1]));
            }
            let part = |a: f64, b: f64, n: f64| if b > a { n / (b - a) } else { 0.0 };
            part(full[i], full[i + p], t - full[i]) * basis(i, p - 1, full, t)
                + part(full[i + 1], full[i + p + 1], full[i + p + 1] - t)
                    * basis(i + 1, p - 1, full, t)
        }
        let full = |d: usize| {
            let k = &knots[d];
            let mut f = vec![k[0]];
            f.extend(k);
            f.push(k[k.len() - 1]);
            f
        };
        let (fu, fv) = (full(0), full(1));
        let mut s = [0.0; 4];
        for i in 0..count[0] {
            for j in 0..count[1] {
                let b = basis(i, order[0] - 1, &fu, u) * basis(j, order[1] - 1, &fv, v);
                for (k, x) in s.iter_mut().enumerate() {
                    *x += b * cvs[(i * count[1] + j) * 4 + k];
                }
            }
        }
        [s[0] / s[3], s[1] / s[3], s[2] / s[3]]
    }

    fn assert_same_surface(
        order: [usize; 2],
        count: [usize; 2],
        before: (&[Vec<f64>; 2], &[f64]),
        after: &ClampedSurface,
    ) {
        let ends = |k: &[Vec<f64>; 2], d: usize| (k[d][order[d] - 2], k[d][count[d] - 1]);
        for d in 0..2 {
            assert_eq!(ends(before.0, d), ends(&after.knots, d), "domain {d}");
        }
        for a in 0..=20 {
            for b in 0..=20 {
                // The half-open basis above has no value at a clamped domain end.
                let t = |d: usize, k: i32| {
                    let (t0, t1) = ends(before.0, d);
                    t0 + (t1 - t0) * (f64::from(k) / 20.0).min(1.0 - 1e-12)
                };
                let uv = (t(0, a), t(1, b));
                let p = surface_point(order, count, before.0, before.1, uv);
                let q = surface_point(order, count, &after.knots, &after.cvs, uv);
                assert!(
                    (0..3).all(|k| (p[k] - q[k]).abs() < 1e-9),
                    "{uv:?}: {p:?} {q:?}"
                );
            }
        }
    }

    /// A tube: periodic cubic in U round the square, clamped quadratic in V.
    fn tube() -> ([usize; 2], [usize; 2], [Vec<f64>; 2], Vec<f64>) {
        let (ku, _) = periodic(3, &SQUARE);
        let cvs = grid([7, 3], |i, j| {
            let p = SQUARE[i % 4];
            [p[0] + j as f64, p[1], (j * j) as f64, 1.0]
        });
        ([4, 3], [7, 3], [ku, vec![0.0, 0.0, 1.0, 1.0]], cvs)
    }

    // By hand, as for the cubic curve: each row starts at (P0 + 4 P1 + P2) / 6 = (5, 1),
    // shifted by the row's own offset (j, 0, j * j).
    #[test]
    fn a_surface_periodic_in_u_is_clamped_in_u_only() {
        let (order, count, knots, cvs) = tube();
        let got = make_nonperiodic_surface(order, count, &knots, &cvs, false)
            .unwrap()
            .unwrap();
        assert_eq!(got.knots[0], [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0, 4.0]);
        assert_eq!(got.knots[1], knots[1], "V is not touched");
        let first = [
            [5.0, 1.0, 0.0, 1.0],
            [6.0, 1.0, 1.0, 1.0],
            [7.0, 1.0, 4.0, 1.0],
        ];
        assert_near(&got.cvs[..12], &first.concat());
        assert_near(&got.cvs[72..], &first.concat());
        let second = [
            [6.0, 2.0, 0.0, 1.0],
            [7.0, 2.0, 1.0, 1.0],
            [8.0, 2.0, 4.0, 1.0],
        ];
        assert_near(&got.cvs[12..24], &second.concat());
        assert_same_surface(order, count, (&knots, &cvs), &got);
        assert_eq!(
            make_nonperiodic_surface(order, count, &got.knots, &got.cvs, false),
            Ok(None),
            "clamping twice changes nothing"
        );
    }

    #[test]
    fn a_surface_periodic_in_v_is_clamped_in_v_only() {
        let (order, count, knots, cvs) = tube();
        // The tube with U and V exchanged.
        let turned = grid([3, 7], |i, j| {
            cvs[(j * 3 + i) * 4..][..4].try_into().unwrap()
        });
        let (order, count) = ([order[1], order[0]], [count[1], count[0]]);
        let knots = [knots[1].clone(), knots[0].clone()];
        let got = make_nonperiodic_surface(order, count, &knots, &turned, false)
            .unwrap()
            .unwrap();
        assert_eq!(got.knots[0], knots[0], "U is not touched");
        assert_eq!(got.knots[1], [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0, 4.0]);
        // The second row along V (offset 1) starts at (6, 1, 1) and ends there.
        assert_near(&got.cvs[28..32], &[6.0, 1.0, 1.0, 1.0]);
        assert_near(&got.cvs[52..56], &[6.0, 1.0, 1.0, 1.0]);
        assert_same_surface(order, count, (&knots, &turned), &got);
    }

    /// A rational ring surface, periodic both ways with different degrees and uneven V knots.
    #[test]
    fn a_rational_surface_periodic_both_ways_is_clamped_both_ways() {
        let (order, count) = ([4, 3], [8, 6]);
        let ku: Vec<f64> = (0..10).map(|i| f64::from(i) - 2.0).collect();
        // Quadratic V: the steps 1, 2, 0.5, 3 repeat.
        let kv = vec![-3.0, 0.0, 1.0, 3.0, 3.5, 6.5, 7.5];
        let cvs = grid(count, |i, j| {
            let (i, j) = ((i % 5) as f64, (j % 4) as f64);
            let w = 1.0 + (i * 2.0 + j) % 3.0;
            [i * i * w, (j * 3.0 - i) * w, (i * j) % 5.0 * w, w]
        });
        let knots = [ku, kv];
        let got = make_nonperiodic_surface(order, count, &knots, &cvs, true)
            .unwrap()
            .unwrap();
        assert_eq!(got.knots[0][..3], [0.0; 3]);
        assert_eq!(got.knots[0][7..], [5.0; 3]);
        assert_eq!(got.knots[1], [0.0, 0.0, 1.0, 3.0, 3.5, 6.5, 6.5]);
        assert_same_surface(order, count, (&knots, &cvs), &got);
        // Clamped both ways, the corner control point is the surface's own corner.
        let w = got.cvs[3];
        let corner = surface_point(order, count, &knots, &cvs, (0.0, 0.0));
        assert_near(&[got.cvs[0] / w, got.cvs[1] / w, got.cvs[2] / w], &corner);
    }

    #[test]
    fn a_surface_with_one_row_that_does_not_repeat_is_left_alone() {
        let (order, count, knots, mut cvs) = tube();
        let last = cvs.len() - 4;
        cvs[last] += 1.0;
        assert_eq!(
            make_nonperiodic_surface(order, count, &knots, &cvs, false),
            Ok(None)
        );
    }

    #[test]
    fn inconsistent_surface_data_is_refused() {
        let (order, count, knots, cvs) = tube();
        let short = [knots[0][1..].to_vec(), knots[1].clone()];
        for (order, count, knots, cvs) in [
            ([0, 3], count, &knots, &cvs[..]),
            (order, [7, 0], &knots, &cvs[..0]),
            (order, [usize::MAX, 3], &knots, &cvs[..]),
            (order, count, &short, &cvs[..]),
            (order, count, &knots, &cvs[4..]),
        ] {
            assert_eq!(
                make_nonperiodic_surface(order, count, knots, cvs, false),
                Err(InvalidCurve)
            );
        }
    }
}
