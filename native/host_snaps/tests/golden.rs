// SPDX-License-Identifier: GPL-3.0-or-later
//! Golden cases ported from the app's snap tests (spike/test_osnap.py,
//! selection_core static/dynamic snap tests), re-run on EXACT NURBS inputs, plus
//! inputs that only exact evaluation can pass (a rational circle, a cubic).
use narwhal_host_snaps::*;
use std::f64::consts::FRAC_PI_2;

/// Top view: 1 world unit = 10 px, world origin at pixel (500, 500), y up on screen.
fn top() -> View {
    let s = 10.0 / 500.0; // clip = world * s  -> pixel = 500 + 500*clip
    View {
        matrix: [s, 0., 0., 0., 0., s, 0., 0., 0., 0., 0., 0., 0., 0., 0., 1.],
        x0: 0.,
        y0: 0.,
        width: 1000.,
        height: 1000.,
    }
}
fn px(v: &View, p: [f64; 3]) -> [f64; 2] {
    v.project(p).unwrap()
}
fn ask(
    sn: &Snapper,
    at: [f64; 3],
    modes: &[Mode],
    radius_px: f64,
    base: Option<P3>,
) -> Option<Snap> {
    let v = top();
    sn.query(&Query {
        view: &v,
        mouse: px(&v, at),
        cplane: CPlane::WORLD_XY,
        modes: Modes::of(modes),
        radius_px,
        base,
        snap_to_locked: false,
        project: false,
    })
    .unwrap()
}
fn snapper(curves: Vec<Geometry>) -> Snapper {
    let mut s = Snapper::new();
    for (i, g) in curves.into_iter().enumerate() {
        s.push(Target::new(i as u128 + 1, 0, g, false).unwrap());
    }
    s
}
fn line(a: P3, b: P3) -> Geometry {
    Geometry::Curve(Curve::line(a, b).unwrap())
}
fn poly(p: &[P3]) -> Geometry {
    Geometry::Curve(Curve::polyline(p).unwrap())
}
fn circle(c: P3, r: f64) -> Geometry {
    Geometry::Curve(Curve::circle(c, [1., 0., 0.], [0., 1., 0.], r).unwrap())
}
fn close(a: P3, b: P3, tol: f64) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() <= tol)
}
#[track_caller]
fn is(s: Option<Snap>, mode: Mode, p: P3) {
    let s = s.unwrap_or_else(|| panic!("no snap, wanted {mode:?} {p:?}"));
    assert_eq!(s.mode, mode, "{s:?}");
    assert!(close(s.point, p, 1e-9), "{:?} != {p:?}", s.point);
}
/// Radius in px for a world radius of r (10 px per unit).
fn r(world: f64) -> f64 {
    world * 10.0
}

// -- settings (test_osnap.py "the Osnap control") ---------------------------------

#[test]
fn settings_match_the_osnap_control() {
    let names: Vec<&str> = Mode::ALL.iter().map(|m| m.label()).collect();
    assert_eq!(
        names,
        ["Cen", "End", "Int", "Knot", "Mid", "Near", "Perp", "Point", "Quad", "Tan", "Vertex"]
    );
    assert_eq!(Mode::parse("end"), Some(Mode::End));
    assert_eq!(Mode::parse("CEN"), Some(Mode::Cen));
    assert_eq!(Mode::parse("Nope"), None);
    let d = Settings::default();
    assert_eq!(d.radius_px, 10.0);
    assert!(!d.enabled.contains(Mode::Near));
    assert_eq!(
        d.enabled,
        Modes::of(&[Mode::Cen, Mode::End, Mode::Mid, Mode::Point, Mode::Quad])
    );
    assert!(!d.snap_to_locked && !d.disabled && !d.project);

    let mut s = Settings {
        enabled: Modes::of(&[Mode::End, Mode::Mid]),
        ..Settings::default()
    };
    assert_eq!(s.active(false, false), Modes::of(&[Mode::End, Mode::Mid]));
    s.disabled = true;
    assert_eq!(
        s.active(false, false),
        Modes::NONE,
        "Disable suspends every snap"
    );
    assert_eq!(
        s.active(true, false),
        Modes::of(&[Mode::End, Mode::Mid]),
        "Alt inverts Disable"
    );
    s.disabled = false;
    assert_eq!(
        s.active(true, false),
        Modes::NONE,
        "Alt with Disable off suspends"
    );
    s.only(Mode::Mid);
    assert_eq!(
        s.active(false, false),
        Modes::of(&[Mode::Mid]),
        "right-click enables only that snap"
    );
    assert!(s.toggle(Mode::End));
    assert!(!s.toggle(Mode::End));
    s.enabled = Modes::of(&[Mode::End, Mode::Tan, Mode::Perp]);
    assert_eq!(
        s.active(false, true),
        Modes::of(&[Mode::End]),
        "Perp/Tan never on a first point"
    );
    assert_eq!(
        s.active(false, false),
        Modes::of(&[Mode::End, Mode::Perp, Mode::Tan])
    );
}

