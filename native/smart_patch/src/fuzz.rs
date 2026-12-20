//! Deterministic randomized robustness harness.
//!
//! Generates valid-ish and deliberately hostile patch specifications from a
//! seed, solves them under `catch_unwind`, and reports whether the solver
//! panicked, produced non-finite geometry, or exceeded a generous deviation
//! bound.  The same generator backs the `fuzz` integration tests, the CLI
//! `fuzz` command and the popup's stress-test action, so a seed always
//! reproduces the same case.

use crate::demo::{bezier, closed_loop};
use crate::math::*;
use crate::nurbs::*;
use crate::solver::solve;
use crate::spec::*;
use serde::{Deserialize, Serialize};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Small deterministic xorshift64* generator (no external dependency).
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).max(1))
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// Uniform in `[0, 1)`.
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }
    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }
    pub fn sign(&mut self) -> f64 {
        if self.chance(0.5) {
            1.0
        } else {
            -1.0
        }
    }
    pub fn direction(&mut self) -> Vec3 {
        loop {
            let v = Vec3::new(
                self.range(-1.0, 1.0),
                self.range(-1.0, 1.0),
                self.range(-1.0, 1.0),
            );
            if let Some(n) = v.normalized() {
                return n;
            }
        }
    }
}

/// Which construction a fuzz case exercises.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FuzzFamily {
    #[default]
    ThreeSided,
    FourSided,
    FiveSided,
    Sweep,
    Tube,
    NoisyLoop,
    Degenerate,
    Conflicting,
}

impl FuzzFamily {
    pub const ALL: [FuzzFamily; 8] = [
        FuzzFamily::ThreeSided,
        FuzzFamily::FourSided,
        FuzzFamily::FiveSided,
        FuzzFamily::Sweep,
        FuzzFamily::Tube,
        FuzzFamily::NoisyLoop,
        FuzzFamily::Degenerate,
        FuzzFamily::Conflicting,
    ];
    pub fn label(self) -> &'static str {
        match self {
            FuzzFamily::ThreeSided => "three-sided",
            FuzzFamily::FourSided => "four-sided",
            FuzzFamily::FiveSided => "five-sided",
            FuzzFamily::Sweep => "sweep",
            FuzzFamily::Tube => "tube",
            FuzzFamily::NoisyLoop => "noisy-loop",
            FuzzFamily::Degenerate => "degenerate",
            FuzzFamily::Conflicting => "conflicting",
        }
    }
}

/// One generated case: the seed reproduces it exactly.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FuzzCase {
    pub seed: u64,
    pub family: FuzzFamily,
    /// Characteristic model scale, used to normalise tolerances.
    pub scale: f64,
    pub spec: PatchSpec,
}

/// Outcome of solving one case.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CaseOutcome {
    pub seed: u64,
    pub family: FuzzFamily,
    /// Solve returned `Ok`.
    pub solved: bool,
    /// A panic escaped the solver (must always be false).
    pub panicked: bool,
    /// Result contained NaN / infinity (must always be false).
    pub nonfinite: bool,
    /// Typed error message, when the solve failed.
    pub error: Option<String>,
    /// Maximum boundary / interior deviation of the result.
    pub max_deviation: f64,
    pub rms_deviation: f64,
    pub spans_u: usize,
    pub spans_v: usize,
    pub solve_ms: f64,
    /// Deviation exceeded the generous fuzz bound for the case scale.
    pub exceeded_bound: bool,
    pub warnings: Vec<String>,
}

impl CaseOutcome {
    /// A case is clean when it neither panicked nor produced non-finite
    /// output and, if solved, stayed inside the deviation bound.
    pub fn clean(&self) -> bool {
        !self.panicked && !self.nonfinite && !self.exceeded_bound
    }
}

/// Aggregate counters for a fuzz run.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FuzzSummary {
    pub cases: usize,
    pub solved: usize,
    pub panics: usize,
    pub nonfinite: usize,
    pub exceeded_bound: usize,
    pub failed: usize,
    pub failure_rate: f64,
    pub max_solve_ms: f64,
    pub mean_solve_ms: f64,
}

