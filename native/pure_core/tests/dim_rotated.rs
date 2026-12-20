//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `narwhal_pure_core::dim_rotated` (Issue #961).

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::dim_rotated::{
    compute_baseline_dim_rotated, compute_continue_dim_rotated, compute_dim_rotated,
    compute_dim_rotated_from_edge, compute_dim_rotated_with_resolved, resolve_direction,
    AnnotationStyle, CPlane, DimRotatedError, DirectionInput, ExactEdgeEndpoints,
    ExactGeometryKind, ResolvedDirection,
};
use narwhal_pure_core::unitformat::DisplayMode;

fn assert_point_close(actual: [f64; 3], expected: [f64; 3], tol: f64, label: &str) {
    for idx in 0..3 {
        let diff = (actual[idx] - expected[idx]).abs();
        assert!(
            diff <= tol,
            "{label}: coord {idx} actual={} expected={} diff={diff} > {tol}",
            actual[idx],
            expected[idx]
        );
    }
}

#[test]
fn angle_0_equals_horizontal_and_angle_90_equals_vertical() {
    let style = AnnotationStyle {
        precision: 3,
        ..AnnotationStyle::default()
    };
    let p1 = [-2.25, 3.5, 11.0];
    let p2 = [5.75, -1.25, -4.0];
    let loc = [0.0, 10.0, 2.0];

    let h = compute_dim_rotated(
        &CPlane::WORLD_TOP,
        DirectionInput::AngleDeg(0.0),
        p1,
        p2,
        loc,
        &style,
    )
    .expect("0 deg dim");
    assert!((h.value - (p2[0] - p1[0]).abs()).abs() <= 1e-12);
    assert_eq!(h.formatted_text, "8.000");
    assert_point_close(h.dim_line_start, [p1[0], loc[1], 0.0], 1e-12, "h start");
    assert_point_close(h.dim_line_end, [p2[0], loc[1], 0.0], 1e-12, "h end");

    let v = compute_dim_rotated(
        &CPlane::WORLD_TOP,
        DirectionInput::AngleDeg(90.0),
        p1,
        p2,
        [14.0, 0.0, 0.0],
        &style,
    )
    .expect("90 deg dim");
    assert!((v.value - (p2[1] - p1[1]).abs()).abs() <= 1e-12);
    assert_eq!(v.formatted_text, "4.750");
    assert_point_close(v.dim_line_start, [14.0, p1[1], 0.0], 1e-12, "v start");
    assert_point_close(v.dim_line_end, [14.0, p2[1], 0.0], 1e-12, "v end");
}

#[test]
fn angle_45_deg_10_along_x_matches_closed_form_and_formats_only_at_end() {
    let style_2 = AnnotationStyle {
        display_mode: DisplayMode::Decimal,
        precision: 2,
        ..AnnotationStyle::default()
    };
    let style_6 = AnnotationStyle {
        display_mode: DisplayMode::Decimal,
        precision: 6,
        ..AnnotationStyle::default()
    };
    let style_frac = AnnotationStyle {
        display_mode: DisplayMode::Fractional,
        precision: 16,
        ..AnnotationStyle::default()
    };

    let m2 = compute_dim_rotated(
        &CPlane::WORLD_TOP,
        DirectionInput::AngleDeg(45.0),
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [0.0, 6.0, 0.0],
        &style_2,
    )
    .expect("45 deg dim 2dp");

    let m6 = compute_dim_rotated(
        &CPlane::WORLD_TOP,
        DirectionInput::AngleDeg(45.0),
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [0.0, 6.0, 0.0],
        &style_6,
    )
    .expect("45 deg dim 6dp");

    let mf = compute_dim_rotated(
        &CPlane::WORLD_TOP,
        DirectionInput::AngleDeg(45.0),
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [0.0, 6.0, 0.0],
        &style_frac,
    )
    .expect("45 deg dim fractional");

    let closed_form = 10.0 * std::f64::consts::FRAC_1_SQRT_2;
    let rel_err = (m2.value - closed_form).abs() / closed_form;
    assert!(rel_err <= 1e-9, "rel_err={rel_err} > 1e-9");
    assert!((m2.value - 7.0710678118654755).abs() <= 1e-12);
    assert_eq!(m2.value.to_bits(), m6.value.to_bits());
    assert_eq!(m2.value.to_bits(), mf.value.to_bits());
    assert_eq!(m2.formatted_text, "7.07");
    assert_eq!(m6.formatted_text, "7.071068");
    assert_eq!(mf.formatted_text, "7-1/16");
}

