//! `wave_expanded_revolved_profile_design` — tests for the meridian-to-NURBS/revolve design compiler.

use narwhal_automation::modeling::Action;

// === Helper: build a Vec<([f64;2], f64)> from parallel arrays ===
fn make_controls(radii_heights: &[[f64; 2]], weight: f64) -> Vec<([f64; 2], f64)> {
    radii_heights.iter().map(|&h| (h, weight)).collect()
}

// === Helper: cubic controls [(2,0),(3,1),(1,3),(2,4)] ===
fn cubic_controls() -> Vec<([f64; 2], f64)> {
    make_controls(&[[2.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.0, 4.0]], 1.0)
}

// === Helper: midpoint of a uniform cubic Bezier at t=0.5 ===
fn cubic_midpoint(points: &[[f64; 2]]) -> [f64; 2] {
    std::array::from_fn(|i| {
        (points[0][i] + 3.0 * points[1][i] + 3.0 * points[2][i] + points[3][i]) / 8.0
    })
}

fn cubic_midpoint3(points: &[[f64; 3]]) -> [f64; 3] {
    std::array::from_fn(|i| {
        (points[0][i] + 3.0 * points[1][i] + 3.0 * points[2][i] + points[3][i]) / 8.0
    })
}

#[test]
fn test_basic_meridian_compile_and_validate() {
    let controls = cubic_controls();
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let batch = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        0.0,
        360.0,
        false,
    )
    .unwrap();

    // Validate through the existing Batch::validate pipeline
    assert_eq!(batch.validate(0.001), Ok(()), "Batch validation failed");

    // Check that we have exactly 2 steps (Nurbs + Revolve)
    assert_eq!(batch.steps.len(), 2);

    // Check first step is Nurbs
    assert!(matches!(batch.steps[0].action, Action::Nurbs { .. }));

    // Check second step is Revolve
    assert!(matches!(batch.steps[1].action, Action::Revolve { .. }));

    // Check Nurbs step details
    let nurbs_step = &batch.steps[0];
    let nurbs_action = &nurbs_step.action;
    assert!(nurbs_step.publish);
    let refs = nurbs_action.references();
    assert!(!refs.contains(&"revolved_vessel"));

    // Check Revolve step references the Nurbs step
    let revolve_step = &batch.steps[1];
    let revolve_action = &revolve_step.action;
    assert!(revolve_step.publish);
    if let Action::Revolve { source, .. } = revolve_action {
        assert_eq!(*source, "meridian_profile");
    } else {
        panic!("Second step is not Revolve");
    }
}

#[test]
fn test_negative_radius_refused() {
    let controls = make_controls(&[[-1.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.0, 4.0]], 1.0);
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        0.0,
        360.0,
        false,
    );
    assert_eq!(
        result,
        Err("negative_radius"),
        "Negative radius should be refused"
    );
}

#[test]
fn test_zero_axis_refused() {
    let controls = cubic_controls();
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    // Axis start == end = zero-length axis
    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        0.0,
        360.0,
        false,
    );
    assert_eq!(result, Err("zero_axis"), "Zero axis should be refused");
}

#[test]
fn test_open_profile_solid_refused() {
    // start radius 2.0, end radius 2.5 -> different radii => open profile
    let controls = make_controls(&[[2.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.5, 4.0]], 1.0);
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        0.0,
        360.0,
        true,
    );
    assert_eq!(
        result,
        Err("open_profile_refuses_solid"),
        "Open profile solid should be refused by name"
    );
}

