//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration & C-ABI contract tests for Issue #500 (`Offset Corner=Smooth`):
//! filling convex corners on planar polylines and joined line/arc polycurves
//! with exact non-rational degree-3 tangent Bezier segments (`P0..P3`).

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::offset_corners::{
    build_smooth_corner, narwhal_pure_core_offset_polycurve_v1,
    narwhal_pure_core_offset_polyline_v1, offset_polycurve, offset_polyline, OffsetSegment,
    PolycurveSegment, Vec3, CORNER_CHAMFER, CORNER_ROUND, CORNER_SHARP, CORNER_SMOOTH, ERR_INVALID,
    ERR_SHORT, OK, SEG_ARC, SEG_LINE, SEG_SMOOTH_BEZIER,
};
use std::f64::consts::{FRAC_PI_4, FRAC_PI_8, PI};
use std::mem::MaybeUninit;

const Z: Vec3 = Vec3(0.0, 0.0, 1.0);

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3(a.0 - b.0, a.1 - b.1, a.2 - b.2)
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a.0 * b.0 + a.1 * b.1 + a.2 * b.2
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    Vec3(
        a.1 * b.2 - a.2 * b.1,
        a.2 * b.0 - a.0 * b.2,
        a.0 * b.1 - a.1 * b.0,
    )
}

fn norm(v: Vec3) -> f64 {
    dot(v, v).sqrt()
}

fn dist(a: Vec3, b: Vec3) -> f64 {
    norm(sub(a, b))
}

fn unit(v: Vec3) -> Vec3 {
    let m = norm(v);
    assert!(m > 1e-12, "expected non-zero vector, got norm {m}");
    Vec3(v.0 / m, v.1 / m, v.2 / m)
}

fn tangent_angle_rad(a: Vec3, b: Vec3) -> f64 {
    let ua = unit(a);
    let ub = unit(b);
    norm(cross(ua, ub)).datan2(dot(ua, ub))
}

/// Independent circumcircle tangent recovery for an exact 3-point planar arc.
fn arc_end_tangents(start: Vec3, mid: Vec3, end: Vec3, n: Vec3) -> (Vec3, Vec3) {
    let n = unit(n);
    let u = sub(mid, start);
    let v = sub(end, start);
    let w = cross(u, v);
    let w2 = dot(w, w);
    assert!(w2 > 1e-20, "degenerate arc points");
    let u2 = dot(u, u);
    let v2 = dot(v, v);
    let num = Vec3(
        cross(w, u).0 * v2 + cross(v, w).0 * u2,
        cross(w, u).1 * v2 + cross(v, w).1 * u2,
        cross(w, u).2 * v2 + cross(v, w).2 * u2,
    );
    let center = Vec3(
        start.0 + 0.5 * num.0 / w2,
        start.1 + 0.5 * num.1 / w2,
        start.2 + 0.5 * num.2 / w2,
    );
    let ccw = dot(w, n) > 0.0;
    let r0 = unit(sub(start, center));
    let r1 = unit(sub(end, center));
    let t0 = if ccw { cross(n, r0) } else { cross(r0, n) };
    let t1 = if ccw { cross(n, r1) } else { cross(r1, n) };
    (unit(t0), unit(t1))
}

fn seg_endpoints_and_tangents(seg: &OffsetSegment, n: Vec3) -> (Vec3, Vec3, Vec3, Vec3) {
    match *seg {
        OffsetSegment::Line(a, b) => {
            let t = unit(sub(b, a));
            (a, t, b, t)
        }
        OffsetSegment::Arc { start, mid, end } => {
            let (t0, t1) = arc_end_tangents(start, mid, end, n);
            (start, t0, end, t1)
        }
        OffsetSegment::SmoothBezier(p) => {
            assert_eq!(p.len(), 4, "smooth corner must have 4 control points");
            let t0 = unit(sub(p[1], p[0]));
            let t1 = unit(sub(p[3], p[2]));
            (p[0], t0, p[3], t1)
        }
    }
}

