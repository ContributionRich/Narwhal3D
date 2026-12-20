//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent exact-geometry and live-field integration tests for
//! `narwhal_pure_core::dim_curve_length`.
//!
//! Expected lengths are derived analytically from closed-form geometry
//! (circle circumference, arc length, helix arc length, Pythagorean line length)
//! or independently compared against `narwhal_pure_core::arclength`.

use narwhal_pure_core::detmath::DetMath;
use std::collections::HashMap;
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI, TAU};

use narwhal_pure_core::arclength::{nurbs_curve_length, CurveLengthRefusal};
use narwhal_pure_core::dim_curve_length::{
    exact_curve_length, exact_target_length, AnnotationPlacement, AnnotationStyleSpec,
    CurveLengthField, CurveTarget, CurveTargetRef, DimCurveLengthError, DimCurveLengthType,
    ExactCurve, FieldStatus, INVALID_FIELD_MARKER, MISSING_FIELD_MARKER,
};
use narwhal_pure_core::unitformat::DisplayMode;

/// Standard 9-CV rational quadratic NURBS circle of radius `r` in XY (openNURBS form).
fn rational_circle_r(r: f64) -> ExactCurve {
    let w = FRAC_1_SQRT_2;
    let q = FRAC_PI_2;
    let knots = vec![
        0.0,
        0.0,
        q,
        q,
        2.0 * q,
        2.0 * q,
        3.0 * q,
        3.0 * q,
        4.0 * q,
        4.0 * q,
    ];
    let pts = [
        (r, 0.0, 1.0),
        (r * w, r * w, w),
        (0.0, r, 1.0),
        (-r * w, r * w, w),
        (-r, 0.0, 1.0),
        (-r * w, -r * w, w),
        (0.0, -r, 1.0),
        (r * w, -r * w, w),
        (r, 0.0, 1.0),
    ];
    let cvs = pts
        .iter()
        .flat_map(|&(wx, wy, wt)| [wx, wy, 0.0, wt])
        .collect();
    ExactCurve::Nurbs {
        order: 3,
        knots,
        cvs,
        rational: true,
    }
}

/// Coarse 8-chord display polyline on a circle of radius `r`.
/// Perimeter is 16 * r * sin(pi / 8) ~ 6.1229 * r, far from 2 * pi * r (~ 6.2832 * r).
fn coarse_circle_polyline(r: f64, segments: usize) -> Vec<[f64; 3]> {
    (0..=segments)
        .map(|i| {
            let theta = TAU * (i as f64) / (segments as f64);
            [r * theta.dcos(), r * theta.dsin(), 0.0]
        })
        .collect()
}

fn assert_rel_close(actual: f64, expected: f64, rel_tol: f64, label: &str) {
    let rel_err = (actual - expected).abs() / expected.abs().max(1.0);
    assert!(
        rel_err <= rel_tol,
        "{label}: actual={actual:.16}, expected={expected:.16}, rel_err={rel_err:e} > {rel_tol:e}"
    );
}

#[test]
fn exact_rational_circle_r1_with_coarse_display_polyline_gives_2pi_to_1e_9() {
    let target =
        CurveTarget::with_display_polyline(rational_circle_r(1.0), coarse_circle_polyline(1.0, 8));
    let len = exact_target_length(&target).expect("exact circle length");
    assert_rel_close(len, TAU, 1e-9, "rational circle r=1 with coarse proxy");
}

