//! Randomized robustness: no panics, no non-finite output and bounded
//! deviation across generated cases.  The CLI `fuzz` command runs the same
//! harness for thousands of cases.

use patch_core::fuzz::*;

#[test]
fn fuzz_200_cases_is_clean() {
    let (summary, outcomes) = run(0, 200);
    for o in &outcomes {
        assert!(!o.panicked, "panic for seed {}", o.seed);
        assert!(!o.nonfinite, "non-finite result for seed {}", o.seed);
        assert!(
            !o.exceeded_bound,
            "deviation bound exceeded for seed {} (family {:?}, dev {:.3e})",
            o.seed, o.family, o.max_deviation
        );
    }
    println!(
        "fuzz: {} cases, {} solved, {} typed failures, {} panics, {} non-finite, max {:.1} ms",
        summary.cases,
        summary.solved,
        summary.failed,
        summary.panics,
        summary.nonfinite,
        summary.max_solve_ms
    );
}
