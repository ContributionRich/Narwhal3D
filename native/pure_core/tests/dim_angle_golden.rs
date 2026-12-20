//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent closed-form tests for `native/pure_core/src/dim_angle.rs`.
//!
//! All expected angles and formatted strings are derived analytically from
//! Euclidean trigonometry and unit conversions rather than captured from a
//! producer run.

use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::PI;

use narwhal_pure_core::dim_angle::{
    compute_dim_angle, format_angle, AnalyticArc, AnalyticLine, AngleFormat,
    AngularDimensionRecord, AnnotationStyle, AnnotationStyleTable, DimAngleError,
    DimAngleMeasureInput, ExactCurveInput, NurbsCurveSpec,
};

fn assert_close(actual: f64, expected: f64, rel_tol: f64, label: &str) {
    let scale = expected.abs().max(1.0);
    let diff = (actual - expected).abs();
    assert!(
        diff <= rel_tol * scale,
        "{label}: actual={actual}, expected={expected}, diff={diff}, tol={}",
        rel_tol * scale
    );
}

fn rational_nurbs_arc_xy(radius: f64, start_deg: f64, sweep_deg: f64) -> NurbsCurveSpec {
    // Multi-span quadratic rational NURBS circular arc (<= 90 deg per span).
    let spans = ((sweep_deg / 90.0).ceil() as usize).max(1);
    let delta = sweep_deg.to_radians() / (spans as f64);
    let w_mid = (0.5 * delta).dcos();
    let start_rad = start_deg.to_radians();

    let mut cvs = Vec::with_capacity(2 * spans + 1);
    let p0 = [radius * start_rad.dcos(), radius * start_rad.dsin(), 0.0];
    cvs.push([p0[0], p0[1], p0[2], 1.0]);

    for s in 0..spans {
        let a0 = start_rad + (s as f64) * delta;
        let a1 = a0 + delta;
        let amid = 0.5 * (a0 + a1);
        let r_tan = radius / w_mid;
        let p_mid = [r_tan * amid.dcos(), r_tan * amid.dsin(), 0.0];
        let p_end = [radius * a1.dcos(), radius * a1.dsin(), 0.0];
        cvs.push([p_mid[0] * w_mid, p_mid[1] * w_mid, p_mid[2] * w_mid, w_mid]);
        cvs.push([p_end[0], p_end[1], p_end[2], 1.0]);
    }

    // openNURBS knot count = cv_count + degree - 1 = (2*spans + 1) + 2 - 1 = 2*spans + 2.
    let mut knots = Vec::with_capacity(2 * spans + 2);
    knots.push(0.0);
    knots.push(0.0);
    for s in 1..spans {
        let k = (s as f64) / (spans as f64);
        knots.push(k);
        knots.push(k);
    }
    knots.push(1.0);
    knots.push(1.0);

    NurbsCurveSpec {
        degree: 2,
        rational: true,
        knots,
        cvs,
    }
}

#[test]
fn lines_along_x_and_1_1_give_45_and_supplementary_quadrant_gives_135() {
    let line_x = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [10.0, 0.0, 0.0],
    });
    let line_diag = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [5.0, 5.0, 0.0],
    });

    // Acute quadrant (+X, +(1,1)): 45 deg.
    let q_acute = compute_dim_angle(&DimAngleMeasureInput::TwoLines {
        first: line_x.clone(),
        second: line_diag.clone(),
        location: [2.0, 1.0, 0.0],
    })
    .unwrap();
    assert_close(q_acute.angle_deg, 45.0, 1e-12, "acute quadrant deg");
    assert_close(q_acute.angle_rad, PI / 4.0, 1e-12, "acute quadrant rad");
    assert!(!q_acute.is_reflex);

    // Opposite/vertical acute quadrant (-X, -(1,1)): 45 deg.
    let q_vertical = compute_dim_angle(&DimAngleMeasureInput::TwoLines {
        first: line_x.clone(),
        second: line_diag.clone(),
        location: [-2.0, -1.0, 0.0],
    })
    .unwrap();
    assert_close(q_vertical.angle_deg, 45.0, 1e-12, "vertical quadrant deg");

    // Supplementary quadrants (-X, +(1,1)) and (+X, -(1,1)): 135 deg.
    for loc in [[-1.0, 0.5, 0.0], [0.0, 2.0, 0.0], [1.0, -0.5, 0.0]] {
        let q_supp = compute_dim_angle(&DimAngleMeasureInput::TwoLines {
            first: line_x.clone(),
            second: line_diag.clone(),
            location: loc,
        })
        .unwrap();
        assert_close(q_supp.angle_deg, 135.0, 1e-12, "supplementary quadrant deg");
        assert_close(
            q_supp.angle_rad,
            3.0 * PI / 4.0,
            1e-12,
            "supplementary quadrant rad",
        );
    }
}