#[test]
fn helix_and_degree3_nurbs_match_arclength_exact_integration_and_closed_form() {
    // 1. Analytic circular helix: radius=2.5, pitch=3.0, turns=4.0.
    // Closed form: turns * sqrt((2*pi*r)^2 + pitch^2).
    let radius = 2.5_f64;
    let pitch = 3.0_f64;
    let turns = 4.0_f64;
    let helix = CurveTarget::with_display_polyline(
        ExactCurve::Helix {
            radius,
            pitch,
            turns,
        },
        vec![[2.5, 0.0, 0.0], [2.5, 0.0, 12.0]],
    );
    let expected_helix = turns * ((TAU * radius).dpowi(2) + pitch.dpowi(2)).sqrt();
    let got_helix = exact_target_length(&helix).expect("helix length");
    assert_rel_close(got_helix, expected_helix, 1e-9, "analytic helix");

    // 2. Degree-3 (order=4, cv_count=6 -> 8 openNURBS knots) 3-D NURBS curve with multiple spans.
    let knots = vec![0.0, 0.0, 0.0, 0.5, 1.0, 2.0, 2.0, 2.0];
    let cvs_pts = [
        [0.0, 0.0, 0.0],
        [1.2, 2.4, 0.5],
        [3.1, -1.5, 1.8],
        [4.8, 2.2, 2.9],
        [6.5, 0.4, 3.3],
        [8.0, 3.0, 4.5],
    ];
    let cvs: Vec<f64> = cvs_pts
        .iter()
        .flat_map(|p| [p[0], p[1], p[2], 1.0])
        .collect();
    let nurbs = ExactCurve::Nurbs {
        order: 4,
        knots: knots.clone(),
        cvs: cvs.clone(),
        rational: false,
    };
    let arclength_ref = nurbs_curve_length(4, &knots, &cvs, false).expect("arclength ref");
    let got_nurbs = exact_curve_length(&nurbs).expect("cubic nurbs length");
    assert_rel_close(
        got_nurbs,
        arclength_ref,
        1e-9,
        "degree-3 NURBS vs arclength.rs",
    );

    // Confirm a coarse display polyline attached to the cubic NURBS is ignored.
    let target_with_proxy = CurveTarget::with_display_polyline(nurbs, vec![cvs_pts[0], cvs_pts[5]]);
    let got_with_proxy = exact_target_length(&target_with_proxy).expect("cubic nurbs with proxy");
    assert_rel_close(
        got_with_proxy,
        arclength_ref,
        1e-9,
        "degree-3 NURBS ignores coarse proxy",
    );
}

#[test]
fn master_solid_edge_measures_exact_analytic_edge_not_proxy_triangle_edge() {
    let solid_id = [9u8; 16];
    let edge_ref = CurveTargetRef::master_edge(solid_id, 3);
    // Quarter-circle fillet edge of radius 4.0 on a solid, with a single-chord proxy triangle edge.
    let proxy_triangle_edge = vec![[4.0, 0.0, 0.0], [0.0, 4.0, 0.0]];
    let edge_target = CurveTarget::with_display_polyline(
        ExactCurve::MasterEdge {
            owner_id: solid_id,
            edge_index: 3,
            curve: Box::new(ExactCurve::Arc {
                radius: 4.0,
                sweep_radians: FRAC_PI_2,
            }),
        },
        proxy_triangle_edge,
    );
    let field = CurveLengthField::from_target(
        edge_ref,
        AnnotationStyleSpec::default(),
        AnnotationPlacement::Text {
            position: [2.5, 2.5, 0.0],
        },
        &edge_target,
    )
    .expect("master edge field");
    let exact = field.exact_length().expect("resolved length");
    assert_rel_close(exact, 2.0 * PI, 1e-9, "master edge quarter circle r=4");
    assert_eq!(field.render_text(), "6.28");
}

