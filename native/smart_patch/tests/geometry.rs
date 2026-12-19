//! Geometry, continuity, robustness and scale integration tests.

use patch_core::demo::*;
use patch_core::math::Vec3;
use patch_core::solver::solve;
use patch_core::spec::*;

#[test]
fn rational_boundary_edges_are_refused_by_name() {
    // A rational circle/arc edge must never be silently refitted as a
    // polynomial G0 approximation.  The refusal carries the edge name.
    let mut spec = four_sided();
    spec.edges[0] = BoundaryEdge::free(circle(Vec3::new(0.0, 0.0, 0.0), 1.0, 1.0))
        .with_name("exact_bottom_circle");
    match solve(&spec) {
        Err(PatchError::RationalBoundaryEdge { edge, name }) => {
            assert_eq!(edge, 0);
            assert_eq!(name, "exact_bottom_circle");
            let message = PatchError::RationalBoundaryEdge { edge, name }.to_string();
            assert!(message.contains("exact_bottom_circle"), "{message}");
            assert!(message.contains("rational"), "{message}");
        }
        other => panic!("expected rational boundary refusal, got {other:?}"),
    }
    // Closed polynomial tube rails remain solvable.
    let mut rational_tube = closed_tube();
    rational_tube.edges[1].curve = circle(Vec3::new(0.0, 0.0, 1.2), 0.65, 1.0);
    match solve(&rational_tube) {
        Err(PatchError::RationalBoundaryEdge { edge, name }) => {
            assert_eq!(edge, 1);
            assert_eq!(name, "top_rail");
        }
        other => panic!("expected named rational refusal, got {other:?}"),
    }
    // An unnamed rational edge is named by its index.
    rational_tube.edges[1].name.clear();
    match solve(&rational_tube) {
        Err(PatchError::RationalBoundaryEdge { edge, name }) => {
            assert_eq!(edge, 1);
            assert_eq!(name, "edge 1");
        }
        other => panic!("expected indexed rational refusal, got {other:?}"),
    }
}

fn ok(spec: &PatchSpec) -> PatchResult {
    solve(spec).unwrap_or_else(|e| panic!("solve failed: {e:?}"))
}

fn scaled(spec: &mut PatchSpec, k: f64) {
    for e in &mut spec.edges {
        for p in &mut e.curve.control {
            *p = *p * k;
        }
    }
    for nb in &mut spec.neighbours {
        for row in &mut nb.surface.control {
            for p in row {
                *p = *p * k;
            }
        }
    }
    for p in &mut spec.interior_points {
        p.point = p.point * k;
    }
    spec.settings.gap_tolerance *= k;
    spec.settings.fit_tolerance *= k;
}

#[test]
fn four_sided_boundary_is_exact() {
    let r = ok(&four_sided());
    assert!(r.metrics.pass, "warnings: {:?}", r.warnings);
    assert!(r.metrics.max_deviation < 1e-10, "{:?}", r.metrics);
    assert!(r.internal.parameterization_ok);
    assert!(r.internal.c0_pass && r.internal.c1_pass);
}

#[test]
fn three_sided_collapsed_edge_solves() {
    let r = ok(&three_sided());
    assert!(r.metrics.pass, "warnings: {:?}", r.warnings);
    assert!(r.metrics.max_deviation < 1e-10);
    // The collapsed side is the fourth side of the square.
    assert!(r.edges.len() == 3);
}

#[test]
fn sweep_two_rails_solves() {
    let r = ok(&sweep_two_edges());
    assert!(r.metrics.pass, "warnings: {:?}", r.warnings);
    assert!(r.metrics.max_deviation < 1e-10);
}

#[test]
fn five_sided_is_bounded_and_parameterisation_is_regular() {
    // A five-edge loop mapped to four tensor-product sides groups two edges
    // on one side.  The side fit is a smooth approximation of that composite
    // curve; the error is bounded and refinement reduces it, but exactness is
    // a documented tensor-product limitation.
    let r = ok(&five_sided());
    assert!(r.internal.parameterization_ok, "note: {}", r.internal.note);
    assert!(r.metrics.max_deviation < 5e-2, "{:?}", r.metrics);
    let mut a = five_sided();
    a.settings.auto_fit = true;
    let ra = ok(&a);
    assert!(ra.internal.parameterization_ok);
    assert!(
        ra.metrics.max_deviation < r.metrics.max_deviation,
        "auto {} vs explicit {}",
        ra.metrics.max_deviation,
        r.metrics.max_deviation
    );
    assert!(ra.metrics.max_deviation < 5e-3, "{:?}", ra.metrics);
}