// -- End -------------------------------------------------------------------------

#[test]
fn end_ends_interior_polyline_vertices_and_seam() {
    let s = snapper(vec![line([0., 0., 0.], [10., 0., 0.])]);
    is(
        ask(&s, [0.4, 0.3, 0.], &[Mode::End], r(1.), None),
        Mode::End,
        [0., 0., 0.],
    );
    is(
        ask(&s, [9.6, 0.2, 0.], &[Mode::End], r(1.), None),
        Mode::End,
        [10., 0., 0.],
    );
    assert!(
        ask(&s, [0.4, 0.3, 0.], &[Mode::End], r(0.1), None).is_none(),
        "outside the radius"
    );
    let p = snapper(vec![poly(&[[0., 0., 0.], [5., 0., 0.], [5., 5., 0.]])]);
    is(
        ask(&p, [4.8, 0.2, 0.], &[Mode::End], r(1.), None),
        Mode::End,
        [5., 0., 0.],
    );
    // closed circle: one seam End at its start (r, 0), nothing at the opposite side
    let c = snapper(vec![circle([3., 4., 0.], 2.)]);
    is(
        ask(&c, [5.1, 4.1, 0.], &[Mode::End], r(0.5), None),
        Mode::End,
        [5., 4., 0.],
    );
    assert!(ask(&c, [1., 4., 0.], &[Mode::End], r(0.5), None).is_none());
}

#[test]
fn radius_is_inclusive_in_pixels() {
    // selection_core witness: exactly radius px away is accepted
    let mut s = Snapper::new();
    s.push(Target::new(1, 0, Geometry::Point([1., 0., 0.]), false).unwrap());
    let snap = ask(&s, [0., 0., 0.], &[Mode::Point], 10.0, None).unwrap();
    assert_eq!(snap.distance_px, 10.0);
    assert!(ask(&s, [0., 0., 0.], &[Mode::Point], 9.999, None).is_none());
}

// -- Mid -------------------------------------------------------------------------

#[test]
fn mid_of_line_segments_closed_polyline_and_arc_length() {
    let s = snapper(vec![line([0., 0., 0.], [10., 0., 0.])]);
    is(
        ask(&s, [5., 0.3, 0.], &[Mode::Mid], r(1.), None),
        Mode::Mid,
        [5., 0., 0.],
    );
    // second segment's midpoint of a polyline
    let p = snapper(vec![poly(&[[0., 0., 0.], [5., 0., 0.], [5., 5., 0.]])]);
    is(
        ask(&p, [5.2, 2.5, 0.], &[Mode::Mid], r(1.), None),
        Mode::Mid,
        [5., 2.5, 0.],
    );
    // vertices 0, 2, 10 on X: whole-curve Mid is by arc length (5), not the middle vertex
    let u = snapper(vec![poly(&[[0., 0., 0.], [2., 0., 0.], [10., 0., 0.]])]);
    is(
        ask(&u, [5.1, 0., 0.], &[Mode::Mid], r(0.5), None),
        Mode::Mid,
        [5., 0., 0.],
    );
    // closed triangle (0,0)-(2,0)-(2,2)-(0,0): closing segment midpoint (1,1)
    let t = snapper(vec![poly(&[
        [0., 0., 0.],
        [2., 0., 0.],
        [2., 2., 0.],
        [0., 0., 0.],
    ])]);
    is(
        ask(&t, [1.05, 1., 0.], &[Mode::Mid], r(0.3), None),
        Mode::Mid,
        [1., 1., 0.],
    );
}

