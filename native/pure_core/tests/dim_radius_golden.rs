//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent closed-form and edge-case tests for `narwhal_pure_core::dim_radius`.
//!
//! Covers exact analytic circles/arcs, rational NURBS circles/arcs in arbitrary
//! 3D planes, exact cylinder and filleted-box master edges with attached coarse
//! faceted display proxies, explicit named refusal of non-circular curves,
//! `PointOnCurve` arrow placement, leader geometry, and `unitformat.rs` text
//! formatting without rounding the underlying `f64` radius.

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::dim_radius::{
    build_dim_radius, compute_dim_radius, extract_circle, format_radius,
    nurbs_from_poles_weights_knots, resolve_point_on_curve, AnnotationStyle, DimRadiusError,
    ExactRadiusSource, MasterEdgeKind, NurbsCurveData, Vec3,
};
use narwhal_pure_core::unitformat::DisplayMode;
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI};

fn norm3(v: Vec3) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn sub3(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn assert_vec_close(actual: Vec3, expected: Vec3, tol: f64, label: &str) {
    let err = norm3(sub3(actual, expected));
    assert!(
        err <= tol,
        "{label}: actual={actual:?} expected={expected:?} err={err} > tol={tol}"
    );
}

fn make_nurbs_circle_in_frame(
    center: Vec3,
    x_axis: Vec3,
    y_axis: Vec3,
    radius: f64,
) -> NurbsCurveData {
    let dir = [
        [1.0, 0.0],
        [1.0, 1.0],
        [0.0, 1.0],
        [-1.0, 1.0],
        [-1.0, 0.0],
        [-1.0, -1.0],
        [0.0, -1.0],
        [1.0, -1.0],
        [1.0, 0.0],
    ];
    let w = FRAC_1_SQRT_2;
    let weights = [1.0, w, 1.0, w, 1.0, w, 1.0, w, 1.0];
    let mut cvs = Vec::with_capacity(36);
    for ([ux, uy], wt) in dir.iter().zip(weights.iter()) {
        let p = [
            center[0] + radius * (ux * x_axis[0] + uy * y_axis[0]),
            center[1] + radius * (ux * x_axis[1] + uy * y_axis[1]),
            center[2] + radius * (ux * x_axis[2] + uy * y_axis[2]),
        ];
        cvs.extend_from_slice(&[p[0] * wt, p[1] * wt, p[2] * wt, *wt]);
    }
    let h = FRAC_PI_2;
    let knots = vec![
        0.0,
        0.0,
        h,
        h,
        2.0 * h,
        2.0 * h,
        3.0 * h,
        3.0 * h,
        4.0 * h,
        4.0 * h,
    ];
    NurbsCurveData {
        order: 3,
        knots,
        cvs,
        rational: true,
    }
}

fn make_nurbs_quarter_arc(center: Vec3, radius: f64) -> NurbsCurveData {
    let poles = vec![
        [center[0] + radius, center[1], center[2]],
        [center[0] + radius, center[1] + radius, center[2]],
        [center[0], center[1] + radius, center[2]],
    ];
    let weights = vec![1.0, FRAC_1_SQRT_2, 1.0];
    let knots = vec![0.0, 0.0, 1.0, 1.0];
    nurbs_from_poles_weights_knots("QuarterArc", 2, &poles, Some(&weights), &knots)
        .expect("valid quarter arc")
}

#[test]
fn circle_r12_5_exact_and_formatted_r12_5() {
    let style = AnnotationStyle::default();
    let src = ExactRadiusSource::AnalyticCircle {
        center: [0.0, 0.0, 0.0],
        normal: [0.0, 0.0, 1.0],
        x_axis: [1.0, 0.0, 0.0],
        radius: 12.5,
    };
    let rec = compute_dim_radius("Circle_12_5", &src, None, [18.0, 0.0, 0.0], &style)
        .expect("analytic circle must succeed");
    assert!((rec.radius - 12.5).abs() <= 1.0e-12);
    assert_eq!(rec.formatted_text, "R12.5");
    assert!(rec.is_full_circle);
    assert_vec_close(rec.arrow_point, [12.5, 0.0, 0.0], 1.0e-12, "arrow");
    assert_eq!(
        rec.leader_points,
        vec![[0.0, 0.0, 0.0], [12.5, 0.0, 0.0], [18.0, 0.0, 0.0]]
    );

    // Same circle in tilted 3D plane represented as exact rational NURBS.
    let nx = [3.0 / 5.0, 4.0 / 5.0, 0.0];
    let ny = [
        -4.0 / 5.0 * (5.0 / 13.0),
        3.0 / 5.0 * (5.0 / 13.0),
        12.0 / 13.0,
    ];
    let ny_len = norm3(ny);
    let ny = [ny[0] / ny_len, ny[1] / ny_len, ny[2] / ny_len];
    let nurbs_src =
        ExactRadiusSource::NurbsCurve(make_nurbs_circle_in_frame([10.0, -4.0, 2.0], nx, ny, 12.5));
    let nurbs_rec = compute_dim_radius(
        "TiltedNurbsCircle",
        &nurbs_src,
        None,
        [25.0, 0.0, 2.0],
        &style,
    )
    .expect("tilted rational NURBS circle must succeed");
    assert!((nurbs_rec.radius - 12.5).abs() <= 1.0e-9 * 12.5);
    assert_eq!(nurbs_rec.formatted_text, "R12.5");
    assert!(nurbs_rec.is_full_circle);
    assert_vec_close(
        nurbs_rec.center,
        [10.0, -4.0, 2.0],
        1.0e-10,
        "tilted center",
    );
}

#[test]
fn filleted_box_arc_edge_gives_exact_fillet_radius() {
    let style = AnnotationStyle::default();
    let fillet_radius = 2.375;
    let src = ExactRadiusSource::AnalyticMasterEdge {
        master: MasterEdgeKind::FilletArc {
            center: [7.625, 7.625, 10.0],
            normal: [0.0, 0.0, 1.0],
            x_axis: [1.0, 0.0, 0.0],
            radius: fillet_radius,
            start_angle: 0.0,
            sweep_angle: FRAC_PI_2,
        },
        // Coarse 3-point chord proxy attached to display mesh.
        display_proxy: Some(vec![
            [10.0, 7.625, 10.0],
            [9.1, 9.1, 10.0],
            [7.625, 10.0, 10.0],
        ]),
    };
    let rec = compute_dim_radius("FilletedBox_Edge_4", &src, None, [12.0, 12.0, 10.0], &style)
        .expect("fillet arc edge must succeed");
    assert!((rec.radius - fillet_radius).abs() <= 1.0e-12);
    assert!(!rec.is_full_circle);
    assert_eq!(rec.formatted_text, "R2.38");

    // Rational NURBS quarter-arc edge of a filleted box.
    let nurbs_arc = ExactRadiusSource::AnalyticMasterEdge {
        master: MasterEdgeKind::ExactNurbs(make_nurbs_quarter_arc(
            [7.625, 7.625, 10.0],
            fillet_radius,
        )),
        display_proxy: Some(vec![[10.0, 7.625, 10.0], [7.625, 10.0, 10.0]]),
    };
    let nurbs_rec = compute_dim_radius(
        "FilletedBox_NurbsEdge_4",
        &nurbs_arc,
        None,
        [12.0, 12.0, 10.0],
        &style,
    )
    .expect("rational NURBS fillet arc edge must succeed");
    assert!((nurbs_rec.radius - fillet_radius).abs() <= 1.0e-9 * fillet_radius);
}

#[test]
fn cylinder_master_edge_r7_with_coarse_proxy_gives_exact_7() {
    // Coarse 6-gon display proxy inscribed inside r=7 with a slight chord offset,
    // whose circumradius/fitted radius would NOT be 7.0 (e.g., midpoint sagitta or
    // unevenly faceted vertices with r ~ 6.1..6.8).
    let coarse_proxy: Vec<Vec3> = (0..6)
        .map(|i| {
            let angle = (i as f64) * (2.0 * PI / 6.0);
            let proxy_r = if i % 2 == 0 { 6.2 } else { 6.7 };
            [proxy_r * angle.dcos(), proxy_r * angle.dsin(), 5.0]
        })
        .collect();

    let src = ExactRadiusSource::AnalyticMasterEdge {
        master: MasterEdgeKind::CylinderCircle {
            center: [0.0, 0.0, 5.0],
            axis: [0.0, 0.0, 1.0],
            radius: 7.0,
        },
        display_proxy: Some(coarse_proxy),
    };
    let style = AnnotationStyle::default();
    let rec = compute_dim_radius("Cylinder_TopEdge", &src, None, [12.0, 0.0, 5.0], &style)
        .expect("cylinder master edge must succeed");

    let rel_err = (rec.radius - 7.0).abs() / 7.0;
    assert!(
        rel_err <= 1.0e-9,
        "cylinder edge radius {} differs from exact 7.0 by rel_err={rel_err}",
        rec.radius
    );
    assert_eq!(rec.formatted_text, "R7");
}

#[test]
fn non_circular_curves_are_refused_with_object_name() {
    // 1. Degree-3 free-form spline
    let freeform = nurbs_from_poles_weights_knots(
        "Spline_Freeform_01",
        3,
        &[
            [0.0, 0.0, 0.0],
            [2.0, 5.0, 0.0],
            [5.0, -2.0, 0.0],
            [8.0, 4.0, 0.0],
        ],
        None,
        &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    )
    .expect("valid spline buffer");
    let err = extract_circle(
        "Spline_Freeform_01",
        &ExactRadiusSource::NurbsCurve(freeform),
    )
    .expect_err("degree-3 free-form spline must be refused");
    assert!(matches!(err, DimRadiusError::NonCircularCurve { .. }));
    assert!(err.to_string().contains("Spline_Freeform_01"));

    // 2. Classic cubic Bezier quarter-circle approximation (max radial error ~2.7e-4 > 1e-9)
    let k = 4.0 * (2.0_f64.sqrt() - 1.0) / 3.0 * 10.0;
    let cubic_approx = nurbs_from_poles_weights_knots(
        "CubicBezierApprox_02",
        3,
        &[
            [10.0, 0.0, 0.0],
            [10.0, k, 0.0],
            [k, 10.0, 0.0],
            [0.0, 10.0, 0.0],
        ],
        None,
        &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    )
    .expect("valid cubic buffer");
    let err = extract_circle(
        "CubicBezierApprox_02",
        &ExactRadiusSource::NurbsCurve(cubic_approx),
    )
    .expect_err("cubic bezier approximation must not silently pass");
    assert!(err.to_string().contains("CubicBezierApprox_02"));

    // 3. Rational NURBS ellipse (a = 10.0, b = 9.999)
    let w = FRAC_1_SQRT_2;
    let ellipse_data = nurbs_from_poles_weights_knots(
        "Ellipse_03",
        2,
        &[
            [10.0, 0.0, 0.0],
            [10.0, 9.999, 0.0],
            [0.0, 9.999, 0.0],
            [-10.0, 9.999, 0.0],
            [-10.0, 0.0, 0.0],
            [-10.0, -9.999, 0.0],
            [0.0, -9.999, 0.0],
            [10.0, -9.999, 0.0],
            [10.0, 0.0, 0.0],
        ],
        Some(&[1.0, w, 1.0, w, 1.0, w, 1.0, w, 1.0]),
        &[
            0.0,
            0.0,
            FRAC_PI_2,
            FRAC_PI_2,
            PI,
            PI,
            3.0 * FRAC_PI_2,
            3.0 * FRAC_PI_2,
            2.0 * PI,
            2.0 * PI,
        ],
    )
    .expect("valid ellipse buffer");
    let err = extract_circle("Ellipse_03", &ExactRadiusSource::NurbsCurve(ellipse_data))
        .expect_err("ellipse must be refused");
    assert!(err.to_string().contains("Ellipse_03"));

    // 4. Straight line (degree 1)
    let line_data = nurbs_from_poles_weights_knots(
        "Line_04",
        1,
        &[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]],
        None,
        &[0.0, 1.0],
    )
    .expect("valid line buffer");
    let err = extract_circle("Line_04", &ExactRadiusSource::NurbsCurve(line_data))
        .expect_err("line must be refused");
    assert!(err.to_string().contains("Line_04"));

    // 5. Non-planar 3D degree-3 curve
    let nonplanar = nurbs_from_poles_weights_knots(
        "HelixSegment_05",
        3,
        &[
            [5.0, 0.0, 0.0],
            [5.0, 3.0, 1.0],
            [0.0, 5.0, 2.0],
            [-5.0, 3.0, 3.0],
        ],
        None,
        &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    )
    .expect("valid nonplanar buffer");
    let err = extract_circle("HelixSegment_05", &ExactRadiusSource::NurbsCurve(nonplanar))
        .expect_err("nonplanar spline must be refused");
    assert!(err.to_string().contains("HelixSegment_05"));
}