#[test]
fn tube_periodic_seam_is_smooth() {
    let mut spec = closed_tube();
    spec.settings.auto_fit = true;
    let r = ok(&spec);
    assert!(r.periodic_u);
    assert!(r.metrics.pass, "warnings: {:?}", r.warnings);
    assert!(
        r.internal.c0_pass && r.internal.c1_pass,
        "{}",
        r.internal.note
    );
    // Seam continuity: the surface evaluates equal across the seam.
    let (u0, u1) = (
        patch_core::boundary::surface_domain(&r.surface).0,
        patch_core::boundary::surface_domain(&r.surface).1,
    );
    for k in 1..8 {
        let v = k as f64 / 8.0;
        let a = r.surface.eval(u0, v);
        let b = r.surface.eval(u1, v);
        assert!(a.distance(b) < 1e-3, "seam gap {:.3e}", a.distance(b));
    }
}

#[test]
fn g1_continuity_against_neighbour() {
    let spec = four_sided_with_neighbour(Continuity::G1, 0.2);
    let r = ok(&spec);
    let e = &r.edges[0];
    assert!(e.pass_g0 && e.pass_g1, "edge report: {e:?}");
    assert!(e.g1_max_deg < 0.5, "G1 max {:.3} deg", e.g1_max_deg);
    assert!(r.metrics.pass, "warnings: {:?}", r.warnings);
}

#[test]
fn g2_continuity_against_neighbour() {
    let spec = four_sided_with_neighbour(Continuity::G2, 0.2);
    let r = ok(&spec);
    let e = &r.edges[0];
    assert!(e.pass_g0 && e.pass_g1 && e.pass_g2, "edge report: {e:?}");
    assert!(e.g2_max < 1e-2, "G2 max {:.3e}", e.g2_max);
}

#[test]
fn g0_continuity_against_neighbour() {
    let spec = four_sided_with_neighbour(Continuity::G0, 0.2);
    let r = ok(&spec);
    assert!(r.edges[0].pass_g0);
}

#[test]
fn hard_interior_points_are_met() {
    let r = ok(&with_interior_example(four_sided()));
    assert!(r.metrics.interior_max_error < 1e-6, "{:?}", r.metrics);
    // The soft guide is an energy trade-off, reported separately.
    assert!(r.metrics.interior_soft_max_error.is_finite());
}

#[test]
fn lock_conflicting_with_boundary_is_typed_error() {
    let mut spec = four_sided();
    spec.settings.locks = vec![CvLock {
        i: 0,
        j: 0,
        value: Vec3::new(50.0, 50.0, 50.0),
    }];
    match solve(&spec) {
        Err(PatchError::ConflictingConstraints { .. }) => {}
        other => panic!("expected typed conflict, got {other:?}"),
    }
}

#[test]
fn duplicate_hard_constraints_are_rank_reduced() {
    let mut spec = four_sided();
    spec.settings.spans_u = 2;
    spec.settings.spans_v = 2;
    let p = Vec3::new(0.9, 0.8, 0.4);
    spec.interior_points = vec![
        InteriorPoint::hard(p),
        InteriorPoint::hard(p),
        InteriorPoint::hard(p),
    ];
    let r = ok(&spec);
    assert!(r.metrics.hard_residual.is_finite());
}

#[test]
fn all_cvs_locked_warns_but_solves() {
    let mut spec = four_sided();
    spec.settings.spans_u = 1;
    spec.settings.spans_v = 1;
    let probe = ok(&spec);
    let mut locks = Vec::new();
    for i in 0..probe.surface.nu() {
        for j in 0..probe.surface.nv() {
            locks.push(CvLock {
                i,
                j,
                value: probe.surface.control[i][j],
            });
        }
    }
    spec.settings.locks = locks;
    let r = ok(&spec);
    assert!(r
        .warnings
        .iter()
        .any(|w| matches!(w, Warning::AllCvsFixed { .. })));
}

#[test]
fn scale_normalisation_tiny_and_huge() {
    for k in [1e-3, 1e3] {
        let mut spec = four_sided();
        scaled(&mut spec, k);
        let r = ok(&spec);
        assert!(
            r.metrics.max_deviation < 1e-10 * k,
            "scale {k}: {:?}",
            r.metrics
        );
        assert!(
            r.internal.parameterization_ok,
            "scale {k}: {}",
            r.internal.note
        );
    }
}

#[test]
fn invalid_inputs_are_typed_not_panics() {
    let empty = PatchSpec::default();
    assert!(matches!(solve(&empty), Err(PatchError::TooFewEdges(_))));
    let mut open = four_sided();
    open.edges.pop();
    open.edges[0].curve = curved_edge(
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(2.0, 0.0, 0.0),
        Vec3::new(0.0, 0.1, 0.1),
    );
    match solve(&open) {
        Err(PatchError::OpenLoop { .. }) | Err(PatchError::TooFewEdges(_)) => {}
        other => panic!("expected open-loop error, got {other:?}"),
    }
    let mut degenerate = four_sided();
    degenerate.edges[0].curve = bezier(&[
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(0.0, 0.0, 0.0),
    ]);
    assert!(matches!(
        solve(&degenerate),
        Err(PatchError::DegenerateEdge { .. })
    ));
}