#[test]
fn mid_of_exact_arc_is_on_the_arc() {
    // a quarter circle (rational quadratic): Mid at 45 degrees, exactly on the arc.
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let c = Curve::new(
        3,
        vec![0., 0., 1., 1.],
        vec![2., 0., 0., 1., 2. * w, 2. * w, 0., w, 0., 2., 0., 1.],
        true,
    )
    .unwrap();
    let s = snapper(vec![Geometry::Curve(c)]);
    let want = [2. * w, 2. * w, 0.];
    is(ask(&s, want, &[Mode::Mid], r(0.2), None), Mode::Mid, want);
    // the app's chord midpoint of the two ends (1,1,0) is NOT offered
    assert!(ask(&s, [1., 1., 0.], &[Mode::Mid], r(0.2), None).is_none());
}

// -- Cen -------------------------------------------------------------------------

#[test]
fn cen_of_circle_arc_ellipse_and_closed_polyline() {
    let c = snapper(vec![circle([2., 3., 0.], 2.)]);
    is(
        ask(&c, [2.1, 3.1, 0.], &[Mode::Cen], r(1.), None),
        Mode::Cen,
        [2., 3., 0.],
    );
    // ellipse: circle CVs scaled 3x in X (still an exact rational ellipse)
    let e = Curve::circle([1., 1., 0.], [1., 0., 0.], [0., 1., 0.], 1.).unwrap();
    let mut s = Snapper::new();
    let stretched = scale_x(&e, 3.0, [1., 1., 0.]);
    s.push(Target::new(1, 0, Geometry::Curve(stretched), false).unwrap());
    is(
        ask(&s, [1.1, 1., 0.], &[Mode::Cen], r(0.5), None),
        Mode::Cen,
        [1., 1., 0.],
    );
    // closed square: corner average, closing duplicate not double-counted
    let sq = snapper(vec![poly(&[
        [-5., -3., 0.],
        [0., -3., 0.],
        [0., 0., 0.],
        [-5., 0., 0.],
        [-5., -3., 0.],
    ])]);
    is(
        ask(&sq, [-2.5, -1.4, 0.], &[Mode::Cen], r(0.5), None),
        Mode::Cen,
        [-2.5, -1.5, 0.],
    );
    // an open line or a free-form cubic has no centre (never invented)
    let n = snapper(vec![line([0., 0., 0.], [1., 0., 0.]), cubic()]);
    for at in [[0.5, 0., 0.], [0.1, 0., 0.]] {
        assert!(ask(&n, at, &[Mode::Cen], r(50.), None).is_none());
    }
}

/// x -> c + k (x - c) on every CV: an exact affine image of the circle (an ellipse).
fn scale_x(c: &Curve, k: f64, center: P3) -> Curve {
    // rebuild from the known 9-CV circle form
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let dirs = [
        (1., 0., 1.),
        (1., 1., w),
        (0., 1., 1.),
        (-1., 1., w),
        (-1., 0., 1.),
        (-1., -1., w),
        (0., -1., 1.),
        (1., -1., w),
        (1., 0., 1.),
    ];
    let _ = c;
    let mut cvs = vec![];
    for (a, b, wt) in dirs {
        let p = [center[0] + k * a, center[1] + b, 0.];
        cvs.extend_from_slice(&[p[0] * wt, p[1] * wt, 0., wt]);
    }
    let h = FRAC_PI_2;
    Curve::new(
        3,
        vec![0., 0., h, h, 2. * h, 2. * h, 3. * h, 3. * h, 4. * h, 4. * h],
        cvs,
        true,
    )
    .unwrap()
}

/// A non-uniform cubic with interior knots 1 and 2 (domain 0..3).
fn cubic_curve() -> Curve {
    let pts = [
        [0., 0., 0.],
        [1., 2., 0.],
        [2., -1., 0.],
        [3., 2., 0.],
        [4., 0., 0.],
        [5., 1., 0.],
    ];
    Curve::new(
        4,
        vec![0., 0., 0., 1., 2., 3., 3., 3.],
        pts.iter()
            .flat_map(|p: &[f64; 3]| [p[0], p[1], p[2], 1.])
            .collect(),
        false,
    )
    .unwrap()
}
fn cubic() -> Geometry {
    Geometry::Curve(cubic_curve())
}

// -- Quad ------------------------------------------------------------------------

