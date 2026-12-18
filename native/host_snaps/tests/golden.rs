use narwhal_host_snaps::*;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
fn target(curve: Curve) -> Target {
    Target {
        object: 42,
        edge: 7,
        curve,
        locked: false,
        visible: true,
    }
}
fn line(a: Point, b: Point) -> Target {
    target(Curve::Line { start: a, end: b })
}
fn circle() -> Target {
    target(Curve::Circle {
        center: [3., 4., 0.],
        x: [1., 0., 0.],
        y: [0., 1., 0.],
        radius: 2.,
        start: 0.,
        sweep: TAU,
    })
}
fn query_at(p: [f64; 2], modes: Vec<Mode>) -> Query {
    Query {
        view: View {
            matrix: [
                1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
            ],
            size: [100., 100.],
        },
        mouse: [50. + 50. * p[0], 50. + 50. * p[1]],
        radius_px: 10.,
        modes,
        base: None,
        cplane_x: [1., 0., 0.],
        cplane_y: [0., 1., 0.],
        snap_to_locked: false,
        tolerance: 1e-9,
    }
}
fn best(ts: &[Target], q: &Query) -> Snap {
    let o = query(ts, q).unwrap();
    assert!(o.unsupported.is_empty(), "{:?}", o.unsupported);
    o.best.unwrap()
}
fn close(a: Point, b: Point) {
    for i in 0..3 {
        assert!((a[i] - b[i]).abs() < 1e-10, "{a:?} != {b:?}");
    }
}
#[test]
fn end_golden_line_and_closed_seam() {
    let a = line([0., 0., 0.], [10., 0., 0.]);
    let s = best(&[a], &query_at([10., 0.], vec![Mode::End]));
    close(s.point, [10., 0., 0.]);
    assert_eq!((s.object, s.edge, s.parameter), (42, 7, Some(1.)));
    let c = circle();
    assert!(query(
        std::slice::from_ref(&c),
        &query_at([1., 4.], vec![Mode::End])
    )
    .unwrap()
    .best
    .is_none());
    close(
        best(&[c], &query_at([5., 4.], vec![Mode::End])).point,
        [5., 4., 0.],
    );
}
#[test]
fn mid_golden_unequal_segments_and_circle_arc() {
    // Existing app witness: samples 0,2,10 must not move the line midpoint to 2.
    close(
        best(
            &[line([0., 0., 0.], [10., 0., 0.])],
            &query_at([5., 0.], vec![Mode::Mid]),
        )
        .point,
        [5., 0., 0.],
    );
    let mut c = circle();
    if let Curve::Circle { sweep, .. } = &mut c.curve {
        *sweep = PI;
    }
    close(
        best(&[c], &query_at([3., 6.], vec![Mode::Mid])).point,
        [3., 6., 0.],
    );
}
#[test]
fn center_and_point_golden() {
    close(
        best(&[circle()], &query_at([3., 4.], vec![Mode::Cen])).point,
        [3., 4., 0.],
    );
    let p = target(Curve::Point([7., 6., 1.]));
    let s = best(&[p], &query_at([7., 6.], Mode::ALL.to_vec()));
    assert_eq!(s.mode, Mode::Point);
    close(s.point, [7., 6., 1.]);
}
#[test]
fn intersection_golden_and_dedup() {
    let ts = [
        line([0., 0., 0.], [10., 0., 0.]),
        line([5., -3., 0.], [5., 3., 0.]),
        line([5., -2., 0.], [5., 2., 0.]),
    ];
    // Third pair is overlapping, explicitly refused; supported hit still returned.
    let o = query(&ts, &query_at([5., 0.], vec![Mode::Int])).unwrap();
    let s = o.best.unwrap();
    close(s.point, [5., 0., 0.]);
    assert_eq!(s.other_target, Some(1));
    assert_eq!(o.unsupported.len(), 1);
}
#[test]
fn line_circle_intersection_and_tangency() {
    let ts = [line([0., 4., 0.], [6., 4., 0.]), circle()];
    close(
        best(&ts, &query_at([1., 4.], vec![Mode::Int])).point,
        [1., 4., 0.],
    );
    let ts = [circle(), line([0., 6., 0.], [6., 6., 0.])];
    close(
        best(&ts, &query_at([3., 6.], vec![Mode::Int])).point,
        [3., 6., 0.],
    );
}
#[test]
fn perpendicular_golden_strict_interior() {
    let ts = [line([0., 0., 0.], [10., 0., 0.])];
    let mut q = query_at([4., 0.], vec![Mode::Perp]);
    q.base = Some([4., 3., 0.]);
    close(best(&ts, &q).point, [4., 0., 0.]);
    q.base = Some([0., 3., 0.]);
    q.mouse = [50., 50.];
    assert!(query(&ts, &q).unwrap().best.is_none());
}
#[test]
fn tangent_exact_circle_not_legacy_diamond_chord() {
    let mut q = query_at([4., 4. + 3.0_f64.sqrt()], vec![Mode::Tan]);
    q.base = Some([7., 4., 0.]);
    let s = best(&[circle()], &q);
    close(s.point, [4., 4. + 3.0_f64.sqrt(), 0.]);
    // A tangent vector is perpendicular to the radius, independently check contact.
    let v = [
        q.base.unwrap()[0] - s.point[0],
        q.base.unwrap()[1] - s.point[1],
    ];
    assert!((v[0] * (s.point[0] - 3.) + v[1] * (s.point[1] - 4.)).abs() < 1e-10);
}
#[test]
fn first_point_perp_tan_suppressed() {
    let q = query_at([5., 4.], vec![Mode::Tan, Mode::Perp]);
    let o = query(&[circle()], &q).unwrap();
    assert!(o.best.is_none());
    assert!(o.unsupported.is_empty());
}
#[test]
fn quadrant_rotated_cplane_and_trim() {
    let r = 0.5_f64.sqrt();
    let mut q = query_at([3. + 2. * r, 4. + 2. * r], vec![Mode::Quad]);
    q.cplane_x = [r, r, 0.];
    q.cplane_y = [-r, r, 0.];
    close(best(&[circle()], &q).point, [3. + 2. * r, 4. + 2. * r, 0.]);
    let mut c = circle();
    if let Curve::Circle { start, sweep, .. } = &mut c.curve {
        *start = 0.1;
        *sweep = 0.1;
    }
    q.radius_px = 10000.;
    assert!(query(&[c], &q).unwrap().best.is_none());
}
#[test]
fn near_exact_circle_and_line() {
    let r = 0.5_f64.sqrt();
    close(
        best(
            &[circle()],
            &query_at([3. + 2. * r, 4. + 2. * r], vec![Mode::Near]),
        )
        .point,
        [3. + 2. * r, 4. + 2. * r, 0.],
    );
    close(
        best(
            &[line([0., 0., 0.], [10., 0., 0.])],
            &query_at([2.5, 0.1], vec![Mode::Near]),
        )
        .point,
        [2.5, 0., 0.],
    );
}
#[test]
fn near_is_fallback_even_when_closer_than_end() {
    let q = query_at([0.1, 0.], vec![Mode::End, Mode::Near]);
    let s = best(&[line([0., 0., 0.], [10., 0., 0.])], &q);
    assert_eq!(s.mode, Mode::End);
    close(s.point, [0., 0., 0.]);
}
fn nurbs() -> Target {
    target(Curve::Nurbs(NurbsData {
        order: 2,
        knots: vec![0., 0.2, 1.],
        cvs: vec![0., 0., 0., 1., 2., 0., 0., 1., 10., 0., 0., 1.],
        rational: false,
        trim: [0., 1.],
        closed: false,
        corners: vec![],
    }))
}
#[test]
fn knot_is_not_end_and_trim_admitted() {
    let n = nurbs();
    close(
        best(
            std::slice::from_ref(&n),
            &query_at([2., 0.], vec![Mode::Knot]),
        )
        .point,
        [2., 0., 0.],
    );
    assert!(query(
        std::slice::from_ref(&n),
        &query_at([2., 0.], vec![Mode::End])
    )
    .unwrap()
    .best
    .is_none());
    let mut n = n;
    if let Curve::Nurbs(n) = &mut n.curve {
        n.trim = [0.3, 0.8];
    }
    assert!(query(
        std::slice::from_ref(&n),
        &query_at([2., 0.], vec![Mode::Knot])
    )
    .unwrap()
    .best
    .is_none());
    close(
        best(&[n], &query_at([3., 0.], vec![Mode::End])).point,
        [3., 0., 0.],
    );
}
#[test]
fn nurbs_unsupported_modes_never_use_sampled_fallback() {
    for mode in [
        Mode::Mid,
        Mode::Cen,
        Mode::Quad,
        Mode::Near,
        Mode::Perp,
        Mode::Tan,
    ] {
        let mut q = query_at([2., 0.], vec![mode]);
        q.base = Some([2., 3., 0.]);
        let o = query(&[nurbs()], &q).unwrap();
        assert!(o.best.is_none());
        assert_eq!(o.unsupported.len(), 1);
        assert_eq!(o.unsupported[0].mode, mode);
    }
    let o = query(
        &[nurbs(), line([2., -1., 0.], [2., 1., 0.])],
        &query_at([2., 0.], vec![Mode::Int]),
    )
    .unwrap();
    assert!(o.best.is_none());
    assert_eq!(o.unsupported.len(), 1);
}
#[test]
fn aperture_inclusive_zero_and_outside() {
    let p = target(Curve::Point([0.2, 0., 0.]));
    let q = query_at([0., 0.], vec![Mode::Point]);
    assert_eq!(best(std::slice::from_ref(&p), &q).distance_px, 10.);
    let mut q = q;
    q.radius_px = 9.999;
    assert!(query(std::slice::from_ref(&p), &q).unwrap().best.is_none());
    q.radius_px = 0.;
    q.mouse = [60., 50.];
    assert_eq!(best(&[p], &q).distance_px, 0.);
}
#[test]
fn priority_and_stable_target_ties() {
    let mut c = circle();
    if let Curve::Circle { center, radius, .. } = &mut c.curve {
        *center = [0., 0., 0.];
        *radius = 0.1;
    }
    let q = query_at([0.05, 0.], vec![Mode::End, Mode::Cen]);
    assert_eq!(best(&[c], &q).mode, Mode::Cen);
    let p = target(Curve::Point([0., 0., 0.]));
    let mut p2 = p.clone();
    p2.object = 99;
    assert_eq!(
        best(&[p, p2], &query_at([0., 0.], vec![Mode::Point])).object,
        42
    );
    // Two distances round to the same 9 decimals, so earlier object wins.
    let a = target(Curve::Point([0.020000000004, 0., 0.]));
    let b = target(Curve::Point([0.02, 0., 0.]));
    assert_eq!(
        best(&[a, b], &query_at([0., 0.], vec![Mode::Point])).target,
        0
    );
}
#[test]
fn locked_hidden_and_invalid_refusals() {
    let mut p = target(Curve::Point([0., 0., 0.]));
    p.locked = true;
    let mut q = query_at([0., 0.], vec![Mode::Point]);
    assert!(query(std::slice::from_ref(&p), &q).unwrap().best.is_none());
    q.snap_to_locked = true;
    assert!(query(std::slice::from_ref(&p), &q).unwrap().best.is_some());
    p.visible = false;
    assert!(query(&[p], &q).unwrap().best.is_none());
    q.radius_px = f64::NAN;
    assert_eq!(query(&[], &q), Err(Error::InvalidQuery));
    let mut n = nurbs();
    if let Curve::Nurbs(n) = &mut n.curve {
        n.cvs[0] = f64::NAN;
    }
    assert_eq!(
        query(&[n], &query_at([0., 0.], vec![Mode::End])),
        Err(Error::InvalidGeometry)
    );
}
#[test]
fn marker_all_modes_same_box_correct_labels() {
    for mode in Mode::ALL {
        let mut s = best(
            &[target(Curve::Point([0., 0., 0.]))],
            &query_at([0., 0.], vec![Mode::Point]),
        );
        s.mode = mode;
        let m = marker(&s, 5., true).unwrap().unwrap();
        assert_eq!(m.label(), mode.label());
        assert_eq!(
            m.endpoints,
            [
                [45., 45.],
                [55., 45.],
                [55., 45.],
                [55., 55.],
                [55., 55.],
                [45., 55.],
                [45., 55.],
                [45., 45.]
            ]
        );
        assert_eq!(m.label_baseline, [59., 53.]);
        assert!(marker(&s, 5., false).unwrap().is_none());
        assert!(marker(&s, f64::NAN, true).is_err());
    }
}
#[test]
fn rational_circle_evaluation_not_chord() {
    let c = circle();
    for k in 0..101 {
        let t = k as f64 / 100.;
        let p = c.curve.point_at(t).unwrap();
        close(
            p,
            [3. + 2. * (t * TAU).cos(), 4. + 2. * (t * TAU).sin(), 0.],
        );
    }
}
#[test]
fn perspective_line_near_correct_parameter() {
    let ts = [line([0., 0., 1.], [2., 0., 2.])];
    let mut q = query_at([0.5, 0.], vec![Mode::Near]);
    q.view.matrix[14] = 1.;
    q.view.matrix[15] = 0.;
    let s = best(&ts, &q);
    close(s.point, [2. / 3., 0., 4. / 3.]);
    assert!((s.parameter.unwrap() - 1. / 3.).abs() < 1e-12);
}
#[test]
fn circle_near_perspective_and_ellipse_explicit_refusals() {
    let mut q = query_at([5., 4.], vec![Mode::Near]);
    q.view.matrix[14] = 0.1;
    assert_eq!(query(&[circle()], &q).unwrap().unsupported.len(), 1);
    q.view.matrix[14] = 0.;
    q.view.matrix[0] = 2.;
    assert_eq!(query(&[circle()], &q).unwrap().unsupported.len(), 1);
}
#[test]
fn arc_wrap_and_endpoints() {
    let mut c = circle();
    if let Curve::Circle { start, sweep, .. } = &mut c.curve {
        *start = 3. * FRAC_PI_2;
        *sweep = PI;
    }
    close(
        best(
            std::slice::from_ref(&c),
            &query_at([5., 4.], vec![Mode::Quad]),
        )
        .point,
        [5., 4., 0.],
    );
    close(
        best(&[c], &query_at([3., 6.], vec![Mode::End])).point,
        [3., 6., 0.],
    );
}

#[test]
fn analytic_circle_does_not_invent_source_knots() {
    let o = query(&[circle()], &query_at([3., 6.], vec![Mode::Knot])).unwrap();
    assert!(o.best.is_none());
    assert_eq!(o.unsupported.len(), 1);
    assert_eq!(o.unsupported[0].mode, Mode::Knot);
}

#[test]
fn bounded_invalid_records_and_projection_miss() {
    let mut n = nurbs();
    if let Curve::Nurbs(n) = &mut n.curve {
        n.knots = vec![0.; 65567];
    }
    assert_eq!(
        query(&[n], &query_at([0., 0.], vec![Mode::Knot])),
        Err(Error::InvalidGeometry)
    );
    let points = vec![target(Curve::Point([0., 0., 0.])); 1025];
    assert_eq!(
        query(&points, &query_at([0., 0.], vec![Mode::Point])),
        Err(Error::TooManyTargets)
    );
    let mut q = query_at([0., 0.], vec![Mode::Point]);
    q.view.matrix[15] = -1.;
    assert!(query(&[target(Curve::Point([0., 0., 0.]))], &q)
        .unwrap()
        .best
        .is_none());
}
