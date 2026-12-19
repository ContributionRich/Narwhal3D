//! Property-based tests: generated boundary loops and knot-insertion
//! invariants.

use patch_core::demo::bezier;
use patch_core::math::Vec3;
use patch_core::nurbs::*;
use patch_core::solver::solve;
use patch_core::spec::*;
use proptest::prelude::*;

fn v3() -> impl Strategy<Value = Vec3> {
    (-2.0f64..2.0, -2.0f64..2.0, -0.6f64..0.6).prop_map(|(x, y, z)| Vec3::new(x, y, z))
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, .. ProptestConfig::default() })]

    /// Random four-sided loops never panic and produce finite output when
    /// they solve.
    #[test]
    fn random_four_sided_solve_is_finite(
        corners in prop::array::uniform4(v3()),
        bulges in prop::array::uniform4(v3()),
        spans in 1usize..4,
        degree in 2usize..5,
        fairness in 0.0f64..1.0,
    ) {
        let edges: Vec<BoundaryEdge> = (0..4).map(|k| {
            let a = corners[k];
            let b = corners[(k + 1) % 4];
            let d = b - a;
            let bg = bulges[k];
            BoundaryEdge::free(bezier(&[a, a + d * (1.0/3.0) + bg, a + d * (2.0/3.0) + bg, b]))
        }).collect();
        let mut spec = PatchSpec { edges, ..Default::default() };
        spec.settings.spans_u = spans;
        spec.settings.spans_v = spans;
        spec.settings.degree_u = degree;
        spec.settings.degree_v = degree;
        spec.settings.fairness = fairness;
        spec.settings.gap_tolerance = 1e-2;
        match solve(&spec) {
            Ok(r) => {
                prop_assert!(r.metrics.max_deviation.is_finite());
                prop_assert!(r.metrics.condition_estimate.is_finite());
                prop_assert!(r.surface.control.iter().flatten().all(|p| p.is_finite()));
            }
            Err(_e) => {
                // Typed refusal is acceptable; a panic would have failed the
                // test already.
            }
        }
    }

    /// Inserting a knot into a curve preserves its shape.
    #[test]
    fn curve_knot_insertion_preserves_shape(
        pts in prop::collection::vec(v3(), 4..7),
        target in 0.05f64..0.95,
    ) {
        let c = bezier(&pts);
        let t = c.t_min() + (c.t_max() - c.t_min()) * target;
        let refined = insert_knot_curve(&c, t, 1).expect("insertion");
        for k in 0..=20 {
            let s = c.t_min() + (c.t_max() - c.t_min()) * k as f64 / 20.0;
            prop_assert!(c.eval(s).distance(refined.eval(s)) < 1e-9);
        }
    }

    /// Surface knot insertion in either direction preserves the surface.
    #[test]
    fn surface_knot_insertion_preserves_shape(
        rows in prop::collection::vec(prop::collection::vec(v3(), 3..4), 3..4),
        target in 0.1f64..0.9,
        along_u in prop::bool::ANY,
    ) {
        let nu = rows.len();
        let nv = rows[0].len();
        let s = NurbsSurface::new(
            2, 2,
            uniform_clamped_knots(2, nu.saturating_sub(2).max(1)),
            uniform_clamped_knots(2, nv.saturating_sub(2).max(1)),
            rows,
        );
        let t = target.clamp(0.05, 0.95);
        let r = insert_knot_surface(&s, t, 1, along_u).expect("insertion");
        for a in 0..=8 {
            for b in 0..=8 {
                let u = a as f64 / 8.0;
                let v = b as f64 / 8.0;
                prop_assert!(s.eval(u, v).distance(r.eval(u, v)) < 1e-9);
            }
        }
    }
}