#[test]
fn live_field_updates_on_curve_edit_and_marks_missing_on_delete() {
    let curve_id = [3u8; 16];
    let target_ref = CurveTargetRef::curve(curve_id);
    let mut doc: HashMap<CurveTargetRef, CurveTarget> = HashMap::new();
    doc.insert(
        target_ref,
        CurveTarget::with_display_polyline(rational_circle_r(1.0), coarse_circle_polyline(1.0, 6)),
    );

    let style = AnnotationStyleSpec {
        style_name: "ShopDim".to_owned(),
        display_mode: DisplayMode::Decimal,
        precision: 4,
        prefix: "L = ".to_owned(),
        suffix: " mm".to_owned(),
        text_height: 2.5,
        arrow_size: 1.5,
    };
    let mut field = CurveLengthField::new(
        target_ref,
        style,
        AnnotationPlacement::Leader {
            points: vec![[1.0, 0.0, 0.0], [3.0, 2.0, 0.0], [5.0, 2.0, 0.0]],
        },
        |r| doc.get(r).cloned(),
    )
    .expect("initial field");

    assert_eq!(field.placement_type(), DimCurveLengthType::Leader);
    let initial = field.exact_length().expect("initial exact length");
    assert_rel_close(initial, TAU, 1e-9, "initial r=1");
    assert_eq!(field.render_text(), "L = 6.2832 mm");

    // Edit curve: double the radius r=1 -> r=2.
    doc.insert(
        target_ref,
        CurveTarget::with_display_polyline(rational_circle_r(2.0), coarse_circle_polyline(2.0, 6)),
    );
    let status_after_edit = field.recompute(|r| doc.get(r).cloned());
    assert!(matches!(status_after_edit, FieldStatus::Resolved { .. }));
    let updated = field.exact_length().expect("updated exact length");
    assert_rel_close(updated, 2.0 * TAU, 1e-9, "edited r=2 -> 4*pi");
    assert_eq!(field.render_text(), "L = 12.5664 mm");

    // Delete curve from document: field must transition to FieldStatus::Missing.
    doc.remove(&target_ref);
    let status_after_delete = field.recompute(|r| doc.get(r).cloned());
    assert_eq!(*status_after_delete, FieldStatus::Missing);
    assert_eq!(field.exact_length(), None);
    assert_eq!(field.render_text(), MISSING_FIELD_MARKER);
}

#[test]
fn formatting_uses_unitformat_only_at_render_time() {
    let target_ref = CurveTargetRef::curve([5u8; 16]);
    let line_target = CurveTarget::exact_only(ExactCurve::Line {
        start: [0.0, 0.0, 0.0],
        end: [14.5, 0.0, 0.0],
    });
    let mut field = CurveLengthField::from_target(
        target_ref,
        AnnotationStyleSpec {
            style_name: "Arch".to_owned(),
            display_mode: DisplayMode::FeetInch,
            precision: 8,
            ..AnnotationStyleSpec::default()
        },
        AnnotationPlacement::Text {
            position: [7.0, 1.0, 0.0],
        },
        &line_target,
    )
    .expect("feet-inch field");

    assert_eq!(field.exact_length(), Some(14.5));
    assert_eq!(field.render_text(), "1'-2 1/2\"");

    // Changing style re-renders from the stored unrounded f64 length without re-integrating.
    field
        .set_style(AnnotationStyleSpec {
            style_name: "Frac".to_owned(),
            display_mode: DisplayMode::Fractional,
            precision: 4,
            ..AnnotationStyleSpec::default()
        })
        .expect("valid fractional style");
    assert_eq!(field.exact_length(), Some(14.5));
    assert_eq!(field.render_text(), "14-1/2");
}

