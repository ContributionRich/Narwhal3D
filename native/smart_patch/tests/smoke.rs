use patch_core::demo::*;
use patch_core::solver::solve;
use patch_core::spec::*;

fn summarize(name: &str, r: &Result<PatchResult, PatchError>) {
    match r {
        Ok(res) => {
            let m = &res.metrics;
            println!(
                "{name}: ok pass={} max_dev={:.3e} rms={:.3e} spans={}x{} cv={} hard={:.2e} cond={:.2e} ms={:.1} interior={:.2e} internal={:?} edges={}",
                m.pass, m.max_deviation, m.rms_deviation, m.spans_u, m.spans_v, m.cv_count,
                m.hard_residual, m.condition_estimate, m.solve_ms, m.interior_max_error,
                (res.internal.c0_max, res.internal.c1_max, res.internal.c2_max, res.internal.fold_count, res.internal.min_jacobian, res.internal.max_jacobian, res.internal.parameterization_ok),
                res.edges.iter().map(|e| format!("g0={:.1e} g1={:.2} g2={:.2e} pass={}", e.g0_max, e.g1_max_deg, e.g2_max, e.pass_g0 && e.pass_g1 && e.pass_g2)).collect::<Vec<_>>().join(" | ")
            );
            for e in &res.edges {
                if !e.note.is_empty() {
                    println!("  edge {} note: {}", e.edge, e.note);
                }
            }
            let (u0, u1, v0, v1) = patch_core::boundary::surface_domain(&res.surface);
            let mut bad = 0;
            let mut min_j = f64::INFINITY;
            let mut max_j = 0.0_f64;
            for i in 0..=20 {
                for j in 0..=20 {
                    let u = u0 + (u1 - u0) * i as f64 / 20.0;
                    let v = v0 + (v1 - v0) * j as f64 / 20.0;
                    let d = res.surface.derivs(u, v);
                    let jn = d.su.cross(d.sv).norm();
                    if !jn.is_finite() && bad < 5 {
                        println!(
                            "  nonfinite at grid ({i},{j}) u={u} v={v} d.su={:?} d.sv={:?}",
                            d.su, d.sv
                        );
                        bad += 1;
                    }
                    if jn.is_finite() {
                        min_j = min_j.min(jn);
                        max_j = max_j.max(jn);
                    }
                    if jn < 1e-6 {
                        println!(
                            "  tiny jac at ({i},{j}) u={u:.3} v={v:.3} jn={jn:.3e} su={:?} sv={:?}",
                            d.su, d.sv
                        );
                    }
                }
            }
            println!("  own grid: bad={bad} min_j={min_j:.3e} max_j={max_j:.3e}");
            for w in &res.warnings {
                println!("  warning: {w:?}");
            }
        }
        Err(e) => println!("{name}: ERR {e:?}"),
    }
}

#[test]
fn smoke_demos() {
    for (name, spec) in [
        ("four", four_sided()),
        ("three", three_sided()),
        ("five", five_sided()),
        ("sweep", sweep_two_edges()),
        ("tube", closed_tube()),
        ("four_int", with_interior_example(four_sided())),
        ("four_g1", four_sided_with_neighbour(Continuity::G1, 0.2)),
        ("four_g2", four_sided_with_neighbour(Continuity::G2, 0.2)),
    ] {
        summarize(name, &solve(&spec));
    }
}