impl FuzzSummary {
    pub fn add(&mut self, o: &CaseOutcome) {
        self.cases += 1;
        if o.solved {
            self.solved += 1;
        } else {
            self.failed += 1;
        }
        if o.panicked {
            self.panics += 1;
        }
        if o.nonfinite {
            self.nonfinite += 1;
        }
        if o.exceeded_bound {
            self.exceeded_bound += 1;
        }
        self.max_solve_ms = self.max_solve_ms.max(o.solve_ms);
    }
    pub fn finish(&mut self) {
        self.failure_rate = if self.cases > 0 {
            (self.cases - self.solved) as f64 / self.cases as f64
        } else {
            0.0
        };
    }
}

fn jagged_edge(rng: &mut Rng, a: Vec3, b: Vec3, scale: f64) -> NurbsCurve {
    let d = b - a;
    let bulge = Vec3::new(
        rng.range(-0.2, 0.2),
        rng.range(-0.2, 0.2),
        rng.range(-0.15, 0.15),
    ) * scale;
    let p1 = a + d * (1.0 / 3.0) + bulge;
    let p2 = a + d * (2.0 / 3.0) + bulge * rng.range(-0.4, 1.4);
    bezier(&[a, p1, p2, b])
}

fn noisy_edge(rng: &mut Rng, a: Vec3, b: Vec3, scale: f64) -> NurbsCurve {
    let n = 5 + rng.below(3);
    let pts: Vec<Vec3> = (0..n)
        .map(|i| {
            let t = i as f64 / (n - 1) as f64;
            let base = a.lerp(b, t);
            let jitter = Vec3::new(
                rng.range(-0.02, 0.02),
                rng.range(-0.02, 0.02),
                rng.range(-0.02, 0.02),
            ) * scale;
            base + jitter
        })
        .collect();
    bezier(&pts)
}

fn loop_spec(rng: &mut Rng, corners: &[Vec3], noisy: bool, scale: f64) -> PatchSpec {
    let n = corners.len();
    let mut edges = Vec::new();
    for k in 0..n {
        let a = corners[k];
        let b = corners[(k + 1) % n];
        let curve = if noisy {
            noisy_edge(rng, a, b, scale)
        } else {
            jagged_edge(rng, a, b, scale)
        };
        edges.push(BoundaryEdge::free(curve).with_name(format!("edge{k}")));
    }
    PatchSpec {
        edges,
        ..Default::default()
    }
}

fn corner_ring(rng: &mut Rng, sides: usize, scale: f64, radius: f64) -> Vec<Vec3> {
    (0..sides)
        .map(|k| {
            let a = std::f64::consts::TAU * k as f64 / sides as f64 + rng.range(-0.2, 0.2);
            let r = radius * rng.range(0.75, 1.25);
            Vec3::new(r * a.cos(), r * a.sin(), rng.range(-0.25, 0.25) * scale)
        })
        .collect()
}

/// Ruled neighbour surface whose `v = 0` boundary follows `curve` and which
/// extends along `extend` (optionally curved).
fn ruled_neighbour(rng: &mut Rng, curve: &NurbsCurve, scale: f64) -> NurbsSurface {
    let extend = Vec3::new(
        rng.range(-0.5, 0.5),
        rng.range(-0.5, 0.5),
        rng.range(0.2, 1.0),
    ) * scale;
    let bend = rng.range(-0.4, 0.4) * scale;
    let rows = 3;
    let mut control = Vec::with_capacity(curve.control.len());
    for c in &curve.control {
        let mut col = Vec::with_capacity(rows);
        for r in 0..rows {
            let t = r as f64 / (rows - 1) as f64;
            col.push(*c + extend * t + Vec3::new(0.0, 0.0, bend * t * t));
        }
        control.push(col);
    }
    // Quadratic in V so G2 data exists.
    let degree_v = 2usize;
    let knots_v = uniform_clamped_knots(degree_v, 1);
    let weights = vec![vec![1.0; rows]; curve.control.len()];
    NurbsSurface {
        degree_u: curve.degree,
        degree_v,
        knots_u: curve.knots.clone(),
        knots_v,
        control,
        weights,
    }
}