#[test]
fn polycurve_sums_exact_segments_and_refusals_are_classified() {
    let poly = ExactCurve::PolyCurve {
        segments: vec![
            ExactCurve::Line {
                start: [0.0, 0.0, 0.0],
                end: [3.0, 4.0, 0.0],
            },
            ExactCurve::Arc {
                radius: 2.0,
                sweep_radians: PI,
            },
        ],
    };
    let len = exact_curve_length(&poly).expect("polycurve length");
    assert_rel_close(len, 5.0 + 2.0 * PI, 1e-12, "line + semicircle");

    // Refusals:
    assert_eq!(
        exact_curve_length(&ExactCurve::PolyCurve { segments: vec![] }),
        Err(DimCurveLengthError::EmptyCompositeCurve)
    );
    assert_eq!(
        exact_curve_length(&ExactCurve::Helix {
            radius: 0.0,
            pitch: 1.0,
            turns: 1.0
        }),
        Err(DimCurveLengthError::InvalidCurveParameters)
    );
    assert_eq!(
        exact_curve_length(&ExactCurve::Line {
            start: [0.0, f64::NAN, 0.0],
            end: [1.0, 0.0, 0.0],
        }),
        Err(DimCurveLengthError::NonFiniteGeometry)
    );
    assert_eq!(
        exact_curve_length(&ExactCurve::Nurbs {
            order: 1,
            knots: vec![0.0, 1.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0],
            rational: false,
        }),
        Err(DimCurveLengthError::CurveLengthRefusal(
            CurveLengthRefusal::InvalidOrderOrCvCount
        ))
    );

    // Invalid live-field update produces FieldStatus::Invalid and INVALID_FIELD_MARKER.
    let target_ref = CurveTargetRef::curve([8u8; 16]);
    let mut field = CurveLengthField::from_target(
        target_ref,
        AnnotationStyleSpec::default(),
        AnnotationPlacement::Text {
            position: [0.0, 0.0, 0.0],
        },
        &CurveTarget::exact_only(ExactCurve::Line {
            start: [0.0, 0.0, 0.0],
            end: [1.0, 0.0, 0.0],
        }),
    )
    .expect("valid field");
    let invalid_target = CurveTarget::exact_only(ExactCurve::Arc {
        radius: -1.0,
        sweep_radians: 1.0,
    });
    field.recompute(|_| Some(invalid_target.clone()));
    assert!(matches!(field.status(), FieldStatus::Invalid(_)));
    assert_eq!(field.exact_length(), None);
    assert_eq!(field.render_text(), INVALID_FIELD_MARKER);
}

#[test]
fn short_span_nurbs_extreme_rational_layer_and_extreme_helix_radii() {
    // 1. Short positive-width span [0, 1e-13, 1] must NOT be skipped (length = 1 + 1 = 2.0).
    let short_span = ExactCurve::Nurbs {
        order: 2,
        knots: vec![0.0, 1e-13, 1.0],
        cvs: vec![
            0.0, 0.0, 0.0, 1.0, // x = 0
            1.0, 0.0, 0.0, 1.0, // x = 1
            0.0, 0.0, 0.0, 1.0, // x = 0
        ],
        rational: false,
    };
    let len_short = exact_curve_length(&short_span).expect("short positive span length");
    assert_rel_close(len_short, 2.0, 1e-9, "short positive span [0, 1e-13, 1]");

    // 2. Concentrated rational endpoint layer: must either converge to 1.0 or refuse, NEVER ~0.0.
    let concentrated = ExactCurve::Nurbs {
        order: 2,
        knots: vec![0.0, 1.0],
        cvs: vec![
            0.0, 0.0, 0.0, 1e-20, // w0 = 1e-20
            1.0, 0.0, 0.0, 1.0, // w1 = 1
        ],
        rational: true,
    };
    match exact_curve_length(&concentrated) {
        Ok(len) => assert_rel_close(len, 1.0, 1e-9, "rational layer at t=0"),
        Err(err) => assert_eq!(err, DimCurveLengthError::NonConvergentQuadrature),
    }
    let concentrated_hi = ExactCurve::Nurbs {
        order: 2,
        knots: vec![0.0, 1.0],
        cvs: vec![
            0.0, 0.0, 0.0, 1.0, // w0 = 1
            1e-20, 0.0, 0.0, 1e-20, // x1 = 1, w1 = 1e-20
        ],
        rational: true,
    };
    match exact_curve_length(&concentrated_hi) {
        Ok(len) => assert_rel_close(len, 1.0, 1e-9, "rational layer at t=1"),
        Err(err) => assert_eq!(err, DimCurveLengthError::NonConvergentQuadrature),
    }

    // 3. Extreme helix radii (1e155 and 1e-200) must not overflow or underflow.
    let big_helix = exact_curve_length(&ExactCurve::Helix {
        radius: 1e155,
        pitch: 0.0,
        turns: 1.0,
    })
    .expect("large radius helix");
    assert_rel_close(big_helix, TAU * 1e155, 1e-9, "helix r=1e155");

    let tiny_helix = exact_curve_length(&ExactCurve::Helix {
        radius: 1e-200,
        pitch: 0.0,
        turns: 1.0,
    })
    .expect("tiny radius helix");
    let tiny_expected = TAU * 1e-200;
    assert!(
        (tiny_helix - tiny_expected).abs() <= 1e-9 * tiny_expected,
        "tiny helix mismatch: actual={tiny_helix:e}, expected={tiny_expected:e}"
    );

    // 4. Short helix with radius=1e308 and turns=0.01 (length ~ 6.28e306, finite).
    let short_big_helix = exact_curve_length(&ExactCurve::Helix {
        radius: 1e308,
        pitch: 0.0,
        turns: 0.01,
    })
    .expect("short huge helix");
    assert_rel_close(
        short_big_helix,
        TAU * (0.01 * 1e308),
        1e-9,
        "short helix r=1e308 turns=0.01",
    );

    // 5. Degree-1 NURBS line at x=1e155 (must not fail on squared tangent).
    let big_line = exact_curve_length(&ExactCurve::Nurbs {
        order: 2,
        knots: vec![0.0, 1.0],
        cvs: vec![0.0, 0.0, 0.0, 1.0, 1e155, 0.0, 0.0, 1.0],
        rational: false,
    })
    .expect("large NURBS line");
    assert_rel_close(big_line, 1e155, 1e-9, "NURBS line x=1e155");

    // 6. Folded rational order-3 span with zero endpoint chord and extreme weights:
    // must never accept ~0.0; either resolves near 2.0 or returns NonConvergentQuadrature.
    let folded_rational = ExactCurve::Nurbs {
        order: 3,
        knots: vec![0.0, 0.0, 1.0, 1.0],
        cvs: vec![
            0.0, 0.0, 0.0, 1e-20, //
            1.0, 0.0, 0.0, 1.0, //
            0.0, 0.0, 0.0, 1e-20,
        ],
        rational: true,
    };
    match exact_curve_length(&folded_rational) {
        Ok(len) => assert_rel_close(len, 2.0, 1e-9, "folded rational order-3"),
        Err(err) => assert_eq!(err, DimCurveLengthError::NonConvergentQuadrature),
    }
}