#[test]
fn non_origin_disjoint_segments_intersect_at_exact_apex() {
    // Segment 1 from (4, 1, 2) to (8, 1, 2) along +X;
    // Segment 2 from (3, 3, 2) to (5, 5, 2) along (1,1) -> intersection is (1, 1, 2).
    let l1 = ExactCurveInput::Line(AnalyticLine {
        start: [4.0, 1.0, 2.0],
        end: [8.0, 1.0, 2.0],
    });
    let l2 = ExactCurveInput::Line(AnalyticLine {
        start: [3.0, 3.0, 2.0],
        end: [5.0, 5.0, 2.0],
    });

    let m_supp = compute_dim_angle(&DimAngleMeasureInput::TwoLines {
        first: l1,
        second: l2,
        location: [0.0, 2.0, 2.0],
    })
    .unwrap();
    assert_close(m_supp.angle_deg, 135.0, 1e-12, "disjoint lines 135 deg");
    assert_close(m_supp.apex[0], 1.0, 1e-12, "apex x");
    assert_close(m_supp.apex[1], 1.0, 1e-12, "apex y");
    assert_close(m_supp.apex[2], 2.0, 1e-12, "apex z");
}

#[test]
fn arc_120_degree_sweep_analytic_three_point_and_rational_nurbs() {
    // Analytic arc of 120 deg sweep.
    let analytic = AnalyticArc::from_center_start_end_normal(
        [2.0, -3.0, 1.0],
        [7.0, -3.0, 1.0],
        [
            2.0 + 5.0 * (120.0_f64).to_radians().dcos(),
            -3.0 + 5.0 * (120.0_f64).to_radians().dsin(),
            1.0,
        ],
        [0.0, 0.0, 1.0],
    )
    .unwrap();
    let m_analytic = compute_dim_angle(&DimAngleMeasureInput::Arc {
        arc: ExactCurveInput::Arc(analytic),
        location: [2.0, 3.0, 1.0], // inside 120 deg sector (90 deg)
    })
    .unwrap();
    assert_close(m_analytic.angle_deg, 120.0, 1e-12, "analytic arc 120 deg");
    assert!(!m_analytic.is_reflex);

    // Reflex side of the 120 deg arc -> 240 deg.
    let m_reflex = compute_dim_angle(&DimAngleMeasureInput::Arc {
        arc: ExactCurveInput::Arc(analytic),
        location: [2.0, -8.0, 1.0], // 270 deg -> reflex sector
    })
    .unwrap();
    assert_close(
        m_reflex.angle_deg,
        240.0,
        1e-12,
        "analytic arc reflex 240 deg",
    );
    assert!(m_reflex.is_reflex);

    // 3-point arc of 120 deg sweep.
    let three_pt = AnalyticArc::from_three_points(
        [10.0, 0.0, 0.0],
        [
            10.0 * (60.0_f64).to_radians().dcos(),
            10.0 * (60.0_f64).to_radians().dsin(),
            0.0,
        ],
        [
            10.0 * (120.0_f64).to_radians().dcos(),
            10.0 * (120.0_f64).to_radians().dsin(),
            0.0,
        ],
    )
    .unwrap();
    let m_3pt = compute_dim_angle(&DimAngleMeasureInput::Arc {
        arc: ExactCurveInput::Arc(three_pt),
        location: [0.0, 5.0, 0.0],
    })
    .unwrap();
    assert_close(m_3pt.angle_deg, 120.0, 1e-12, "3-pt arc 120 deg");

    // Exact rational NURBS arc of 120 deg sweep (2 spans) and 240 deg sweep (3 spans).
    let nurbs_120 = rational_nurbs_arc_xy(10.0, 15.0, 120.0);
    let m_nurbs_120 = compute_dim_angle(&DimAngleMeasureInput::Arc {
        arc: ExactCurveInput::Nurbs(nurbs_120),
        location: [
            8.0 * (75.0_f64).to_radians().dcos(),
            8.0 * (75.0_f64).to_radians().dsin(),
            0.0,
        ],
    })
    .unwrap();
    assert_close(m_nurbs_120.angle_deg, 120.0, 1e-11, "NURBS arc 120 deg");

    let nurbs_240 = rational_nurbs_arc_xy(4.0, 0.0, 240.0);
    let m_nurbs_240 = compute_dim_angle(&DimAngleMeasureInput::Arc {
        arc: ExactCurveInput::Nurbs(nurbs_240),
        location: [-4.0, 1.0, 0.0], // inside 0..240 deg sector (at ~166 deg)
    })
    .unwrap();
    assert_close(m_nurbs_240.angle_deg, 240.0, 1e-11, "NURBS arc 240 deg");
}

