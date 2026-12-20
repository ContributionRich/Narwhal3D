//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `narwhal_pure_core::dim_ordinate` (Issue #959).
//!
//! Verifies exact ordinate math in active CPlane frames, absolute non-negative
//! values, exact analytic cylinder/circle hole centers independent of coarse
//! display proxies, kinked leader geometry, and `unitformat` text formatting.

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::dim_ordinate::{
    compute_leader_polyline_uv, compute_ordinate_dimension, format_ordinate_value,
    resolve_exact_feature_center, select_ordinate_axis, AnnotationStyle, CPlaneFrame,
    DimOrdinateError, ExactFeatureTarget, ExactGeometrySource, OrdinateAxis, OrdinateDatumMode,
    OrdinateDimensionSpec,
};
use narwhal_pure_core::unitformat::DisplayMode;

fn make_spec(
    cplane: CPlaneFrame,
    feature: ExactFeatureTarget,
    basepoint: Option<[f64; 3]>,
    leader_end: [f64; 3],
    datum_mode: OrdinateDatumMode,
    kink_offset: f64,
) -> OrdinateDimensionSpec {
    OrdinateDimensionSpec {
        cplane,
        feature,
        basepoint,
        leader_end,
        datum_mode,
        kink_offset,
        style: AnnotationStyle::default(),
    }
}

#[test]
fn acceptance_base_origin_points_25_10_and_neg5_40_are_absolute() {
    let p_a = ExactFeatureTarget::Point([25.0, 10.0, 0.0]);
    let p_b = ExactFeatureTarget::Point([-5.0, 40.0, 0.0]);

    // Mostly vertical leaders -> X ordinate
    let x_a = compute_ordinate_dimension(&make_spec(
        CPlaneFrame::WORLD_TOP,
        p_a,
        None,
        [25.0, 35.0, 0.0],
        OrdinateDatumMode::Auto,
        1.0,
    ))
    .expect("x_a");
    assert_eq!(x_a.axis, OrdinateAxis::X);
    assert_eq!(x_a.value, 25.0);
    assert_eq!(x_a.formatted_text, "25.00");

    let x_b = compute_ordinate_dimension(&make_spec(
        CPlaneFrame::WORLD_TOP,
        p_b,
        None,
        [-5.0, 70.0, 0.0],
        OrdinateDatumMode::Auto,
        1.0,
    ))
    .expect("x_b");
    assert_eq!(x_b.axis, OrdinateAxis::X);
    assert_eq!(x_b.value, 5.0);
    assert!(x_b.value >= 0.0);
    assert_eq!(x_b.formatted_text, "5.00");

    // Mostly horizontal leaders -> Y ordinate
    let y_a = compute_ordinate_dimension(&make_spec(
        CPlaneFrame::WORLD_TOP,
        p_a,
        None,
        [60.0, 10.0, 0.0],
        OrdinateDatumMode::Auto,
        1.0,
    ))
    .expect("y_a");
    assert_eq!(y_a.axis, OrdinateAxis::Y);
    assert_eq!(y_a.value, 10.0);
    assert_eq!(y_a.formatted_text, "10.00");

    let y_b = compute_ordinate_dimension(&make_spec(
        CPlaneFrame::WORLD_TOP,
        p_b,
        None,
        [30.0, 40.0, 0.0],
        OrdinateDatumMode::Auto,
        1.0,
    ))
    .expect("y_b");
    assert_eq!(y_b.axis, OrdinateAxis::Y);
    assert_eq!(y_b.value, 40.0);
    assert_eq!(y_b.formatted_text, "40.00");
}

#[test]
fn acceptance_basepoint_10_10_shifts_ordinates_and_stays_non_negative() {
    let base = Some([10.0, 10.0, 0.0]);
    let x_pos = compute_ordinate_dimension(&make_spec(
        CPlaneFrame::WORLD_TOP,
        ExactFeatureTarget::Point([25.0, 10.0, 0.0]),
        base,
        [25.0, 30.0, 0.0],
        OrdinateDatumMode::XDatum,
        1.0,
    ))
    .expect("shifted x_pos");
    assert_eq!(x_pos.value, 15.0);

    let x_neg = compute_ordinate_dimension(&make_spec(
        CPlaneFrame::WORLD_TOP,
        ExactFeatureTarget::Point([-5.0, 40.0, 0.0]),
        base,
        [-5.0, 60.0, 0.0],
        OrdinateDatumMode::XDatum,
        1.0,
    ))
    .expect("shifted x_neg");
    assert_eq!(x_neg.value, 15.0);

    let y_zero = compute_ordinate_dimension(&make_spec(
        CPlaneFrame::WORLD_TOP,
        ExactFeatureTarget::Point([25.0, 10.0, 0.0]),
        base,
        [45.0, 10.0, 0.0],
        OrdinateDatumMode::YDatum,
        1.0,
    ))
    .expect("shifted y_zero");
    assert_eq!(y_zero.value, 0.0);
    assert!(!y_zero.value.is_sign_negative());
}