#[test]
fn test_translated_axis_frame_places_controls_relative_to_axis() {
    // Axis translated to x=10. Radius 2 at height 0 must be world x=12, not x=2,
    // and the independently computed cube midpoint must be (12, 0, 2).
    let raw = [[2.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.0, 4.0]];
    let controls = make_controls(&raw, 1.0);
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let batch = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [10.0, 0.0, 0.0],
        [10.0, 0.0, 1.0],
        0.0,
        360.0,
        false,
    )
    .unwrap();
    assert_eq!(batch.validate(0.001), Ok(()), "Batch validation failed");

    let points = match &batch.steps[0].action {
        Action::Nurbs { points, .. } => points.clone(),
        _ => panic!("First step is not Nurbs"),
    };
    let expected: Vec<[f64; 4]> = raw.iter().map(|&[r, h]| [10.0 + r, 0.0, h, 1.0]).collect();
    assert_eq!(
        points, expected,
        "translated axis must position controls from x=10"
    );

    let cartesian: Vec<[f64; 3]> = points.iter().map(|p| [p[0], p[1], p[2]]).collect();
    let midpoint = cubic_midpoint3(&cartesian);
    let expected_control_midpoint = cubic_midpoint(&raw);
    let expected_world_midpoint = [
        10.0 + expected_control_midpoint[0],
        0.0,
        expected_control_midpoint[1],
    ];
    assert!((midpoint[0] - expected_world_midpoint[0]).abs() < 1e-12);
    assert!((midpoint[1] - expected_world_midpoint[1]).abs() < 1e-12);
    assert!((midpoint[2] - expected_world_midpoint[2]).abs() < 1e-12);
    assert!(
        (midpoint[0] - 12.0).abs() < 1e-12,
        "expected midpoint x=12, got {:?}",
        midpoint
    );
    assert!(
        (midpoint[2] - 2.0).abs() < 1e-12,
        "expected midpoint z=2, got {:?}",
        midpoint
    );
}

#[test]
fn test_tilted_axis_frame_respects_radius_and_height() {
    // Axis along (0,1,1) from the origin. Every control must sit at its specified
    // radial distance from the axis and its specified axial height above the start.
    let raw = [[2.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.0, 4.0]];
    let controls = make_controls(&raw, 1.0);
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let batch = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 1.0],
        0.0,
        360.0,
        false,
    )
    .unwrap();
    assert_eq!(batch.validate(0.001), Ok(()), "Batch validation failed");

    let points = match &batch.steps[0].action {
        Action::Nurbs { points, .. } => points.clone(),
        _ => panic!("First step is not Nurbs"),
    };

    let inv_sqrt2 = 1.0 / 2.0_f64.sqrt();
    let axis = [0.0, inv_sqrt2, inv_sqrt2];
    for (ctrl, p) in controls.iter().zip(&points) {
        let [r, h] = ctrl.0;
        assert_eq!(p[3], 1.0);
        let world = [p[0], p[1], p[2]];
        let axial: f64 = (0..3).map(|i| world[i] * axis[i]).sum();
        let radial_vec = std::array::from_fn::<f64, 3, _>(|i| world[i] - axial * axis[i]);
        let radial = radial_vec.iter().map(|v| v * v).sum::<f64>().sqrt();
        assert!((axial - h).abs() < 1e-12, "height {h} mismatch: {axial}");
        assert!((radial - r).abs() < 1e-12, "radius {r} mismatch: {radial}");
    }

    // This deterministic frame puts the radial direction along +X, so the first
    // control is (2,0,0) and the midpoint is (2, sqrt(2), sqrt(2)).
    assert_eq!(points[0], [2.0, 0.0, 0.0, 1.0]);
    let cartesian: Vec<[f64; 3]> = points.iter().map(|p| [p[0], p[1], p[2]]).collect();
    let midpoint = cubic_midpoint3(&cartesian);
    assert!(
        (midpoint[0] - 2.0).abs() < 1e-12,
        "midpoint x mismatch: {:?}",
        midpoint
    );
    assert!(
        (midpoint[1] - 2.0 * inv_sqrt2).abs() < 1e-12,
        "midpoint y mismatch: {:?}",
        midpoint
    );
    assert!(
        (midpoint[2] - 2.0 * inv_sqrt2).abs() < 1e-12,
        "midpoint z mismatch: {:?}",
        midpoint
    );
}