#[test]
fn point_on_curve_places_arrow_on_circle_and_clamps_to_arc() {
    let style = AnnotationStyle::default();
    let circle = extract_circle(
        "Circle_POC",
        &ExactRadiusSource::AnalyticCircle {
            center: [2.0, 3.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            x_axis: [1.0, 0.0, 0.0],
            radius: 5.0,
        },
    )
    .expect("valid circle");

    // Pick at 45 degrees.
    let touch = resolve_point_on_curve(&circle, "Circle_POC", [10.0, 11.0, 4.0])
        .expect("45 deg touch point");
    let expected_45 = [2.0 + 5.0 * FRAC_1_SQRT_2, 3.0 + 5.0 * FRAC_1_SQRT_2, 0.0];
    assert_vec_close(touch, expected_45, 1.0e-12, "45 deg touch");

    // Off-ray dim_location with pinned PointOnCurve builds center -> arrow -> elbow -> text.
    let rec = build_dim_radius(
        &circle,
        "Circle_POC",
        Some([2.0, 10.0, 0.0]),
        [10.0, 11.0, 0.0],
        &style,
    )
    .expect("pinned PointOnCurve");
    assert_vec_close(
        rec.arrow_point,
        [2.0, 8.0, 0.0],
        1.0e-12,
        "pinned north touch",
    );
    assert_eq!(rec.leader_points.len(), 4);
    assert_vec_close(rec.leader_points[0], [2.0, 3.0, 0.0], 1.0e-12, "center");
    assert_vec_close(rec.leader_points[1], [2.0, 8.0, 0.0], 1.0e-12, "arrow");
    assert_vec_close(rec.leader_points[2], [2.0, 11.0, 0.0], 1.0e-12, "elbow");
    assert_vec_close(rec.leader_points[3], [10.0, 11.0, 0.0], 1.0e-12, "text");

    // Open arc [0, pi/2] clamps PointOnCurve from -45 deg back to start endpoint (0 deg).
    let arc = extract_circle(
        "Arc_POC",
        &ExactRadiusSource::AnalyticArc {
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            x_axis: [1.0, 0.0, 0.0],
            radius: 4.0,
            start_angle: 0.0,
            sweep_angle: FRAC_PI_2,
        },
    )
    .expect("valid arc");
    let clamped =
        resolve_point_on_curve(&arc, "Arc_POC", [4.0, -1.0, 0.0]).expect("clamped to start");
    assert_vec_close(clamped, [4.0, 0.0, 0.0], 1.0e-12, "arc clamp");
}

#[test]
fn formatting_uses_unitformat_without_rounding_stored_radius() {
    let exact_r = 12.504_321_987;
    let dec_2_trim = AnnotationStyle::default();
    let rec = compute_dim_radius(
        "PreciseCircle",
        &ExactRadiusSource::AnalyticCircle {
            center: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            x_axis: [1.0, 0.0, 0.0],
            radius: exact_r,
        },
        None,
        [20.0, 0.0, 0.0],
        &dec_2_trim,
    )
    .expect("valid circle");
    assert!((rec.radius - exact_r).abs() <= 1.0e-15);
    assert_eq!(rec.formatted_text, "R12.5");

    let dec_2_fixed = AnnotationStyle {
        suppress_trailing_zeros: false,
        ..AnnotationStyle::default()
    };
    assert_eq!(format_radius(12.5, &dec_2_fixed).expect("fmt"), "R12.50");

    let frac = AnnotationStyle {
        display_mode: DisplayMode::Fractional,
        precision: 16,
        ..AnnotationStyle::default()
    };
    assert_eq!(format_radius(1.75, &frac).expect("fmt"), "R1-3/4");

    let feet_inch = AnnotationStyle {
        display_mode: DisplayMode::FeetInch,
        precision: 16,
        ..AnnotationStyle::default()
    };
    assert_eq!(format_radius(30.5, &feet_inch).expect("fmt"), "R2'-6 1/2\"");
}

#[test]
fn scaled_quarter_arc_r_1e_7_succeeds() {
    let r = 1.0e-7;
    let arc = make_nurbs_quarter_arc([0.0, 0.0, 0.0], r);
    let extracted = extract_circle("TinyQuarterArc", &ExactRadiusSource::NurbsCurve(arc))
        .expect("scaled quarter arc at r=1e-7 must succeed");
    assert!((extracted.radius - r).abs() / r <= 1.0e-9);
}

#[test]
fn nonplanar_control_polygon_oscillating_between_samples_is_refused() {
    // Degree-4 planar quarter arc with an interior Z bump on control point 2
    // so endpoints and chord stay near the plane while the interior bulges off-plane.
    let w = FRAC_1_SQRT_2;
    let poles = vec![
        [1.0, 0.0, 0.0],
        [1.0, 0.5, 0.0],
        [0.75, 0.75, 1.0e-4],
        [0.5, 1.0, 0.0],
        [0.0, 1.0, 0.0],
    ];
    let weights = vec![1.0, (1.0 + w) * 0.5, w, (1.0 + w) * 0.5, 1.0];
    let knots = vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
    let data =
        nurbs_from_poles_weights_knots("OutOfPlaneControlPoly", 4, &poles, Some(&weights), &knots)
            .expect("valid NURBS");
    let err = extract_circle(
        "OutOfPlaneControlPoly",
        &ExactRadiusSource::NurbsCurve(data),
    )
    .expect_err("nonplanar control polygon must be refused");
    assert!(matches!(err, DimRadiusError::NonCircularCurve { .. }));
    assert!(err.to_string().contains("OutOfPlaneControlPoly"));
}

#[test]
fn extreme_coordinate_overflow_in_arrow_or_leader_returns_nonfinite() {
    let huge_circle = extract_circle(
        "HugeCircle",
        &ExactRadiusSource::AnalyticCircle {
            center: [1.0e308, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            x_axis: [1.0, 0.0, 0.0],
            radius: 1.0e308,
        },
    )
    .expect("circle itself has finite fields");
    let err = resolve_point_on_curve(&huge_circle, "HugeCircle", [1.1e308, 0.0, 0.0])
        .expect_err("overflowed arrow point must fail with NonFinite");
    assert!(matches!(err, DimRadiusError::NonFinite { .. }));

    let unit = extract_circle(
        "UnitCircle",
        &ExactRadiusSource::AnalyticCircle {
            center: [0.0, 0.0, 0.0],
            normal: [1.0, 1.0, 0.0],
            x_axis: [0.0, 0.0, 1.0],
            radius: 1.0,
        },
    )
    .expect("unit circle");
    let err2 = build_dim_radius(
        &unit,
        "UnitCircle",
        Some([0.0, 0.0, 1.0]),
        [f64::MAX, f64::MAX, 0.0],
        &AnnotationStyle::default(),
    )
    .expect_err("overflowed leader projection must fail with NonFinite");
    assert!(matches!(err2, DimRadiusError::NonFinite { .. }));
}