#[test]
fn acceptance_exact_cylinder_hole_center_ignores_coarse_display_proxy_to_1e_minus_9() {
    // Analytic cylinder hole master at an irrational exact coordinate (17*sqrt(2), 9*pi/4)
    // drilled perpendicularly through the Z=0 plane, plus a deliberately biased coarse
    // 5-gon proxy mesh whose vertex centroid is skewed away from the true center.
    let exact_cx = 17.0_f64 * std::f64::consts::SQRT_2;
    let exact_cy = 9.0_f64 * std::f64::consts::FRAC_PI_4;
    let radius = 3.25;

    // Coarse skewed proxy vertices (intentionally NOT used by dim_ordinate):
    let mut proxy_vertices = Vec::new();
    for k in 0..5 {
        let theta = 0.2 + (k as f64) * 1.1;
        proxy_vertices.push([
            exact_cx + radius * theta.dcos(),
            exact_cy + radius * theta.dsin(),
            0.0,
        ]);
    }
    let proxy_centroid_x =
        proxy_vertices.iter().map(|p| p[0]).sum::<f64>() / (proxy_vertices.len() as f64);
    assert!((proxy_centroid_x - exact_cx).abs() > 0.1);

    let hole = ExactFeatureTarget::ExactCylinderMaster {
        axis_origin: [exact_cx, exact_cy, 12.0],
        axis_direction: [0.0, 0.0, -2.0],
        radius,
        axial_offset: None,
    };

    let dim_x = compute_ordinate_dimension(&make_spec(
        CPlaneFrame::WORLD_TOP,
        hole,
        None,
        [exact_cx, exact_cy + 20.0, 0.0],
        OrdinateDatumMode::Auto,
        1.0,
    ))
    .expect("cylinder hole X ordinate");
    assert_eq!(dim_x.source, ExactGeometrySource::AnalyticCylinderMaster);
    let rel_err_x = (dim_x.value - exact_cx).abs() / exact_cx.abs();
    assert!(
        rel_err_x <= 1e-9,
        "relative error {rel_err_x} exceeded 1e-9"
    );

    let dim_y = compute_ordinate_dimension(&make_spec(
        CPlaneFrame::WORLD_TOP,
        hole,
        None,
        [exact_cx + 20.0, exact_cy, 0.0],
        OrdinateDatumMode::Auto,
        1.0,
    ))
    .expect("cylinder hole Y ordinate");
    let rel_err_y = (dim_y.value - exact_cy).abs() / exact_cy.abs();
    assert!(
        rel_err_y <= 1e-9,
        "relative error {rel_err_y} exceeded 1e-9"
    );

    // Explicit proxy mesh sentinel must be refused.
    assert_eq!(
        resolve_exact_feature_center(
            &ExactFeatureTarget::DisplayProxyMesh,
            &CPlaneFrame::WORLD_TOP
        ),
        Err(DimOrdinateError::DisplayProxyNotExact)
    );
}

#[test]
fn x_datum_and_y_datum_force_axis_regardless_of_leader_direction() {
    // Leader is purely horizontal (du=40, dv=0): Auto picks Y, XDatum forces X.
    assert_eq!(
        select_ordinate_axis(OrdinateDatumMode::Auto, [5.0, 5.0], [45.0, 5.0]).unwrap(),
        OrdinateAxis::Y
    );
    assert_eq!(
        select_ordinate_axis(OrdinateDatumMode::XDatum, [5.0, 5.0], [45.0, 5.0]).unwrap(),
        OrdinateAxis::X
    );

    // Leader is purely vertical (du=0, dv=40): Auto picks X, YDatum forces Y.
    assert_eq!(
        select_ordinate_axis(OrdinateDatumMode::Auto, [5.0, 5.0], [5.0, 45.0]).unwrap(),
        OrdinateAxis::X
    );
    assert_eq!(
        select_ordinate_axis(OrdinateDatumMode::YDatum, [5.0, 5.0], [5.0, 45.0]).unwrap(),
        OrdinateAxis::Y
    );
}

#[test]
fn kink_offset_controls_dogleg_leader_geometry() {
    let aligned_x =
        compute_leader_polyline_uv(OrdinateAxis::X, [10.0, 0.0], [10.0, 20.0], 2.5).unwrap();
    assert_eq!(aligned_x.len(), 2);

    let kinked_x_small =
        compute_leader_polyline_uv(OrdinateAxis::X, [10.0, 0.0], [15.0, 20.0], 1.5).unwrap();
    let kinked_x_large =
        compute_leader_polyline_uv(OrdinateAxis::X, [10.0, 0.0], [15.0, 20.0], 4.0).unwrap();
    assert_eq!(kinked_x_small.len(), 4);
    assert_eq!(kinked_x_large.len(), 4);
    assert_eq!(
        kinked_x_small,
        vec![[10.0, 0.0], [10.0, 17.0], [15.0, 18.5], [15.0, 20.0]]
    );
    assert_eq!(
        kinked_x_large,
        vec![[10.0, 0.0], [10.0, 12.0], [15.0, 16.0], [15.0, 20.0]]
    );

    let kinked_y =
        compute_leader_polyline_uv(OrdinateAxis::Y, [0.0, 10.0], [20.0, 14.0], 3.0).unwrap();
    assert_eq!(
        kinked_y,
        vec![[0.0, 10.0], [14.0, 10.0], [17.0, 14.0], [20.0, 14.0]]
    );
}