#[test]
fn box_corner_edges_and_nurbs_lines_give_exact_90_degrees() {
    // Analytic master solid box corner at (10, 20, 30) with edges along +X and +Z.
    let edge_x = ExactCurveInput::Line(AnalyticLine {
        start: [10.0, 20.0, 30.0],
        end: [25.0, 20.0, 30.0],
    });
    let edge_z = ExactCurveInput::Line(AnalyticLine {
        start: [10.0, 20.0, 30.0],
        end: [10.0, 20.0, 42.0],
    });
    let corner = compute_dim_angle(&DimAngleMeasureInput::TwoLines {
        first: edge_x,
        second: edge_z,
        location: [14.0, 20.0, 34.0],
    })
    .unwrap();
    assert_close(corner.angle_deg, 90.0, 1e-12, "box corner 90 deg");
    assert_eq!(corner.apex, [10.0, 20.0, 30.0]);

    // Degree-1 NURBS edges (full B-spline knot vector form) meeting at 90 deg.
    let nurbs_edge_1 = ExactCurveInput::Nurbs(NurbsCurveSpec {
        degree: 1,
        rational: false,
        knots: vec![0.0, 0.0, 1.0, 1.0],
        cvs: vec![[0.0, 0.0, 0.0, 1.0], [5.0, 0.0, 0.0, 1.0]],
    });
    let nurbs_edge_2 = ExactCurveInput::Nurbs(NurbsCurveSpec {
        degree: 1,
        rational: false,
        knots: vec![0.0, 0.0, 1.0, 1.0],
        cvs: vec![[0.0, 0.0, 0.0, 1.0], [0.0, 5.0, 0.0, 1.0]],
    });
    let m_nurbs = compute_dim_angle(&DimAngleMeasureInput::TwoLines {
        first: nurbs_edge_1,
        second: nurbs_edge_2,
        location: [2.0, 2.0, 0.0],
    })
    .unwrap();
    assert_close(m_nurbs.angle_deg, 90.0, 1e-12, "NURBS box corner 90 deg");
}

#[test]
fn points_mode_measures_interior_reflex_and_straight_angles() {
    let interior = compute_dim_angle(&DimAngleMeasureInput::Points {
        apex: [1.0, 1.0, 0.0],
        point1: [4.0, 1.0, 0.0],
        point2: [1.0, 4.0, 0.0],
        location: [2.0, 2.0, 0.0],
    })
    .unwrap();
    assert_close(interior.angle_deg, 90.0, 1e-12, "points interior 90");
    assert!(!interior.is_reflex);

    let reflex = compute_dim_angle(&DimAngleMeasureInput::Points {
        apex: [1.0, 1.0, 0.0],
        point1: [4.0, 1.0, 0.0],
        point2: [1.0, 4.0, 0.0],
        location: [-1.0, -1.0, 0.0],
    })
    .unwrap();
    assert_close(reflex.angle_deg, 270.0, 1e-12, "points reflex 270");
    assert!(reflex.is_reflex);

    let straight = compute_dim_angle(&DimAngleMeasureInput::Points {
        apex: [0.0, 0.0, 0.0],
        point1: [5.0, 0.0, 0.0],
        point2: [-5.0, 0.0, 0.0],
        location: [0.0, 3.0, 0.0],
    })
    .unwrap();
    assert_close(straight.angle_deg, 180.0, 1e-12, "points straight 180");
}

