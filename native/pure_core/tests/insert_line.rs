//! SPDX-License-Identifier: GPL-3.0-or-later
//! `InsertLineIntoCrv` (#1368): the kept parts evaluate as the source does.

use narwhal_pure_core::insert_line::insert_line;
use narwhal_pure_core::nearest::Nurbs;
use narwhal_pure_core::subcrv::{CurveData, SubCrvError};

const KNOTS: [f64; 8] = [2., 2., 2., 3., 4.5, 6., 6., 6.];

/// A rational cubic whose ends are apart.
fn cubic() -> Vec<f64> {
    [
        [0., 0., 0., 1.],
        [4., 0., 1., 2.],
        [6., 5., 0., 0.5],
        [1., 7., 2., 1.5],
        [-3., 3., 0., 1.],
        [-4., 1., 0., 3.],
    ]
    .iter()
    .flat_map(|p: &[f64; 4]| [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]])
    .collect()
}

/// The same curve with its last control point on the first: closed.
fn loop_cubic() -> Vec<f64> {
    let mut c = cubic();
    c[20..24].copy_from_slice(&[0., 0., 0., 3.]);
    c
}

fn gap(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3)
        .map(|k| (a[k] - b[k]) * (a[k] - b[k]))
        .sum::<f64>()
        .sqrt()
}

/// `piece` at `t` equals `source` at `t - shift`, over `[a, b]`.
fn same(source: &[f64], piece: &CurveData, a: f64, b: f64) {
    let whole = Nurbs::new(4, &KNOTS, source, true).unwrap();
    let kept = Nurbs::new(4, &piece.0, &piece.1, true).unwrap();
    for i in 0..=200 {
        let t = a + (b - a) * f64::from(i) / 200.0;
        let s = if t > 6.0 { t - 4.0 } else { t };
        assert!(gap(kept.point(t), whole.point(s)) < 1e-9, "moved at {t}");
    }
}

#[test]
fn open_curve_keeps_both_ends_exactly_in_either_pick_order() {
    let cvs = cubic();
    let whole = Nurbs::new(4, &KNOTS, &cvs, true).unwrap();
    for (from, to) in [(2.75, 5.0), (5.0, 2.75)] {
        let got = insert_line(4, true, &KNOTS, &cvs, false, from, to, 1e-9).unwrap();
        let (before, after) = (got.before.unwrap(), got.after.unwrap());
        assert_eq!(before.0.len(), before.1.len() / 4 + 2, "still a cubic");
        same(&cvs, &before, 2.0, 2.75);
        same(&cvs, &after, 5.0, 6.0);
        assert!(gap(got.line[0], whole.point(2.75)) < 1e-12);
        assert!(gap(got.line[1], whole.point(5.0)) < 1e-12);
    }
}

#[test]
fn a_part_that_reaches_an_end_leaves_one_piece_or_only_the_line() {
    let cvs = cubic();
    let insert = |a, b| insert_line(4, true, &KNOTS, &cvs, false, a, b, 1e-9).unwrap();
    let start = insert(2.0, 5.0);
    assert!(start.before.is_none() && start.after.is_some());
    assert!(gap(start.line[0], [0., 0., 0.]) < 1e-12);
    let end = insert(3.5, 6.0);
    assert!(end.before.is_some() && end.after.is_none());
    assert!(gap(end.line[1], [-4., 1., 0.]) < 1e-12);
    let both = insert(2.0, 6.0);
    assert!(both.before.is_none() && both.after.is_none());
}

/// The order of the picks chooses which part of a closed curve becomes the line.
#[test]
fn closed_curve_loses_the_part_from_the_first_pick_to_the_second() {
    let cvs = loop_cubic();
    let whole = Nurbs::new(4, &KNOTS, &cvs, true).unwrap();
    // (from, to, kept domain): the kept piece runs from `to` round to `from`.
    for (from, to, a, b) in [(3.0, 5.0, 5.0, 7.0), (5.0, 3.0, 3.0, 5.0)] {
        let got = insert_line(4, true, &KNOTS, &cvs, true, from, to, 1e-9).unwrap();
        let kept = got.before.unwrap();
        assert!(got.after.is_none());
        assert_eq!((kept.0[2], kept.0[kept.0.len() - 3]), (a, b));
        same(&cvs, &kept, a, b);
        assert!(gap(got.line[0], whole.point(from)) < 1e-12);
        assert!(gap(got.line[1], whole.point(to)) < 1e-12);
    }
}

#[test]
fn refuses_one_point_twice_and_parameters_off_the_curve() {
    let (open, closed) = (cubic(), loop_cubic());
    let get = |cvs: &[f64], is_closed, a, b| {
        insert_line(4, true, &KNOTS, cvs, is_closed, a, b, 1e-9).map(|_| ())
    };
    assert_eq!(get(&open, false, 3.0, 3.0), Err(SubCrvError::Coincident));
    // Both ends of a closed curve are one point.
    assert_eq!(get(&closed, true, 2.0, 6.0), Err(SubCrvError::Coincident));
    // Two parameters closer than the tolerance are one point.
    assert_eq!(
        get(&open, false, 3.0, 3.0 + 1e-12),
        Err(SubCrvError::Coincident)
    );
    assert_eq!(get(&open, false, 1.0, 3.0), Err(SubCrvError::OutOfDomain));
    assert_eq!(get(&open, false, 3.0, 6.5), Err(SubCrvError::OutOfDomain));
    assert_eq!(
        get(&open, false, f64::NAN, 3.0),
        Err(SubCrvError::OutOfDomain)
    );
    assert_eq!(get(&open[..12], false, 3.0, 4.0), Err(SubCrvError::Domain));
}