#[test]
fn unitformat_integration_handles_decimal_fractional_and_feet_inch() {
    assert_eq!(
        format_ordinate_value(12.345, DisplayMode::Decimal, 2).unwrap(),
        "12.35"
    );
    assert_eq!(
        format_ordinate_value(1.75, DisplayMode::Fractional, 16).unwrap(),
        "1-3/4"
    );
    assert_eq!(
        format_ordinate_value(30.5, DisplayMode::FeetInch, 16).unwrap(),
        "2'-6 1/2\""
    );
    assert_eq!(
        format_ordinate_value(-1.0, DisplayMode::Decimal, 2),
        Err(DimOrdinateError::NegativeOrdinateValue)
    );
}

#[test]
fn invalid_inputs_are_refused() {
    assert_eq!(
        compute_leader_polyline_uv(OrdinateAxis::X, [0.0, 0.0], [1.0, 10.0], -0.5),
        Err(DimOrdinateError::InvalidKinkOffset)
    );
    assert_eq!(
        resolve_exact_feature_center(
            &ExactFeatureTarget::Point([f64::NAN, 0.0, 0.0]),
            &CPlaneFrame::WORLD_TOP,
        ),
        Err(DimOrdinateError::NonFiniteInput)
    );
    let bad_cplane = CPlaneFrame {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [1.0, 0.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    assert_eq!(
        bad_cplane.validate(),
        Err(DimOrdinateError::CPlaneNotOrthonormal)
    );
}

#[test]
fn overflow_safe_auto_axis_and_leader_midpoint_and_shallow_cylinder_and_orthogonal_cplane() {
    // Overflowing spans compare accurately after scaling: horizontal > vertical -> Y.
    assert_eq!(
        select_ordinate_axis(
            OrdinateDatumMode::Auto,
            [-1.7e308, -1.0e308],
            [1.7e308, 1.0e308]
        )
        .unwrap(),
        OrdinateAxis::Y
    );

    // Overflow-safe midpoint when kink_offset == 0.0.
    let mid_pts =
        compute_leader_polyline_uv(OrdinateAxis::X, [0.0, -1.0e308], [1.0, 1.0e308], 0.0).unwrap();
    assert_eq!(mid_pts.len(), 4);
    assert!(mid_pts.iter().all(|p| p[0].is_finite() && p[1].is_finite()));

    // Near-orthogonal CPlane axes are orthogonalized so points along Y stay at u = 0.
    let near_ortho = CPlaneFrame {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [5.0e-7, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    let uv = near_ortho.project_world_to_uv([0.0, 1.0e6, 0.0]).unwrap();
    // After orthogonalizing y_perp, world Y-axis projects to u = 0, v ≈ 1e6;
    // projecting uv = [0, 1e6] to world and back gives u = 0 exactly.
    let back = near_ortho
        .project_world_to_uv(near_ortho.uv_to_world([0.0, 1.0e6]).unwrap())
        .unwrap();
    assert!(back[0].abs() <= 1e-9, "roundtrip u drift {}", back[0]);
    assert!((uv[1] - 1.0e6).abs() <= 1.0);

    // Shallow non-parallel cylinder axis intersects plane accurately instead of returning origin.
    let (center, _) = resolve_exact_feature_center(
        &ExactFeatureTarget::ExactCylinderMaster {
            axis_origin: [10.0, 0.0, 1.0e-9],
            axis_direction: [1.0, 0.0, 5.0e-10],
            radius: 1.0,
            axial_offset: None,
        },
        &CPlaneFrame::WORLD_TOP,
    )
    .unwrap();
    assert!((center[0] - 8.0).abs() <= 1e-9, "got {}", center[0]);
    assert!(center[2].abs() <= 1e-12);

    // Small-scale normal vector is normalized independently of vector scale.
    let (circle_c, _) = resolve_exact_feature_center(
        &ExactFeatureTarget::ExactCircleEdge {
            center: [3.0, 4.0, 0.0],
            normal: [0.0, 0.0, 1.0e-10],
            radius: 2.0,
        },
        &CPlaneFrame::WORLD_TOP,
    )
    .unwrap();
    assert_eq!(circle_c, [3.0, 4.0, 0.0]);
}