fn random_settings(rng: &mut Rng, auto: bool) -> Settings {
    let mut s = Settings::default();
    s.auto_fit = auto;
    s.degree_u = 2 + rng.below(3);
    s.degree_v = 2 + rng.below(3);
    s.spans_u = 1 + rng.below(3);
    s.spans_v = 1 + rng.below(3);
    s.max_spans_u = 8;
    s.max_spans_v = 8;
    s.max_refinements = 24;
    s.fairness = rng.unit();
    s.fit_tolerance = 10f64.powf(rng.range(-4.0, -2.0));
    s.gap_tolerance = 1e-2;
    s.regularization = if rng.chance(0.2) { 1e-6 } else { 1e-9 };
    s.boundary_samples = 16 + rng.below(17);
    s.guide_sample_count = 8 + rng.below(9);
    s
}

/// Build one reproducible fuzz case from `seed`.
pub fn make_case(seed: u64) -> FuzzCase {
    let mut rng = Rng::new(seed);
    let family = FuzzFamily::ALL[(seed as usize) % FuzzFamily::ALL.len()];
    let scale = [1.0, 1.0, 1.0, 1e-3, 1e3][rng.below(5)];
    let auto = rng.chance(0.25);
    let mut spec;
    match family {
        FuzzFamily::ThreeSided => {
            let corners = corner_ring(&mut rng, 3, scale, 2.0 * scale);
            spec = loop_spec(&mut rng, &corners, false, scale);
            spec.settings = random_settings(&mut rng, auto);
        }
        FuzzFamily::FourSided => {
            let corners = corner_ring(&mut rng, 4, scale, 2.0 * scale);
            spec = loop_spec(&mut rng, &corners, false, scale);
            spec.settings = random_settings(&mut rng, auto);
            if rng.chance(0.6) {
                let nb = ruled_neighbour(&mut rng, &spec.edges[0].curve, scale);
                spec.neighbours.push(NeighbourSurface {
                    name: "neighbour".into(),
                    surface: nb,
                });
                let cont = match rng.below(3) {
                    0 => Continuity::G0,
                    1 => Continuity::G1,
                    _ => Continuity::G2,
                };
                spec.edges[0] = BoundaryEdge::matched(spec.edges[0].curve.clone(), 0, cont);
            }
        }
        FuzzFamily::FiveSided => {
            let mut corners = corner_ring(&mut rng, 5, scale, 2.0 * scale);
            // Make the pentagon G1-ish by using Catmull-Rom style tangents.
            let mut edges = Vec::new();
            for k in 0..5 {
                let prev = corners[(k + 4) % 5];
                let cur = corners[k];
                let next = corners[(k + 1) % 5];
                let next2 = corners[(k + 2) % 5];
                let t0 = (next - prev) * 0.5;
                let t1 = (next2 - cur) * 0.5;
                let c1 = cur + t0 * (1.0 / 3.0);
                let c2 = next - t1 * (1.0 / 3.0);
                edges.push(
                    BoundaryEdge::free(bezier(&[cur, c1, c2, next])).with_name(format!("edge{k}")),
                );
            }
            corners.clear();
            spec = PatchSpec {
                edges,
                ..Default::default()
            };
            spec.settings = random_settings(&mut rng, auto);
        }
        FuzzFamily::Sweep => {
            let a0 = Vec3::new(0.0, 0.0, 0.0);
            let a1 = Vec3::new(2.0 * scale, 0.0, 0.0);
            let b0 = Vec3::new(0.0, 1.5 * scale, 1.0 * scale);
            let b1 = Vec3::new(2.0 * scale, 1.5 * scale, 0.7 * scale);
            spec = PatchSpec {
                edges: vec![
                    BoundaryEdge::free(jagged_edge(&mut rng, a0, a1, scale)).with_name("rail_a"),
                    BoundaryEdge::free(jagged_edge(&mut rng, b0, b1, scale)).with_name("rail_b"),
                ],
                ..Default::default()
            };
            spec.settings = random_settings(&mut rng, auto);
        }
        FuzzFamily::Tube => {
            spec = PatchSpec {
                edges: vec![
                    BoundaryEdge::free(closed_loop(Vec3::new(0.0, 0.0, 0.0), scale, scale, 8))
                        .with_name("rail0"),
                    BoundaryEdge::free(closed_loop(
                        Vec3::new(0.0, 0.0, 1.2 * scale),
                        0.65 * scale,
                        0.65 * scale,
                        8,
                    ))
                    .with_name("rail1"),
                ],
                ..Default::default()
            };
            spec.settings = random_settings(&mut rng, auto);
            spec.settings.periodic_u = true;
            spec.settings.degree_u = 3;
            spec.settings.degree_v = 2 + rng.below(2);
        }
        FuzzFamily::NoisyLoop => {
            let corners = corner_ring(&mut rng, 4, scale, 2.0 * scale);
            spec = loop_spec(&mut rng, &corners, true, scale);
            spec.settings = random_settings(&mut rng, auto);
            if rng.chance(0.5) {
                let c = corner_ring(&mut rng, 1, scale, 0.5 * scale)[0];
                spec.interior_points.push(InteriorPoint::hard(c));
            }
        }
        FuzzFamily::Degenerate => {
            let mut corners = corner_ring(&mut rng, 4, scale, 2.0 * scale);
            // Collapse one corner onto another to exercise the 3-sided path.
            corners[3] = corners[2];
            spec = loop_spec(&mut rng, &corners, false, scale);
            spec.settings = random_settings(&mut rng, auto);
        }
        FuzzFamily::Conflicting => {
            let corners = corner_ring(&mut rng, 4, scale, 2.0 * scale);
            spec = loop_spec(&mut rng, &corners, false, scale);
            spec.settings = random_settings(&mut rng, false);
            spec.settings.spans_u = 2;
            spec.settings.spans_v = 2;
            // Two hard points at the same location are redundant, two far
            // apart ones over-constrain the patch.
            let p = spec.edges[0].curve.eval(0.5);
            spec.interior_points.push(InteriorPoint::hard(p));
            spec.interior_points.push(InteriorPoint::hard(p));
            let q = p + Vec3::new(1e3 * scale, 0.0, 0.0);
            spec.interior_points.push(InteriorPoint::hard(q));
        }
    }
    if rng.chance(0.35) {
        let n = 1 + rng.below(3);
        for _ in 0..n {
            let p = Vec3::new(
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
                rng.range(-0.2, 0.2),
            ) * scale;
            if rng.chance(0.5) {
                spec.interior_points.push(InteriorPoint::hard(p));
            } else {
                spec.interior_points
                    .push(InteriorPoint::soft(p, rng.range(0.1, 4.0)));
            }
        }
    }
    if rng.chance(0.25) {
        let a = Vec3::new(
            rng.range(-0.8, 0.8),
            rng.range(-0.8, 0.8),
            rng.range(-0.2, 0.2),
        ) * scale;
        let b = a + Vec3::new(
            rng.range(-0.6, 0.6),
            rng.range(-0.6, 0.6),
            rng.range(-0.1, 0.1),
        ) * scale;
        let c = jagged_edge(&mut rng, a, b, scale);
        let soft = rng.chance(0.7);
        let w = rng.range(0.1, 3.0);
        let mut g = if soft {
            InteriorCurve::soft(c, w)
        } else {
            InteriorCurve::hard(c)
        };
        g.mode = match rng.below(3) {
            0 => GuideMode::Position,
            1 => GuideMode::Tangent,
            _ => GuideMode::Curvature,
        };
        spec.interior_curves.push(g);
    }
    if rng.chance(0.2) {
        spec.settings.reference = Some(ReferenceCloud {
            points: (0..4)
                .map(|_| {
                    Vec3::new(
                        rng.range(-0.8, 0.8),
                        rng.range(-0.8, 0.8),
                        rng.range(-0.2, 0.2),
                    ) * scale
                })
                .collect(),
            weight: rng.range(0.1, 2.0),
        });
    }
    // Tolerances in the UI are absolute model units; keep generated cases
    // scale-consistent so tiny/huge models exercise the same relative regime.
    spec.settings.fit_tolerance *= scale;
    spec.settings.gap_tolerance *= scale;
    FuzzCase {
        seed,
        family,
        scale,
        spec,
    }
}