#[test]
fn quad_of_circle_on_world_and_rotated_cplane() {
    let s = snapper(vec![circle([0., 0., 0.], 2.)]);
    for q in [[2., 0., 0.], [0., 2., 0.], [-2., 0., 0.], [0., -2., 0.]] {
        is(ask(&s, q, &[Mode::Quad], r(0.3), None), Mode::Quad, q);
    }
    // rotated 45 degrees: the extremes move to the diagonals, exactly on the circle
    let h = std::f64::consts::FRAC_1_SQRT_2;
    let v = top();
    let cp = CPlane {
        origin: [0.; 3],
        x: [h, h, 0.],
        y: [-h, h, 0.],
    };
    let want = [2. * h, 2. * h, 0.];
    let snap = s
        .query(&Query {
            view: &v,
            mouse: px(&v, want),
            cplane: cp,
            modes: Modes::of(&[Mode::Quad]),
            radius_px: 3.,
            base: None,
            snap_to_locked: false,
            project: false,
        })
        .unwrap()
        .unwrap();
    assert!(close(snap.point, want, 1e-12), "{:?}", snap.point);
}

#[test]
fn quad_polyline_rotated_cplane_order() {
    // selection_core witness: (0,0),(4,0),(0,4),(3,3) on a 45-degree cplane gives
    // u-min (0,0), u-max (3,3), v-min (4,0), v-max (0,4).
    let s = snapper(vec![poly(&[
        [0., 0., 0.],
        [4., 0., 0.],
        [0., 4., 0.],
        [3., 3., 0.],
    ])]);
    let h = std::f64::consts::FRAC_1_SQRT_2;
    let cp = CPlane {
        origin: [0.; 3],
        x: [h, h, 0.],
        y: [-h, h, 0.],
    };
    let v = top();
    let mut got = vec![];
    for p in [
        [0., 0., 0.],
        [3., 3., 0.],
        [4., 0., 0.],
        [0., 4., 0.],
        [2., 2., 0.],
    ] {
        let q = Query {
            view: &v,
            mouse: px(&v, p),
            cplane: cp,
            modes: Modes::of(&[Mode::Quad]),
            radius_px: 1.,
            base: None,
            snap_to_locked: false,
            project: false,
        };
        got.push(s.query(&q).unwrap().map(|s| s.point));
    }
    assert_eq!(
        got,
        vec![
            Some([0., 0., 0.]),
            Some([3., 3., 0.]),
            Some([4., 0., 0.]),
            Some([0., 4., 0.]),
            None
        ]
    );
}

// -- Knot ------------------------------------------------------------------------

#[test]
fn knot_interior_knots_not_ends() {
    let c = cubic_curve();
    let (k1, k2) = (c.point_at(1.), c.point_at(2.));
    let s = snapper(vec![cubic()]);
    is(ask(&s, k1, &[Mode::Knot], r(0.2), None), Mode::Knot, k1);
    is(ask(&s, k2, &[Mode::Knot], r(0.2), None), Mode::Knot, k2);
    assert!(
        ask(&s, k2, &[Mode::End], r(0.2), None).is_none(),
        "a knot is not an End"
    );
    assert!(
        ask(&s, [0., 0., 0.], &[Mode::Knot], r(0.2), None).is_none(),
        "ends are not knots"
    );
    let l = snapper(vec![line([0., 0., 0.], [10., 0., 0.])]);
    assert!(
        ask(&l, [5., 0., 0.], &[Mode::Knot], r(5.), None).is_none(),
        "a line has no interior knot"
    );
}

// -- Point / Vertex --------------------------------------------------------------

#[test]
fn point_and_vertex() {
    let mut s = Snapper::new();
    s.push(Target::new(1, 0, Geometry::Point([7., 8., 9.]), false).unwrap());
    s.push(
        Target::new(
            2,
            0,
            Geometry::MeshVertices(vec![[20., 0., 0.], [21., 0., 0.]]),
            false,
        )
        .unwrap(),
    );
    is(
        ask(&s, [7.1, 8.1, 0.], &[Mode::Point], r(1.), None),
        Mode::Point,
        [7., 8., 9.],
    );
    assert!(
        ask(&s, [7.1, 8.1, 0.], &[Mode::End], r(1.), None).is_none(),
        "a point object is not an End"
    );
    is(
        ask(&s, [21.1, 0., 0.], &[Mode::Vertex], r(0.5), None),
        Mode::Vertex,
        [21., 0., 0.],
    );
    assert!(
        ask(&s, [21.1, 0., 0.], &[Mode::Point], r(0.5), None).is_none(),
        "mesh vertices are Vertex, not Point"
    );
}

