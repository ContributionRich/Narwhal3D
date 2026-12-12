//! `wave_expanded_revolved_profile_design` — tests for the meridian-to-NURBS/revolve design compiler.

use narwhal_automation::modeling::{Action, Batch};

// === Helper: build a Vec<([f64;2], f64)> from parallel arrays ===
fn make_controls(radii_heights: &[[f64; 2]], weight: f64) -> Vec<([f64; 2], f64)> {
    radii_heights.iter().map(|&h| (h, weight)).collect()
}

// === Helper: cubic controls [(2,0),(3,1),(1,3),(2,4)] ===
fn cubic_controls() -> Vec<([f64; 2], f64)> {
    make_controls(&[[2.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.0, 4.0]], 1.0)
}

// === Helper: quadratic controls [(2,0),(3,1),(1,3)] ===
fn quadratic_controls() -> Vec<([f64; 2], f64)> {
    make_controls(&[[2.0, 0.0], [3.0, 1.0], [1.0, 3.0]], 1.0)
}

#[test]
fn test_basic_meridian_compile_and_validate() {
    let controls = cubic_controls();
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let batch = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3, &controls, &knots,
        [0.0, 0.0, 0.0], [0.0, 0.0, 1.0],
        0.0, 360.0, false,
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
assert!(!refs.iter().any(|r| *r == "revolved_vessel"));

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
        3, &controls, &knots,
        [0.0, 0.0, 0.0], [0.0, 0.0, 1.0],
        0.0, 360.0, false,
    );
    assert_eq!(result, Err("negative_radius"), "Negative radius should be refused");
}

#[test]
fn test_zero_axis_refused() {
    let controls = cubic_controls();
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    // Axis start == end = zero-length axis
    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3, &controls, &knots,
        [0.0, 0.0, 0.0], [0.0, 0.0, 0.0],
        0.0, 360.0, false,
    );
    assert_eq!(result, Err("zero_axis"), "Zero axis should be refused");
}

#[test]
fn test_open_profile_solid_refused() {
    // start radius 2.0, end radius 2.5 -> different radii => open profile
    let controls = make_controls(&[[2.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.5, 4.0]], 1.0);
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3, &controls, &knots,
        [0.0, 0.0, 0.0], [0.0, 0.0, 1.0],
        0.0, 360.0, true,
    );
    assert_eq!(
        result,
        Err("open_profile_refuses_solid"),
        "Open profile solid should be refused by name"
    );
}

#[test]
fn test_solid_with_same_radii_allowed() {
    // Same start and end radius (2.0) should allow solid=true
    let controls = cubic_controls();
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let batch = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3, &controls, &knots,
        [0.0, 0.0, 0.0], [0.0, 0.0, 1.0],
        0.0, 360.0, true,
    )
    .unwrap();

    assert_eq!(batch.validate(0.001), Ok(()), "Solid with same radii should validate");
    // solid field should be true
    if let Action::Revolve { solid, .. } = &batch.steps[1].action {
        assert!(*solid, "solid should be true");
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
        3, &controls, &knots,
        [0.0, 0.0, 0.0], [0.0, 0.0, 1.0],
        0.0, 360.0, false,
    )
    .unwrap();

    // First control should have weight 2: homogeneous [2*2, 0, 0, 2] = [4, 0, 0, 2]
    if let Action::Nurbs { points, .. } = &batch.steps[0].action {
        assert_eq!(points[0], [4.0, 0.0, 0.0, 2.0],
            "Nonunit weight 2 should produce [2*x, 2*y, 2*z, 2] = [4, 0, 0, 2]");
    } else {
        panic!("First step is not Nurbs");
    }

    // Validation should still pass
    assert_eq!(batch.validate(0.001), Ok(()), "Batch with nonunit weight should validate");
}

#[test]
fn test_invalid_knot_vector_length() {
    let controls = cubic_controls();
    let knots = [0.0, 0.0, 0.0]; // too short: length 3, expected 6

    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3, &controls, &knots,
        [0.0, 0.0, 0.0], [0.0, 0.0, 1.0],
        0.0, 360.0, false,
    );
    assert_eq!(result, Err("invalid_knot_vector_length"), "Invalid knot length should be refused");
}

#[test]
fn test_unsupported_degree() {
    let controls = cubic_controls();
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        2, &controls, &knots,
        [0.0, 0.0, 0.0], [0.0, 0.0, 1.0],
        0.0, 360.0, false,
    );
    assert_eq!(result, Err("unsupported_degree"), "Unsupported degree should be refused");
}

#[test]
fn test_knots_not_non_decreasing() {
    let controls = cubic_controls();
    // Knots that decrease: [1.0, 0.0, ...]
    let knots = [1.0, 0.0, 0.0, 1.0, 1.0, 1.];

    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3, &controls, &knots,
        [0.0, 0.0, 0.0], [0.0, 0.0, 1.0],
        0.0, 360.0, false,
    );
    assert_eq!(result, Err("knots_not_non_decreasing"), "Non-decreasing knots should be refused");
}

#[test]
fn test_invalid_knot_domain_boundary() {
    let controls = cubic_controls();
    // knots[2] >= knots[3] violates the domain boundary
    let knots = [0.0, 0.0, 1.0, 1.0, 1.0, 1.]; // knots[2]=1 >= knots[3]=1

    let result = narwhal_automation::revolved_profile_design::compile_meridian_design(
        3, &controls, &knots,
        [0.0, 0.0, 0.0], [0.0, 0.0, 1.0],
        0.0, 360.0, false,
    );
    assert_eq!(result, Err("invalid_knot_domain_boundary"), "Invalid knot domain boundary should be refused");
}