//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Acceptance tests for `Offset` with `Cap=Flat` and `Cap=Round` (#511), through
//! `curve_offset::run`, the function the native host calls. Expected areas, centres and radii
//! are worked out by hand from the input; the loop is measured from the result's own control
//! points, not from the offset code.
use narwhal_pure_core::curve_offset::{
    run, Nc, Options, CAP_NONE, KIND_LINE, KIND_NURBS, KIND_POLYLINE,
};
use narwhal_pure_core::nearest::Nurbs;
use narwhal_pure_core::offset_corners::{CAP_FLAT, CAP_ROUND, CORNER_SHARP};
use std::f64::consts::{FRAC_1_SQRT_2, PI};

type P3 = [f64; 3];
const CLOSED: &str = "Offset: Cap cannot be applied to a closed curve";
const L: [P3; 3] = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]];

fn opts(cap: u32) -> Options {
    Options {
        corner: CORNER_SHARP,
        cap,
        loose: false,
        trim: true,
        tolerance: 1e-3,
    }
}

fn polyline(pts: &[P3]) -> Nc {
    Nc {
        kind: KIND_POLYLINE,
        degree: 1,
        rational: false,
        knots: (0..pts.len()).map(|i| i as f64).collect(),
        cvs: pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
    }
}

fn line() -> Nc {
    Nc {
        kind: KIND_LINE,
        ..polyline(&L[..2])
    }
}

/// A full circle of radius 2 about the origin: 9 control points, degree 2, rational.
fn circle() -> Nc {
    let w = FRAC_1_SQRT_2;
    let dirs = [
        (1.0, 0.0, 1.0),
        (1.0, 1.0, w),
        (0.0, 1.0, 1.0),
        (-1.0, 1.0, w),
        (-1.0, 0.0, 1.0),
        (-1.0, -1.0, w),
        (0.0, -1.0, 1.0),
        (1.0, -1.0, w),
        (1.0, 0.0, 1.0),
    ];
    Nc {
        kind: KIND_NURBS,
        degree: 2,
        rational: true,
        knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
        cvs: dirs
            .iter()
            .flat_map(|&(x, y, w)| [2.0 * x * w, 2.0 * y * w, 0.0, w])
            .collect(),
    }
}

fn at(c: &Nc, f: f64) -> P3 {
    let view = Nurbs::new(c.degree + 1, &c.knots, &c.cvs, c.rational).unwrap();
    let (t0, t1) = view.domain();
    view.point(t0 + (t1 - t0) * f)
}

fn points(c: &Nc) -> Vec<P3> {
    c.cvs
        .chunks_exact(4)
        .map(|v| [v[0] / v[3], v[1] / v[3], v[2] / v[3]])
        .collect()
}

fn dist(a: P3, b: P3) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

fn unit(a: P3, b: P3) -> P3 {
    let l = dist(a, b);
    [(b[0] - a[0]) / l, (b[1] - a[1]) / l, (b[2] - a[2]) / l]
}

/// Twice the signed area of the triangle `a`, `b`, `c` in XY.
fn turn(a: P3, b: P3, c: P3) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// `cap` is an exact half circle: degree 2, rational, every sample at `r` from `centre`.
fn assert_half_circle(cap: &Nc, centre: P3, r: f64, far: P3) {
    assert_eq!((cap.degree, cap.rational), (2, true));
    for i in 0..=48 {
        let d = dist(at(cap, i as f64 / 48.0), centre);
        assert!((d - r).abs() < 1e-12, "{d} from {centre:?}, not {r}");
    }
    assert!((dist(at(cap, 0.0), at(cap, 1.0)) - 2.0 * r).abs() < 1e-12);
    assert!(dist(at(cap, 0.5), far) < 1e-12, "the cap bulges outward");
}

/// Capped `c`: one closed loop `[side, end cap, side, start cap]`.
fn capped(c: &Nc, both_sides: bool, cap: u32) -> Vec<Nc> {
    let side = Some([5.0, 1.0, 0.0]);
    let mut r = run(c, 1.0, side, both_sides, None, &opts(cap)).unwrap();
    assert_eq!(r.objects.len(), 1, "one joined curve");
    let o = r.objects.remove(0);
    assert_eq!(o.len(), 4);
    for i in 0..4 {
        let gap = dist(at(&o[i], 1.0), at(&o[(i + 1) % 4], 0.0));
        assert!(gap < 1e-12, "joint {i} is open by {gap}");
    }
    o
}

