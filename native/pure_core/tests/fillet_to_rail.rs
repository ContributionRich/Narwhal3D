// SPDX-License-Identifier: GPL-3.0-or-later
//! `FilletSrfToRail` (#1639): arcs tangent to both surfaces, and the surface of them.
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::fillet_to_rail::{arc, arc_to_curve, surface, Arc, Refusal};

type V3 = [f64; 3];
const UP: V3 = [0.0, 0.0, 1.0];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn far(a: V3, b: V3) -> f64 {
    dot(sub(a, b), sub(a, b)).sqrt()
}

/// The plane through `o` with the unit normal `n`.
fn plane(o: V3, n: V3) -> impl FnMut(V3) -> Option<(V3, V3)> {
    move |q| {
        let h = dot(sub(q, o), n);
        Some(([q[0] - n[0] * h, q[1] - n[1] * h, q[2] - n[2] * h], n))
    }
}

/// The upright cylinder of radius `r` about the Z axis, from below to `top`.
fn cylinder(r: f64, top: f64) -> impl FnMut(V3) -> Option<(V3, V3)> {
    move |q| {
        let d = (q[0] * q[0] + q[1] * q[1]).sqrt();
        let n = [q[0] / d, q[1] / d, 0.0];
        Some(([n[0] * r, n[1] * r, q[2].min(top)], n))
    }
}

/// Both ends of the arc are tangent to the surfaces and every point is on the ball.
fn check(a: &Arc, p: V3, n: V3, m: V3) {
    assert!(far(a.points[0], p) < 1e-12);
    for i in 0..=10 {
        assert!((far(a.point(f64::from(i) / 10.0), a.centre) - a.radius).abs() < 1e-11);
    }
    assert!(dot(sub(a.points[1], a.points[0]), n).abs() < 1e-11);
    assert!(dot(sub(a.points[1], a.points[2]), m).abs() < 1e-11);
}

#[test]
fn two_square_planes_give_the_quarter_circle_of_the_rails_distance() {
    // The floor and the wall x = 0, the rail 2 from the wall.
    let a = arc(
        [2.0, 3.0, 0.0],
        UP,
        100.0,
        &mut plane([0.0; 3], [1.0, 0.0, 0.0]),
    )
    .unwrap();
    check(&a, [2.0, 3.0, 0.0], UP, [1.0, 0.0, 0.0]);
    assert!((a.radius - 2.0).abs() < 1e-12);
    assert!(far(a.points[2], [0.0, 3.0, 2.0]) < 1e-12);
    assert!(far(a.points[1], [0.0, 3.0, 0.0]) < 1e-12);
    assert!((a.weight - 0.5f64.sqrt()).abs() < 1e-12);
}

#[test]
fn a_ball_beside_a_cylinder_touches_it() {
    // The rail 5 from the axis of a cylinder of 3: r = 2 at the height 2.
    let a = arc([0.0, 5.0, 0.0], UP, 100.0, &mut cylinder(3.0, 50.0)).unwrap();
    check(&a, [0.0, 5.0, 0.0], UP, [0.0, 1.0, 0.0]);
    assert!((a.radius - 2.0).abs() < 1e-10, "{a:?}");
    // From within the ball grows towards a round wall: its first contact counts.
    let mut hollow = |q: V3| {
        let d = (q[0] * q[0] + q[2] * q[2]).sqrt();
        let n = [q[0] / d, 0.0, q[2] / d];
        Some(([n[0] * 10.0, q[1], n[2] * 10.0], n))
    };
    let a = arc([6.0, 0.0, 0.0], UP, 100.0, &mut hollow).unwrap();
    // (10 - r)^2 = 36 + r^2.
    assert!((a.radius - 3.2).abs() < 1e-10, "{a:?}");
}

#[test]
fn a_rail_that_reaches_nothing_is_refused() {
    let p = [2.0, 0.0, 0.0];
    let wall = [1.0, 0.0, 0.0];
    let none = |r: Result<Arc, Refusal>| r.unwrap_err();
    // A parallel plane below, and a wall that ends below the contact.
    let e = arc(p, UP, 100.0, &mut plane([0.0, 0.0, -1.0], UP));
    assert_eq!(none(e), Refusal::Unreachable);
    let e = arc([0.0, 5.0, 0.0], UP, 100.0, &mut cylinder(3.0, 1.0));
    assert_eq!(none(e), Refusal::Unreachable);
    // Too large a ball, a rail on the second surface, a plane right above.
    let e = arc(p, UP, 1.0, &mut plane([0.0; 3], wall));
    assert_eq!(none(e), Refusal::Unreachable);
    let e = arc([0.0; 3], UP, 100.0, &mut plane([0.0; 3], wall));
    assert_eq!(none(e), Refusal::Degenerate);
    let e = arc(p, UP, 100.0, &mut plane([0.0, 0.0, 4.0], UP));
    assert_eq!(none(e), Refusal::Degenerate);
}

