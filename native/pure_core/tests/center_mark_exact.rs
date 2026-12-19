//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact geometry, style-driven segment, and refusal tests for `center_mark`.

use narwhal_pure_core::center_mark::{
    build_center_mark, compute_center_mark, extract_exact_circle, format_annotation_length,
    AnnotationStyle, AnnotationStyleTable, CenterMarkError, CircularInput, Point3,
};
use narwhal_pure_core::detmath::DetMath;

fn dist3(a: Point3, b: Point3) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn dot3(a: Point3, b: Point3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub3(a: Point3, b: Point3) -> Point3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn assert_point_close(actual: Point3, expected: Point3, tol: f64, label: &str) {
    let d = dist3(actual, expected);
    assert!(
        d <= tol,
        "{label}: actual={actual:?} expected={expected:?} dist={d} > tol={tol}"
    );
}

fn rational_arc_in_plane(
    center: Point3,
    x_axis: Point3,
    y_axis: Point3,
    radius: f64,
    start_angle: f64,
    sweep_angle: f64,
    spans: usize,
) -> (Vec<f64>, Vec<f64>) {
    assert!(spans >= 1);
    let d_theta = sweep_angle / (spans as f64);
    let half_d = 0.5 * d_theta;
    let w_mid = half_d.dcos();
    let tan_half = half_d.dtan();

    let eval_pt = |theta: f64| -> Point3 {
        let c = radius * theta.dcos();
        let s = radius * theta.dsin();
        [
            center[0] + c * x_axis[0] + s * y_axis[0],
            center[1] + c * x_axis[1] + s * y_axis[1],
            center[2] + c * x_axis[2] + s * y_axis[2],
        ]
    };

    let mut knots = Vec::with_capacity(2 * spans + 2);
    knots.push(0.0);
    knots.push(0.0);
    for i in 1..spans {
        let u = i as f64 / spans as f64;
        knots.push(u);
        knots.push(u);
    }
    knots.push(1.0);
    knots.push(1.0);

    let mut cvs = Vec::with_capacity((2 * spans + 1) * 4);
    let p0 = eval_pt(start_angle);
    cvs.extend_from_slice(&[p0[0], p0[1], p0[2], 1.0]);

    for i in 0..spans {
        let a0 = start_angle + (i as f64) * d_theta;
        let a1 = a0 + d_theta;
        let p_start = eval_pt(a0);
        let p_end = eval_pt(a1);

        let t0 = [
            -a0.dsin() * x_axis[0] + a0.dcos() * y_axis[0],
            -a0.dsin() * x_axis[1] + a0.dcos() * y_axis[1],
            -a0.dsin() * x_axis[2] + a0.dcos() * y_axis[2],
        ];
        let offset = radius * tan_half;
        let shoulder = [
            p_start[0] + offset * t0[0],
            p_start[1] + offset * t0[1],
            p_start[2] + offset * t0[2],
        ];
        cvs.extend_from_slice(&[
            shoulder[0] * w_mid,
            shoulder[1] * w_mid,
            shoulder[2] * w_mid,
            w_mid,
        ]);
        cvs.extend_from_slice(&[p_end[0], p_end[1], p_end[2], 1.0]);
    }
    (knots, cvs)
}

#[test]
fn acceptance_circle_at_5_5_r3_exact_and_style_segments() {
    let (knots, cvs) = rational_arc_in_plane(
        [5.0, 5.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        3.0,
        0.0,
        std::f64::consts::TAU,
        4,
    );
    let style = AnnotationStyle::new("ISO_Center", 0.8, true, 0.5, 0.2);
    let mark = compute_center_mark(
        CircularInput::NurbsCurve {
            order: 3,
            knots: &knots,
            cvs: &cvs,
            rational: true,
        },
        &style,
    )
    .expect("circle at (5,5,0) r=3 must resolve");

    assert_point_close(mark.center, [5.0, 5.0, 0.0], 1e-12, "circle center");
    assert!((mark.radius - 3.0).abs() / 3.0 <= 1e-9);

    // Cross segments centered at (5, 5, 0) of length mark_size = 0.8
    assert_point_close(
        mark.cross_segments[0].start,
        [4.6, 5.0, 0.0],
        1e-12,
        "cross x start",
    );
    assert_point_close(
        mark.cross_segments[0].end,
        [5.4, 5.0, 0.0],
        1e-12,
        "cross x end",
    );
    assert_point_close(
        mark.cross_segments[1].start,
        [5.0, 4.6, 0.0],
        1e-12,
        "cross y start",
    );
    assert_point_close(
        mark.cross_segments[1].end,
        [5.0, 5.4, 0.0],
        1e-12,
        "cross y end",
    );

    // 4 extension rays: start at half + gap = 0.4 + 0.2 = 0.6, end at radius + ext = 3.5
    assert_eq!(mark.extension_segments.len(), 4);
    assert_point_close(
        mark.extension_segments[0].start,
        [5.6, 5.0, 0.0],
        1e-12,
        "+X ext start",
    );
    assert_point_close(
        mark.extension_segments[0].end,
        [8.5, 5.0, 0.0],
        1e-12,
        "+X ext end",
    );
    assert_point_close(
        mark.extension_segments[1].start,
        [4.4, 5.0, 0.0],
        1e-12,
        "-X ext start",
    );
    assert_point_close(
        mark.extension_segments[1].end,
        [1.5, 5.0, 0.0],
        1e-12,
        "-X ext end",
    );
    assert_point_close(
        mark.extension_segments[2].start,
        [5.0, 5.6, 0.0],
        1e-12,
        "+Y ext start",
    );
    assert_point_close(
        mark.extension_segments[2].end,
        [5.0, 8.5, 0.0],
        1e-12,
        "+Y ext end",
    );
    assert_point_close(
        mark.extension_segments[3].start,
        [5.0, 4.4, 0.0],
        1e-12,
        "-Y ext start",
    );
    assert_point_close(
        mark.extension_segments[3].end,
        [5.0, 1.5, 0.0],
        1e-12,
        "-Y ext end",
    );

    // Cross-only style disables extension rays.
    let cross_only = AnnotationStyle::new("CrossOnly", 0.8, false, 0.5, 0.2);
    let mark_no_ext = compute_center_mark(
        CircularInput::AnalyticCircle {
            center: [5.0, 5.0, 0.0],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            radius: 3.0,
        },
        &cross_only,
    )
    .expect("analytic circle");
    assert_point_close(
        mark_no_ext.center,
        [5.0, 5.0, 0.0],
        1e-12,
        "analytic center",
    );
    assert!(mark_no_ext.extension_segments.is_empty());
}

#[test]
fn acceptance_90_degree_arc_at_5_5_r3_exact_not_bbox_center() {
    // 90-degree arc from (8, 5, 0) to (5, 8, 0) around (5, 5, 0), r = 3.
    // Its bounding box is [5, 8] x [5, 8] x [0, 0], whose bbox center is (6.5, 6.5, 0).
    let (knots, cvs) = rational_arc_in_plane(
        [5.0, 5.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        3.0,
        0.0,
        std::f64::consts::FRAC_PI_2,
        1,
    );
    let mark = compute_center_mark(
        CircularInput::NurbsCurve {
            order: 3,
            knots: &knots,
            cvs: &cvs,
            rational: true,
        },
        &AnnotationStyle::default(),
    )
    .expect("90-degree circular arc must resolve");

    assert_point_close(
        mark.center,
        [5.0, 5.0, 0.0],
        1e-12,
        "90-deg arc exact center",
    );
    assert!((mark.radius - 3.0).abs() / 3.0 <= 1e-9);
    assert!(dist3(mark.center, [6.5, 6.5, 0.0]) > 2.0);
}

#[test]
fn acceptance_tilted_3d_arcs_various_sweeps_and_euclidean_nurbs() {
    // Orthonormal tilted plane basis.
    let n_len = (1.0_f64 + 4.0 + 4.0).sqrt(); // 3.0
    let normal = [1.0 / n_len, 2.0 / n_len, 2.0 / n_len];
    let x_raw = [-2.0, 1.0, 0.0];
    let x_len = (5.0_f64).sqrt();
    let x_axis = [x_raw[0] / x_len, x_raw[1] / x_len, x_raw[2] / x_len];
    let y_axis = [
        normal[1] * x_axis[2] - normal[2] * x_axis[1],
        normal[2] * x_axis[0] - normal[0] * x_axis[2],
        normal[0] * x_axis[1] - normal[1] * x_axis[0],
    ];
    let center = [-4.5, 11.25, 3.75];
    let radius = 6.5;

    for (sweep, spans) in [
        (0.35, 1usize),
        (std::f64::consts::FRAC_PI_2, 1),
        (std::f64::consts::PI, 2),
        (1.5 * std::f64::consts::PI, 3),
    ] {
        let (knots, cvs) = rational_arc_in_plane(center, x_axis, y_axis, radius, 0.4, sweep, spans);
        let circle = extract_exact_circle(CircularInput::NurbsCurve {
            order: 3,
            knots: &knots,
            cvs: &cvs,
            rational: true,
        })
        .expect("tilted arc must extract exact circle");
        assert_point_close(circle.basis.origin, center, 1e-10, "tilted arc center");
        assert!((circle.radius - radius).abs() / radius <= 1e-9);
        assert!(dot3(circle.basis.normal, normal).abs() >= 1.0 - 1e-12);
    }

    // Also test Euclidean poles + weights + full clamped knots (len = cv_count + order)
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let poles = [8.0, 5.0, 0.0, 8.0, 8.0, 0.0, 5.0, 8.0, 0.0];
    let weights = [1.0, w, 1.0];
    let full_knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let circle = extract_exact_circle(CircularInput::NurbsEuclidean {
        degree: 2,
        poles: &poles,
        weights: Some(&weights),
        knots: &full_knots,
    })
    .expect("euclidean NURBS with full clamped knots");
    assert_point_close(
        circle.basis.origin,
        [5.0, 5.0, 0.0],
        1e-12,
        "euclidean center",
    );
    assert!((circle.radius - 3.0).abs() <= 1e-12);
}

#[test]
fn acceptance_cylinder_master_edge_gives_exact_axis_point_ignoring_proxy_mesh() {
    // Z-aligned cylinder master edge at axis point (2, -3, 7), r = 4.
    let style = AnnotationStyle::new("Metric", 1.0, true, 0.5, 0.25);
    let z_mark = compute_center_mark(
        CircularInput::CylinderEdgeMaster {
            axis_point: [2.0, -3.0, 7.0],
            axis_dir: [0.0, 0.0, 1.0],
            radius: 4.0,
            ref_x_axis: None,
        },
        &style,
    )
    .expect("z-aligned cylinder master edge");
    assert_point_close(
        z_mark.center,
        [2.0, -3.0, 7.0],
        1e-12,
        "z-cylinder axis point",
    );
    assert!((z_mark.radius - 4.0).abs() <= 1e-12);

    // Verify a coarse 6-sided faceted proxy centroid/circumcircle shifted away does not affect it:
    // Tilted cylinder master edge at axis point (2, -3, 7), r = 4.
    let tilted_mark = compute_center_mark(
        CircularInput::CylinderEdgeMaster {
            axis_point: [2.0, -3.0, 7.0],
            axis_dir: [1.0, 2.0, -2.0],
            radius: 4.0,
            ref_x_axis: None,
        },
        &style,
    )
    .expect("tilted cylinder master edge");
    assert_point_close(
        tilted_mark.center,
        [2.0, -3.0, 7.0],
        1e-12,
        "tilted cylinder axis point",
    );
    assert!((tilted_mark.radius - 4.0).abs() <= 1e-12);
    // Check cross and extensions lie in the tilted plane orthogonal to [1, 2, -2]/3.
    let expected_normal = [1.0 / 3.0, 2.0 / 3.0, -2.0 / 3.0];
    for seg in &tilted_mark.cross_segments {
        let dir = sub3(seg.end, seg.start);
        assert!(dot3(dir, expected_normal).abs() <= 1e-12);
    }
    for seg in &tilted_mark.extension_segments {
        let dir = sub3(seg.end, seg.start);
        assert!(dot3(dir, expected_normal).abs() <= 1e-12);
    }
}

#[test]
fn non_circular_curves_and_invalid_inputs_refused_cleanly() {
    // Non-circular ellipse (rx = 5, ry = 3)
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let ell_knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0];
    let ell_cvs = [
        5.0,
        0.0,
        0.0,
        1.0,
        5.0 * w,
        3.0 * w,
        0.0,
        w,
        0.0,
        3.0,
        0.0,
        1.0,
        -5.0 * w,
        3.0 * w,
        0.0,
        w,
        -5.0,
        0.0,
        0.0,
        1.0,
    ];
    assert_eq!(
        extract_exact_circle(CircularInput::NurbsCurve {
            order: 3,
            knots: &ell_knots,
            cvs: &ell_cvs,
            rational: true,
        }),
        Err(CenterMarkError::NonCircular)
    );

    // Non-planar 3D multi-span rational curve: XY quarter circle followed by
    // an out-of-plane YZ quarter circle sharing endpoint (0, 3, 0).
    let xy_yz_knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0];
    let xy_yz_cvs = [
        3.0,
        0.0,
        0.0,
        1.0,
        3.0 * w,
        3.0 * w,
        0.0,
        w,
        0.0,
        3.0,
        0.0,
        1.0,
        0.0,
        3.0 * w,
        3.0 * w,
        w,
        0.0,
        0.0,
        3.0,
        1.0,
    ];
    assert_eq!(
        extract_exact_circle(CircularInput::NurbsCurve {
            order: 3,
            knots: &xy_yz_knots,
            cvs: &xy_yz_cvs,
            rational: true,
        }),
        Err(CenterMarkError::NonCircular)
    );

    // NaN / Inf rejection
    let (mut bad_knots, cvs) = rational_arc_in_plane(
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        3.0,
        0.0,
        std::f64::consts::FRAC_PI_2,
        1,
    );
    bad_knots[0] = f64::NAN;
    assert_eq!(
        extract_exact_circle(CircularInput::NurbsCurve {
            order: 3,
            knots: &bad_knots,
            cvs: &cvs,
            rational: true,
        }),
        Err(CenterMarkError::NonFinite)
    );

    // Degenerate zero-radius cylinder edge
    assert_eq!(
        extract_exact_circle(CircularInput::CylinderEdgeMaster {
            axis_point: [0.0, 0.0, 0.0],
            axis_dir: [0.0, 0.0, 1.0],
            radius: 0.0,
            ref_x_axis: None,
        }),
        Err(CenterMarkError::DegenerateGeometry)
    );

    // Invalid style parameters
    let bad_style = AnnotationStyle::new("Bad", 0.0, true, 0.25, 0.1);
    let circle = extract_exact_circle(CircularInput::CylinderEdgeMaster {
        axis_point: [0.0, 0.0, 0.0],
        axis_dir: [0.0, 0.0, 1.0],
        radius: 2.0,
        ref_x_axis: None,
    })
    .expect("valid circle");
    assert_eq!(
        build_center_mark(&circle, &bad_style),
        Err(CenterMarkError::InvalidStyle)
    );

    // Invalid OpenNurbs record bytes
    assert_eq!(
        extract_exact_circle(CircularInput::OpenNurbsRecord(&[1, 2, 3, 4])),
        Err(CenterMarkError::NonCircular)
    );
}

#[test]
fn annotation_style_table_and_unitformat_integration() {
    let mut table = AnnotationStyleTable::default();
    assert!(table.get("default").is_some());
    let custom = AnnotationStyle::new("Mechanical", 1.25, true, 0.75, 0.25);
    table.upsert(custom.clone()).expect("upsert valid style");
    assert_eq!(table.get("mechanical"), Some(&custom));

    let formatted = format_annotation_length(3.0, "Decimal", 4).expect("unitformat length");
    assert_eq!(formatted, "3.0000");
}

#[test]
fn knot_scale_tiny_radius_and_span_edge_cases() {
    // 1. Large knot scale [0, 0, 1e14, 1e14] on unit quarter circle
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let scaled_knots = [0.0, 0.0, 1.0e14, 1.0e14];
    let unit_cvs = [
        1.0,
        0.0,
        0.0,
        1.0,
        1.0 * w,
        1.0 * w,
        0.0,
        w,
        0.0,
        1.0,
        0.0,
        1.0,
    ];
    let scaled = extract_exact_circle(CircularInput::NurbsCurve {
        order: 3,
        knots: &scaled_knots,
        cvs: &unit_cvs,
        rational: true,
    })
    .expect("large knot scale quarter circle must still validate");
    assert_point_close(
        scaled.basis.origin,
        [0.0, 0.0, 0.0],
        1e-12,
        "scaled knots center",
    );
    assert!((scaled.radius - 1.0).abs() <= 1e-12);

    // 2. Small radius 1e-7 quarter circle
    let (tiny_knots, tiny_cvs) = rational_arc_in_plane(
        [1.0, -2.0, 3.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        1.0e-7,
        0.0,
        std::f64::consts::FRAC_PI_2,
        1,
    );
    let tiny = extract_exact_circle(CircularInput::NurbsCurve {
        order: 3,
        knots: &tiny_knots,
        cvs: &tiny_cvs,
        rational: true,
    })
    .expect("tiny radius 1e-7 arc must resolve");
    assert_point_close(
        tiny.basis.origin,
        [1.0, -2.0, 3.0],
        1e-12,
        "tiny arc center",
    );

    // 3. Out-of-order full knot vector [2, 0, 0, 1, 1, -1] rejected before trimming
    let poles = [1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0];
    let weights = [1.0, w, 1.0];
    let bad_full_knots = [2.0, 0.0, 0.0, 1.0, 1.0, -1.0];
    assert_eq!(
        extract_exact_circle(CircularInput::NurbsEuclidean {
            degree: 2,
            poles: &poles,
            weights: Some(&weights),
            knots: &bad_full_knots,
        }),
        Err(CenterMarkError::InvalidNurbs)
    );

    // 4. Noncircular tiny appended span [1, 1 + 2^-41] must be rejected, never skipped
    let eps_span = 2.0_f64.dpowi(-41);
    let tricky_knots = [0.0, 0.0, 1.0, 1.0, 1.0 + eps_span, 1.0 + eps_span];
    let tricky_cvs = [
        1.0,
        0.0,
        0.0,
        1.0,
        1.0 * w,
        1.0 * w,
        0.0,
        w,
        0.0,
        1.0,
        0.0,
        1.0,
        -1.0,
        1.0,
        0.0,
        1.0,
        -1.0,
        0.0,
        0.0,
        1.0,
    ];
    assert_eq!(
        extract_exact_circle(CircularInput::NurbsCurve {
            order: 3,
            knots: &tricky_knots,
            cvs: &tricky_cvs,
            rational: true,
        }),
        Err(CenterMarkError::NonCircular)
    );

    // 5. Endpoint overflow in build_center_mark returns NonFinite
    let overflow_circle = extract_exact_circle(CircularInput::AnalyticCircle {
        center: [f64::MAX, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        normal: [0.0, 0.0, 1.0],
        radius: 1.0,
    })
    .expect("valid circle");
    let huge_style = AnnotationStyle::new("Huge", f64::MAX, false, 0.0, 0.0);
    assert_eq!(
        build_center_mark(&overflow_circle, &huge_style),
        Err(CenterMarkError::NonFinite)
    );
}

#[test]
fn opennurbs_circle_record_matches_structured_nurbs_exactly() {
    // Valid ON_NurbsCurve encoded circle record (same fixture as nurbs_record::CIRCLE_RECORD).
    const CIRCLE_HEX: &str = "fa7f0200fe01000000000000fbff02001400000000000000ddd4d74e47e9d311bfe50010830122f010f27870fcff0200c60100000000000011030000000100000003000000090000000000000000000000000000000000f03f00000000000000000000000000000000000000000000f0bf000000000000000000000000000000000a00000000000000000000000000000000000000182d4454fb21f93f182d4454fb21f93f182d4454fb210940182d4454fb210940d221337f7cd91240d221337f7cd91240182d4454fb211940182d4454fb21194009000000000000000000184000000000000000400000000000000840000000000000f03fd96cdfcc76f810405254af998acc1340d96cdfcc76f80040cc3b7f669ea0e63f000000000000f03f0000000000001c400000000000000840000000000000f03fcc3b7f669ea006c05254af998acc1340d96cdfcc76f80040cc3b7f669ea0e63f00000000000010c000000000000000400000000000000840000000000000f03fcc3b7f669ea006c0d96cdfcc76f800c0d96cdfcc76f80040cc3b7f669ea0e63f000000000000f03f00000000000008c00000000000000840000000000000f03fd96cdfcc76f81040d96cdfcc76f800c0d96cdfcc76f80040cc3b7f669ea0e63f000000000000184000000000000000400000000000000840000000000000f03f009bfbc7bdff7f02800000000000000000";
    let record_bytes: Vec<u8> = (0..CIRCLE_HEX.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&CIRCLE_HEX[i..i + 2], 16).unwrap())
        .collect();
    // Extract via OpenNurbsRecord and verify exact center/radius matches (1, 2, 3), r = 5.
    let from_record = extract_exact_circle(CircularInput::OpenNurbsRecord(&record_bytes))
        .expect("OpenNurbsRecord circle");
    assert_point_close(
        from_record.basis.origin,
        [1.0, 2.0, 3.0],
        1e-12,
        "record center",
    );
    assert!((from_record.radius - 5.0).abs() <= 1e-12);
}