#[test]
fn auto_and_explicit_agree_on_smooth_loops() {
    for mut spec in [four_sided(), three_sided(), sweep_two_edges()] {
        spec.settings.auto_fit = true;
        let r = ok(&spec);
        assert!(r.metrics.pass, "warnings: {:?}", r.warnings);
        assert!(r.metrics.spans_u >= 1 && r.metrics.spans_v >= 1);
    }
}

#[test]
fn json_roundtrip() {
    let spec = four_sided_with_neighbour(Continuity::G1, 0.2);
    let json = serde_json::to_string(&spec).unwrap();
    let back: PatchSpec = serde_json::from_str(&json).unwrap();
    let a = ok(&spec);
    let b = ok(&back);
    assert_eq!(a.metrics.cv_count, b.metrics.cv_count);
    let out = patch_core::solver::solve_json(&json).unwrap();
    let parsed: PatchResult = serde_json::from_str(&out).unwrap();
    assert!(parsed.metrics.max_deviation.is_finite());
}

#[test]
fn continuity_at_several_neighbour_curvatures() {
    for curvature in [-0.4, 0.0, 0.2, 0.6] {
        for cont in [Continuity::G0, Continuity::G1, Continuity::G2] {
            let spec = four_sided_with_neighbour(cont, curvature);
            let r = ok(&spec);
            let e = r
                .edges
                .iter()
                .find(|e| e.edge == 0)
                .expect("bottom edge report");
            assert!(e.pass_g0, "curvature {curvature} {cont:?}: {e:?}");
            if cont.order() >= 1 {
                assert!(
                    e.g1_max_deg < 0.5,
                    "curvature {curvature} {cont:?}: G1 {:.3}",
                    e.g1_max_deg
                );
            }
            if cont.order() >= 2 {
                assert!(
                    e.g2_max < 1e-2,
                    "curvature {curvature} {cont:?}: G2 {:.3e}",
                    e.g2_max
                );
            }
        }
    }
}

#[test]
fn stress_dense_interior_constraints() {
    let mut spec = four_sided();
    spec.settings.spans_u = 6;
    spec.settings.spans_v = 6;
    for i in 0..5 {
        for j in 0..5 {
            let u = 0.25 + 0.5 * i as f64 / 4.0;
            let v = 0.25 + 0.5 * j as f64 / 4.0;
            spec.interior_points.push(InteriorPoint::hard(Vec3::new(
                0.2 + 1.6 * u,
                0.2 + 1.6 * v,
                0.2 + 0.2 * (i + j) as f64 / 8.0,
            )));
        }
    }
    match solve(&spec) {
        Ok(r) => {
            assert!(r.metrics.max_deviation.is_finite());
            assert!(r.metrics.hard_residual.is_finite());
            assert!(r.surface.control.iter().flatten().all(|p| p.is_finite()));
        }
        Err(e) => {
            // Over-constrained is acceptable, but must be a typed refusal.
            assert!(matches!(
                e,
                PatchError::ConflictingConstraints { .. } | PatchError::SolverFailed(_)
            ));
        }
    }
}

#[test]
fn stress_noisy_boundary() {
    let mut spec = four_sided();
    // Replace each edge with a jittered degree-4 curve.
    for (k, e) in spec.edges.iter_mut().enumerate() {
        let a = e.curve.eval(e.curve.t_min());
        let b = e.curve.eval(e.curve.t_max());
        let pts: Vec<Vec3> = (0..5)
            .map(|i| {
                let t = i as f64 / 4.0;
                a.lerp(b, t)
                    + Vec3::new(
                        0.01 * ((i + k) as f64 * 1.7).sin(),
                        0.01 * ((i + 2 * k) as f64 * 1.3).cos(),
                        0.005 * (i as f64),
                    )
            })
            .collect();
        e.curve = bezier(&pts);
    }
    match solve(&spec) {
        Ok(r) => assert!(r.metrics.max_deviation.is_finite()),
        Err(_) => {}
    }
}

#[test]
fn stress_near_degenerate_corner() {
    let mut spec = four_sided();
    // Collapse the first edge to a tiny sliver.
    let a = spec.edges[0].curve.eval(0.0);
    let b = spec.edges[0].curve.eval(1.0);
    let mid = a.lerp(b, 0.5);
    spec.edges[0].curve = bezier(&[a, mid, mid, b]);
    spec.settings.gap_tolerance = 1e-2;
    match solve(&spec) {
        Ok(r) => assert!(r.metrics.max_deviation.is_finite()),
        Err(e) => assert!(matches!(
            e,
            PatchError::DegenerateEdge { .. }
                | PatchError::OpenLoop { .. }
                | PatchError::SolverFailed(_)
        )),
    }
}