#[test]
fn planes_and_a_straight_rail_are_exact_with_the_fewest_points() {
    // The rail runs away from the wall: a cone.
    let mut at = |t: f64| {
        let p = [1.0 + 0.2 * t, t, 0.0];
        arc(p, UP, 100.0, &mut plane([0.0; 3], [1.0, 0.0, 0.0]))
    };
    let f = surface(&[0.0, 10.0], 1e-6, &mut at).unwrap();
    assert_eq!((f.degree, &f.knots[..]), (1, &[0.0, 10.0][..]));
    assert_eq!([f.rows[0].len(), f.centres.len()], [2, 2]);
    assert!(far(f.centres[1], [3.0, 10.0, 3.0]) < 1e-12);
    assert!(f.deviation < 1e-12, "{}", f.deviation);
}

#[test]
fn a_round_rail_is_within_the_tolerance_and_measured() {
    // An ellipse on the floor around a cylinder of 3.
    let mut at = |t: f64| {
        let p = [6.0 * t.dcos(), 5.0 * t.dsin(), 0.0];
        arc(p, UP, 100.0, &mut cylinder(3.0, 50.0))
    };
    let mut counts = Vec::new();
    for tolerance in [1e-3, 1e-6] {
        let f = surface(&[0.0, 1.0, 3.0], tolerance, &mut at).unwrap();
        assert!(
            f.deviation <= tolerance && f.deviation > 0.0,
            "{}",
            f.deviation
        );
        // Both ends are the arcs' own.
        for (i, want) in [(0, at(0.0)), (f.rows[0].len() - 1, at(3.0))] {
            let want = want.unwrap();
            for r in 0..3 {
                let h = f.rows[r][i];
                assert!(far([h[0] / h[3], h[1] / h[3], h[2] / h[3]], want.points[r]) < 1e-9);
            }
        }
        assert_eq!((f.degree, f.centres.len()), (3, f.rows[0].len()));
        assert!(far(f.centres[0], at(0.0).unwrap().centre) < 1e-9);
        counts.push(f.rows[0].len());
    }
    assert!(counts[0] < counts[1], "{counts:?}");
}

#[test]
fn what_cannot_be_fitted_is_refused() {
    let mut jump = |t: f64| {
        let x = if t < 0.3 { 1.0 } else { 2.0 };
        arc(
            [x, t, 0.0],
            UP,
            100.0,
            &mut plane([0.0; 3], [1.0, 0.0, 0.0]),
        )
    };
    assert_eq!(surface(&[0.0, 1.0], 1e-9, &mut jump), Err(Refusal::TooFine));
    assert_eq!(surface(&[0.0], 1e-3, &mut jump), Err(Refusal::Invalid));
    assert_eq!(surface(&[1.0, 0.0], 1e-3, &mut jump), Err(Refusal::Invalid));
}

/// #1695: a line at height 1 over the floor and a ball of 2: its centre is 2 high and
/// sqrt(4 - 1) beside the line, on the side asked for.
#[test]
fn a_ball_on_a_curve_touches_the_surface_on_the_side_asked_for() {
    let (c, t) = ([0.0, 4.0, 1.0], [0.0, 1.0, 0.0]);
    for side in [1.0, -1.0] {
        let a = arc_to_curve(c, t, 2.0, side, &mut plane([0.0; 3], UP)).unwrap();
        let x = side * 3f64.sqrt();
        assert!(far(a.centre, [x, 4.0, 2.0]) < 1e-11, "{a:?}");
        assert!(far(a.points[0], [x, 4.0, 0.0]) < 1e-11 && far(a.points[2], c) < 1e-11);
        // From straight down to the line is 60 degrees.
        assert!((a.weight - 0.75f64.sqrt()).abs() < 1e-11);
        assert!(dot(sub(a.points[1], a.points[0]), UP).abs() < 1e-11);
        assert!((far(a.point(0.3), a.centre) - 2.0).abs() < 1e-11);
    }
    // Beside a cylinder of 3: the centre is 5 from its axis.
    let a = arc_to_curve([4.0, 0.0, 1.0], UP, 2.0, 1.0, &mut cylinder(3.0, 50.0)).unwrap();
    assert!(
        (far(a.centre, [0.0, 0.0, 1.0]) - 5.0).abs() < 1e-10,
        "{a:?}"
    );
    assert!(
        (far(a.centre, [4.0, 0.0, 1.0]) - 2.0).abs() < 1e-10,
        "{a:?}"
    );
}

#[test]
fn a_curve_out_of_reach_or_on_the_surface_is_refused() {
    let t = [0.0, 1.0, 0.0];
    let run = |c: V3, r: f64| arc_to_curve(c, t, r, 1.0, &mut plane([0.0; 3], UP)).unwrap_err();
    assert_eq!(run([0.0, 0.0, 5.0], 2.0), Refusal::Unreachable);
    assert_eq!(run([0.0, 0.0, 0.0], 2.0), Refusal::Degenerate);
    // As high as the ball: the arc would be half a circle.
    assert_eq!(run([0.0, 0.0, 4.0], 2.0), Refusal::Degenerate);
    assert_eq!(run([0.0, 0.0, 1.0], 0.0), Refusal::Invalid);
    // The surface ends before the contact.
    let e = arc_to_curve([4.0, 0.0, 60.0], t, 5.0, 1.0, &mut cylinder(3.0, 50.0));
    assert_eq!(e.unwrap_err(), Refusal::Unreachable);
}