// -- Near ------------------------------------------------------------------------

#[test]
fn near_is_a_fallback_and_exact_on_the_curve() {
    let s = snapper(vec![line([0., 0., 0.], [10., 0., 0.])]);
    is(
        ask(&s, [0.4, 0.3, 0.], &[Mode::End, Mode::Near], r(1.), None),
        Mode::End,
        [0., 0., 0.],
    );
    is(
        ask(&s, [5., 0.3, 0.], &[Mode::End, Mode::Near], r(0.5), None),
        Mode::Near,
        [5., 0., 0.],
    );
    // on a circle, Near lies ON the exact circle (a chord would be inside it)
    let c = snapper(vec![circle([0., 0., 0.], 2.)]);
    let a: f64 = 0.3;
    let snap = ask(
        &c,
        [2.05 * a.cos(), 2.05 * a.sin(), 0.],
        &[Mode::Near],
        r(0.5),
        None,
    )
    .unwrap();
    let rr = (snap.point[0].powi(2) + snap.point[1].powi(2)).sqrt();
    assert!((rr - 2.).abs() < 1e-12, "radius {rr}");
    assert!((snap.point[1].atan2(snap.point[0]) - a).abs() < 1e-7);
}

// -- Perp / Tan ------------------------------------------------------------------

#[test]
fn perp_from_base_excludes_end_feet() {
    let s = snapper(vec![line([0., 0., 0.], [10., 0., 0.])]);
    is(
        ask(&s, [4., 0.1, 0.], &[Mode::Perp], r(1.), Some([4., 3., 0.])),
        Mode::Perp,
        [4., 0., 0.],
    );
    assert!(ask(&s, [0., 0., 0.], &[Mode::Perp], r(1.), Some([0., 3., 0.])).is_none());
    assert!(
        ask(&s, [4., 0., 0.], &[Mode::Perp], r(1.), None).is_none(),
        "needs a previous point"
    );
    // circle: the perpendicular feet from an outside point are on the line to the centre
    let c = snapper(vec![circle([0., 0., 0.], 2.)]);
    is(
        ask(
            &c,
            [-2., 0.1, 0.],
            &[Mode::Perp],
            r(0.5),
            Some([5., 0., 0.]),
        ),
        Mode::Perp,
        [-2., 0., 0.],
    );
}

#[test]
fn tan_to_exact_circle() {
    // from (4,0) the tangent points of the circle r=2 at the origin are (1, +-sqrt 3)
    let c = snapper(vec![circle([0., 0., 0.], 2.)]);
    let t = [1., 3f64.sqrt(), 0.];
    is(
        ask(&c, t, &[Mode::Tan], r(0.3), Some([4., 0., 0.])),
        Mode::Tan,
        t,
    );
    let b = [1., -(3f64.sqrt()), 0.];
    is(
        ask(&c, b, &[Mode::Tan], r(0.3), Some([4., 0., 0.])),
        Mode::Tan,
        b,
    );
    assert!(
        ask(&c, t, &[Mode::Tan], r(0.3), None).is_none(),
        "needs a previous point"
    );
    let l = snapper(vec![line([0., 0., 0.], [10., 0., 0.])]);
    assert!(ask(&l, [0., 0., 0.], &[Mode::Tan], r(1.), Some([0., 1., 0.])).is_none());
}

// -- Int -------------------------------------------------------------------------

