// SPDX-License-Identifier: GPL-3.0-or-later
//! Edit points: on the curve, moved exactly, the others held.

use narwhal_pure_core::edit_points::{edit_parameters, edit_points, move_edit_points, Refused};
use narwhal_pure_core::nearest::Nurbs;

type P3 = [f64; 3];

fn homogeneous(p: &[P3], w: &[f64]) -> Vec<f64> {
    p.iter()
        .zip(w)
        .flat_map(|(p, w)| [p[0] * w, p[1] * w, p[2] * w, *w])
        .collect()
}

/// `n` uneven places.
fn places(n: usize) -> Vec<P3> {
    (0..n)
        .map(|i| {
            let x = i as f64;
            [3.0 * x, ((i * 7) % 5) as f64, ((i * 3) % 4) as f64 - 1.0]
        })
        .collect()
}

/// A clamped knot vector (openNURBS form) with uneven spans.
fn clamped(n: usize, degree: usize) -> Vec<f64> {
    let inner = n - degree - 1;
    let mut k = vec![0.0; degree];
    let mut t = 0.0;
    for i in 0..inner {
        t += 1.0 + (i % 3) as f64 * 0.5;
        k.push(t);
    }
    k.extend(vec![t + 1.25; degree]);
    k
}

fn near(a: P3, b: P3, tol: f64) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() <= tol)
}

/// Moves edit point `k` and checks every edit point on the curve itself.
fn check(order: usize, knots: &[f64], cvs: &[f64], grips: Option<usize>, k: usize) -> Vec<f64> {
    let t = edit_parameters(order, knots, cvs, grips).unwrap();
    let n = cvs.len() / 4;
    let m = grips.unwrap_or(n);
    assert_eq!(t.len(), m);
    let before = edit_points(order, knots, cvs, grips).unwrap();
    assert_eq!(before.len(), n);
    let on = |cvs: &[f64], t: f64| Nurbs::new(order, knots, cvs, true).unwrap().point(t);
    for (p, t) in before.iter().zip(&t) {
        assert!(near(*p, on(cvs, *t), 1e-10), "on the curve: {p:?}");
    }
    for j in m..n {
        assert_eq!(before[j], before[j - m], "a repeated one is the same point");
    }
    let by = [0.5, -1.25, 2.0];
    let mut all = vec![[0.0; 3]; n];
    all[k] = by;
    let out = move_edit_points(order, knots, cvs, grips, &all).unwrap();
    for (j, t) in t.iter().enumerate() {
        let want = if j == k {
            [0, 1, 2].map(|i| before[j][i] + by[i])
        } else {
            before[j]
        };
        let got = on(&out, *t);
        assert!(near(got, want, 1e-9), "point {j}: {got:?}, not {want:?}");
    }
    for (a, b) in out.chunks(4).zip(cvs.chunks(4)) {
        assert_eq!(a[3], b[3], "the weights stay");
    }
    for j in m..n {
        assert!(near(
            [out[4 * j], out[4 * j + 1], out[4 * j + 2]],
            [out[4 * (j - m)], out[4 * (j - m) + 1], out[4 * (j - m) + 2]],
            0.0
        ));
    }
    assert_ne!(out, cvs);
    out
}

#[test]
fn open_curves_of_every_degree_pass_through_the_new_place() {
    for degree in 1..=9 {
        for n in [degree + 1, degree + 2, 2 * degree + 3, 25] {
            let cvs = homogeneous(&places(n), &vec![1.0; n]);
            for k in [0, 1, n / 2, n - 1] {
                check(degree + 1, &clamped(n, degree), &cvs, None, k);
            }
        }
    }
}

#[test]
fn a_rational_curve_keeps_its_weights() {
    let n = 9;
    let w: Vec<f64> = (0..n).map(|i| [1.0, 0.4, 2.5][i % 3]).collect();
    let cvs = homogeneous(&places(n), &w);
    for k in 0..n {
        check(4, &clamped(n, 3), &cvs, None, k);
    }
}

/// A degree-1 curve: its edit points are its corners.
#[test]
fn a_polylines_edit_points_are_its_control_points() {
    let p = places(6);
    let cvs = homogeneous(&p, &[1.0; 6]);
    let knots = clamped(6, 1);
    assert_eq!(edit_points(2, &knots, &cvs, None).unwrap(), p);
    let out = check(2, &knots, &cvs, None, 2);
    let moved: Vec<usize> = (0..6)
        .filter(|k| out[4 * k..4 * k + 4] != cvs[4 * k..4 * k + 4])
        .collect();
    assert_eq!(moved, [2], "only that corner");
}