#[test]
fn refuses_parallel_skew_non_circular_and_degenerate_inputs() {
    let x1 = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [5.0, 0.0, 0.0],
    });
    let x_parallel = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 2.0, 0.0],
        end: [5.0, 2.0, 0.0],
    });
    assert_eq!(
        compute_dim_angle(&DimAngleMeasureInput::TwoLines {
            first: x1.clone(),
            second: x_parallel,
            location: [1.0, 1.0, 0.0],
        }),
        Err(DimAngleError::ParallelLines)
    );

    let skew = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 3.0],
        end: [0.0, 5.0, 3.0],
    });
    assert_eq!(
        compute_dim_angle(&DimAngleMeasureInput::TwoLines {
            first: x1.clone(),
            second: skew,
            location: [1.0, 1.0, 0.0],
        }),
        Err(DimAngleError::SkewLines)
    );

    // Non-circular parabola NURBS refused as NotACircularArc.
    let parabola = ExactCurveInput::Nurbs(NurbsCurveSpec {
        degree: 2,
        rational: false,
        knots: vec![0.0, 0.0, 1.0, 1.0],
        cvs: vec![
            [0.0, 0.0, 0.0, 1.0],
            [5.0, 10.0, 0.0, 1.0],
            [10.0, 0.0, 0.0, 1.0],
        ],
    });
    assert_eq!(
        compute_dim_angle(&DimAngleMeasureInput::Arc {
            arc: parabola,
            location: [5.0, 2.0, 0.0],
        }),
        Err(DimAngleError::NotACircularArc)
    );

    // Location on apex refused cleanly.
    let y1 = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [0.0, 5.0, 0.0],
    });
    assert_eq!(
        compute_dim_angle(&DimAngleMeasureInput::TwoLines {
            first: x1,
            second: y1,
            location: [0.0, 0.0, 0.0],
        }),
        Err(DimAngleError::DegenerateLocation)
    );
}

#[test]
fn unrounded_storage_and_format_time_document_angle_units() {
    // 1/3 of a radian? Use exact 1/3 of 100 degrees = 100/3 deg -> stores full precision,
    // formats only at display time.
    let exact_deg: f64 = 100.0 / 3.0;
    let rad = exact_deg.to_radians();
    let m = compute_dim_angle(&DimAngleMeasureInput::Points {
        apex: [0.0, 0.0, 0.0],
        point1: [1.0, 0.0, 0.0],
        point2: [rad.dcos(), rad.dsin(), 0.0],
        location: [0.5, 0.2, 0.0],
    })
    .unwrap();
    assert_close(m.angle_deg, exact_deg, 1e-12, "exact unrounded degrees");
    assert_close(m.angle_rad, rad, 1e-12, "exact unrounded radians");

    let mut table = AnnotationStyleTable::new();
    assert_eq!(
        format_angle(m.angle_rad, table.current().unwrap()).unwrap(),
        "33.33°"
    );

    // Exact 45 deg suppresses trailing zeros under default style, preserves under fixed precision.
    let rad_45 = PI / 4.0;
    assert_eq!(
        format_angle(rad_45, table.current().unwrap()).unwrap(),
        "45°"
    );

    let mut fixed = AnnotationStyle::default_style();
    fixed.name = "Fixed2".to_owned();
    fixed.id = [2; 16];
    fixed.zero_suppress_trailing = false;
    table.upsert(fixed).unwrap();
    assert_eq!(
        format_angle(rad_45, table.get("fixed2").unwrap()).unwrap(),
        "45.00°"
    );

    // DMS formatting with exact seconds and carry-over.
    let mut dms_style = AnnotationStyle::default_style();
    dms_style.name = "SurveyDMS".to_owned();
    dms_style.id = [3; 16];
    dms_style.angle_format = AngleFormat::DegreesMinutesSeconds;
    dms_style.angle_precision = 2;
    let dms_rad = (30.0_f64 + 22.0 / 60.0 + 54.43 / 3600.0).to_radians();
    assert_eq!(format_angle(dms_rad, &dms_style).unwrap(), "30°22'54.43\"");

    // Radians and Gradians formatting.
    let mut rad_style = AnnotationStyle::default_style();
    rad_style.angle_format = AngleFormat::Radians;
    rad_style.angle_precision = 4;
    assert_eq!(format_angle(PI / 4.0, &rad_style).unwrap(), "0.7854 rad");

    let mut grad_style = AnnotationStyle::default_style();
    grad_style.angle_format = AngleFormat::Gradians;
    grad_style.angle_precision = 2;
    assert_eq!(format_angle(PI / 2.0, &grad_style).unwrap(), "100 grad");
    assert_eq!(
        format_angle(3.0 * PI / 4.0, &grad_style).unwrap(),
        "150 grad"
    );

    // Record formatting via table + text override.
    let rec = AngularDimensionRecord {
        style_name: "Fixed2".to_owned(),
        measurement: m,
        location: [0.5, 0.2, 0.0],
        text_override: None,
    };
    assert_eq!(rec.formatted_text(&table).unwrap(), "33.33°");

    let rec_override = AngularDimensionRecord {
        text_override: Some("TYP. 33.33°".to_owned()),
        ..rec
    };
    assert_eq!(rec_override.formatted_text(&table).unwrap(), "TYP. 33.33°");
}