#[test]
fn int_where_two_curves_cross() {
    let s = snapper(vec![
        line([0., 0., 0.], [10., 0., 0.]),
        line([5., -5., 0.], [5., 5., 0.]),
    ]);
    let snap = ask(&s, [5.2, 0.1, 0.], &[Mode::Int], r(2.), None).unwrap();
    assert_eq!(
        (snap.mode, snap.target, snap.other),
        (Mode::Int, 0, Some(1))
    );
    assert!(close(snap.point, [5., 0., 0.], 1e-9));
    let p = snapper(vec![
        poly(&[[0., 0., 0.], [2., 0., 0.], [10., 0., 0.]]),
        line([5., -5., 0.], [5., 5., 0.]),
    ]);
    is(
        ask(&p, [5.2, 0.1, 0.], &[Mode::Int], r(2.), None),
        Mode::Int,
        [5., 0., 0.],
    );
    let par = snapper(vec![
        line([0., 0., 0.], [10., 0., 0.]),
        line([0., 5., 0.], [10., 5., 0.]),
    ]);
    assert!(
        ask(&par, [5., 2.5, 0.], &[Mode::Int], r(5.), None).is_none(),
        "parallel lines"
    );
    let one = snapper(vec![line([0., 0., 0.], [10., 0., 0.])]);
    assert!(
        ask(&one, [5., 0., 0.], &[Mode::Int], r(5.), None).is_none(),
        "no self-intersection"
    );
    is(
        ask(&s, [0.2, 0.05, 0.], &[Mode::End, Mode::Int], r(6.), None),
        Mode::End,
        [0., 0., 0.],
    );
    // line through an exact circle: x = 1 meets r=2 at (1, +-sqrt 3), on the circle
    let lc = snapper(vec![
        circle([0., 0., 0.], 2.),
        line([1., -5., 0.], [1., 5., 0.]),
    ]);
    is(
        ask(&lc, [1., 1.7, 0.], &[Mode::Int], r(0.3), None),
        Mode::Int,
        [1., 3f64.sqrt(), 0.],
    );
}

// -- choice, locking, projection, perspective ------------------------------------

#[test]
fn ties_and_distance() {
    // End beats Mid at equal distance; the genuinely closer Mid beats End.
    let s = snapper(vec![
        line([0., 0., 0.], [2., 0., 0.]),
        line([2., 0., 0.], [4., 0., 0.]),
    ]);
    let a = ask(&s, [2., 0.1, 0.], &[Mode::End, Mode::Mid], r(1.), None).unwrap();
    assert_eq!(
        (a.mode, a.target),
        (Mode::End, 0),
        "first target on an exact tie"
    );
    let e = snapper(vec![line([0., 0., 0.], [2., 0., 0.])]);
    is(
        ask(&e, [1., 1., 0.], &[Mode::End, Mode::Mid], r(10.), None),
        Mode::Mid,
        [1., 0., 0.],
    );
    // Cen is before End in the order: a circle centred on a line end at a tie -> Cen
    let t = snapper(vec![
        line([0., 0., 0.], [5., 0., 0.]),
        circle([0., 0., 0.], 3.),
    ]);
    is(
        ask(&t, [0., 0.1, 0.], &[Mode::End, Mode::Cen], r(1.), None),
        Mode::Cen,
        [0., 0., 0.],
    );
    assert!(ask(
        &e,
        [50., 50., 0.],
        &[Mode::End, Mode::Mid, Mode::Near],
        r(1.),
        None
    )
    .is_none());
    assert!(ask(&e, [0., 0., 0.], &[], r(1.), None).is_none());
}

#[test]
fn locked_targets_need_snap_to_locked() {
    let mut s = Snapper::new();
    s.push(Target::new(1, 0, line([0., 0., 0.], [10., 0., 0.]), true).unwrap());
    let v = top();
    let mut q = Query {
        view: &v,
        mouse: px(&v, [0., 0., 0.]),
        cplane: CPlane::WORLD_XY,
        modes: Modes::of(&[Mode::End]),
        radius_px: 5.,
        base: None,
        snap_to_locked: false,
        project: false,
    };
    assert!(s.query(&q).unwrap().is_none());
    q.snap_to_locked = true;
    assert!(s.query(&q).unwrap().is_some());
}

#[test]
fn project_drops_onto_cplane_without_moving_the_object_point() {
    let mut s = Snapper::new();
    s.push(Target::new(1, 0, Geometry::Point([5., 7., 3.]), false).unwrap());
    let v = top();
    let mut q = Query {
        view: &v,
        mouse: px(&v, [5., 7., 0.]),
        cplane: CPlane::WORLD_XY,
        modes: Modes::of(&[Mode::Point]),
        radius_px: 5.,
        base: None,
        snap_to_locked: false,
        project: true,
    };
    let a = s.query(&q).unwrap().unwrap();
    assert_eq!((a.point, a.on_object), ([5., 7., 0.], [5., 7., 3.]));
    q.cplane = CPlane {
        origin: [0.; 3],
        x: [1., 0., 0.],
        y: [0., 0., 1.],
    }; // World Front
    assert_eq!(s.query(&q).unwrap().unwrap().point, [5., 0., 3.]);
}