fn eval_cubic_bezier(p: &[Vec3; 4], t: f64) -> Vec3 {
    let u = 1.0 - t;
    let b0 = u * u * u;
    let b1 = 3.0 * u * u * t;
    let b2 = 3.0 * u * t * t;
    let b3 = t * t * t;
    Vec3(
        b0 * p[0].0 + b1 * p[1].0 + b2 * p[2].0 + b3 * p[3].0,
        b0 * p[0].1 + b1 * p[1].1 + b2 * p[2].1 + b3 * p[3].1,
        b0 * p[0].2 + b1 * p[1].2 + b2 * p[2].2 + b3 * p[3].2,
    )
}

#[test]
fn issue_500_l_polyline_10x10_outside_exact_cubic_and_tangents() {
    let verts = [
        Vec3(0.0, 0.0, 0.0),
        Vec3(10.0, 0.0, 0.0),
        Vec3(10.0, 10.0, 0.0),
    ];
    let segs = offset_polyline(&verts, Z, -1.0, CORNER_SMOOTH, true, false)
        .expect("L polyline outside Smooth offset must succeed");
    assert_eq!(segs.len(), 3);

    let (
        OffsetSegment::Line(l0s, l0e),
        OffsetSegment::SmoothBezier(cps),
        OffsetSegment::Line(l1s, l1e),
    ) = (&segs[0], &segs[1], &segs[2])
    else {
        panic!("expected [Line, SmoothBezier, Line]");
    };

    // Exact 4 control points (degree 3 non-rational Bezier).
    assert_eq!(cps.len(), 4);
    assert!(dist(*l0s, Vec3(0.0, -1.0, 0.0)) < 1e-12);
    assert!(dist(*l0e, Vec3(10.0, -1.0, 0.0)) < 1e-12);
    assert!(dist(*l1s, Vec3(11.0, 0.0, 0.0)) < 1e-12);
    assert!(dist(*l1e, Vec3(11.0, 10.0, 0.0)) < 1e-12);

    // Ends P0, P3 coincide with offset line ends to 1e-12.
    assert!(dist(cps[0], *l0e) < 1e-12);
    assert!(dist(cps[3], *l1s) < 1e-12);

    // End tangents (P1 - P0) and (P3 - P2) match offset line tangents (< 1e-9 rad).
    let l0_tan = sub(*l0e, *l0s);
    let l1_tan = sub(*l1e, *l1s);
    let b_tan0 = sub(cps[1], cps[0]);
    let b_tan1 = sub(cps[3], cps[2]);
    assert!(tangent_angle_rad(l0_tan, b_tan0) < 1e-9);
    assert!(tangent_angle_rad(b_tan1, l1_tan) < 1e-9);

    // OURS handle length: (4/3) * tan(pi/8) * |1|.
    let expected_h = (4.0 / 3.0) * FRAC_PI_8.dtan();
    assert!((norm(b_tan0) - expected_h).abs() < 1e-12);
    assert!((norm(b_tan1) - expected_h).abs() < 1e-12);

    // Midpoint lies smoothly inside the sharp-corner hull (radius ~ 1 around (10,0)).
    let mid = eval_cubic_bezier(cps, 0.5);
    assert!(mid.0 > 10.0 && mid.0 < 11.0);
    assert!(mid.1 > -1.0 && mid.1 < 0.0);
}

#[test]
fn issue_500_l_polyline_10x10_inside_unchanged_from_sharp() {
    let verts = [
        Vec3(0.0, 0.0, 0.0),
        Vec3(10.0, 0.0, 0.0),
        Vec3(10.0, 10.0, 0.0),
    ];
    let smooth_in =
        offset_polyline(&verts, Z, 1.0, CORNER_SMOOTH, true, false).expect("inside Smooth offset");
    let sharp_in =
        offset_polyline(&verts, Z, 1.0, CORNER_SHARP, true, false).expect("inside Sharp offset");
    assert_eq!(smooth_in.len(), 2);
    assert_eq!(smooth_in, sharp_in);
}