fn result_is_finite(r: &PatchResult) -> bool {
    r.surface.control.iter().flatten().all(|p| p.is_finite())
        && r.surface.knots_u.iter().all(|k| k.is_finite())
        && r.surface.knots_v.iter().all(|k| k.is_finite())
        && r.metrics.max_deviation.is_finite()
        && r.metrics.rms_deviation.is_finite()
        && r.metrics.hard_residual.is_finite()
        && r.metrics.condition_estimate.is_finite()
}

/// Deviation bound for one case.
///
/// Explicit low-span patches approximate curved boundaries coarsely by
/// design, so the robustness bound is deliberately generous (it catches
/// explosions, not approximation quality).  Auto-fit cases claim to meet the
/// tolerance, so they are held to a much tighter bound.
pub fn deviation_bound(case: &FuzzCase) -> f64 {
    if case.spec.settings.auto_fit {
        (10.0 * case.spec.settings.fit_tolerance).max(0.01 * case.scale)
    } else {
        2.0 * case.scale
    }
}

/// Solve one case and classify the outcome.  Panics are caught, never
/// propagated to the caller.
pub fn run_case(seed: u64) -> CaseOutcome {
    let case = make_case(seed);
    let mut out = CaseOutcome {
        seed,
        family: case.family,
        ..Default::default()
    };
    let t0 = std::time::Instant::now();
    let solved = catch_unwind(AssertUnwindSafe(|| solve(&case.spec)));
    out.solve_ms = t0.elapsed().as_secs_f64() * 1000.0;
    match solved {
        Ok(Ok(r)) => {
            out.solved = true;
            out.max_deviation = r.metrics.max_deviation;
            out.rms_deviation = r.metrics.rms_deviation;
            out.spans_u = r.metrics.spans_u;
            out.spans_v = r.metrics.spans_v;
            out.nonfinite = !result_is_finite(&r);
            let capped = r
                .warnings
                .iter()
                .any(|w| matches!(w, Warning::SpanCapReached { .. }));
            // A span-cap warning means the solver reported it could not reach
            // the tolerance; hold it to the generous robustness bound only.
            let bound = if capped {
                deviation_bound(&case).max(2.0 * case.scale)
            } else {
                deviation_bound(&case)
            };
            out.warnings = r.warnings.iter().map(|w| format!("{w:?}")).collect();
            out.exceeded_bound = out.max_deviation > bound;
        }
        Ok(Err(e)) => {
            out.error = Some(e.to_string());
        }
        Err(_) => {
            out.panicked = true;
        }
    }
    out
}