#[test]
fn test_translated_and_tilted_axis_frame() {
    // Combined case: axis from (10,-3,5) toward (10,-2,6). The axial unit
    // vector is (0, 1/sqrt(2), 1/sqrt(2)) regardless of the axis segment
    // length, and the deterministic radial unit vector is +X, so a control
    // (r,h) lands at (10+r, -3+h/sqrt(2), 5+h/sqrt(2)).
    let raw = [[2.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.0, 4.0]];
    let controls = make_controls(&raw, 1.0);
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let batch = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [10.0, -3.0, 5.0],
        [10.0, -2.0, 6.0],
        0.0,
        360.0,
        false,
    )
    .unwrap();
    assert_eq!(batch.validate(0.001), Ok(()), "Batch validation failed");

    // The Revolve step must carry the supplied axis/sweep/solid unchanged, so
    // downstream admission revolves the transformed profile about this axis.
    match &batch.steps[1].action {
        Action::Revolve {
            source,
            axis_start,
            axis_end,
            start_degrees,
            end_degrees,
            solid,
        } => {
            assert_eq!(source, "meridian_profile");
            assert_eq!(*axis_start, [10.0, -3.0, 5.0]);
            assert_eq!(*axis_end, [10.0, -2.0, 6.0]);
            assert_eq!((*start_degrees, *end_degrees, *solid), (0.0, 360.0, false));
        }
        _ => panic!("Second step is not Revolve"),
    }

    let points = match &batch.steps[0].action {
        Action::Nurbs { points, .. } => points.clone(),
        _ => panic!("First step is not Nurbs"),
    };
    let s = 1.0 / 2.0_f64.sqrt();
    let expected: Vec<[f64; 4]> = raw
        .iter()
        .map(|&[r, h]| [10.0 + r, -3.0 + h * s, 5.0 + h * s, 1.0])
        .collect();
    for (actual, expected) in points.iter().zip(&expected) {
        for i in 0..4 {
            assert!(
                (actual[i] - expected[i]).abs() < 1e-12,
                "translated+tilted point mismatch: actual={actual:?} expected={expected:?}"
            );
        }
    }

    // Distance from the axis line and axial height are the specified r/h.
    let axis = [0.0, s, s];
    for (ctrl, p) in controls.iter().zip(&points) {
        let [r, h] = ctrl.0;
        let rel = [p[0] - 10.0, p[1] + 3.0, p[2] - 5.0];
        let axial: f64 = (0..3).map(|i| rel[i] * axis[i]).sum();
        let radial_vec = std::array::from_fn::<f64, 3, _>(|i| rel[i] - axial * axis[i]);
        let radial = radial_vec.iter().map(|v| v * v).sum::<f64>().sqrt();
        assert!((axial - h).abs() < 1e-12, "height {h} mismatch: {axial}");
        assert!((radial - r).abs() < 1e-12, "radius {r} mismatch: {radial}");
    }

    // Independently computed cubic midpoint of the raw controls is (r=2,h=2),
    // so the world midpoint is (12, -3+sqrt(2), 5+sqrt(2)).
    let cartesian: Vec<[f64; 3]> = points.iter().map(|p| [p[0], p[1], p[2]]).collect();
    let midpoint = cubic_midpoint3(&cartesian);
    let expected_midpoint = [12.0, -3.0 + 2.0 * s, 5.0 + 2.0 * s];
    for i in 0..3 {
        assert!(
            (midpoint[i] - expected_midpoint[i]).abs() < 1e-12,
            "midpoint[{i}] mismatch: {:?} vs {:?}",
            midpoint,
            expected_midpoint
        );
    }
}

#[test]
fn test_y_parallel_axis_fallback_frame() {
    // Axis along +Y is parallel to the preferred Y reference, so the frame
    // falls back to world X as reference: radial = X x Y = +Z, axial = +Y.
    // A control (r,h) therefore lands at (0, h, r).
    let controls = cubic_controls();
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let batch = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        0.0,
        360.0,
        false,
    )
    .unwrap();

    assert_eq!(batch.validate(0.001), Ok(()), "Batch validation failed");
    let points = match &batch.steps[0].action {
        Action::Nurbs { points, .. } => points.clone(),
        _ => panic!("First step is not Nurbs"),
    };
    assert_eq!(
        points,
        [
            [0.0, 0.0, 2.0, 1.0],
            [0.0, 1.0, 3.0, 1.0],
            [0.0, 3.0, 1.0, 1.0],
            [0.0, 4.0, 2.0, 1.0],
        ],
        "Y-parallel axis must use the fallback radial frame"
    );
}

#[test]
fn test_x_axis_frame() {
    // Axis along +X from (5,2,3): axial=+X, radial=Y x X=-Z, so a control
    // (r,h) lands at (5+h, 2, 3-r). The raw cubic midpoint is (r=2,h=2),
    // hence the world midpoint (7,2,1).
    let raw = [[2.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.0, 4.0]];
    let controls = make_controls(&raw, 1.0);
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let batch = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [5.0, 2.0, 3.0],
        [6.0, 2.0, 3.0],
        0.0,
        360.0,
        false,
    )
    .unwrap();
    assert_eq!(batch.validate(0.001), Ok(()), "Batch validation failed");

    let points = match &batch.steps[0].action {
        Action::Nurbs { points, .. } => points.clone(),
        _ => panic!("First step is not Nurbs"),
    };
    let expected: Vec<[f64; 4]> = raw
        .iter()
        .map(|&[r, h]| [5.0 + h, 2.0, 3.0 - r, 1.0])
        .collect();
    assert_eq!(points, expected, "X axis must use radial=-Z, axial=+X");
    match &batch.steps[1].action {
        Action::Revolve {
            axis_start,
            axis_end,
            ..
        } => {
            assert_eq!(*axis_start, [5.0, 2.0, 3.0]);
            assert_eq!(*axis_end, [6.0, 2.0, 3.0]);
        }
        _ => panic!("Second step is not Revolve"),
    }

    let cartesian: Vec<[f64; 3]> = points.iter().map(|p| [p[0], p[1], p[2]]).collect();
    assert_eq!(cubic_midpoint3(&cartesian), [7.0, 2.0, 1.0]);
}