#[test]
fn issue_500_closed_10x10_square_four_cubics_closed_and_g1_everywhere() {
    let sq = [
        Vec3(0.0, 0.0, 0.0),
        Vec3(10.0, 0.0, 0.0),
        Vec3(10.0, 10.0, 0.0),
        Vec3(0.0, 10.0, 0.0),
        Vec3(0.0, 0.0, 0.0),
    ];
    let segs = offset_polyline(&sq, Z, -1.0, CORNER_SMOOTH, true, true)
        .expect("closed square Smooth offset");
    assert_eq!(segs.len(), 8);
    let cubic_count = segs
        .iter()
        .filter(|s| matches!(s, OffsetSegment::SmoothBezier(_)))
        .count();
    assert_eq!(cubic_count, 4);

    for i in 0..segs.len() {
        let j = (i + 1) % segs.len();
        let (_, _, end_i, tan_end_i) = seg_endpoints_and_tangents(&segs[i], Z);
        let (start_j, tan_start_j, _, _) = seg_endpoints_and_tangents(&segs[j], Z);
        assert!(
            dist(end_i, start_j) < 1e-12,
            "joint {i}->{j} gap {}",
            dist(end_i, start_j)
        );
        let ang = tangent_angle_rad(tan_end_i, tan_start_j);
        assert!(ang < 1e-9, "joint {i}->{j} G1 angle {ang}");
    }

    // Also verify non-axis-aligned 3D tilted plane normal (0, 1, 1) on a CCW square in y + z = 0.
    let tilted_sq = [
        Vec3(0.0, 0.0, 0.0),
        Vec3(0.0, -2.0, 2.0),
        Vec3(4.0, -2.0, 2.0),
        Vec3(4.0, 0.0, 0.0),
    ];
    let tilted_n = Vec3(0.0, 1.0, 1.0);
    let tilted = offset_polyline(&tilted_sq, tilted_n, -0.5, CORNER_SMOOTH, true, true)
        .expect("tilted square Smooth offset");
    assert_eq!(tilted.len(), 8);
    for i in 0..tilted.len() {
        let j = (i + 1) % tilted.len();
        let (_, _, end_i, tan_end_i) = seg_endpoints_and_tangents(&tilted[i], tilted_n);
        let (start_j, tan_start_j, _, _) = seg_endpoints_and_tangents(&tilted[j], tilted_n);
        assert!(dist(end_i, start_j) < 1e-12);
        assert!(tangent_angle_rad(tan_end_i, tan_start_j) < 1e-9);
    }
}