#[test]
fn review_regressions_translation_invariance_nurbs_spans_and_numeric_bounds() {
    // 1. Skew tolerance is translation-invariant even at 1e9 world offset.
    let skew_a = ExactCurveInput::Line(AnalyticLine {
        start: [1e9, 0.0, 0.0],
        end: [1e9 + 5.0, 0.0, 0.0],
    });
    let skew_b = ExactCurveInput::Line(AnalyticLine {
        start: [1e9, 0.0, 0.5],
        end: [1e9, 5.0, 0.5],
    });
    assert_eq!(
        compute_dim_angle(&DimAngleMeasureInput::TwoLines {
            first: skew_a,
            second: skew_b,
            location: [1e9 + 1.0, 1.0, 0.0],
        }),
        Err(DimAngleError::SkewLines)
    );

    // 2. Near-parallel intersecting lines (1e-9 angle) avoid 1 - dot^2 cancellation.
    let np1 = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [10.0, 0.0, 0.0],
    });
    let np2 = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [1.0, 1e-9, 0.0],
    });
    let m_np = compute_dim_angle(&DimAngleMeasureInput::TwoLines {
        first: np1,
        second: np2,
        location: [5.0, 1e-9, 0.0],
    })
    .unwrap();
    assert_close(
        m_np.angle_rad,
        1e-9_f64.datan2(1.0),
        1e-12,
        "near-parallel rad",
    );

    // 3. Small-radius circumcircle r = 1e-7 succeeds (scale-relative collinearity).
    let r = 1e-7_f64;
    let small_arc = AnalyticArc::from_three_points([r, 0.0, 0.0], [0.0, r, 0.0], [-r, 0.0, 0.0])
        .expect("r=1e-7 semicircle must be accepted");
    assert_close(small_arc.radius, r, 1e-12, "small arc radius");
    assert_close(small_arc.sweep_rad, PI, 1e-12, "small arc sweep");

    // 4. Non-uniform 315-degree NURBS arc with packed [0, 0.09] spans classifies cleanly.
    let mut cvs_315 = Vec::new();
    let angles_deg = [0.0_f64, 90.0, 180.0, 270.0, 315.0];
    cvs_315.push([1.0, 0.0, 0.0, 1.0]);
    for win in angles_deg.windows(2) {
        let a0 = win[0].to_radians();
        let a1 = win[1].to_radians();
        let delta = a1 - a0;
        let w = (0.5 * delta).dcos();
        let amid = 0.5 * (a0 + a1);
        let r_mid = 1.0 / w;
        cvs_315.push([r_mid * amid.dcos() * w, r_mid * amid.dsin() * w, 0.0, w]);
        cvs_315.push([a1.dcos(), a1.dsin(), 0.0, 1.0]);
    }
    let arc_315 = ExactCurveInput::Nurbs(NurbsCurveSpec {
        degree: 2,
        rational: true,
        knots: vec![0.0, 0.0, 0.03, 0.03, 0.06, 0.06, 0.09, 0.09, 1.0, 1.0],
        cvs: cvs_315.clone(),
    });
    let m_315 = compute_dim_angle(&DimAngleMeasureInput::Arc {
        arc: arc_315,
        location: [0.0, -2.0, 0.0],
    })
    .unwrap();
    assert_close(
        m_315.angle_deg,
        315.0,
        1e-11,
        "non-uniform 315 deg NURBS arc",
    );

    // 5. Lifting a narrow sub-span [0.06, 0.09] out of plane is caught by span-level validation.
    let mut perturbed_cvs = cvs_315;
    perturbed_cvs[5][2] = 0.25 * perturbed_cvs[5][3]; // lift middle CV of 3rd span out of XY plane
    let perturbed = ExactCurveInput::Nurbs(NurbsCurveSpec {
        degree: 2,
        rational: true,
        knots: vec![0.0, 0.0, 0.03, 0.03, 0.06, 0.06, 0.09, 0.09, 1.0, 1.0],
        cvs: perturbed_cvs,
    });
    assert_eq!(
        compute_dim_angle(&DimAngleMeasureInput::Arc {
            arc: perturbed,
            location: [0.0, 2.0, 0.0],
        }),
        Err(DimAngleError::NotACircularArc)
    );

    // 6. Strict `angle_rad > PI` reflex flag and overflow-safe placement norm.
    let slightly_over_pi = AnalyticArc::new(
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        [1.0, 0.0, 0.0],
        1.0,
        PI + 5e-13,
    )
    .unwrap();
    let m_over_pi = compute_dim_angle(&DimAngleMeasureInput::Arc {
        arc: ExactCurveInput::Arc(slightly_over_pi),
        location: [0.0, 1.0, 0.0],
    })
    .unwrap();
    assert!(m_over_pi.is_reflex);

    let m_far = compute_dim_angle(&DimAngleMeasureInput::Arc {
        arc: ExactCurveInput::Arc(slightly_over_pi),
        location: [1e155, 0.0, 0.0],
    })
    .unwrap();
    assert!(m_far.arc_radius.is_finite());
    assert_eq!(
        compute_dim_angle(&DimAngleMeasureInput::Arc {
            arc: ExactCurveInput::Arc(slightly_over_pi),
            location: [1.5e308, 1.5e308, 0.0],
        }),
        Err(DimAngleError::NonFinite)
    );

    // 7. Padded style name rejected consistently at validation.
    let mut padded = AnnotationStyle::default_style();
    padded.name = " Survey ".to_owned();
    let mut tbl = AnnotationStyleTable::new();
    assert!(matches!(
        tbl.upsert(padded),
        Err(DimAngleError::InvalidStyle(_))
    ));
}