#[test]
fn test_reversed_z_axis_frame() {
    // Axis from (10,0,4) toward (10,0,3): axial=-Z, radial=Y x (-Z)=-X, so a
    // control (r,h) lands at (10-r, 0, 4-h). The raw cubic midpoint is
    // (r=2,h=2), hence the world midpoint (8,0,2).
    let raw = [[2.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.0, 4.0]];
    let controls = make_controls(&raw, 1.0);
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let batch = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [10.0, 0.0, 4.0],
        [10.0, 0.0, 3.0],
        0.0,
        360.0,
        false,
    )
    .unwrap();
    assert_eq!(batch.validate(0.001), Ok(()), "Batch validation failed");

    let points = match &batch.steps[0].action {
        Action::Nurbs { points, .. } => points.clone(),
        _ => panic!("First step is not Nurbs"),
    };
    let expected: Vec<[f64; 4]> = raw
        .iter()
        .map(|&[r, h]| [10.0 - r, 0.0, 4.0 - h, 1.0])
        .collect();
    assert_eq!(
        points, expected,
        "reversed Z axis must use radial=-X, axial=-Z"
    );
    match &batch.steps[1].action {
        Action::Revolve {
            axis_start,
            axis_end,
            ..
        } => {
            assert_eq!(*axis_start, [10.0, 0.0, 4.0]);
            assert_eq!(*axis_end, [10.0, 0.0, 3.0]);
        }
        _ => panic!("Second step is not Revolve"),
    }

    let cartesian: Vec<[f64; 3]> = points.iter().map(|p| [p[0], p[1], p[2]]).collect();
    assert_eq!(cubic_midpoint3(&cartesian), [8.0, 0.0, 2.0]);
}

#[test]
fn test_nonunit_weight_on_translated_axis() {
    // World transform happens before weighting: with the axis at x=10 and
    // weight 2, control (2,0) is world (12,0,0), hence homogeneous
    // [24, 0, 0, 2] -- not [4, 0, 0, 2] as an untranslated transform gives.
    let raw = [[2.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.0, 4.0]];
    let controls = make_controls(&raw, 2.0);
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let batch = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [10.0, 0.0, 0.0],
        [10.0, 0.0, 1.0],
        0.0,
        360.0,
        false,
    )
    .unwrap();
    assert_eq!(batch.validate(0.001), Ok(()), "Batch validation failed");

    let points = match &batch.steps[0].action {
        Action::Nurbs { points, .. } => points.clone(),
        _ => panic!("First step is not Nurbs"),
    };
    let expected: Vec<[f64; 4]> = raw
        .iter()
        .map(|&[r, h]| [(10.0 + r) * 2.0, 0.0, h * 2.0, 2.0])
        .collect();
    assert_eq!(
        points, expected,
        "nonunit weight must scale the translated world point"
    );
}

#[test]
fn test_open_same_radii_solid_refused() {
    // Same start/end radius but different heights: still an open profile. Equal
    // endpoint radii alone are not a proof of a closed volume.
    let controls = cubic_controls();
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        0.0,
        360.0,
        true,
    );
    assert_eq!(
        result,
        Err("open_profile_refuses_solid"),
        "Equal endpoint radii alone must not qualify an open profile as solid"
    );
}

#[test]
fn test_closed_profile_solid_intent_forwarded_for_kernel_validation() {
    // A genuinely closed meridian (first and last controls coincide). This only
    // forwards solid intent; exact-kernel airtightness/volume validation is a
    // separate downstream responsibility, not a claim made here.
    let controls = make_controls(&[[2.0, 0.0], [4.0, 1.0], [0.0, 3.0], [2.0, 0.0]], 1.0);
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let batch = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        0.0,
        360.0,
        true,
    )
    .unwrap();

    assert_eq!(
        batch.validate(0.001),
        Ok(()),
        "Closed profile batch should validate"
    );
    if let Action::Revolve { solid, .. } = &batch.steps[1].action {
        assert!(
            *solid,
            "solid intent should be forwarded to the exact kernel"
        );
    } else {
        panic!("Second step is not Revolve");
    }
}