/// Ends that meet (clamped), and a periodic curve with its control points repeated.
#[test]
fn closed_curves_move_their_repeated_point_once() {
    // A full circle of radius 5, 9 control points: 8 edit points.
    let h = std::f64::consts::FRAC_1_SQRT_2;
    let p = [
        [5., 0., 0.],
        [5., 5., 0.],
        [0., 5., 0.],
        [-5., 5., 0.],
        [-5., 0., 0.],
        [-5., -5., 0.],
        [0., -5., 0.],
        [5., -5., 0.],
        [5., 0., 0.],
    ];
    let circle = homogeneous(&p, &[1., h, 1., h, 1., h, 1., h, 1.]);
    let knots = [0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];
    for q in edit_points(3, &knots, &circle, Some(8)).unwrap() {
        assert!((q[0] * q[0] + q[1] * q[1] - 25.0).abs() < 1e-10, "{q:?}");
    }
    for k in 0..8 {
        check(3, &knots, &circle, Some(8), k);
    }
    for degree in 2..=7 {
        for m in [degree + 2, 2 * degree + 1, 20] {
            let mut p = places(m);
            p.extend_from_within(..degree);
            let n = p.len();
            let knots: Vec<f64> = (0..n + degree - 1).map(|i| i as f64 - 3.0).collect();
            let cvs = homogeneous(&p, &vec![1.0; n]);
            for k in [0, 1, m / 2, m - 1] {
                check(degree + 1, &knots, &cvs, Some(m), k);
            }
        }
    }
}

/// Moving every edit point alike moves the curve; moving none changes no bit.
#[test]
fn moving_all_alike_moves_the_curve() {
    let n = 12;
    let (knots, cvs) = (clamped(n, 3), homogeneous(&places(n), &vec![1.0; n]));
    let out = move_edit_points(4, &knots, &cvs, None, &vec![[1.0, 2.0, 3.0]; n]).unwrap();
    for (a, b) in out.chunks(4).zip(cvs.chunks(4)) {
        assert!(near(
            [a[0], a[1], a[2]],
            [b[0] + 1.0, b[1] + 2.0, b[2] + 3.0],
            1e-9
        ));
    }
    assert_eq!(
        move_edit_points(4, &knots, &cvs, None, &vec![[0.0; 3]; n]),
        Ok(cvs)
    );
}

/// 20 000 control points take a moment, not minutes, and little memory.
#[test]
fn a_long_curve_is_solved_in_a_moment() {
    let n = 20_000;
    let (knots, cvs) = (clamped(n, 3), homogeneous(&places(n), &vec![1.0; n]));
    let mut by = vec![[0.0; 3]; n];
    by[n / 2] = [0.5, 0.0, 1.0];
    let start = std::time::Instant::now();
    let out = move_edit_points(4, &knots, &cvs, None, &by).unwrap();
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    assert_eq!(out[..4], cvs[..4], "nothing reaches the far end");
    assert_ne!(out[2 * n..2 * n + 4], cvs[2 * n..2 * n + 4]);
}

#[test]
fn curves_without_usable_equations_are_refused() {
    let p = places(8);
    let cvs = homogeneous(&p, &[1.0; 8]);
    let order4 = |knots: &[f64]| edit_points(4, knots, &cvs, None).map(|p| p.len());
    // A knot repeated degree times is a corner, which has an edit point of its own.
    assert_eq!(order4(&[0., 0., 0., 1., 1., 1., 2., 3., 3., 3.]), Ok(8));
    // Once more, and the curve may break there: two edit points in one place.
    assert_eq!(
        order4(&[0., 0., 0., 1., 1., 1., 1., 3., 3., 3.]),
        Err(Refused::NoPoints)
    );
    // Knots that run past the ends of an open curve.
    let past: Vec<f64> = (0..10).map(f64::from).collect();
    assert_eq!(order4(&past), Err(Refused::NoPoints));
    assert_eq!(order4(&[0.0; 3]), Err(Refused::Invalid));
    let mut bad = cvs.clone();
    bad[7] = -1.0;
    let knots = clamped(8, 3);
    assert_eq!(edit_points(4, &knots, &bad, None), Err(Refused::Invalid));
    bad[7] = f64::NAN;
    assert_eq!(edit_points(4, &knots, &bad, None), Err(Refused::Invalid));
    assert_eq!(
        move_edit_points(4, &knots, &cvs, None, &[[0.0; 3]; 3]),
        Err(Refused::Invalid)
    );
    assert_eq!(
        move_edit_points(4, &knots, &cvs, None, &[[f64::INFINITY; 3]; 8]),
        Err(Refused::Invalid)
    );
}

/// A control point of next to no weight cannot carry its edit point, and at a high degree
/// rounding takes the curve off the places: refused, not moved to somewhere near.
#[test]
fn a_solution_that_misses_the_places_is_refused() {
    let light = |least: f64| {
        let mut w = [1.0; 8];
        w[3] = least;
        let cvs = homogeneous(&places(8), &w);
        let mut by = [[0.0; 3]; 8];
        by[3] = [1.0, 2.0, 0.5];
        move_edit_points(4, &clamped(8, 3), &cvs, None, &by).map(|_| ())
    };
    assert_eq!(light(1e-6), Ok(()));
    assert_eq!(light(1e-14), Err(Refused::Unsolvable));
    let zigzag = |degree: usize| {
        let n = degree + 1;
        let cvs = homogeneous(&places(n), &vec![1.0; n]);
        let by: Vec<P3> = (0..n)
            .map(|k| [1.0 - 2.0 * (k % 2) as f64, 0.0, 0.0])
            .collect();
        move_edit_points(n, &clamped(n, degree), &cvs, None, &by).map(|_| ())
    };
    assert_eq!(zigzag(9), Ok(()));
    assert_eq!(zigzag(28), Err(Refused::Unsolvable));
}