#[test]
fn master_edge_mismatch_rejected_at_creation_and_invalid_on_recompute() {
    let solid_id = [22u8; 16];
    let ref_edge4 = CurveTargetRef::master_edge(solid_id, 4);
    let edge5_target = CurveTarget::exact_only(ExactCurve::MasterEdge {
        owner_id: solid_id,
        edge_index: 5,
        curve: Box::new(ExactCurve::Line {
            start: [0.0, 0.0, 0.0],
            end: [5.0, 0.0, 0.0],
        }),
    });
    assert_eq!(
        CurveLengthField::from_target(
            ref_edge4,
            AnnotationStyleSpec::default(),
            AnnotationPlacement::Text {
                position: [0.0, 1.0, 0.0]
            },
            &edge5_target
        ),
        Err(DimCurveLengthError::TargetMismatch)
    );
    let bare_line = CurveTarget::exact_only(ExactCurve::Line {
        start: [0.0, 0.0, 0.0],
        end: [5.0, 0.0, 0.0],
    });
    assert_eq!(
        CurveLengthField::from_target(
            ref_edge4,
            AnnotationStyleSpec::default(),
            AnnotationPlacement::Text {
                position: [0.0, 1.0, 0.0]
            },
            &bare_line
        ),
        Err(DimCurveLengthError::TargetMismatch)
    );

    let edge4_target = CurveTarget::exact_only(ExactCurve::MasterEdge {
        owner_id: solid_id,
        edge_index: 4,
        curve: Box::new(ExactCurve::Line {
            start: [0.0, 0.0, 0.0],
            end: [5.0, 0.0, 0.0],
        }),
    });
    let mut field = CurveLengthField::from_target(
        ref_edge4,
        AnnotationStyleSpec::default(),
        AnnotationPlacement::Text {
            position: [0.0, 1.0, 0.0],
        },
        &edge4_target,
    )
    .expect("matching edge4");
    field.recompute(|_| Some(edge5_target.clone()));
    assert_eq!(
        *field.status(),
        FieldStatus::Invalid(DimCurveLengthError::TargetMismatch)
    );
}