#[test]
fn two_point_direction_equals_typed_45_deg_within_1e_12() {
    let style = AnnotationStyle::default();
    let typed = compute_dim_rotated(
        &CPlane::WORLD_TOP,
        DirectionInput::AngleDeg(45.0),
        [1.0, 2.0, 0.0],
        [11.0, 2.0, 0.0],
        [0.0, 8.0, 0.0],
        &style,
    )
    .expect("typed 45");

    let two_pt = compute_dim_rotated(
        &CPlane::WORLD_TOP,
        DirectionInput::TwoPoints {
            start: [0.0, 0.0, 0.0],
            end: [5.0, 5.0, 0.0],
        },
        [1.0, 2.0, 0.0],
        [11.0, 2.0, 0.0],
        [0.0, 8.0, 0.0],
        &style,
    )
    .expect("two-point 45");

    assert!((typed.value - two_pt.value).abs() <= 1e-12);
    assert!((typed.direction.angle_deg - two_pt.direction.angle_deg).abs() <= 1e-12);
    assert!((typed.direction.dir_cplane[0] - two_pt.direction.dir_cplane[0]).abs() <= 1e-12);
    assert!((typed.direction.dir_cplane[1] - two_pt.direction.dir_cplane[1]).abs() <= 1e-12);
    assert_point_close(typed.dim_line_start, two_pt.dim_line_start, 1e-12, "start");
    assert_point_close(typed.dim_line_end, two_pt.dim_line_end, 1e-12, "end");
    assert_eq!(typed.formatted_text, two_pt.formatted_text);
}

#[test]
fn custom_tilted_cplane_projects_points_and_computes_exact_value() {
    let theta = 30.0_f64.to_radians();
    let cplane = CPlane::new(
        [10.0, -4.0, 2.0],
        [theta.dcos(), theta.dsin(), 0.0],
        [-theta.dsin(), theta.dcos(), 0.0],
    )
    .expect("valid rotated cplane");

    let p1_local = [2.0, 1.0, 5.0];
    let p2_local = [12.0, 1.0, -7.0];
    let to_world = |u: f64, v: f64, w: f64| -> [f64; 3] {
        [
            cplane.origin[0] + cplane.xaxis[0] * u + cplane.yaxis[0] * v,
            cplane.origin[1] + cplane.xaxis[1] * u + cplane.yaxis[1] * v,
            cplane.origin[2] + cplane.xaxis[2] * u + cplane.yaxis[2] * v + w,
        ]
    };

    let p1 = to_world(p1_local[0], p1_local[1], p1_local[2]);
    let p2 = to_world(p2_local[0], p2_local[1], p2_local[2]);
    let loc = to_world(5.0, 6.0, 0.0);

    let style = AnnotationStyle {
        precision: 4,
        ..AnnotationStyle::default()
    };
    let m = compute_dim_rotated(&cplane, DirectionInput::AngleDeg(45.0), p1, p2, loc, &style)
        .expect("custom cplane dim");

    let expected = 10.0 * 45.0_f64.to_radians().dcos();
    assert!((m.value - expected).abs() <= 1e-12);
    assert_eq!(m.formatted_text, "7.0711");
}

#[test]
fn continue_and_baseline_chaining_preserve_fixed_direction_and_spacing() {
    let style = AnnotationStyle {
        baseline_spacing: 6.0,
        precision: 2,
        ..AnnotationStyle::default()
    };
    let dir = resolve_direction(&CPlane::WORLD_TOP, DirectionInput::AngleDeg(0.0))
        .expect("resolved 0 deg");

    let p1 = [0.0, 0.0, 0.0];
    let p2 = [10.0, 0.0, 0.0];
    let p3 = [15.0, 4.0, 0.0];
    let p4 = [22.0, -3.0, 0.0];
    let loc = [0.0, 5.0, 0.0];

    let cont_1 =
        compute_continue_dim_rotated(&CPlane::WORLD_TOP, dir, p2, p3, loc, &style).expect("c1");
    assert!((cont_1.value - 5.0).abs() <= 1e-12);
    assert_point_close(cont_1.dim_line_start, [10.0, 5.0, 0.0], 1e-12, "c1 start");
    assert_point_close(cont_1.dim_line_end, [15.0, 5.0, 0.0], 1e-12, "c1 end");

    let cont_2 =
        compute_continue_dim_rotated(&CPlane::WORLD_TOP, dir, p3, p4, cont_1.dim_line_end, &style)
            .expect("c2");
    assert!((cont_2.value - 7.0).abs() <= 1e-12);
    assert_point_close(cont_2.dim_line_start, [15.0, 5.0, 0.0], 1e-12, "c2 start");
    assert_point_close(cont_2.dim_line_end, [22.0, 5.0, 0.0], 1e-12, "c2 end");

    let base_1 =
        compute_baseline_dim_rotated(&CPlane::WORLD_TOP, dir, p1, p3, loc, 1, &style).expect("b1");
    assert!((base_1.value - 15.0).abs() <= 1e-12);
    assert_point_close(base_1.dim_line_start, [0.0, 11.0, 0.0], 1e-12, "b1 start");
    assert_point_close(base_1.dim_line_end, [15.0, 11.0, 0.0], 1e-12, "b1 end");

    let base_2 =
        compute_baseline_dim_rotated(&CPlane::WORLD_TOP, dir, p1, p4, loc, 2, &style).expect("b2");
    assert!((base_2.value - 22.0).abs() <= 1e-12);
    assert_point_close(base_2.dim_line_start, [0.0, 17.0, 0.0], 1e-12, "b2 start");
    assert_point_close(base_2.dim_line_end, [22.0, 17.0, 0.0], 1e-12, "b2 end");
}

