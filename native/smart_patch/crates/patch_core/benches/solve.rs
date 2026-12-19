//! Criterion benchmarks: solve time versus span count, constraint count and
//! auto refinement.

use criterion::{black_box, criterion_group, criterion_main, BenchmarkId, Criterion};
use patch_core::demo::*;
use patch_core::math::Vec3;
use patch_core::solver::solve;
use patch_core::spec::InteriorPoint;

fn bench_spans(c: &mut Criterion) {
    let mut g = c.benchmark_group("solve_spans");
    for spans in [1usize, 2, 4, 6, 8] {
        let mut spec = four_sided();
        spec.settings.spans_u = spans;
        spec.settings.spans_v = spans;
        g.bench_with_input(BenchmarkId::from_parameter(spans), &spec, |b, spec| {
            b.iter(|| black_box(solve(spec)))
        });
    }
    g.finish();
}

fn bench_constraints(c: &mut Criterion) {
    let mut g = c.benchmark_group("solve_constraints");
    for n in [0usize, 4, 12, 24] {
        let mut spec = four_sided();
        spec.settings.spans_u = 4;
        spec.settings.spans_v = 4;
        for k in 0..n {
            let t = (k + 1) as f64 / (n + 1) as f64;
            spec.interior_points.push(InteriorPoint::hard(Vec3::new(
                0.3 + 1.4 * t,
                0.4 + 1.2 * (k as f64 * 0.7).sin().abs(),
                0.4,
            )));
        }
        g.bench_with_input(BenchmarkId::from_parameter(n), &spec, |b, spec| {
            b.iter(|| black_box(solve(spec)))
        });
    }
    g.finish();
}

fn bench_auto(c: &mut Criterion) {
    let mut g = c.benchmark_group("solve_auto");
    for (name, spec) in [
        ("four", four_sided()),
        ("tube", closed_tube()),
        ("five", five_sided()),
    ] {
        let mut auto = spec;
        auto.settings.auto_fit = true;
        g.bench_function(name, |b| b.iter(|| black_box(solve(&auto))));
    }
    g.finish();
}

fn bench_ffi_like_json(c: &mut Criterion) {
    let spec = four_sided_with_neighbour(patch_core::spec::Continuity::G1, 0.2);
    let json = serde_json::to_string(&spec).unwrap();
    c.bench_function("solve_json_g1", |b| {
        b.iter(|| black_box(patch_core::solver::solve_json(&json).unwrap()))
    });
}

criterion_group!(
    benches,
    bench_spans,
    bench_constraints,
    bench_auto,
    bench_ffi_like_json
);
criterion_main!(benches);
