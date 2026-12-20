//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `narwhal_pure_core::dim_diameter` (#957).

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::dim_diameter::{
    compute_diameter_dimension, format_diameter_value, recognize_circular_target,
    AnnotationStyleSpec, DiameterTarget, DimDiameterError, DisplayProxyMesh, MasterEdgeGeometry,
    NonCircularKind, Point3, Vec3, DIAMETER_SYMBOL,
};
use narwhal_pure_core::unitformat::DisplayMode;

fn sub(a: Point3, b: Point3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm(a: Vec3) -> f64 {
    dot(a, a).sqrt()
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(a: Vec3) -> Vec3 {
    let l = norm(a);
    [a[0] / l, a[1] / l, a[2] / l]
}

fn make_orthonormal_basis(normal: Vec3) -> (Vec3, Vec3, Vec3) {
    let z = normalize(normal);
    let up = if z[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let x = normalize(cross(up, z));
    let y = normalize(cross(z, x));
    (x, y, z)
}

/// Exact 9-CV rational quadratic NURBS circle in any 3D plane.
fn make_nurbs_circle_3d(center: Point3, normal: Vec3, r: f64) -> (Vec<f64>, Vec<f64>) {
    let (x, y, _) = make_orthonormal_basis(normal);
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let template = [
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
    let mut cvs = Vec::with_capacity(36);
    for (cx, cy, cw) in template {
        let px = center[0] + r * (cx * x[0] + cy * y[0]);
        let py = center[1] + r * (cx * x[1] + cy * y[1]);
        let pz = center[2] + r * (cx * x[2] + cy * y[2]);
        cvs.extend_from_slice(&[px * cw, py * cw, pz * cw, cw]);
    }
    let knots = vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
    (knots, cvs)
}

/// Exact single-span 3-CV rational quadratic NURBS circular arc for `0 < angle < pi`.
fn make_nurbs_arc_3d(center: Point3, normal: Vec3, r: f64, sweep_rad: f64) -> (Vec<f64>, Vec<f64>) {
    let (x, y, _) = make_orthonormal_basis(normal);
    let half = 0.5 * sweep_rad;
    let w1 = half.dcos();
    let tan_half = half.dtan();

    let p0 = [
        center[0] + r * x[0],
        center[1] + r * x[1],
        center[2] + r * x[2],
    ];
    let p2 = [
        center[0] + r * (sweep_rad.dcos() * x[0] + sweep_rad.dsin() * y[0]),
        center[1] + r * (sweep_rad.dcos() * x[1] + sweep_rad.dsin() * y[1]),
        center[2] + r * (sweep_rad.dcos() * x[2] + sweep_rad.dsin() * y[2]),
    ];
    let p1 = [
        center[0] + r * (x[0] + tan_half * y[0]),
        center[1] + r * (x[1] + tan_half * y[1]),
        center[2] + r * (x[2] + tan_half * y[2]),
    ];
    let cvs = vec![
        p0[0],
        p0[1],
        p0[2],
        1.0,
        p1[0] * w1,
        p1[1] * w1,
        p1[2] * w1,
        w1,
        p2[0],
        p2[1],
        p2[2],
        1.0,
    ];
    let knots = vec![0.0, 0.0, 1.0, 1.0];
    (knots, cvs)
}

/// Exact 9-CV rational quadratic ellipse (`rx != ry`) in XY.
fn make_nurbs_ellipse_xy(center: Point3, rx: f64, ry: f64) -> (Vec<f64>, Vec<f64>) {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let template = [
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
    let mut cvs = Vec::with_capacity(36);
    for (cx, cy, cw) in template {
        let px = center[0] + rx * cx;
        let py = center[1] + ry * cy;
        cvs.extend_from_slice(&[px * cw, py * cw, center[2] * cw, cw]);
    }
    let knots = vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
    (knots, cvs)
}

#[test]
fn acceptance_circle_r12_5_gives_exact_25_and_diameter_symbol() {
    let target = DiameterTarget::AnalyticCircle {
        center: [2.0, 3.0, 0.0],
        normal: [0.0, 0.0, 1.0],
        radius: 12.5,
    };
    let dim =
        compute_diameter_dimension(&target, [22.0, 3.0, 5.0], &AnnotationStyleSpec::default())
            .expect("exact circle r=12.5 succeeds");

    assert_eq!(DIAMETER_SYMBOL, '\u{00D8}');
    assert!((dim.diameter - 25.0).abs() <= 1e-12);
    assert_eq!(dim.formatted_text, "Ø25");
    assert!((norm(sub(dim.circle_point, dim.line_start)) - 25.0).abs() <= 1e-12);

    // Midpoint of diametric chord across the circle equals the exact center.
    let mid = [
        0.5 * (dim.line_start[0] + dim.circle_point[0]),
        0.5 * (dim.line_start[1] + dim.circle_point[1]),
        0.5 * (dim.line_start[2] + dim.circle_point[2]),
    ];
    assert!(norm(sub(mid, [2.0, 3.0, 0.0])) <= 1e-12);
    assert_eq!(dim.line_start, [-10.5, 3.0, 0.0]);
    assert_eq!(dim.circle_point, [14.5, 3.0, 0.0]);
    assert_eq!(dim.text_location, [22.0, 3.0, 0.0]);
    assert_eq!(dim.line_end, [22.0, 3.0, 0.0]);
}

#[test]
fn acceptance_nurbs_circle_and_tilted_3d_arc_match_closed_form() {
    let (knots, cvs) = make_nurbs_circle_3d([5.0, -7.0, 11.0], [1.0, 2.0, 3.0], 12.5);
    let target = DiameterTarget::NurbsCurve {
        order: 3,
        knots,
        cvs,
        rational: true,
    };
    let dim =
        compute_diameter_dimension(&target, [25.0, 10.0, 0.0], &AnnotationStyleSpec::default())
            .expect("tilted 3D NURBS circle");

    assert!((dim.diameter - 25.0).abs() / 25.0 <= 1e-12);
    assert_eq!(dim.formatted_text, "Ø25");
    assert!(dim.circle.is_full_circle);
    assert!((dim.circle.arc_span_radians - 2.0 * std::f64::consts::PI).abs() <= 1e-6);
    assert!(norm(sub(dim.circle.center, [5.0, -7.0, 11.0])) <= 1e-11);

    // Partial 120-degree rational NURBS arc of radius 7.5 -> diameter 15.0 ("Ø15").
    let (arc_knots, arc_cvs) = make_nurbs_arc_3d(
        [-2.0, 4.0, 1.0],
        [0.0, 1.0, 1.0],
        7.5,
        2.0 * std::f64::consts::FRAC_PI_3,
    );
    let arc_target = DiameterTarget::NurbsCurve {
        order: 3,
        knots: arc_knots,
        cvs: arc_cvs,
        rational: true,
    };
    let arc_dim = compute_diameter_dimension(
        &arc_target,
        [3.0, 4.0, 1.0],
        &AnnotationStyleSpec::default(),
    )
    .expect("3D rational NURBS arc");

    assert!((arc_dim.diameter - 15.0).abs() / 15.0 <= 1e-12);
    assert_eq!(arc_dim.formatted_text, "Ø15");
    assert!(!arc_dim.circle.is_full_circle);
    assert!((arc_dim.circle.arc_span_radians - 2.0 * std::f64::consts::FRAC_PI_3).abs() <= 1e-6);
    // Diametric span still measures the full circle diameter across the exact center.
    assert!((norm(sub(arc_dim.circle_point, arc_dim.line_start)) - 15.0).abs() <= 1e-11);
}

#[test]
fn acceptance_drilled_box_cylinder_hole_edge_ignores_coarse_display_proxy() {
    // Exact cylinder hole of radius 6.375 (exact diameter 12.75) in a drilled box,
    // with a coarse 6-sided hexagonal display proxy whose radius is deliberately wrong (5.4).
    let exact_radius = 6.375;
    let exact_diameter = 2.0 * exact_radius;
    let proxy_radius = 5.4;
    let mut vertices = Vec::new();
    for i in 0..6 {
        let theta = (i as f64) * std::f64::consts::PI / 3.0;
        vertices.push([
            10.0 + proxy_radius * theta.dcos(),
            -5.0 + proxy_radius * theta.dsin(),
            20.0,
        ]);
    }
    let coarse_proxy = DisplayProxyMesh {
        vertices,
        triangles: vec![[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 5]],
    };
    let target = DiameterTarget::SolidMasterEdge {
        master: MasterEdgeGeometry::CylinderFaceEdge {
            cylinder_origin: [10.0, -5.0, 0.0],
            cylinder_axis: [0.0, 0.0, 1.0],
            cylinder_radius: exact_radius,
            edge_plane_origin: [10.0, -5.0, 20.0],
            edge_plane_normal: [0.0, 0.0, 1.0],
        },
        display_proxy: Some(coarse_proxy),
    };

    let dim =
        compute_diameter_dimension(&target, [20.0, -5.0, 20.0], &AnnotationStyleSpec::default())
            .expect("drilled box cylinder hole edge");

    let rel_err = (dim.diameter - exact_diameter).abs() / exact_diameter;
    assert!(rel_err <= 1e-12, "relative error {rel_err} exceeds 1e-12");
    assert_eq!(dim.circle.center, [10.0, -5.0, 20.0]);
    assert_eq!(dim.formatted_text, "Ø12.75");
}

#[test]
fn acceptance_refuses_non_circular_curves_and_proxy_only_by_name() {
    // 1. NURBS ellipse (near-circle and clearly eccentric)
    for ry in [8.0, 12.4999] {
        let (knots, cvs) = make_nurbs_ellipse_xy([0.0, 0.0, 0.0], 12.5, ry);
        let err = recognize_circular_target(&DiameterTarget::NurbsCurve {
            order: 3,
            knots,
            cvs,
            rational: true,
        })
        .expect_err("ellipse must be refused");
        assert!(
            err.to_string().contains("Ellipse"),
            "expected Ellipse refusal name, got: {err}"
        );
    }

    // 2. Non-rational cubic spline approximation of a circle
    let non_rat_cvs = vec![
        10.0, 0.0, 0.0, 1.0, 10.0, 10.0, 0.0, 1.0, -10.0, 10.0, 0.0, 1.0, -10.0, 0.0, 0.0, 1.0,
    ];
    let non_rat_knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let err = recognize_circular_target(&DiameterTarget::NurbsCurve {
        order: 4,
        knots: non_rat_knots,
        cvs: non_rat_cvs,
        rational: false,
    })
    .expect_err("non-rational spline must be refused");
    assert!(err.to_string().contains("Freeform curve"));

    // 3. Degree-1 line / polyline NURBS
    let line_cvs = vec![0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0];
    let line_knots = vec![0.0, 1.0];
    let err = recognize_circular_target(&DiameterTarget::NurbsCurve {
        order: 2,
        knots: line_knots,
        cvs: line_cvs,
        rational: false,
    })
    .expect_err("line must be refused");
    assert!(err.to_string().contains("Line"));

    // 4. Oblique cut on cylinder face (elliptical intersection)
    let oblique = DiameterTarget::SolidMasterEdge {
        master: MasterEdgeGeometry::CylinderFaceEdge {
            cylinder_origin: [0.0, 0.0, 0.0],
            cylinder_axis: [0.0, 0.0, 1.0],
            cylinder_radius: 5.0,
            edge_plane_origin: [0.0, 0.0, 3.0],
            edge_plane_normal: [0.0, 0.5, 0.866_025_403_784_438_6],
        },
        display_proxy: None,
    };
    let err = recognize_circular_target(&oblique).expect_err("oblique cylinder cut is ellipse");
    assert!(err.to_string().contains("Ellipse"));

    // 5. Proxy-only geometry without exact master
    let proxy_only = DiameterTarget::ProxyOnlyMesh {
        display_proxy: DisplayProxyMesh {
            vertices: vec![[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]],
            triangles: vec![[0, 1, 2]],
        },
    };
    let err = recognize_circular_target(&proxy_only).expect_err("proxy-only must be refused");
    assert!(matches!(err, DimDiameterError::ProxyOnlyGeometry(_)));
    assert!(err.to_string().contains("proxy"));

    // 6. Explicit NonCircular kinds
    for kind in [
        NonCircularKind::Line,
        NonCircularKind::Polyline,
        NonCircularKind::Ellipse,
        NonCircularKind::FreeformCurve,
        NonCircularKind::PolyCurve,
        NonCircularKind::MeshEdge,
        NonCircularKind::Point,
        NonCircularKind::Surface,
    ] {
        let err = recognize_circular_target(&DiameterTarget::NonCircular { kind })
            .expect_err("non-circular kind refused");
        assert!(err.to_string().contains(kind.label()));
    }
}

#[test]
fn unrounded_value_preserved_and_unitformat_styles_applied_at_format_time() {
    let target = DiameterTarget::AnalyticCircle {
        center: [0.0, 0.0, 0.0],
        normal: [0.0, 0.0, 1.0],
        radius: 12.500_001,
    };
    let style_2dec = AnnotationStyleSpec {
        name: "Default".to_string(),
        display_mode: DisplayMode::Decimal,
        precision: 2,
        suppress_trailing_zeros: true,
    };
    let dim = compute_diameter_dimension(&target, [15.0, 0.0, 0.0], &style_2dec)
        .expect("dimension succeeds");
    // Exact unrounded f64 diameter is preserved:
    assert!((dim.diameter - 25.000_002).abs() <= 1e-12);
    // Display text is rounded only at format time:
    assert_eq!(dim.formatted_text, "Ø25");

    let style_padded = AnnotationStyleSpec {
        name: "Fixed2".to_string(),
        display_mode: DisplayMode::Decimal,
        precision: 2,
        suppress_trailing_zeros: false,
    };
    assert_eq!(
        format_diameter_value(25.0, &style_padded).unwrap(),
        "Ø25.00"
    );

    let style_frac = AnnotationStyleSpec {
        name: "Fractional".to_string(),
        display_mode: DisplayMode::Fractional,
        precision: 16,
        suppress_trailing_zeros: true,
    };
    assert_eq!(
        format_diameter_value(25.25, &style_frac).unwrap(),
        "Ø25-1/4"
    );

    let style_arch = AnnotationStyleSpec {
        name: "Architectural".to_string(),
        display_mode: DisplayMode::FeetInch,
        precision: 16,
        suppress_trailing_zeros: true,
    };
    assert_eq!(format_diameter_value(25.0, &style_arch).unwrap(), "Ø2'-1\"");
}

#[test]
fn dimension_line_handles_inside_pick_and_center_pick() {
    let target = DiameterTarget::AnalyticCircle {
        center: [0.0, 0.0, 0.0],
        normal: [0.0, 0.0, 1.0],
        radius: 10.0,
    };
    // Pick inside circle at (4, 3, 0) along direction (0.8, 0.6, 0).
    let dim_inside =
        compute_diameter_dimension(&target, [4.0, 3.0, 0.0], &AnnotationStyleSpec::default())
            .expect("inside pick");
    assert!(norm(sub(dim_inside.line_start, [-8.0, -6.0, 0.0])) <= 1e-14);
    assert!(norm(sub(dim_inside.circle_point, [8.0, 6.0, 0.0])) <= 1e-14);
    assert!(norm(sub(dim_inside.line_end, [8.0, 6.0, 0.0])) <= 1e-14);
    assert_eq!(dim_inside.text_location, [4.0, 3.0, 0.0]);

    // Pick directly at center falls back deterministically to circle plane X axis.
    let dim_center =
        compute_diameter_dimension(&target, [0.0, 0.0, 0.0], &AnnotationStyleSpec::default())
            .expect("center pick");
    assert_eq!(dim_center.line_start, [0.0, 10.0, 0.0]);
    assert_eq!(dim_center.circle_point, [0.0, -10.0, 0.0]);
    assert_eq!(dim_center.line_end, [0.0, -10.0, 0.0]);
}

#[test]
fn rejects_degree9_curve_matching_all_sample_points_with_inter_sample_z_bulge() {
    // Start with an exact degree-2 rational quarter circle of radius 10 in XY.
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let mut bez: Vec<[f64; 4]> = vec![
        [10.0, 0.0, 0.0, 1.0],
        [10.0 * w, 10.0 * w, 0.0, w],
        [0.0, 10.0, 0.0, 1.0],
    ];
    // Degree-elevate cleanly from degree 2 to degree 9.
    for deg in 2..9 {
        let mut next = Vec::with_capacity(deg + 2);
        let denom = (deg + 1) as f64;
        for i in 0..=(deg + 1) {
            let alpha = (i as f64) / denom;
            let left = if i > 0 { bez[i - 1] } else { [0.0; 4] };
            let right = if i <= deg { bez[i] } else { [0.0; 4] };
            next.push([
                alpha * left[0] + (1.0 - alpha) * right[0],
                alpha * left[1] + (1.0 - alpha) * right[1],
                alpha * left[2] + (1.0 - alpha) * right[2],
                alpha * left[3] + (1.0 - alpha) * right[3],
            ]);
        }
        bez = next;
    }

    // Build degree-9 Bernstein polynomial prod_{k=0..8} (u - k/8.0) that vanishes
    // at all 9 sample points u = k/8.0, yet is nonzero between them.
    let mut z_poly = vec![1.0_f64]; // degree 0
    for k in 0..9 {
        let r = (k as f64) / 8.0;
        let deg = z_poly.len() - 1;
        let mut next = vec![0.0_f64; deg + 2];
        let denom = (deg + 1) as f64;
        for (i, &c) in z_poly.iter().enumerate() {
            // c * B_{i,deg}(u) * ((-r)*(1-u) + (1-r)*u)
            next[i] += c * (-r) * ((deg + 1 - i) as f64 / denom);
            next[i + 1] += c * (1.0 - r) * ((i + 1) as f64 / denom);
        }
        z_poly = next;
    }
    for (cv, dz) in bez.iter_mut().zip(z_poly.iter()) {
        cv[2] += 1000.0 * dz;
    }

    let cvs: Vec<f64> = bez.into_iter().flatten().collect();
    let mut knots = Vec::with_capacity(18);
    knots.extend(std::iter::repeat_n(0.0, 9));
    knots.extend(std::iter::repeat_n(1.0, 9));

    let err = recognize_circular_target(&DiameterTarget::NurbsCurve {
        order: 10,
        knots,
        cvs,
        rational: true,
    })
    .expect_err("non-planar degree-9 bulge between samples must be refused");
    assert!(err.to_string().contains("Freeform curve"));
}

#[test]
fn scale_invariance_tiny_circle_outside_pick_and_overflow_guards() {
    // 1. Radius 1e-7 rational NURBS circle must be accepted (scale-independent normal).
    let (knots, cvs) = make_nurbs_circle_3d([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 1e-7);
    let tiny_nurbs = DiameterTarget::NurbsCurve {
        order: 3,
        knots,
        cvs,
        rational: true,
    };
    let rec = recognize_circular_target(&tiny_nurbs).expect("radius 1e-7 NURBS circle");
    assert!((rec.diameter - 2e-7).abs() / 2e-7 <= 1e-12);

    // 2. Radius 1e-13 analytic circle with outside pick [5e-13, 0, 0] uses X direction.
    let sub_fallback = DiameterTarget::AnalyticCircle {
        center: [0.0, 0.0, 0.0],
        normal: [0.0, 0.0, 1.0],
        radius: 1e-13,
    };
    let dim_small = compute_diameter_dimension(
        &sub_fallback,
        [5e-13, 0.0, 0.0],
        &AnnotationStyleSpec::default(),
    )
    .expect("tiny circle outside pick");
    assert!((dim_small.line_start[0] + 1e-13).abs() <= 1e-24);
    assert!((dim_small.circle_point[0] - 1e-13).abs() <= 1e-24);
    assert_eq!(dim_small.line_end, [5e-13, 0.0, 0.0]);

    // 3. Large pick [1e200, 0, 0] on unit XY circle uses overflow-safe norm.
    let unit_circle = DiameterTarget::AnalyticCircle {
        center: [0.0, 0.0, 0.0],
        normal: [0.0, 0.0, 1.0],
        radius: 1.0,
    };
    let dim_huge_pick = compute_diameter_dimension(
        &unit_circle,
        [1e200, 0.0, 0.0],
        &AnnotationStyleSpec::default(),
    )
    .expect("huge pick uses overflow-safe norm");
    assert_eq!(dim_huge_pick.line_start, [-1.0, 0.0, 0.0]);
    assert_eq!(dim_huge_pick.circle_point, [1.0, 0.0, 0.0]);
    assert_eq!(dim_huge_pick.line_end, [1e200, 0.0, 0.0]);

    // 4. Overflowing subtraction in pick - center returns NonFiniteInput.
    let overflow_target = DiameterTarget::AnalyticCircle {
        center: [-1e308, 0.0, 0.0],
        normal: [0.0, 0.0, 1.0],
        radius: 1.0,
    };
    let err = compute_diameter_dimension(
        &overflow_target,
        [1e308, 0.0, 0.0],
        &AnnotationStyleSpec::default(),
    )
    .expect_err("overflowing derived geometry must be rejected");
    assert!(matches!(err, DimDiameterError::NonFiniteInput(_)));

    // 5. Overflowing arc angle sweep returns NonFiniteInput.
    let overflow_arc = DiameterTarget::AnalyticArc {
        center: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        radius: 1.0,
        start_angle: -1e308,
        end_angle: 1e308,
    };
    let err = recognize_circular_target(&overflow_arc)
        .expect_err("overflowing arc sweep must be rejected");
    assert!(matches!(err, DimDiameterError::NonFiniteInput(_)));
}

#[test]
fn geometric_edge_cases_continuity_local_precision_skew_and_reversal() {
    let w = std::f64::consts::FRAC_1_SQRT_2;

    // 1. Discontinuous 2-span circle (0..90 deg then jump to 180..270 deg) must be rejected.
    let disc_cvs = vec![
        1.0, 0.0, 0.0, 1.0, w, w, 0.0, w, 0.0, 1.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0, -w, -w, 0.0, w,
        0.0, -1.0, 0.0, 1.0,
    ];
    let disc_knots = vec![0.0, 0.0, 1.0, 1.0, 1.0, 2.0, 2.0];
    let err = recognize_circular_target(&DiameterTarget::NurbsCurve {
        order: 3,
        knots: disc_knots,
        cvs: disc_cvs,
        rational: true,
    })
    .expect_err("discontinuous knot join must be rejected");
    assert!(err.to_string().contains("discontinuous"));

    // 2. Far-translated ellipse (rx=1, ry=0.9999 at z=1e12) must NOT be admitted as circle.
    let (ek, ec) = make_nurbs_ellipse_xy([0.0, 0.0, 1e12], 1.0, 0.9999);
    assert!(recognize_circular_target(&DiameterTarget::NurbsCurve {
        order: 3,
        knots: ek,
        cvs: ec,
        rational: true,
    })
    .is_err());

    // 3. Skewed analytic arc axes (5e-7) must be rejected.
    let skewed = DiameterTarget::AnalyticArc {
        center: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [5e-7, 1.0, 0.0],
        radius: 5.0,
        start_angle: 0.0,
        end_angle: std::f64::consts::FRAC_PI_2,
    };
    assert!(recognize_circular_target(&skewed).is_err());

    // 4. Collapsed chord at [1e16, 0, 0] with radius 1.0 must fail precision check.
    let far_circle = DiameterTarget::AnalyticCircle {
        center: [1e16, 0.0, 0.0],
        normal: [0.0, 0.0, 1.0],
        radius: 1.0,
    };
    let err = compute_diameter_dimension(
        &far_circle,
        [1e16 + 4.0, 0.0, 0.0],
        &AnnotationStyleSpec::default(),
    )
    .expect_err("collapsed chord at 1e16 must fail");
    assert!(matches!(err, DimDiameterError::DegenerateGeometry(_)));

    // 5. Slightly tilted cylinder cut [0, 0.00004, 1] must be rejected as Ellipse.
    let tilted_cut = DiameterTarget::SolidMasterEdge {
        master: MasterEdgeGeometry::CylinderFaceEdge {
            cylinder_origin: [0.0, 0.0, 0.0],
            cylinder_axis: [0.0, 0.0, 1.0],
            cylinder_radius: 5.0,
            edge_plane_origin: [0.0, 0.0, 1.0],
            edge_plane_normal: [0.0, 0.00004, 1.0],
        },
        display_proxy: None,
    };
    assert!(recognize_circular_target(&tilted_cut).is_err());

    // 6. Homogeneous CVs scaled by 1e160 still represent the same unit circle.
    let (ck, mut cc) = make_nurbs_circle_3d([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 1.0);
    for v in &mut cc {
        *v *= 1e160;
    }
    let scaled_rec = recognize_circular_target(&DiameterTarget::NurbsCurve {
        order: 3,
        knots: ck,
        cvs: cc,
        rational: true,
    })
    .expect("uniformly scaled 1e160 homogeneous circle");
    assert!((scaled_rec.diameter - 2.0).abs() <= 1e-12);

    // 7. Two-span quarter circle with tiny 1e-14 rad continuation on [1/16, 1] still finds seeds.
    let eps_ang = 1e-14_f64;
    let a1 = std::f64::consts::FRAC_PI_2;
    let a2 = a1 + eps_ang;
    let w_a = (0.5 * a1).dcos();
    let w_b = (0.5 * eps_ang).dcos();
    let mid_b_ang = a1 + 0.5 * eps_ang;
    let r_b = 1.0 / (0.5 * eps_ang).dcos();
    let sliver_cvs = vec![
        1.0,
        0.0,
        0.0,
        1.0,
        w_a,
        w_a,
        0.0,
        w_a,
        0.0,
        1.0,
        0.0,
        1.0,
        r_b * mid_b_ang.dcos() * w_b,
        r_b * mid_b_ang.dsin() * w_b,
        0.0,
        w_b,
        a2.dcos(),
        a2.dsin(),
        0.0,
        1.0,
    ];
    let sliver_knots = vec![0.0, 0.0, 1.0 / 16.0, 1.0 / 16.0, 1.0, 1.0];
    let sliver_rec = recognize_circular_target(&DiameterTarget::NurbsCurve {
        order: 3,
        knots: sliver_knots,
        cvs: sliver_cvs,
        rational: true,
    })
    .expect("quarter circle with tiny tail span");
    assert!((sliver_rec.diameter - 2.0).abs() <= 1e-11);

    // 8. Degree-6 reparameterized quarter circle that reverses direction between 3/64 and 5/64
    //    while monotonically advancing at all 9 sample points k/8 must be rejected.
    let f = |t: f64| -> f64 {
        let s = t - 1.0 / 16.0;
        s * s * s / 3.0 - s / 4096.0
    };
    let f0 = f(0.0);
    let f1 = f(1.0);
    let u = |t: f64| -> f64 { (f(t) - f0) / (f1 - f0) };
    // Convert u(t) (cubic polynomial) to Bernstein basis on [0, 1] by Vandermonde / power-to-Bernstein:
    // H(u(t)) = (1-u)^2 H0 + 2 u(1-u) H1 + u^2 H2 in power basis, then convert degree-6 power to Bernstein.
    // Power coefficients of u(t) = a0 + a1*t + a2*t^2 + a3*t^3:
    let scale_u = 1.0 / (f1 - f0);
    let s0 = -1.0_f64 / 16.0;
    let a0 = 0.0;
    let a1 = (s0 * s0 - 1.0 / 4096.0) * scale_u;
    let a2 = s0 * scale_u;
    let a3 = (1.0 / 3.0) * scale_u;
    let u_pow = [a0, a1, a2, a3];
    // Compute power coefficients of u(t)^2 (degree 6):
    let mut u2_pow = [0.0_f64; 7];
    for i in 0..4 {
        for j in 0..4 {
            u2_pow[i + j] += u_pow[i] * u_pow[j];
        }
    }
    let _ = u(0.0);
    // H(u) = H0 + (-2*H0 + 2*H1)*u + (H0 - 2*H1 + H2)*u^2
    let h0 = [1.0, 0.0, 0.0, 1.0];
    let h1 = [w, w, 0.0, w];
    let h2 = [0.0, 1.0, 0.0, 1.0];
    let mut h_pow = [[0.0_f64; 4]; 7];
    for c in 0..4 {
        let c0 = h0[c];
        let c1 = -2.0 * h0[c] + 2.0 * h1[c];
        let c2 = h0[c] - 2.0 * h1[c] + h2[c];
        h_pow[0][c] += c0;
        for (p, &up) in u_pow.iter().enumerate() {
            h_pow[p][c] += c1 * up;
        }
        for (p, &u2p) in u2_pow.iter().enumerate() {
            h_pow[p][c] += c2 * u2p;
        }
    }
    // Convert degree-6 power basis sum_{j=0..6} h_pow[j] t^j into Bernstein basis b_i = sum_{j<=i} C(i,j)/C(6,j) * h_pow[j]:
    let comb = |n: usize, k: usize| -> f64 {
        let mut r = 1.0_f64;
        for m in 0..k {
            r = r * ((n - m) as f64) / ((m + 1) as f64);
        }
        r
    };
    let mut rev_cvs = Vec::with_capacity(28);
    for i in 0..=6 {
        let mut cv = [0.0_f64; 4];
        for (j, hp) in h_pow.iter().enumerate().take(i + 1) {
            let factor = comb(i, j) / comb(6, j);
            for c in 0..4 {
                cv[c] += factor * hp[c];
            }
        }
        rev_cvs.extend_from_slice(&cv);
    }
    let mut rev_knots = Vec::with_capacity(12);
    rev_knots.extend(std::iter::repeat_n(0.0, 6));
    rev_knots.extend(std::iter::repeat_n(1.0, 6));
    let err = recognize_circular_target(&DiameterTarget::NurbsCurve {
        order: 7,
        knots: rev_knots,
        cvs: rev_cvs,
        rational: true,
    })
    .expect_err("reparameterized curve with hidden reversal must be rejected");
    assert!(err.to_string().contains("reverses"));
}