#[test]
fn test_nonunit_weight() {
    // Nonunit weight 2 must produce [2*x, 2*y, 2*z, 2] for that control
    let controls = make_controls(&[[2.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.0, 4.0]], 2.0);
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let batch = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        0.0,
        360.0,
        false,
    )
    .unwrap();

    // First control should have weight 2: homogeneous [2*2, 0, 0, 2] = [4, 0, 0, 2]
    if let Action::Nurbs { points, .. } = &batch.steps[0].action {
        assert_eq!(
            points[0],
            [4.0, 0.0, 0.0, 2.0],
            "Nonunit weight 2 should produce [2*x, 2*y, 2*z, 2] = [4, 0, 0, 2]"
        );
    } else {
        panic!("First step is not Nurbs");
    }

    // Validation should still pass
    assert_eq!(
        batch.validate(0.001),
        Ok(()),
        "Batch with nonunit weight should validate"
    );
}

#[test]
fn test_invalid_knot_vector_length() {
    let controls = cubic_controls();
    let knots = [0.0, 0.0, 0.0]; // too short: length 3, expected 6

    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        0.0,
        360.0,
        false,
    );
    assert_eq!(
        result,
        Err("invalid_knot_vector_length"),
        "Invalid knot length should be refused"
    );
}

#[test]
fn test_unsupported_degree() {
    let controls = cubic_controls();
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        2,
        &controls,
        &knots,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        0.0,
        360.0,
        false,
    );
    assert_eq!(
        result,
        Err("unsupported_degree"),
        "Unsupported degree should be refused"
    );
}

#[test]
fn test_knots_not_non_decreasing() {
    let controls = cubic_controls();
    // Knots that decrease: [1.0, 0.0, ...]
    let knots = [1.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        0.0,
        360.0,
        false,
    );
    assert_eq!(
        result,
        Err("knots_not_non_decreasing"),
        "Non-decreasing knots should be refused"
    );
}

#[test]
fn test_invalid_knot_domain_boundary() {
    let controls = cubic_controls();
    // knots[2] >= knots[3] violates the domain boundary
    let knots = [0.0, 0.0, 1.0, 1.0, 1.0, 1.]; // knots[2]=1 >= knots[3]=1

    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3,
        &controls,
        &knots,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        0.0,
        360.0,
        false,
    );
    assert_eq!(
        result,
        Err("invalid_knot_domain_boundary"),
        "Invalid knot domain boundary should be refused"
    );
}

fn smooth_closed_design() -> narwhal_automation::revolved_profile_design::MeridianDesign {
    serde_json::from_value(serde_json::json!({"degree":3,
        "controls":[[[5,-1],1],[[7,-1],1],[[7,1],1],[[5,1],1],[[3,1],1],[[3,-1],1],[[5,-1],1]],
        "knots":[0,0,0,1,1,1,2,2,2],"axis_start":[12,20,30],"axis_end":[13,21,31],
        "start_degrees":0,"end_degrees":360,"solid":true}))
    .unwrap()
}

#[test]
fn typed_compiler_bounds_refusals_closed_flag_and_source_derivation() {
    use narwhal_automation::{catalog, provider::ToolCall};
    let design = smooth_closed_design();
    let batch = design.compile(0.001).unwrap();
    assert!(matches!(
        &batch.steps[0].action,
        Action::Nurbs {
            closed: true,
            degree: 3,
            ..
        }
    ));
    assert!(matches!(
        &batch.steps[1].action,
        Action::Revolve { solid: true, .. }
    ));
    assert_eq!(
        design.derivation()["specification"],
        serde_json::to_value(&design).unwrap()
    );
    let mut args = serde_json::to_value(&design)
        .unwrap()
        .as_object()
        .unwrap()
        .clone();
    let call = |arguments| ToolCall {
        id: "meridian".into(),
        name: "narwhal_revolved_profile_design".into(),
        arguments,
    };
    catalog::validate(&call(args.clone())).unwrap();
    args.insert("approve".into(), serde_json::json!(true));
    assert!(catalog::validate(&call(args)).is_err());
    let mut wrong = design.clone();
    wrong.degree = 2;
    assert_eq!(wrong.compile(0.001).unwrap_err(), "unsupported_degree");
    wrong = design.clone();
    wrong.controls.truncate(3);
    assert_eq!(
        wrong.compile(0.001).unwrap_err(),
        "invalid_control_point_count"
    );
    wrong = design;
    wrong.controls.extend(vec![([5.0, 0.0], 1.0); 65]);
    assert_eq!(
        wrong.compile(0.001).unwrap_err(),
        "invalid_control_point_count"
    );
}

