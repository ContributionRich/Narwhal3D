//! The curve Offset geometry (`narwhal_pure_core::curve_offset`). Expected values are the
//! retired Python `offset.curve_offset` / `bridge.offset_curve` / `OffsetCmd.execute` tests
//! (spike/test_offset_options.py, spike/test_offset_compact.py), on the curves' exact NURBS
//! forms as rhino3dm's `ToNurbsCurve` gives them.
use narwhal_pure_core::curve_offset::{
    curve_offset, offset_curve, one_of_several, preview, run, Nc, Object, Options, CAP_NONE,
    KIND_LINE, KIND_NURBS, KIND_POLYLINE,
};
use narwhal_pure_core::curvex::arc_nurbs;
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::nearest::Nurbs;
use narwhal_pure_core::offset_corners::{
    CAP_FLAT, CAP_ROUND, CORNER_CHAMFER, CORNER_ROUND, CORNER_SHARP, CORNER_SMOOTH,
};
use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};

type P3 = [f64; 3];
const Z: P3 = [0.0, 0.0, 1.0];

fn opts(corner: u32) -> Options {
    Options {
        corner,
        cap: CAP_NONE,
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

/// `NurbsCurve.CreateFromCircle`: 9 control points, degree 2, rational.
fn circle(c: P3, r: f64) -> Nc {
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
    let cvs = dirs
        .iter()
        .flat_map(|&(x, y, w)| [(c[0] + r * x) * w, (c[1] + r * y) * w, c[2] * w, w])
        .collect();
    let h = PI / 2.0;
    Nc {
        kind: KIND_NURBS,
        degree: 2,
        rational: true,
        knots: vec![0.0, 0.0, h, h, 2.0 * h, 2.0 * h, 3.0 * h, 3.0 * h, TAU, TAU],
        cvs,
    }
}

/// The arc through `a`, `m`, `b` as `NurbsCurve.CreateFromArc` gives it.
fn arc(a: P3, m: P3, b: P3) -> Nc {
    let sub = |p: P3, q: P3| [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
    // centre in the XY plane
    let (ax, ay, bx, by, cx, cy) = (a[0], a[1], m[0], m[1], b[0], b[1]);
    let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    let ux = ((ax * ax + ay * ay) * (by - cy)
        + (bx * bx + by * by) * (cy - ay)
        + (cx * cx + cy * cy) * (ay - by))
        / d;
    let uy = ((ax * ax + ay * ay) * (cx - bx)
        + (bx * bx + by * by) * (ax - cx)
        + (cx * cx + cy * cy) * (bx - ax))
        / d;
    let c = [ux, uy, 0.0];
    let r = (sub(a, c)[0].dpowi(2) + sub(a, c)[1].dpowi(2)).sqrt();
    let x = [sub(a, c)[0] / r, sub(a, c)[1] / r, 0.0];
    let ccw = d > 0.0;
    let y = if ccw {
        [-x[1], x[0], 0.0]
    } else {
        [x[1], -x[0], 0.0]
    };
    let v = sub(b, c);
    let mut ang = (v[0] * y[0] + v[1] * y[1]).datan2(v[0] * x[0] + v[1] * x[1]);
    if ang <= 0.0 {
        ang += TAU;
    }
    let (knots, cvs) = arc_nurbs(c, x, y, r, (0.0, ang)).unwrap();
    Nc {
        kind: KIND_NURBS,
        degree: 2,
        rational: true,
        knots,
        cvs,
    }
}

/// A line joined to a degree-2 curve, as `PolyCurve.ToNurbsCurve` joins them: the line
/// raised to degree 2, the joint a double knot.
fn line_then(a: P3, b: P3, next: &Nc) -> Nc {
    let m = [
        (a[0] + b[0]) / 2.0,
        (a[1] + b[1]) / 2.0,
        (a[2] + b[2]) / 2.0,
    ];
    let mut cvs: Vec<f64> = [a, m, b]
        .iter()
        .flat_map(|p| [p[0], p[1], p[2], 1.0])
        .collect();
    cvs.extend_from_slice(&next.cvs[4..]);
    let k0 = next.knots[0];
    let mut knots = vec![0.0, 0.0];
    knots.extend(next.knots.iter().map(|k| k - k0 + 1.0));
    Nc {
        kind: KIND_NURBS,
        degree: 2,
        rational: true,
        knots,
        cvs,
    }
}

fn cubic(pts: &[P3]) -> Nc {
    let m = pts.len();
    let mut knots = vec![0.0; 3];
    for k in 1..m - 3 {
        knots.push(k as f64);
    }
    knots.extend([(m - 3) as f64; 3]);
    Nc {
        kind: KIND_NURBS,
        degree: 3,
        rational: false,
        knots,
        cvs: pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
    }
}

fn view(c: &Nc) -> Nurbs<'_> {
    Nurbs::new(c.degree + 1, &c.knots, &c.cvs, c.rational).unwrap()
}
fn domain(c: &Nc) -> (f64, f64) {
    view(c).domain()
}
fn at(c: &Nc, f: f64) -> P3 {
    let (t0, t1) = domain(c);
    view(c).point(t0 + (t1 - t0) * f)
}
fn dist(a: P3, b: P3) -> f64 {
    ((a[0] - b[0]).dpowi(2) + (a[1] - b[1]).dpowi(2) + (a[2] - b[2]).dpowi(2)).sqrt()
}
fn points(c: &Nc) -> Vec<P3> {
    c.cvs
        .chunks_exact(4)
        .map(|v| [v[0] / v[3], v[1] / v[3], v[2] / v[3]])
        .collect()
}
/// Every sample of `c` is `r` from `centre`.
fn on_circle(c: &Nc, centre: P3, r: f64) -> bool {
    (0..=16).all(|i| (dist(at(c, i as f64 / 16.0), centre) - r).abs() < 1e-9)
}
fn one(objects: &[Object]) -> &Object {
    assert_eq!(objects.len(), 1, "{objects:?}");
    &objects[0]
}

const L: [P3; 3] = [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 4.0, 0.0]];

#[test]
fn sharp_polyline_corner_is_the_exact_intersection() {
    let r = curve_offset(&polyline(&L), -1.0, Z, &opts(CORNER_SHARP)).unwrap();
    assert!(r.exact);
    let o = one(&r.objects);
    assert_eq!((o.len(), o[0].kind), (1, KIND_POLYLINE));
    let want = [[0.0, -1.0, 0.0], [5.0, -1.0, 0.0], [5.0, 4.0, 0.0]];
    for (p, w) in points(&o[0]).iter().zip(want) {
        assert!(dist(*p, w) < 1e-12, "{p:?}");
    }
}

#[test]
fn round_and_smooth_corners_are_exact_segments() {
    let r = curve_offset(&polyline(&L), -1.0, Z, &opts(CORNER_ROUND)).unwrap();
    let o = one(&r.objects);
    assert_eq!(o.len(), 3);
    assert!(o[1].rational && o[1].degree == 2);
    assert!(on_circle(&o[1], [4.0, 0.0, 0.0], 1.0));
    assert_eq!((o[0].kind, o[2].kind), (KIND_LINE, KIND_LINE));
    let s = curve_offset(&polyline(&L), -1.0, Z, &opts(CORNER_SMOOTH)).unwrap();
    let o = one(&s.objects);
    assert_eq!(o.len(), 3);
    assert_eq!((o[1].degree, o[1].cvs.len() / 4), (3, 4));
    // Inside, Round is Sharp exactly.
    let a = curve_offset(&polyline(&L), 1.0, Z, &opts(CORNER_ROUND)).unwrap();
    let b = curve_offset(&polyline(&L), 1.0, Z, &opts(CORNER_SHARP)).unwrap();
    assert_eq!(a.objects, b.objects);
}

#[test]
fn closed_square_round_has_four_exact_corner_arcs() {
    let sq = [
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [10.0, 10.0, 0.0],
        [0.0, 10.0, 0.0],
        [0.0, 0.0, 0.0],
    ];
    let r = curve_offset(&polyline(&sq), -1.0, Z, &opts(CORNER_ROUND)).unwrap();
    let o = one(&r.objects);
    assert_eq!(o.len(), 8);
    let arcs: Vec<&Nc> = o.iter().filter(|c| c.rational).collect();
    assert_eq!(arcs.len(), 4);
    for a in &arcs {
        assert!(sq[..4].iter().any(|c| on_circle(a, *c, 1.0)));
    }
    assert!(dist(at(&o[0], 0.0), at(&o[7], 1.0)) < 1e-12, "closed");
}

#[test]
fn a_joined_line_and_arc_offsets_to_true_arcs_with_round_corners() {
    let pc = line_then(
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        &arc([4.0, 0.0, 0.0], [5.0, 2.0, 0.0], [4.0, 4.0, 0.0]),
    );
    let out = curve_offset(&pc, -1.0, Z, &opts(CORNER_ROUND)).unwrap();
    assert!(out.exact);
    let o = one(&out.objects);
    assert_eq!(o.len(), 3);
    assert!(on_circle(&o[1], [4.0, 0.0, 0.0], 1.0), "the corner arc");
    assert!(
        on_circle(&o[2], [2.5, 2.0, 0.0], 3.5),
        "the concentric true arc"
    );
    let inner = curve_offset(&pc, 0.5, Z, &opts(CORNER_ROUND)).unwrap();
    let o = one(&inner.objects);
    assert_eq!(o.len(), 2);
    assert!(on_circle(&o[1], [2.5, 2.0, 0.0], 2.0));
    for d in [1.0, -1.0] {
        let e = curve_offset(&pc, d, Z, &opts(CORNER_CHAMFER)).unwrap_err();
        assert!(e.contains("not implemented yet"), "{e}");
    }
    let e = curve_offset(
        &pc,
        1.0,
        Z,
        &Options {
            trim: false,
            ..opts(CORNER_SHARP)
        },
    )
    .unwrap_err();
    assert!(
        e.contains("Trim=No") && e.contains("not implemented yet"),
        "{e}"
    );
    let free = cubic(&[[0.0; 3], [1.0, 2.0, 0.0], [3.0, 2.0, 0.0], [4.0, 0.0, 0.0]]);
    let e = curve_offset(&free, 0.5, Z, &opts(CORNER_ROUND)).unwrap_err();
    assert_eq!(
        e,
        "Offset: Corner=Round on non-polyline curves is not implemented yet"
    );
}

/// Corner=Smooth on a joined line/arc curve (#500): the convex corner is filled with one
/// degree-3 tangent segment from the line's offset end to the true arc's offset start, the
/// concave side is trimmed as Sharp, and a free-form curve still refuses by name.
#[test]
fn a_joined_line_and_arc_offsets_with_a_smooth_tangent_corner() {
    let corner = [4.0, 0.0, 0.0];
    let pc = line_then(
        [0.0, 0.0, 0.0],
        corner,
        &arc(corner, [5.0, 2.0, 0.0], [4.0, 4.0, 0.0]),
    );
    let out = curve_offset(&pc, -1.0, Z, &opts(CORNER_SMOOTH)).unwrap();
    assert!(out.exact);
    let o = one(&out.objects);
    assert_eq!(o.len(), 3);
    let (line, fill, true_arc) = (&o[0], &o[1], &o[2]);
    assert_eq!(fill.degree, 3, "the fill is one cubic");
    assert_eq!(points(fill).len(), 4);
    assert!(dist(at(line, 1.0), at(fill, 0.0)) < 1e-12);
    assert!(dist(at(fill, 1.0), at(true_arc, 0.0)) < 1e-12);
    for p in [at(fill, 0.0), at(fill, 1.0)] {
        assert!(
            (dist(p, corner) - 1.0).abs() < 1e-12,
            "fill ends at |d| from the corner"
        );
    }
    assert!(
        on_circle(true_arc, [2.5, 2.0, 0.0], 3.5),
        "the concentric true arc"
    );
    // G1: the fill leaves along the line's direction and arrives along the arc's.
    let cps = points(fill);
    let unit = |a: P3, b: P3| {
        let l = dist(a, b);
        [(b[0] - a[0]) / l, (b[1] - a[1]) / l, (b[2] - a[2]) / l]
    };
    let line_dir = unit(at(line, 0.0), at(line, 1.0));
    let fill_start = unit(cps[0], cps[1]);
    assert!(
        dist(line_dir, fill_start) < 1e-9,
        "{line_dir:?} vs {fill_start:?}"
    );
    let fill_end = unit(cps[2], cps[3]);
    let arc_dir = unit(at(true_arc, 0.0), at(true_arc, 1e-7));
    assert!(
        dist(fill_end, arc_dir) < 1e-6,
        "{fill_end:?} vs {arc_dir:?}"
    );
    // The concave side has no fill: trimmed Sharp, as Corner=Round does.
    let inner = curve_offset(&pc, 0.5, Z, &opts(CORNER_SMOOTH)).unwrap();
    let o = one(&inner.objects);
    assert_eq!(o.len(), 2);
    assert!(on_circle(&o[1], [2.5, 2.0, 0.0], 2.0));
    let free = cubic(&[[0.0; 3], [1.0, 2.0, 0.0], [3.0, 2.0, 0.0], [4.0, 0.0, 0.0]]);
    let e = curve_offset(&free, 0.5, Z, &opts(CORNER_SMOOTH)).unwrap_err();
    assert_eq!(
        e,
        "Offset: Corner=Smooth on non-polyline curves is not implemented yet"
    );
}

#[test]
fn circles_and_arcs_offset_concentrically_and_exactly() {
    let c = circle([10.0, 0.0, 0.0], 5.0);
    let r = curve_offset(&c, -2.0, Z, &opts(CORNER_SHARP)).unwrap();
    let o = one(&r.objects);
    assert!((r.circle_radius.unwrap() - 7.0).abs() < 1e-12);
    assert!(o[0].rational && on_circle(&o[0], [10.0, 0.0, 0.0], 7.0));
    assert_eq!(o[0].knots, c.knots, "the same exact form, scaled");
    let e = curve_offset(&c, 6.0, Z, &opts(CORNER_SHARP)).unwrap_err();
    assert!(e.starts_with("inward offset 6.0 >= radius "), "{e}");
    let a = arc([0.0, 0.0, 0.0], [1.0, 1.0, 0.0], [2.0, 0.0, 0.0]);
    let r = curve_offset(&a, 0.5, Z, &opts(CORNER_SHARP)).unwrap();
    assert!(on_circle(&one(&r.objects)[0], [1.0, 0.0, 0.0], 1.5));
    assert_eq!(r.circle_radius, None);
}

#[test]
fn loose_breaks_polylines_and_keeps_free_form_degree_and_points() {
    let r = curve_offset(
        &polyline(&L),
        1.0,
        Z,
        &Options {
            loose: true,
            ..opts(CORNER_SHARP)
        },
    )
    .unwrap();
    assert!(r.exact);
    assert_eq!(r.objects.len(), 2);
    let (s0, s1) = (&r.objects[0][0], &r.objects[1][0]);
    assert!(
        dist(at(s0, 0.0), [0.0, 1.0, 0.0]) < 1e-12 && dist(at(s0, 1.0), [4.0, 1.0, 0.0]) < 1e-12
    );
    assert!(
        dist(at(s1, 0.0), [3.0, 0.0, 0.0]) < 1e-12 && dist(at(s1, 1.0), [3.0, 4.0, 0.0]) < 1e-12
    );
    let free = cubic(&[[0.0; 3], [1.0, 2.0, 0.0], [3.0, 2.0, 0.0], [4.0, 0.0, 0.0]]);
    let r = curve_offset(
        &free,
        0.5,
        Z,
        &Options {
            loose: true,
            ..opts(CORNER_SHARP)
        },
    )
    .unwrap();
    let o = &one(&r.objects)[0];
    assert!(!r.exact && r.deviation > 0.0);
    assert_eq!(
        (o.degree, o.cvs.len(), &o.knots),
        (3, free.cvs.len(), &free.knots)
    );
}

#[test]
fn caps_close_an_open_offset_and_refuse_a_closed_curve() {
    let line = polyline(&[[0.0; 3], [4.0, 0.0, 0.0]]);
    for cap in [CAP_FLAT, CAP_ROUND] {
        let r = curve_offset(
            &line,
            1.0,
            Z,
            &Options {
                cap,
                ..opts(CORNER_SHARP)
            },
        )
        .unwrap();
        let o = one(&r.objects);
        assert_eq!(o.len(), 4);
        assert_eq!(
            o[1].rational,
            cap == CAP_ROUND,
            "a Round cap is an exact arc"
        );
        for i in 0..4 {
            assert!(
                dist(at(&o[i], 1.0), at(&o[(i + 1) % 4], 0.0)) < 1e-12,
                "joined and closed"
            );
        }
    }
    let e = curve_offset(
        &circle([0.0; 3], 2.0),
        1.0,
        Z,
        &Options {
            cap: CAP_FLAT,
            ..opts(CORNER_SHARP)
        },
    )
    .unwrap_err();
    assert_eq!(e, "Offset: Cap cannot be applied to a closed curve");
}

#[test]
fn a_free_form_offset_is_fitted_within_tolerance_and_says_so() {
    let free = cubic(&[
        [0.0; 3],
        [2.0, 3.0, 0.0],
        [5.0, -2.0, 0.0],
        [8.0, 3.0, 0.0],
        [10.0, 0.0, 0.0],
    ]);
    let r = offset_curve(&free, 0.5, None, &opts(CORNER_SHARP)).unwrap();
    assert!(!r.exact && r.deviation <= 1e-3, "{}", r.deviation);
    assert!(r
        .warning
        .starts_with("approx: a free-form curve has no exact offset curve"));
}

#[test]
fn a_closed_curve_offsets_outward_for_a_positive_distance() {
    for pts in [
        [
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, 4.0, 0.0],
            [0.0, 4.0, 0.0],
            [0.0, 0.0, 0.0],
        ],
        [
            [0.0, 0.0, 0.0],
            [0.0, 4.0, 0.0],
            [4.0, 4.0, 0.0],
            [4.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
        ],
    ] {
        let r = offset_curve(&polyline(&pts), 1.0, None, &opts(CORNER_SHARP)).unwrap();
        let p = points(&one(&r.objects)[0]);
        assert!(
            p.iter().all(|q| q[0] < -0.5 || q[0] > 4.5),
            "outward: {p:?}"
        );
    }
}

#[test]
fn the_command_picks_the_side_and_writes_the_result_line() {
    let line = polyline(&[[0.0; 3], [4.0, 0.0, 0.0]]);
    let r = run(
        &line,
        1.0,
        Some([2.0, 1.0, 0.0]),
        false,
        None,
        &opts(CORNER_SHARP),
    )
    .unwrap();
    assert_eq!(r.suffix, " (d=1, exact)");
    let o = one(&r.objects);
    assert!(dist(at(&o[0], 0.0), [0.0, 1.0, 0.0]) < 1e-15);
    let r = run(
        &line,
        1.0,
        Some([2.0, -3.0, 0.0]),
        false,
        None,
        &opts(CORNER_SHARP),
    )
    .unwrap();
    assert_eq!(r.suffix, " (d=-1, exact)");
    assert!(dist(at(&one(&r.objects)[0], 0.0), [0.0, -1.0, 0.0]) < 1e-15);
    let c = circle([10.0, 0.0, 0.0], 5.0);
    let r = run(
        &c,
        2.0,
        Some([20.0, 0.0, 0.0]),
        false,
        None,
        &opts(CORNER_SHARP),
    )
    .unwrap();
    assert_eq!(r.suffix, " (r=7)");
    let r = run(&line, 1.0, None, true, None, &opts(CORNER_SHARP)).unwrap();
    assert_eq!(
        (r.objects.len(), r.suffix.as_str()),
        (2, " and 1 more (both sides)")
    );
    let capped = Options {
        cap: CAP_ROUND,
        ..opts(CORNER_SHARP)
    };
    let r = run(&line, 1.0, None, true, None, &capped).unwrap();
    assert_eq!(
        (r.objects.len(), r.suffix.as_str()),
        (1, " (both sides, Cap=Round)")
    );
    let loose = Options {
        loose: true,
        ..opts(CORNER_SHARP)
    };
    let r = run(
        &polyline(&L),
        1.0,
        Some([0.0, 5.0, 0.0]),
        false,
        None,
        &loose,
    )
    .unwrap();
    assert_eq!(r.suffix, " and 1 more (d=1, loose)");
    let e = run(&c, 2.0, Some([20.0, 0.0, 0.0]), false, None, &capped).unwrap_err();
    assert_eq!(e, "Offset: Cap cannot be applied to a closed curve");
    let e = run(
        &c,
        6.0,
        Some([10.0, 0.0, 0.0]),
        false,
        None,
        &opts(CORNER_SHARP),
    );
    assert!(e.is_ok(), "the outward side still exists");
    // The preview is the offset on the cursor's side.
    let p = preview(&line, 2.5, [2.0, 7.0, 0.0], None, &opts(CORNER_SHARP)).unwrap();
    assert!(dist(at(&one(&p)[0], 0.0), [0.0, 2.5, 0.0]) < 1e-15);
}

#[test]
fn the_abi_serializes_the_objects_and_the_result_line() {
    let line = polyline(&[[0.0; 3], [4.0, 0.0, 0.0]]);
    let side = [2.0, 1.0, 0.0];
    let mut out = vec![0.0; 64];
    let mut text = vec![0u8; 64];
    let mut lens = [0u64; 2];
    let code = unsafe {
        narwhal_pure_core::curve_offset::narwhal_pure_core_curve_offset_v1(
            2,
            0,
            line.knots.as_ptr(),
            line.knots.len(),
            line.cvs.as_ptr(),
            2,
            1.0,
            std::ptr::null(),
            side.as_ptr(),
            CORNER_SHARP,
            0,
            narwhal_pure_core::curve_offset::ABI_TRIM,
            1e-3,
            out.as_mut_ptr(),
            out.len(),
            text.as_mut_ptr(),
            text.len(),
            lens.as_mut_ptr(),
        )
    };
    assert_eq!(code, 0);
    assert_eq!(&text[..lens[1] as usize], b" (d=1, exact)");
    // 1 object, 1 segment: LINE, degree 1, not rational, 2 knots, 2 points
    assert_eq!(&out[..7], &[1.0, 1.0, 1.0, 1.0, 0.0, 2.0, 2.0]);
    assert_eq!(&out[9..17], &[0.0, 1.0, 0.0, 1.0, 4.0, 1.0, 0.0, 1.0]);
    // Trailer: exact, deviation 0, no circle radius.
    assert_eq!(lens[0], 20);
    assert_eq!(&out[17..19], &[1.0, 0.0]);
    assert!(out[19].is_nan());

    // SIGNED: a circle offset outward by 2 in its own plane reports the new radius.
    let c = circle([0.0; 3], 5.0);
    let code = unsafe {
        narwhal_pure_core::curve_offset::narwhal_pure_core_curve_offset_v1(
            3,
            1,
            c.knots.as_ptr(),
            c.knots.len(),
            c.cvs.as_ptr(),
            c.cvs.len() / 4,
            2.0,
            std::ptr::null(),
            std::ptr::null(),
            CORNER_SHARP,
            0,
            narwhal_pure_core::curve_offset::ABI_SIGNED,
            1e-3,
            out.as_mut_ptr(),
            out.len(),
            text.as_mut_ptr(),
            text.len(),
            lens.as_mut_ptr(),
        )
    };
    assert_eq!(code, 0);
    let n = lens[0] as usize;
    assert_eq!(out[n - 3], 1.0);
    assert!((out[n - 1] - 7.0).abs() < 1e-12, "radius {}", out[n - 1]);
}

const STYLES: [u32; 4] = [CORNER_SHARP, CORNER_ROUND, CORNER_SMOOTH, CORNER_CHAMFER];

/// The control points of `c` are `want`, and its weights `weights`, to 1e-12.
fn assert_net(c: &Nc, want: &[P3], weights: &[f64]) {
    assert_eq!((c.cvs.len() / 4, want.len()), (want.len(), weights.len()));
    for ((p, cv), (q, w)) in points(c)
        .iter()
        .zip(c.cvs.chunks_exact(4))
        .zip(want.iter().zip(weights))
    {
        assert!(dist(*p, *q) < 1e-12, "{p:?} is not {q:?}");
        assert!((cv[3] - w).abs() < 1e-12, "weight {} is not {w}", cv[3]);
    }
}

/// #1236. A line, an arc and a circle have no corner, so every corner style gives the same
/// curve. Worked out by hand:
/// * the line (0,0)-(3,4) has unit direction (3,4)/5 and left normal (-4,3)/5, so at 5 it
///   moves by (-4,3);
/// * the clockwise half circle (0,0)-(1,1)-(2,0) about (1,0) has its outside on the left, so
///   at 0.5 its radius is 1.5: two quarters with corner weights cos 45;
/// * the counterclockwise circle of radius 5 about (10,0) has its centre on the left, so 2
///   gives radius 3 and -2 gives radius 7: four quarters with corner weights cos 45.
#[test]
fn a_line_an_arc_and_a_circle_offset_to_hand_worked_values_in_every_corner_style() {
    let w = FRAC_1_SQRT_2;
    let half = arc([0.0; 3], [1.0, 1.0, 0.0], [2.0, 0.0, 0.0]);
    let full = circle([10.0, 0.0, 0.0], 5.0);
    for corner in STYLES {
        let of = |c: &Nc, d: f64| {
            let r = curve_offset(c, d, Z, &opts(corner)).unwrap();
            assert!(r.exact && r.deviation == 0.0 && r.warning.is_empty());
            let o = one(&r.objects).clone();
            assert_eq!(o.len(), 1);
            (o[0].clone(), r.circle_radius)
        };
        let (line, _) = of(&polyline(&[[0.0; 3], [3.0, 4.0, 0.0]]), 5.0);
        assert_eq!((line.degree, line.rational), (1, false));
        assert_net(&line, &[[-4.0, 3.0, 0.0], [-1.0, 7.0, 0.0]], &[1.0; 2]);

        let (outer, _) = of(&half, 0.5);
        assert_eq!((outer.degree, outer.rational), (2, true));
        let net = [[-0.5, 0.0], [-0.5, 1.5], [1.0, 1.5], [2.5, 1.5], [2.5, 0.0]];
        assert_net(
            &outer,
            &net.map(|p| [p[0], p[1], 0.0]),
            &[1.0, w, 1.0, w, 1.0],
        );

        for (d, r) in [(2.0, 3.0), (-2.0, 7.0)] {
            let (ring, radius) = of(&full, d);
            assert!((radius.unwrap() - r).abs() < 1e-12);
            assert_eq!((ring.degree, ring.rational), (2, true));
            let (l, h) = (10.0 - r, 10.0 + r);
            let net = [
                [h, 0.0],
                [h, r],
                [10.0, r],
                [l, r],
                [l, 0.0],
                [l, -r],
                [10.0, -r],
                [h, -r],
                [h, 0.0],
            ];
            assert_net(
                &ring,
                &net.map(|p| [p[0], p[1], 0.0]),
                &[1.0, w, 1.0, w, 1.0, w, 1.0, w, 1.0],
            );
        }
    }
}

/// #1236. The corner (0,0)-(4,0)-(4,4), worked out by hand. On its outer side at 1 the two
/// legs lie on y = -1 and x = 5, ending at (4,-1) and (5,0):
/// * Sharp extends both to (5,-1);
/// * Chamfer joins the two ends with a line;
/// * Round joins them with the quarter circle about (4,0), whose middle control point is
///   (5,-1) with weight cos 45;
/// * Smooth joins them with a cubic whose handles are 4/3 tan(22.5) = 4 (sqrt 2 - 1) / 3.
///
/// On the inner side every style trims both legs at (3,1).
#[test]
fn a_right_angle_offsets_to_hand_worked_values_in_every_corner_style() {
    let (a, b) = ([4.0, -1.0, 0.0], [5.0, 0.0, 0.0]);
    let (start, end, apex) = ([0.0, -1.0, 0.0], [5.0, 4.0, 0.0], [5.0, -1.0, 0.0]);
    let h = 4.0 * (2.0_f64.sqrt() - 1.0) / 3.0;
    for corner in STYLES {
        let outer = curve_offset(&polyline(&L), -1.0, Z, &opts(corner)).unwrap();
        assert!(outer.exact && outer.warning.is_empty());
        let o = one(&outer.objects);
        if corner == CORNER_SHARP {
            assert_eq!(o.len(), 1);
            assert_net(&o[0], &[start, apex, end], &[1.0; 3]);
        } else if corner == CORNER_CHAMFER {
            assert_eq!(o.len(), 1);
            assert_net(&o[0], &[start, a, b, end], &[1.0; 4]);
        } else {
            assert_eq!(o.len(), 3);
            assert_net(&o[0], &[start, a], &[1.0; 2]);
            assert_net(&o[2], &[b, end], &[1.0; 2]);
            if corner == CORNER_ROUND {
                assert_net(&o[1], &[a, apex, b], &[1.0, FRAC_1_SQRT_2, 1.0]);
            } else {
                let handles = [[4.0 + h, -1.0, 0.0], [5.0, -h, 0.0]];
                assert_net(&o[1], &[a, handles[0], handles[1], b], &[1.0; 4]);
            }
        }
        let inner = curve_offset(&polyline(&L), 1.0, Z, &opts(corner)).unwrap();
        assert!(inner.exact);
        let o = one(&inner.objects);
        assert_eq!(o.len(), 1);
        let want = [[0.0, 1.0, 0.0], [3.0, 1.0, 0.0], [3.0, 4.0, 0.0]];
        assert_net(&o[0], &want, &[1.0; 3]);
    }
}

/// `OffsetMultiple`'s one curve: `run`'s offset while there is one on the side of the point;
/// past the radius of an arc it is refused, where `run` takes the other side.
#[test]
fn one_of_several_is_what_run_makes_and_keeps_to_its_side() {
    let a = arc([5.0, 0.0, 0.0], [4.0, 3.0, 0.0], [0.0, 5.0, 0.0]);
    let o = opts(CORNER_SHARP);
    for (side, r) in [([1.0, 1.0, 0.0], 3.0), ([9.0, 9.0, 0.0], 7.0)] {
        let one = one_of_several(&a, 2.0, Some(side), &o).unwrap();
        let same = run(&a, 2.0, Some(side), false, None, &o).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].objects, same.objects);
        assert!(one[0].exact && on_circle(&one[0].objects[0][0], [0.0; 3], r));
    }
    let inside = Some([1.0, 1.0, 0.0]);
    let refused = one_of_several(&a, 6.0, inside, &o).unwrap_err();
    assert!(refused.contains("inward offset 6"), "{refused}");
    let other = run(&a, 6.0, inside, false, None, &o).unwrap();
    assert!(on_circle(&other.objects[0][0], [0.0; 3], 11.0));
    let out = one_of_several(&a, 6.0, Some([9.0, 9.0, 0.0]), &o).unwrap();
    assert_eq!(out[0].objects, other.objects);
    let both = one_of_several(&a, 2.0, None, &o).unwrap();
    let radii = [3.0, 7.0].map(|r| {
        both.iter()
            .any(|b| on_circle(&b.objects[0][0], [0.0; 3], r))
    });
    assert_eq!((both.len(), radii), (2, [true, true]));
    assert!(one_of_several(&a, 6.0, None, &o).is_err());
}