#[test]
fn review_followup_regressions_short_curves_distant_skew_dms_and_style_ids() {
    // 1. Distant extrapolated apex (~1e10) must not inflate skew tolerance.
    let s1 = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [5.0, 0.0, 0.0],
    });
    let s2 = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 1.0, 0.5],
        end: [5.0, 1.0 + 5e-10, 0.5],
    });
    assert_eq!(
        compute_dim_angle(&DimAngleMeasureInput::TwoLines {
            first: s1,
            second: s2,
            location: [1.0, 0.5, 0.0],
        }),
        Err(DimAngleError::SkewLines)
    );

    // 2. Short bowed NURBS curve (chord 1e-7, bow 2.5e-10) is NOT classified as a line,
    // and (chord 1e-7, bow 2.5e-9) is neither a line nor a circular arc.
    let bowed_line_test = ExactCurveInput::Nurbs(NurbsCurveSpec {
        degree: 2,
        rational: false,
        knots: vec![0.0, 0.0, 1.0, 1.0],
        cvs: vec![
            [0.0, 0.0, 0.0, 1.0],
            [5e-8, 5e-10, 0.0, 1.0],
            [1e-7, 0.0, 0.0, 1.0],
        ],
    });
    assert!(!matches!(
        bowed_line_test.resolve(),
        Ok(narwhal_pure_core::dim_angle::ExactCurveGeometry::Line(_))
    ));
    let bowed_non_arc = ExactCurveInput::Nurbs(NurbsCurveSpec {
        degree: 2,
        rational: false,
        knots: vec![0.0, 0.0, 1.0, 1.0],
        cvs: vec![
            [0.0, 0.0, 0.0, 1.0],
            [5e-8, 5e-9, 0.0, 1.0],
            [1e-7, 0.0, 0.0, 1.0],
        ],
    });
    assert_eq!(bowed_non_arc.resolve(), Err(DimAngleError::NotACircularArc));

    // 3. Short nonzero arc sweep below EPS_LEN returns DegenerateGeometry, not TAU.
    assert_eq!(
        AnalyticArc::from_center_start_end_normal(
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 5e-13, 0.0],
            [0.0, 0.0, 1.0],
        ),
        Err(DimAngleError::DegenerateGeometry)
    );

    // 4. DMS range guard rejects 1e18 rad cleanly without u64 overflow.
    let mut dms_style = AnnotationStyle::default_style();
    dms_style.angle_format = AngleFormat::DegreesMinutesSeconds;
    assert!(matches!(
        format_angle(1e18, &dms_style),
        Err(DimAngleError::FormatError(_))
    ));

    // 5. AnnotationStyleTable rejects duplicate ID across different names.
    let mut table = AnnotationStyleTable::new();
    let mut dup = AnnotationStyle::default_style();
    dup.name = "DuplicateIdStyle".to_owned();
    assert!(matches!(
        table.upsert(dup),
        Err(DimAngleError::InvalidStyle(_))
    ));
}