#[test]
fn external_typed_consumer_review_consumption_and_derivation_cannot_be_laundered() {
    use narwhal_automation::{
        conversation::{Binding, Config, Conversation},
        modeling::{Context, Ticket},
        provider::Provider,
    };
    let b = Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture".into(),
            endpoint: "http://localhost/v1".into(),
            credential_env: "TEST_KEY".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: "meridian-doc".into(),
        allow_reads: true,
    };
    let ctx = Context {
        document_session: "meridian-doc".into(),
        fingerprint: "a".repeat(64),
        units: "mm".into(),
        tolerance: 0.001,
        layer_available: true,
        command_idle: true,
        undo_ready: true,
        undo_top_serial: 0,
    };
    let mut c = Conversation::new(9981, b.clone()).unwrap();
    let design = smooth_closed_design();
    let staged = c
        .external_revolved_profile_design(b.clone(), "meridian".into(), design.clone(), ctx.clone())
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    assert_eq!(
        c.consume_modeling(ticket.clone(), b.clone(), ctx.clone())
            .unwrap_err(),
        "modeling_approval_required"
    );
    c.decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true)
        .unwrap();
    let consumed = c.consume_modeling(ticket.clone(), b.clone(), ctx).unwrap();
    assert_eq!(consumed["derivation"], design.derivation());
    assert_eq!(
        c.modeling_publication(
            ticket,
            b,
            serde_json::json!({"applied":true,"derivation":{}}),
            false
        )
        .unwrap_err(),
        "modeling_derivation_mismatch"
    );
}

#[test]
fn external_meridian_survives_cancel_and_stale_authority_after_api12_union() {
    use narwhal_automation::{
        conversation::{Binding, Config, Conversation},
        modeling::{Context, Ticket},
        provider::Provider,
    };
    let b = Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture".into(),
            endpoint: "http://localhost/v1".into(),
            credential_env: "TEST_KEY".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: "meridian-cancel".into(),
        allow_reads: true,
    };
    let ctx = Context {
        document_session: "meridian-cancel".into(),
        fingerprint: "b".repeat(64),
        units: "mm".into(),
        tolerance: 0.001,
        layer_available: true,
        command_idle: true,
        undo_ready: true,
        undo_top_serial: 0,
    };
    let mut c = Conversation::new(9982, b.clone()).unwrap();
    let design = smooth_closed_design();

    // A stale document context or read-revoked binding never stages a meridian.
    let mut stale = ctx.clone();
    stale.document_session = "other-doc".into();
    assert_eq!(
        c.external_revolved_profile_design(b.clone(), "m-stale".into(), design.clone(), stale)
            .unwrap_err(),
        "modeling_context_stale"
    );
    let mut no_reads = b.clone();
    no_reads.allow_reads = false;
    assert_eq!(
        c.external_revolved_profile_design(
            no_reads,
            "m-noreads".into(),
            design.clone(),
            ctx.clone()
        )
        .unwrap_err(),
        "modeling_context_stale"
    );

    let staged = c
        .external_revolved_profile_design(b.clone(), "m-cancel".into(), design.clone(), ctx.clone())
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    assert_eq!(staged["derivation"], design.derivation());
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    let cancelled = c
        .cancel_external_modeling(b.clone(), "m-cancel".into())
        .unwrap();
    assert_eq!(cancelled["code"], "modeling_cancelled");
    assert_eq!(cancelled["applied"], false);
    assert_eq!(
        c.decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true),
        Err("modeling_ticket_cancelled")
    );
    assert_eq!(
        c.consume_modeling(ticket, b.clone(), ctx),
        Err("modeling_ticket_cancelled")
    );
    let polled = c.external_modeling_result(b, "m-cancel".into()).unwrap();
    assert_eq!(polled["result"]["output"]["code"], "modeling_cancelled");
    assert_eq!(polled["result"]["output"]["applied"], false);
}