#[test]
fn issue_500_joined_line_arc_polycurve_convex_concave_and_closed_d_shape() {
    // Open line + CCW arc with kink at (4,0): t0=(1,0), t1=(0.8, 0.6).
    let line_arc = [
        PolycurveSegment::Line {
            start: Vec3(0.0, 0.0, 0.0),
            end: Vec3(4.0, 0.0, 0.0),
        },
        PolycurveSegment::Arc {
            start: Vec3(4.0, 0.0, 0.0),
            mid: Vec3(5.0, 2.0, 0.0),
            end: Vec3(4.0, 4.0, 0.0),
        },
    ];
    let out = offset_polycurve(&line_arc, Z, -1.0, CORNER_SMOOTH, true, false)
        .expect("line+arc convex Smooth offset");
    assert_eq!(out.len(), 3);
    assert!(matches!(out[0], OffsetSegment::Line(_, _)));
    assert!(matches!(out[1], OffsetSegment::SmoothBezier(_)));
    assert!(matches!(out[2], OffsetSegment::Arc { .. }));

    for i in 0..2 {
        let (_, _, end_i, tan_end_i) = seg_endpoints_and_tangents(&out[i], Z);
        let (start_j, tan_start_j, _, _) = seg_endpoints_and_tangents(&out[i + 1], Z);
        assert!(dist(end_i, start_j) < 1e-12);
        assert!(tangent_angle_rad(tan_end_i, tan_start_j) < 1e-9);
    }

    // Concave inside (+0.5): trimmed Sharp, unchanged from Round.
    let inner_smooth = offset_polycurve(&line_arc, Z, 0.5, CORNER_SMOOTH, true, false)
        .expect("line+arc concave Smooth");
    let inner_round = offset_polycurve(&line_arc, Z, 0.5, CORNER_ROUND, true, false)
        .expect("line+arc concave Round");
    assert_eq!(inner_smooth.len(), 2);
    assert_eq!(inner_smooth, inner_round);

    // Closed D-shape: 2 convex corners => [Line, SmoothBezier, Arc, SmoothBezier], closed & G1.
    let d_shape = [
        PolycurveSegment::Line {
            start: Vec3(0.0, 4.0, 0.0),
            end: Vec3(0.0, 0.0, 0.0),
        },
        PolycurveSegment::Arc {
            start: Vec3(0.0, 0.0, 0.0),
            mid: Vec3(2.0, 2.0, 0.0),
            end: Vec3(0.0, 4.0, 0.0),
        },
    ];
    let d_out = offset_polycurve(&d_shape, Z, -1.0, CORNER_SMOOTH, true, true)
        .expect("closed D-shape Smooth offset");
    assert_eq!(d_out.len(), 4);
    assert_eq!(
        d_out
            .iter()
            .filter(|s| matches!(s, OffsetSegment::SmoothBezier(_)))
            .count(),
        2
    );
    for i in 0..d_out.len() {
        let j = (i + 1) % d_out.len();
        let (_, _, end_i, tan_end_i) = seg_endpoints_and_tangents(&d_out[i], Z);
        let (start_j, tan_start_j, _, _) = seg_endpoints_and_tangents(&d_out[j], Z);
        assert!(dist(end_i, start_j) < 1e-12);
        assert!(tangent_angle_rad(tan_end_i, tan_start_j) < 1e-9);
    }

    // Smooth G1 closed stadium: no extra SmoothBezier inserted.
    let stadium = [
        PolycurveSegment::Line {
            start: Vec3(0.0, 0.0, 0.0),
            end: Vec3(4.0, 0.0, 0.0),
        },
        PolycurveSegment::Arc {
            start: Vec3(4.0, 0.0, 0.0),
            mid: Vec3(5.0, 1.0, 0.0),
            end: Vec3(4.0, 2.0, 0.0),
        },
        PolycurveSegment::Line {
            start: Vec3(4.0, 2.0, 0.0),
            end: Vec3(0.0, 2.0, 0.0),
        },
        PolycurveSegment::Arc {
            start: Vec3(0.0, 2.0, 0.0),
            mid: Vec3(-1.0, 1.0, 0.0),
            end: Vec3(0.0, 0.0, 0.0),
        },
    ];
    let stadium_out = offset_polycurve(&stadium, Z, -1.0, CORNER_SMOOTH, true, true)
        .expect("stadium Smooth offset");
    assert_eq!(stadium_out.len(), 4);
}

