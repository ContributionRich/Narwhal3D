//! The native command layer calls the SurfaceFillet policy directly.
//!
//! `pure_core::surface_fillet` is a plain Rust API, so `command_core` links it
//! without a C ABI or a host adapter.

use narwhal_pure_core::surface_fillet::{
    conic_section, fillet_surface, normalize_options, validate_chain, FilletOptions, PairInput,
    PairSample,
};

#[test]
fn command_core_calls_the_surface_fillet_policy_directly() {
    let options = normalize_options(FilletOptions::default()).expect("defaults are valid");
    assert_eq!(options.radius, 1.0);

    let ids = [10, 20];
    let pairs = [PairInput {
        i: 0,
        j: 1,
        kind: 1,
        ends: [[0.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        first_sample: 0,
        sample_count: 1,
    }];
    let samples = [PairSample {
        p_i: [0.0; 3],
        n_i: [0.0, 0.0, 1.0],
        p_j: [0.0; 3],
        n_j: [0.0, 1.0, 0.0],
    }];
    let (_, components, g1_components, summary) =
        validate_chain(1, 1, &ids, &pairs, &samples, 1.0, 0.0).expect("valid selection");
    assert_eq!(summary.code, 0);
    assert_eq!(summary.chain_length, 1);
    assert_eq!(components.len(), 2);
    assert_eq!(g1_components.len(), 2);
}

#[test]
fn command_core_gets_an_exact_fillet_patch() {
    let section = conic_section([0.0, 1.0, 0.0], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], None)
        .expect("a right-angle corner");
    let patch = fillet_surface(&section, [0.0; 3], [0.0, 0.0, 2.0]).expect("a straight edge");
    let middle = patch.point(0.5, 0.5).expect("inside the patch");
    // The exact quarter-circle midpoint, half way along the edge.
    let expected = 1.0 - std::f64::consts::FRAC_1_SQRT_2;
    assert!((middle[0] - expected).abs() < 1e-12);
    assert!((middle[1] - expected).abs() < 1e-12);
    assert!((middle[2] - 1.0).abs() < 1e-12);
}
