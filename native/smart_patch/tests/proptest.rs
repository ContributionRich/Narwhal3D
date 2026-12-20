//! Property-style invariants: deterministic generated boundary loops and
//! knot-insertion shape preservation (no external test framework).

use patch_core::demo::bezier;
use patch_core::math::Vec3;
use patch_core::nurbs::*;
use patch_core::solver::solve;
use patch_core::spec::*;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).max(1))
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
    fn v3(&mut self, z: f64) -> Vec3 {
        Vec3::new(
            self.range(-2.0, 2.0),
            self.range(-2.0, 2.0),
            self.range(-z, z),
        )
    }
}

/// Random four-sided loops never panic and produce finite output when they
/// solve.
#[test]
fn random_four_sided_solve_is_finite() {
    let mut rng = Rng::new(0x5eed);
    for case in 0..24 {
        let corners = [rng.v3(0.6), rng.v3(0.6), rng.v3(0.6), rng.v3(0.6)];
        let bulges = [rng.v3(0.6), rng.v3(0.6), rng.v3(0.6), rng.v3(0.6)];
        let edges: Vec<BoundaryEdge> = (0..4)
            .map(|k| {
                let a = corners[k];
                let b = corners[(k + 1) % 4];
                let d = b - a;
                let bg = bulges[k];
                BoundaryEdge::free(bezier(&[
                    a,
                    a + d * (1.0 / 3.0) + bg,
                    a + d * (2.0 / 3.0) + bg,
                    b,
                ]))
            })
            .collect();
        let mut spec = PatchSpec {
            edges,
            ..Default::default()
        };
        spec.settings.spans_u = 1 + (case % 3);
        spec.settings.spans_v = 1 + ((case / 3) % 3);
        spec.settings.degree_u = 2 + (case % 3);
        spec.settings.degree_v = 2 + ((case / 2) % 3);
        spec.settings.fairness = rng.unit();
        spec.settings.gap_tolerance = 1e-2;
        match solve(&spec) {
            Ok(r) => {
                assert!(r.metrics.max_deviation.is_finite(), "case {case}");
                assert!(r.metrics.condition_estimate.is_finite(), "case {case}");
                assert!(r.surface.control.iter().flatten().all(|p| p.is_finite()));
            }
            Err(_e) => {
                // Typed refusal is acceptable; a panic would have failed the
                // test already.
            }
        }
    }
}

/// Inserting a knot into a curve preserves its shape.
#[test]
fn curve_knot_insertion_preserves_shape() {
    let mut rng = Rng::new(0xc0ffee);
    for _ in 0..8 {
        let n = 4 + (rng.unit() * 3.0) as usize;
        let pts: Vec<Vec3> = (0..n).map(|_| rng.v3(0.6)).collect();
        let c = bezier(&pts);
        let target = rng.range(0.05, 0.95);
        let t = c.t_min() + (c.t_max() - c.t_min()) * target;
        let refined = insert_knot_curve(&c, t, 1).expect("insertion");
        for k in 0..=20 {
            let s = c.t_min() + (c.t_max() - c.t_min()) * k as f64 / 20.0;
            assert!(c.eval(s).distance(refined.eval(s)) < 1e-9);
        }
    }
}

/// Surface knot insertion in either direction preserves the surface.
#[test]
fn surface_knot_insertion_preserves_shape() {
    let mut rng = Rng::new(0x5a17e);
    for case in 0..6 {
        let nu: usize = 3 + (case % 2);
        let nv: usize = 3 + ((case / 2) % 2);
        let rows: Vec<Vec<Vec3>> = (0..nu)
            .map(|_| (0..nv).map(|_| rng.v3(0.4)).collect())
            .collect();
        let s = NurbsSurface::new(
            2,
            2,
            uniform_clamped_knots(2, nu.saturating_sub(2).max(1)),
            uniform_clamped_knots(2, nv.saturating_sub(2).max(1)),
            rows,
        );
        let target = rng.range(0.1, 0.9);
        let along_u = case % 2 == 0;
        let t = target.clamp(0.05, 0.95);
        let r = insert_knot_surface(&s, t, 1, along_u).expect("insertion");
        for a in 0..=8 {
            for b in 0..=8 {
                let u = a as f64 / 8.0;
                let v = b as f64 / 8.0;
                assert!(s.eval(u, v).distance(r.eval(u, v)) < 1e-9);
            }
        }
    }
}
