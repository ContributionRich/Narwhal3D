//! Every nearest answer the kink fix changed is closer, never farther, measured against
//! the host SDK's own `PointAt`.
//!
//! `scripts/capture_nearest_fixtures.py` re-records the nearest fixtures and writes one row
//! here for each answer that differs from the previous fixture: the target, the old and new
//! answers (t, x, y, z, distance) and the SDK's `PointAt` at the old and the new parameter.
//! Every other row of those fixtures is byte-identical to before, and their own goldens
//! (`nearest25_golden`, `nurbs_golden`, `nearest_record_golden`) still hold them bit for bit.
use narwhal_pure_core::detmath::DetMath;

const TOL: f64 = 1e-9;

fn floats(s: &str) -> Vec<f64> {
    s.split(',')
        .map(|v| f64::from_bits(u64::from_str_radix(v, 16).unwrap()))
        .collect()
}

fn dist(a: &[f64], b: &[f64]) -> f64 {
    ((a[0] - b[0]).dpowi(2) + (a[1] - b[1]).dpowi(2) + (a[2] - b[2]).dpowi(2)).sqrt()
}

#[test]
fn each_changed_answer_is_on_the_sdk_curve_and_no_farther() {
    let text = include_str!("fixtures/nearest_answer_changes.tsv");
    let mut rows = 0;
    let mut strictly_closer = 0;
    for line in text.lines() {
        let f: Vec<_> = line.split('\t').collect();
        assert_eq!(f.len(), 7, "{line}");
        let (target, old, new) = (floats(f[2]), floats(f[3]), floats(f[4]));
        let (sdk_old, sdk_new) = (floats(f[5]), floats(f[6]));
        let scale = target
            .iter()
            .chain(&old)
            .chain(&new)
            .fold(1.0f64, |m, v| m.max(v.abs()));
        let tol = TOL * scale;
        // The new answer is a point of the SDK's curve at the new parameter ...
        assert!(
            dist(&sdk_new, &new[1..4]) <= tol,
            "{} {}: off the curve",
            f[0],
            f[1]
        );
        assert!(
            (dist(&sdk_new, &target) - new[4]).abs() <= tol,
            "{} {}",
            f[0],
            f[1]
        );
        // ... and no farther from the target than the SDK's point at the old parameter.
        let (d_old, d_new) = (dist(&sdk_old, &target), dist(&sdk_new, &target));
        assert!(
            d_new <= d_old + tol,
            "{} {}: farther, {d_new} > {d_old}",
            f[0],
            f[1]
        );
        if d_new < d_old - tol {
            strictly_closer += 1;
        }
        rows += 1;
    }
    assert_eq!(rows, ROWS, "changed answers");
    assert_eq!(strictly_closer, STRICTLY_CLOSER, "strictly closer answers");
}

/// Pinned so a re-capture that changes more answers is reviewed, not absorbed.
const ROWS: usize = 95;
const STRICTLY_CLOSER: usize = 80;