/// Run `cases` consecutive seeds starting at `seed_start`.
pub fn run(seed_start: u64, cases: usize) -> (FuzzSummary, Vec<CaseOutcome>) {
    let mut summary = FuzzSummary::default();
    let mut total_ms = 0.0;
    let mut outcomes = Vec::with_capacity(cases);
    for k in 0..cases {
        let o = run_case(seed_start + k as u64);
        summary.add(&o);
        total_ms += o.solve_ms;
        outcomes.push(o);
    }
    summary.mean_solve_ms = if cases > 0 {
        total_ms / cases as f64
    } else {
        0.0
    };
    summary.finish();
    (summary, outcomes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        for _ in 0..10 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn case_generation_is_reproducible() {
        let a = make_case(42);
        let b = make_case(42);
        assert_eq!(a.family, b.family);
        assert_eq!(a.scale, b.scale);
        assert_eq!(
            serde_json::to_string(&a.spec).unwrap(),
            serde_json::to_string(&b.spec).unwrap()
        );
    }

    #[test]
    fn one_case_per_family_never_panics() {
        for family in FuzzFamily::ALL {
            // Find a seed that selects the family and run it.
            let mut seed = 0;
            loop {
                if make_case(seed).family == family {
                    break;
                }
                seed += 1;
            }
            let o = run_case(seed);
            assert!(!o.panicked, "family {family:?} panicked");
            assert!(!o.nonfinite, "family {family:?} produced non-finite output");
        }
    }
}