#[test]
fn screen_space_off_plane_targets_and_perspective() {
    // a line end at z=10 directly under the cursor in Top still snaps (pixels, not world)
    let s = snapper(vec![line([0., 0., 10.], [10., 0., 10.])]);
    is(
        ask(&s, [0.1, 0., 0.], &[Mode::End], 2., None),
        Mode::End,
        [0., 0., 10.],
    );
    // perspective: eye at z=10 looking down -Z; clip w = 10 - z
    let v = View {
        matrix: [
            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 0., 0., 0., 0., -1., 10.,
        ],
        x0: 0.,
        y0: 0.,
        width: 100.,
        height: 100.,
    };
    // (5,0,5) projects to x = 50 + 50*5/5 = 100; behind-the-eye points never project
    assert_eq!(v.project([5., 0., 5.]), Some([100., 50.]));
    assert_eq!(v.project([0., 0., 11.]), None);
    let t = snapper(vec![line([5., 0., 5.], [5., 5., 0.])]);
    let q = Query {
        view: &v,
        mouse: [99., 50.],
        cplane: CPlane::WORLD_XY,
        modes: Modes::of(&[Mode::End]),
        radius_px: 2.,
        base: None,
        snap_to_locked: false,
        project: false,
    };
    is(t.query(&q).unwrap(), Mode::End, [5., 0., 5.]);
}

#[test]
fn malformed_input_is_refused_by_name() {
    assert_eq!(
        Curve::new(3, vec![0., 1.], vec![0.; 8], false),
        Err(CurveRefusal::Malformed)
    );
    assert_eq!(
        Curve::new(2, vec![0., f64::NAN], vec![0.; 8], false),
        Err(CurveRefusal::NonFinite)
    );
    assert_eq!(
        Curve::new(2, vec![1., 1.], vec![0., 0., 0., 1., 1., 0., 0., 1.], false),
        Err(CurveRefusal::EmptyDomain)
    );
    assert!(Target::new(1, 0, Geometry::Point([f64::NAN, 0., 0.]), false).is_err());
    let s = snapper(vec![line([0., 0., 0.], [1., 0., 0.])]);
    let v = top();
    let q = Query {
        view: &v,
        mouse: [f64::NAN, 0.],
        cplane: CPlane::WORLD_XY,
        modes: Modes::of(&[Mode::End]),
        radius_px: 5.,
        base: None,
        snap_to_locked: false,
        project: false,
    };
    assert_eq!(s.query(&q), Err(QueryError::InvalidMouse));
    let q2 = Query {
        radius_px: -1.,
        mouse: [0., 0.],
        ..q
    };
    assert_eq!(s.query(&q2), Err(QueryError::InvalidRadius));
}

// -- second pass: ellipse axis Quads, control points, self Int, one-shot, SmartTrack ----

/// An ellipse with semi-axes 3 (along u) and 1 (along v), rotated by `ang`.
fn ellipse(ang: f64) -> Geometry {
    let (c, s) = (ang.cos(), ang.sin());
    let u = [c, s, 0.];
    let v = [-s, c, 0.];
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let dirs = [
        (1., 0., 1.),
        (1., 1., w),
        (0., 1., 1.),
        (-1., 1., w),
        (-1., 0., 1.),
        (-1., -1., w),
        (0., -1., 1.),
        (1., -1., w),
        (1., 0., 1.),
    ];
    let mut cvs = vec![];
    for (a, b, wt) in dirs {
        let p = [3. * a * u[0] + b * v[0], 3. * a * u[1] + b * v[1], 0.];
        cvs.extend_from_slice(&[p[0] * wt, p[1] * wt, 0., wt]);
    }
    let h = FRAC_PI_2;
    Geometry::Curve(
        Curve::new(
            3,
            vec![0., 0., h, h, 2. * h, 2. * h, 3. * h, 3. * h, 4. * h, 4. * h],
            cvs,
            true,
        )
        .unwrap(),
    )
}

#[test]
fn oblique_ellipse_adds_axis_end_quads() {
    let a: f64 = 0.5;
    let s = snapper(vec![ellipse(a)]);
    let major = [3. * a.cos(), 3. * a.sin(), 0.];
    let minor = [-a.sin(), a.cos(), 0.];
    is(ask(&s, major, &[Mode::Quad], 2., None), Mode::Quad, major);
    is(ask(&s, minor, &[Mode::Quad], 2., None), Mode::Quad, minor);
    // a circle offers only the four CPlane extremes, nothing on its 45-degree points
    let h = std::f64::consts::FRAC_1_SQRT_2;
    let c = snapper(vec![circle([0., 0., 0.], 2.)]);
    assert!(ask(&c, [2. * h, 2. * h, 0.], &[Mode::Quad], 2., None).is_none());
}