#[test]
fn object_edge_accepts_exact_master_edge_and_refuses_display_proxy() {
    let style = AnnotationStyle::default();
    let exact_edge = ExactEdgeEndpoints {
        start: [0.0, 0.0, 0.0],
        end: [10.0, 0.0, 0.0],
        kind: ExactGeometryKind::ExactBrepEdge,
    };
    let ok = compute_dim_rotated_from_edge(
        &CPlane::WORLD_TOP,
        DirectionInput::AngleDeg(45.0),
        exact_edge,
        [0.0, 4.0, 0.0],
        &style,
    )
    .expect("exact brep edge");
    assert!((ok.value - 10.0 * 45.0_f64.to_radians().dcos()).abs() <= 1e-12);

    let proxy = ExactEdgeEndpoints {
        kind: ExactGeometryKind::DisplayMeshProxy,
        ..exact_edge
    };
    assert_eq!(
        compute_dim_rotated_from_edge(
            &CPlane::WORLD_TOP,
            DirectionInput::AngleDeg(45.0),
            proxy,
            [0.0, 4.0, 0.0],
            &style,
        ),
        Err(DimRotatedError::DisplayMeshProxyRefused)
    );
}

#[test]
fn rejects_non_finite_invalid_style_and_degenerate_cplane() {
    let style = AnnotationStyle::default();
    assert_eq!(
        compute_dim_rotated(
            &CPlane::WORLD_TOP,
            DirectionInput::AngleDeg(f64::NAN),
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            &style,
        ),
        Err(DimRotatedError::NonFinite)
    );

    let bad_cplane = CPlane::new([0.0; 3], [1.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    assert_eq!(bad_cplane, Err(DimRotatedError::InvalidCPlane));

    let bad_style = AnnotationStyle {
        precision: 99,
        ..AnnotationStyle::default()
    };
    assert_eq!(
        bad_style.validate(),
        Err(DimRotatedError::InvalidAnnotationStyle)
    );
}

#[test]
fn overflow_safe_midpoint_orthonormal_cplane_and_direction_consistency() {
    let style = AnnotationStyle::default();
    let far = compute_dim_rotated(
        &CPlane::WORLD_TOP,
        DirectionInput::AngleDeg(90.0),
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0e308, 0.0, 0.0],
        &style,
    )
    .expect("large offset midpoint must not overflow");
    assert!(far.text_position[0].is_finite());
    assert!((far.value - 1.0).abs() <= 1e-12);

    let skew = CPlane::new([0.0; 3], [1.0, 0.0, 0.0], [5.0e-7, 1.0, 0.0])
        .expect("within ortho tol gets orthonormalized");
    assert!((skew.xaxis[0] * skew.yaxis[0] + skew.xaxis[1] * skew.yaxis[1]).abs() <= 1e-15);
    let m_skew = compute_dim_rotated(
        &skew,
        DirectionInput::AngleDeg(0.0),
        [0.0, 0.0, 0.0],
        [0.0, 1_000_000.0, 0.0],
        [0.0, 10.0, 0.0],
        &style,
    )
    .expect("orthonormalized skew cplane");
    assert!(m_skew.value.abs() <= 1e-9);

    let bad_dir = ResolvedDirection {
        angle_deg: 0.0,
        dir_cplane: [1.0, 0.0],
        normal_cplane: [0.0, 0.0],
        dir_world: [1.0, 0.0, 0.0],
    };
    assert_eq!(
        compute_dim_rotated_with_resolved(
            &CPlane::WORLD_TOP,
            bad_dir,
            [0.0, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            [0.0, 2.0, 0.0],
            &style,
        ),
        Err(DimRotatedError::DegenerateDirection)
    );

    // Far CPlane origin (1e16) preserves unit separation and two-point direction.
    let far_cplane = CPlane::new([1.0e16, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
        .expect("far cplane valid");
    let far_dir = resolve_direction(
        &far_cplane,
        DirectionInput::TwoPoints {
            start: [0.0, 0.0, 0.0],
            end: [1.0, 0.0, 0.0],
        },
    )
    .expect("two-point direction near origin with far cplane");
    assert!((far_dir.angle_deg - 0.0).abs() <= 1e-12);
    let far_m = compute_dim_rotated(
        &far_cplane,
        DirectionInput::AngleDeg(0.0),
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 3.0, 0.0],
        &style,
    )
    .expect("unit separation with far cplane origin");
    assert!((far_m.value - 1.0).abs() <= 1e-12);
    assert!((far_m.dim_line_end[0] - far_m.dim_line_start[0] - 1.0).abs() <= 1e-12);
}