#[test]
fn issue_500_collinear_and_180_hairpin_guards() {
    // Collinear continuation produces no SmoothBezier fill.
    let collinear = [
        Vec3(0.0, 0.0, 0.0),
        Vec3(5.0, 0.0, 0.0),
        Vec3(10.0, 0.0, 0.0),
    ];
    let col_segs = offset_polyline(&collinear, Z, -1.0, CORNER_SMOOTH, true, false)
        .expect("collinear Smooth offset");
    assert_eq!(col_segs.len(), 2);
    assert!(col_segs
        .iter()
        .all(|s| matches!(s, OffsetSegment::Line(_, _))));

    // Direct build_smooth_corner guards: collinear theta == 0, zero chord, zero distance, NaN.
    assert!(build_smooth_corner(
        Vec3(0.0, -1.0, 0.0),
        Vec3(1.0, 0.0, 0.0),
        Vec3(1.0, -1.0, 0.0),
        Vec3(1.0, 0.0, 0.0),
        1.0
    )
    .is_none());
    assert!(build_smooth_corner(
        Vec3(0.0, -1.0, 0.0),
        Vec3(1.0, 0.0, 0.0),
        Vec3(0.0, -1.0, 0.0),
        Vec3(0.0, 1.0, 0.0),
        1.0
    )
    .is_none());
    assert!(build_smooth_corner(
        Vec3(4.0, -1.0, 0.0),
        Vec3(1.0, 0.0, 0.0),
        Vec3(5.0, 0.0, 0.0),
        Vec3(0.0, 1.0, 0.0),
        0.0
    )
    .is_none());
    assert!(build_smooth_corner(
        Vec3(4.0, -1.0, 0.0),
        Vec3(1.0, 0.0, 0.0),
        Vec3(5.0, 0.0, 0.0),
        Vec3(0.0, 1.0, 0.0),
        f64::NAN
    )
    .is_none());

    // 180-degree hairpin reversal: (0,0)->(5,0)->(0,0), distance -1.0.
    let hairpin = [
        Vec3(0.0, 0.0, 0.0),
        Vec3(5.0, 0.0, 0.0),
        Vec3(0.0, 0.0, 0.0),
    ];
    let hp_segs = offset_polyline(&hairpin, Z, -1.0, CORNER_SMOOTH, true, false)
        .expect("hairpin Smooth offset");
    assert_eq!(hp_segs.len(), 3);
    let OffsetSegment::SmoothBezier(cps) = hp_segs[1] else {
        panic!("expected SmoothBezier at 180-degree hairpin");
    };
    let expected_h = (4.0 / 3.0) * FRAC_PI_4.dtan() * 1.0; // (4/3)*1 = 4/3
    assert!((expected_h - 4.0 / 3.0).abs() < 1e-12);
    assert!(dist(cps[0], Vec3(5.0, -1.0, 0.0)) < 1e-12);
    assert!(dist(cps[3], Vec3(5.0, 1.0, 0.0)) < 1e-12);
    assert!((norm(sub(cps[1], cps[0])) - expected_h).abs() < 1e-12);
    assert!((norm(sub(cps[3], cps[2])) - expected_h).abs() < 1e-12);
    assert!(tangent_angle_rad(sub(cps[1], cps[0]), Vec3(1.0, 0.0, 0.0)) < 1e-9);
    assert!(tangent_angle_rad(sub(cps[3], cps[2]), Vec3(-1.0, 0.0, 0.0)) < 1e-9);
    // Midpoint B(0.5) = (6, 0, 0), exact distance 1.0 from hairpin tip (5, 0, 0).
    let mid = eval_cubic_bezier(&cps, 0.5);
    assert!(dist(mid, Vec3(6.0, 0.0, 0.0)) < 1e-12);
}

