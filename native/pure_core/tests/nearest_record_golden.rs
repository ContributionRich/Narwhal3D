//! `narwhal_pure_core_nearest_on_curve_record` against the host SDK, within 1e-9.
//!
//! The fixture holds, for lines, arcs, circles, rational and plain NURBS curves,
//! polylines and polycurves (nested, closed, with arc, rational and polyline segments,
//! on shifted domains): each curve's `Encode()` record, `SpanCount` and `IsClosed`; the
//! SDK's own `DerivativeAt(t, 2)` at 25 parameters; and, for 11 targets each, the
//! callback search's answer on the SDK's own `PointAt` / `DerivativeAt` (the route the
//! record search replaces). See `nearest_record_provenance.json`.
use narwhal_pure_core::nearest_record::{
    derivatives_at, narwhal_pure_core_nearest_on_curve_record as search,
};

const TOL: f64 = 1e-9;

fn floats(s: &str) -> Vec<f64> {
    s.split(',')
        .map(|v| f64::from_le_bytes(u64::from_str_radix(v, 16).unwrap().to_be_bytes()))
        .collect()
}

fn bytes(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

struct Curve {
    name: String,
    record: Vec<u8>,
    span_count: usize,
    closed: u8,
    evals: Vec<Vec<f64>>,
    targets: Vec<(Vec<f64>, Vec<f64>, u8)>,
}

fn corpus() -> Vec<Curve> {
    let mut out: Vec<Curve> = vec![];
    for line in include_str!("fixtures/nearest_record_host_linux.tsv").lines() {
        let f: Vec<_> = line.split('\t').collect();
        match f[0] {
            "curve" => out.push(Curve {
                name: f[1].to_owned(),
                record: bytes(f[2]),
                span_count: f[3].parse().unwrap(),
                closed: f[4].parse().unwrap(),
                evals: vec![],
                targets: vec![],
            }),
            "eval" => out.last_mut().unwrap().evals.push(floats(f[1])),
            "target" => out.last_mut().unwrap().targets.push((
                floats(f[1]),
                floats(f[2]),
                f[3].parse().unwrap(),
            )),
            other => panic!("unknown row {other}"),
        }
    }
    out
}

fn run(c: &Curve, targets: &[f64]) -> (i32, Vec<f64>, Vec<u8>) {
    let n = targets.len() / 3;
    let (mut out, mut ends) = (vec![0.0; 5 * n], vec![0u8; n]);
    let code = unsafe {
        search(
            c.record.as_ptr(),
            c.record.len(),
            c.span_count,
            c.closed,
            targets.as_ptr(),
            n,
            out.as_mut_ptr(),
            ends.as_mut_ptr(),
        )
    };
    (code, out, ends)
}

fn close(a: f64, b: f64, scale: f64) -> bool {
    (a - b).abs() <= TOL * scale.max(1.0)
}

#[test]
fn every_curve_type_is_covered() {
    let names: Vec<_> = corpus().into_iter().map(|c| c.name).collect();
    for kind in [
        "line",
        "arc",
        "circle",
        "rational nurbs",
        "polyline",
        "polycurve",
    ] {
        assert!(
            names.iter().any(|n| n.starts_with(kind)),
            "corpus lacks {kind}"
        );
    }
    assert!(names.len() >= 20);
}

#[test]
fn searches_match_the_sdk_callback_search_within_1e_9() {
    let mut checked = 0;
    for c in corpus() {
        let flat: Vec<f64> = c.targets.iter().flat_map(|t| t.0.clone()).collect();
        let (code, out, ends) = run(&c, &flat);
        assert_eq!(code, 0, "{}: record refused", c.name);
        for (i, (target, want, end)) in c.targets.iter().enumerate() {
            let got = &out[5 * i..5 * i + 5];
            let scale = target
                .iter()
                .chain(want)
                .fold(0.0f64, |m, v| m.max(v.abs()));
            for k in 0..5 {
                assert!(
                    close(got[k], want[k], scale),
                    "{} target {i} value {k}: rust {} sdk {}",
                    c.name,
                    got[k],
                    want[k]
                );
            }
            assert_eq!(ends[i], *end, "{} target {i} end flag", c.name);
            checked += 1;
        }
    }
    assert!(checked >= 240, "{checked}");
}

/// The evaluator itself, with no search in between: the point and both derivatives at
/// 25 parameters of every curve, against the SDK's own `DerivativeAt(t, 2)`.
#[test]
fn evaluations_match_the_sdk_derivatives_within_1e_9() {
    let mut checked = 0;
    for c in corpus() {
        for e in &c.evals {
            let got = derivatives_at(&c.record, e[0]).expect("record read");
            let scale = e.iter().fold(0.0f64, |m, v| m.max(v.abs()));
            for k in 0..9 {
                assert!(
                    close(got[k / 3][k % 3], e[1 + k], scale),
                    "{} at t={}: derivative {} rust {:?} sdk {:?}",
                    c.name,
                    e[0],
                    k / 3,
                    got[k / 3],
                    &e[1 + 3 * (k / 3)..4 + 3 * (k / 3)]
                );
            }
            checked += 1;
        }
    }
    assert!(checked >= 22 * 25, "{checked}");
}

#[test]
fn refusals_write_nothing() {
    let c = &corpus()[0];
    let mut bad = c.clone_record();
    bad[40] ^= 0x55;
    let probe = Curve {
        name: "corrupt".into(),
        record: bad,
        span_count: 1,
        closed: 0,
        evals: vec![],
        targets: vec![],
    };
    let (code, out, _) = run(&probe, &[1.0, 2.0, 3.0]);
    assert_eq!(code, 1);
    assert!(out.iter().all(|&v| v == 0.0));
    let (code, out, _) = run(c, &[1.0, f64::NAN, 3.0]);
    assert_eq!(code, -2);
    assert!(out.iter().all(|&v| v == 0.0));
    let zero = Curve {
        span_count: 0,
        ..probe
    };
    assert_eq!(run(&zero, &[]).0, -2);
    // No targets: a recognition probe.
    assert_eq!(run(c, &[]).0, 0);
}

impl Curve {
    fn clone_record(&self) -> Vec<u8> {
        self.record.clone()
    }
}
