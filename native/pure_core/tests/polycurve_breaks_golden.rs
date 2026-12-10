//! `polycurve_breaks` against the values the Python `_segment_breaks` + `CallbackCurve`
//! merge produced (same operation order, so bit-equal), and the C ABI's input checks.
use narwhal_pure_core::polycurve_breaks::{
    callback_breaks, narwhal_pure_core_polycurve_callback_breaks_v1 as abi, Segment,
};

type Seg = (f64, f64, f64, f64, Option<Vec<f64>>);

fn python_reference(segs: &[Seg], t0: f64, t1: f64, n: usize) -> Vec<f64> {
    // A literal transcription of the retired Python, kept as the oracle.
    let mut out = Vec::new();
    for (a, b, s0, s1, ks) in segs {
        out.push(*a);
        if let Some(ks) = ks {
            if s1 > s0 && out.len() + ks.len() < 100000 {
                for k in ks {
                    out.push(a + (b - a) * (k - s0) / (s1 - s0));
                }
            }
        }
    }
    let mut out: Vec<f64> = out.into_iter().filter(|v: &f64| v.is_finite()).collect();
    if !out.is_empty() {
        let n = n.clamp(1, 20000);
        for i in 1..n {
            out.push(t0 + (t1 - t0) * i as f64 / n as f64);
        }
    }
    out
}

fn run(segs: &[Seg], t0: f64, t1: f64, n: usize) -> Vec<f64> {
    let s: Vec<Segment> = segs
        .iter()
        .map(|(a, b, s0, s1, k)| Segment {
            a: *a,
            b: *b,
            s0: *s0,
            s1: *s1,
            knots: k.as_deref(),
        })
        .collect();
    callback_breaks(&s, t0, t1, n)
}

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|x| x.to_bits()).collect()
}

#[test]
fn line_then_shifted_cubic_maps_knots_bit_exact() {
    // A line on [0,1] then a cubic on its own domain [10, 13.7] occupying [1, 2.3].
    let segs = vec![
        (0.0, 1.0, 0.0, 1.0, None),
        (
            1.0,
            2.3,
            10.0,
            13.7,
            Some(vec![10.0, 10.0, 10.0, 11.1, 12.9, 13.7, 13.7, 13.7]),
        ),
    ];
    let got = run(&segs, 0.0, 2.3, 3);
    assert_eq!(bits(&got), bits(&python_reference(&segs, 0.0, 2.3, 3)));
    // Interior knot 11.1 lands at 1 + 1.3 * 1.1 / 3.7.
    assert_eq!(
        got[5].to_bits(),
        (1.0f64 + (2.3f64 - 1.0) * (11.1f64 - 10.0) / (13.7f64 - 10.0)).to_bits()
    );
    assert_eq!(got.len(), 2 + 8 + 2);
    assert!((got[got.len() - 1] - 2.3 * 2.0 / 3.0).abs() < 1e-15);
}

#[test]
fn degenerate_and_nonfinite_segments() {
    let segs = vec![
        (0.0, 1.0, 5.0, 5.0, Some(vec![5.0, 5.0])), // s1 == s0: knots skipped
        (1.0, f64::NAN, 0.0, 1.0, Some(vec![0.0, 0.5])), // NaN joints dropped
        (2.0, 3.0, 0.0, 2.0, Some(vec![0.25, 1.75])),
    ];
    let got = run(&segs, 0.0, 3.0, 4);
    assert_eq!(bits(&got), bits(&python_reference(&segs, 0.0, 3.0, 4)));
    assert!(got.iter().all(|v| v.is_finite()));
    assert_eq!(&got[..5], &[0.0, 1.0, 2.0, 2.0 + 0.125, 2.0 + 0.875]);
}

#[test]
fn no_segments_gives_no_breaks_and_no_equal_spans() {
    assert!(run(&[], 0.0, 1.0, 8).is_empty());
    let all_nan = vec![(f64::NAN, 1.0, 0.0, 1.0, None)];
    assert!(run(&all_nan, 0.0, 1.0, 8).is_empty());
}

#[test]
fn knot_budget_is_the_hosts() {
    let big: Vec<f64> = (0..99_998).map(|i| i as f64).collect();
    let segs = vec![
        (0.0, 1.0, 0.0, 99_997.0, Some(big.clone())),
        (1.0, 2.0, 0.0, 1.0, Some(vec![0.0, 1.0])),
    ];
    let got = run(&segs, 0.0, 2.0, 1);
    // first: 1 + 99_998 < 100_000 accepted; second: 100_000 + 2 refused.
    assert_eq!(got.len(), 1 + 99_998 + 1);
    assert_eq!(bits(&got), bits(&python_reference(&segs, 0.0, 2.0, 1)));
}

#[test]
fn abi_round_trip_and_refusals() {
    let rows = [0.0, 1.0, 0.0, 1.0, -1.0, 1.0, 2.0, 0.0, 4.0, 3.0];
    let knots = [0.0, 2.0, 4.0];
    let mut out = [0.0f64; 16];
    let mut len = 0usize;
    let code = unsafe {
        abi(
            rows.as_ptr(),
            2,
            knots.as_ptr(),
            3,
            0.0,
            2.0,
            2,
            out.as_mut_ptr(),
            out.len(),
            &mut len,
        )
    };
    assert_eq!(code, 0);
    assert_eq!(&out[..len], &[0.0, 1.0, 1.0, 1.5, 2.0, 1.0]);
    // Knot count disagreeing with the buffer, or a fractional count, is refused.
    let code = unsafe {
        abi(
            rows.as_ptr(),
            2,
            knots.as_ptr(),
            2,
            0.0,
            2.0,
            2,
            out.as_mut_ptr(),
            out.len(),
            &mut len,
        )
    };
    assert_eq!(code, -2);
    let bad = [0.0, 1.0, 0.0, 1.0, 1.5];
    let code = unsafe {
        abi(
            bad.as_ptr(),
            1,
            knots.as_ptr(),
            3,
            0.0,
            1.0,
            1,
            out.as_mut_ptr(),
            out.len(),
            &mut len,
        )
    };
    assert_eq!(code, -2);
    // Output too small.
    let code = unsafe {
        abi(
            rows.as_ptr(),
            2,
            knots.as_ptr(),
            3,
            0.0,
            2.0,
            2,
            out.as_mut_ptr(),
            3,
            &mut len,
        )
    };
    assert_eq!(code, -2);
}