/// The area inside a planar loop of lines and half circles of radius `r`: the polygon
/// through the pieces' corners (and each arc's midpoint) plus the arcs' circular segments.
fn area(o: &[Nc], r: f64) -> f64 {
    let mut pts: Vec<P3> = Vec::new();
    let mut segments = 0.0;
    for c in o {
        if c.rational {
            let (a, m, b) = (at(c, 0.0), at(c, 0.5), at(c, 1.0));
            pts.extend([a, m]);
            segments += turn(a, m, b).signum() * r * r * (PI / 2.0 - 1.0);
        } else {
            let p = points(c);
            pts.extend_from_slice(&p[..p.len() - 1]);
        }
    }
    let twice: f64 = (0..pts.len())
        .map(|i| turn([0.0; 3], pts[i], pts[(i + 1) % pts.len()]))
        .sum();
    (twice / 2.0 + segments).abs()
}

/// The direction of travel is continuous across every joint.
fn assert_g1(o: &[Nc]) {
    for i in 0..o.len() {
        let (a, b) = (points(&o[i]), points(&o[(i + 1) % o.len()]));
        let (out, into) = (unit(a[a.len() - 2], a[a.len() - 1]), unit(b[0], b[1]));
        assert!(dist(out, into) < 1e-9, "joint {i}: {out:?} then {into:?}");
    }
}

#[test]
fn both_sides_flat_joins_the_two_offsets_into_four_lines() {
    let o = capped(&line(), true, CAP_FLAT);
    assert!(o.iter().all(|c| c.degree == 1 && points(c).len() == 2));
    let a = area(&o, 0.0);
    assert!((a - 20.0).abs() < 1e-12, "{a}");
}

#[test]
fn both_sides_round_adds_tangent_half_circles_about_the_line_ends() {
    let o = capped(&line(), true, CAP_ROUND);
    assert_half_circle(&o[1], [10.0, 0.0, 0.0], 1.0, [11.0, 0.0, 0.0]);
    assert_half_circle(&o[3], [0.0, 0.0, 0.0], 1.0, [-1.0, 0.0, 0.0]);
    assert_g1(&o);
    let a = area(&o, 1.0);
    assert!((a - (20.0 + PI)).abs() < 1e-9, "{a}");
}

#[test]
fn one_side_joins_the_original_to_its_offset() {
    let o = capped(&line(), false, CAP_FLAT);
    assert!(dist(at(&o[0], 0.0), L[0]) < 1e-15 && dist(at(&o[0], 1.0), L[1]) < 1e-15);
    let a = area(&o, 0.0);
    assert!((a - 10.0).abs() < 1e-12, "{a}");

    let o = capped(&line(), false, CAP_ROUND);
    assert_half_circle(&o[1], [10.0, 0.5, 0.0], 0.5, [10.5, 0.5, 0.0]);
    assert_half_circle(&o[3], [0.0, 0.5, 0.0], 0.5, [-0.5, 0.5, 0.0]);
    assert_g1(&o);
    let a = area(&o, 0.5);
    assert!((a - (10.0 + PI / 4.0)).abs() < 1e-9, "{a}");
}

/// The two ends of an L face different ways, so each cap must use its own end's direction.
/// A mitred strip of width 2 about a path of length 20 has area 40.
#[test]
fn each_cap_follows_its_own_end_of_a_bent_polyline() {
    let o = capped(&polyline(&L), true, CAP_FLAT);
    let a = area(&o, 0.0);
    assert!((a - 40.0).abs() < 1e-12, "{a}");

    let o = capped(&polyline(&L), true, CAP_ROUND);
    assert_half_circle(&o[1], L[2], 1.0, [10.0, 11.0, 0.0]);
    assert_half_circle(&o[3], L[0], 1.0, [-1.0, 0.0, 0.0]);
    assert_g1(&o);
    let a = area(&o, 1.0);
    assert!((a - (40.0 + PI)).abs() < 1e-9, "{a}");
}

#[test]
fn a_closed_curve_is_refused_by_name_and_only_when_capped() {
    let square = polyline(&[L[0], L[1], L[2], [0.0, 10.0, 0.0], L[0]]);
    for c in [&square, &circle()] {
        for both_sides in [false, true] {
            let side = Some([5.0, 1.0, 0.0]);
            for cap in [CAP_FLAT, CAP_ROUND] {
                let e = run(c, 1.0, side, both_sides, None, &opts(cap)).unwrap_err();
                assert_eq!(e, CLOSED);
            }
            assert!(run(c, 1.0, side, both_sides, None, &opts(CAP_NONE)).is_ok());
        }
    }
}