#[test]
fn displayed_control_points_are_point_snaps() {
    let mut s = Snapper::new();
    let mut t = Target::new(1, 0, cubic(), false).unwrap();
    assert!(Target::new(1, 0, cubic(), false)
        .unwrap()
        .set_control_points(vec![[f64::NAN, 0., 0.]])
        .is_err());
    let s0 = {
        let mut s0 = Snapper::new();
        s0.push(t.clone());
        s0
    };
    assert!(
        ask(&s0, [1., 2., 0.], &[Mode::Point], 2., None).is_none(),
        "hidden CVs offer nothing"
    );
    t.set_control_points(vec![[1., 2., 0.], [2., -1., 0.]])
        .unwrap();
    s.push(t);
    is(
        ask(&s, [1., 2.1, 0.], &[Mode::Point], 2., None),
        Mode::Point,
        [1., 2., 0.],
    );
}

#[test]
fn int_finds_a_curve_crossing_itself() {
    // a degree-1 bow tie: (0,0)->(4,4)->(4,0)->(0,4) crosses itself at (2,2)
    let s = snapper(vec![poly(&[
        [0., 0., 0.],
        [4., 4., 0.],
        [4., 0., 0.],
        [0., 4., 0.],
    ])]);
    let snap = ask(&s, [2.1, 2., 0.], &[Mode::Int], 3., None).unwrap();
    assert_eq!((snap.mode, snap.other), (Mode::Int, Some(0)));
    assert!(close(snap.point, [2., 2., 0.], 1e-9), "{:?}", snap.point);
    // a closed circle's seam is not a self-intersection
    let c = snapper(vec![circle([0., 0., 0.], 2.)]);
    assert!(ask(&c, [2., 0., 0.], &[Mode::Int], 5., None).is_none());
}

#[test]
fn one_shot_applies_to_the_next_pick_only() {
    let mut st = Settings::default();
    assert_eq!(st.one_shot("mid"), Some(Mode::Mid));
    assert_eq!(
        st.active(false, false),
        Modes::of(&[Mode::Mid]),
        "only the one-shot applies"
    );
    st.disabled = true;
    assert_eq!(st.active(false, false), Modes::of(&[Mode::Mid]));
    st.picked();
    assert_eq!(
        st.active(false, false),
        Modes::NONE,
        "spent; Disable is back in charge"
    );
    assert_eq!(st.one_shot("bogus"), None);
    st.one_shot("Tan");
    assert_eq!(
        st.active(false, true),
        Modes::NONE,
        "Tan never on a first point"
    );
}

#[test]
fn smarttrack_capture_limit_and_tracking() {
    let mut t = SmartTrack::new(2);
    assert!(
        !t.hover_capture([9., 9., 0.], Mode::Near),
        "Near does not auto-capture"
    );
    assert!(t.hover_capture([0., 0., 0.], Mode::End));
    assert!(t.capture([5., 3., 0.]));
    assert!(t.capture([7., 7., 0.]));
    assert_eq!(
        t.points(),
        &[[5., 3., 0.], [7., 7., 0.]],
        "oldest dropped at the limit"
    );
    let v = top();
    // near the crossing of (5,3)'s X line and (7,7)'s Y line... i.e. (5,7) or (7,3)
    let s = t
        .track(&v, &CPlane::WORLD_XY, px(&v, [5.1, 6.9, 0.]), 5.)
        .unwrap();
    assert!(matches!(s.kind, TrackKind::Crossing { .. }));
    assert!(close(s.point, [5., 7., 0.], 1e-12), "{:?}", s.point);
    // along (5,3)'s X line, far from any crossing
    let l = t
        .track(&v, &CPlane::WORLD_XY, px(&v, [20., 3.2, 0.]), 5.)
        .unwrap();
    assert_eq!(l.kind, TrackKind::Line { from: 0 });
    assert!(close(l.point, [20., 3., 0.], 1e-9), "{:?}", l.point);
    t.clear();
    assert!(t.points().is_empty());
    assert_eq!(SmartTrack::unsupported().len(), 5);
}