#[test]
fn issue_500_ffi_c_abi_smooth_polyline_and_polycurve() {
    // 1. L polyline 10x10 via C ABI
    let verts = [0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 10.0, 10.0, 0.0];
    let normal = [0.0, 0.0, 1.0];
    let mut seg_count = MaybeUninit::<usize>::uninit();
    let mut point_doubles = MaybeUninit::<usize>::uninit();

    let rc_short = unsafe {
        narwhal_pure_core_offset_polyline_v1(
            verts.as_ptr(),
            3,
            normal.as_ptr(),
            -1.0,
            CORNER_SMOOTH,
            1,
            0,
            std::ptr::null_mut(),
            0,
            seg_count.as_mut_ptr(),
            std::ptr::null_mut(),
            0,
            point_doubles.as_mut_ptr(),
        )
    };
    assert_eq!(rc_short, ERR_SHORT);
    assert_eq!(unsafe { seg_count.assume_init() }, 3);
    assert_eq!(unsafe { point_doubles.assume_init() }, 6 + 12 + 6);

    let mut kinds = [MaybeUninit::<u32>::uninit(); 3];
    let mut points = [MaybeUninit::<f64>::uninit(); 24];
    let rc_ok = unsafe {
        narwhal_pure_core_offset_polyline_v1(
            verts.as_ptr(),
            3,
            normal.as_ptr(),
            -1.0,
            CORNER_SMOOTH,
            1,
            0,
            kinds.as_mut_ptr().cast::<u32>(),
            kinds.len(),
            seg_count.as_mut_ptr(),
            points.as_mut_ptr().cast::<f64>(),
            points.len(),
            point_doubles.as_mut_ptr(),
        )
    };
    assert_eq!(rc_ok, OK);
    assert_eq!(
        [
            unsafe { kinds[0].assume_init() },
            unsafe { kinds[1].assume_init() },
            unsafe { kinds[2].assume_init() },
        ],
        [SEG_LINE, SEG_SMOOTH_BEZIER, SEG_LINE]
    );
    let p0 = Vec3(
        unsafe { points[6].assume_init() },
        unsafe { points[7].assume_init() },
        unsafe { points[8].assume_init() },
    );
    let p1 = Vec3(
        unsafe { points[9].assume_init() },
        unsafe { points[10].assume_init() },
        unsafe { points[11].assume_init() },
    );
    assert!(dist(p0, Vec3(10.0, -1.0, 0.0)) < 1e-12);
    let expected_h = (4.0 / 3.0) * (PI / 8.0).dtan();
    assert!((norm(sub(p1, p0)) - expected_h).abs() < 1e-12);

    // 2. Joined line+arc polycurve via C ABI with CORNER_SMOOTH
    let in_kinds = [SEG_LINE, SEG_ARC];
    let in_points = [
        0.0, 0.0, 0.0, 4.0, 0.0, 0.0, // line
        4.0, 0.0, 0.0, 5.0, 2.0, 0.0, 4.0, 4.0, 0.0, // arc
    ];
    let rc_pc_short = unsafe {
        narwhal_pure_core_offset_polycurve_v1(
            in_kinds.as_ptr(),
            in_kinds.len(),
            in_points.as_ptr(),
            in_points.len(),
            normal.as_ptr(),
            -1.0,
            CORNER_SMOOTH,
            1,
            0,
            std::ptr::null_mut(),
            0,
            seg_count.as_mut_ptr(),
            std::ptr::null_mut(),
            0,
            point_doubles.as_mut_ptr(),
        )
    };
    assert_eq!(rc_pc_short, ERR_SHORT);
    assert_eq!(unsafe { seg_count.assume_init() }, 3);
    assert_eq!(unsafe { point_doubles.assume_init() }, 6 + 12 + 9);

    let mut pc_kinds = [MaybeUninit::<u32>::uninit(); 3];
    let mut pc_points = [MaybeUninit::<f64>::uninit(); 27];
    let rc_pc_ok = unsafe {
        narwhal_pure_core_offset_polycurve_v1(
            in_kinds.as_ptr(),
            in_kinds.len(),
            in_points.as_ptr(),
            in_points.len(),
            normal.as_ptr(),
            -1.0,
            CORNER_SMOOTH,
            1,
            0,
            pc_kinds.as_mut_ptr().cast::<u32>(),
            pc_kinds.len(),
            seg_count.as_mut_ptr(),
            pc_points.as_mut_ptr().cast::<f64>(),
            pc_points.len(),
            point_doubles.as_mut_ptr(),
        )
    };
    assert_eq!(rc_pc_ok, OK);
    assert_eq!(
        [
            unsafe { pc_kinds[0].assume_init() },
            unsafe { pc_kinds[1].assume_init() },
            unsafe { pc_kinds[2].assume_init() },
        ],
        [SEG_LINE, SEG_SMOOTH_BEZIER, SEG_ARC]
    );

    // 3. Refusals: Chamfer on polycurve, trim=0 on polycurve
    let rc_chamfer = unsafe {
        narwhal_pure_core_offset_polycurve_v1(
            in_kinds.as_ptr(),
            in_kinds.len(),
            in_points.as_ptr(),
            in_points.len(),
            normal.as_ptr(),
            -1.0,
            CORNER_CHAMFER,
            1,
            0,
            std::ptr::null_mut(),
            0,
            seg_count.as_mut_ptr(),
            std::ptr::null_mut(),
            0,
            point_doubles.as_mut_ptr(),
        )
    };
    assert_eq!(rc_chamfer, ERR_INVALID);

    let rc_notrim = unsafe {
        narwhal_pure_core_offset_polycurve_v1(
            in_kinds.as_ptr(),
            in_kinds.len(),
            in_points.as_ptr(),
            in_points.len(),
            normal.as_ptr(),
            -1.0,
            CORNER_SMOOTH,
            0,
            0,
            std::ptr::null_mut(),
            0,
            seg_count.as_mut_ptr(),
            std::ptr::null_mut(),
            0,
            point_doubles.as_mut_ptr(),
        )
    };
    assert_eq!(rc_notrim, ERR_INVALID);
}
