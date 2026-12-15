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

const FIXTURE_SHA256: &str = "c6002207742816a429e49be00a880197115ba880892488391aa94a0a3849bf11";
const FIXTURE_LINES: usize = 851;
const FIXTURE_CURVES: usize = 23;
const FIXTURE_EVALS_PER_CURVE: usize = 25;
const FIXTURE_TARGETS_PER_CURVE: usize = 11;
const FIXTURE_TOTAL_EVALS: usize = FIXTURE_CURVES * FIXTURE_EVALS_PER_CURVE;
const FIXTURE_TOTAL_TARGETS: usize = FIXTURE_CURVES * FIXTURE_TARGETS_PER_CURVE;

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut buf = data.to_vec();
    buf.push(0x80);
    while buf.len() % 64 != 56 {
        buf.push(0);
    }
    buf.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in buf.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

fn try_floats(s: &str, expected_len: usize) -> Result<Vec<f64>, String> {
    let mut vals = Vec::with_capacity(expected_len);
    for v in s.split(',') {
        let bits = u64::from_str_radix(v, 16).map_err(|e| format!("bad hex float {v:?}: {e}"))?;
        let f = f64::from_le_bytes(bits.to_be_bytes());
        if !f.is_finite() {
            return Err(format!("non-finite float in {v:?}"));
        }
        vals.push(f);
    }
    if vals.len() != expected_len {
        return Err(format!(
            "expected {expected_len} floats, got {}",
            vals.len()
        ));
    }
    Ok(vals)
}

fn validate_fixture_pin(raw: &str) -> Result<Vec<Curve>, String> {
    let lines: Vec<&str> = raw.lines().collect();
    if lines.len() != FIXTURE_LINES {
        return Err(format!(
            "line count mismatch: got {}, expected {FIXTURE_LINES}",
            lines.len()
        ));
    }
    let lf = format!("{}\n", lines.join("\n"));
    let digest = sha256_hex(lf.as_bytes());
    if digest != FIXTURE_SHA256 {
        return Err(format!(
            "sha256 mismatch: got {digest}, expected {FIXTURE_SHA256}"
        ));
    }
    let mut out: Vec<Curve> = Vec::with_capacity(FIXTURE_CURVES);
    let mut total_evals = 0usize;
    let mut total_targets = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        let f: Vec<&str> = line.split('\t').collect();
        match f.first().copied() {
            Some("curve") => {
                if f.len() != 5 {
                    return Err(format!("line {idx}: curve row has {} fields", f.len()));
                }
                if f[2].is_empty() || !f[2].len().is_multiple_of(2) {
                    return Err(format!("line {idx}: invalid record hex length"));
                }
                let span_count: usize = f[3]
                    .parse()
                    .map_err(|e| format!("line {idx}: bad span_count: {e}"))?;
                let closed: u8 = f[4]
                    .parse()
                    .map_err(|e| format!("line {idx}: bad closed flag: {e}"))?;
                if span_count == 0 || closed > 1 {
                    return Err(format!("line {idx}: out-of-range curve header"));
                }
                out.push(Curve {
                    name: f[1].to_owned(),
                    record: bytes(f[2]),
                    span_count,
                    closed,
                    evals: Vec::with_capacity(FIXTURE_EVALS_PER_CURVE),
                    targets: Vec::with_capacity(FIXTURE_TARGETS_PER_CURVE),
                });
            }
            Some("eval") => {
                if f.len() != 2 {
                    return Err(format!("line {idx}: eval row has {} fields", f.len()));
                }
                let cur = out
                    .last_mut()
                    .ok_or_else(|| format!("line {idx}: eval before curve"))?;
                cur.evals.push(try_floats(f[1], 10)?);
                total_evals += 1;
            }
            Some("target") => {
                if f.len() != 4 {
                    return Err(format!("line {idx}: target row has {} fields", f.len()));
                }
                let cur = out
                    .last_mut()
                    .ok_or_else(|| format!("line {idx}: target before curve"))?;
                let end: u8 = f[3]
                    .parse()
                    .map_err(|e| format!("line {idx}: bad end flag: {e}"))?;
                if end > 1 {
                    return Err(format!("line {idx}: end flag {end} > 1"));
                }
                cur.targets
                    .push((try_floats(f[1], 3)?, try_floats(f[2], 5)?, end));
                total_targets += 1;
            }
            other => return Err(format!("line {idx}: unknown row {other:?}")),
        }
    }
    if out.len() != FIXTURE_CURVES
        || total_evals != FIXTURE_TOTAL_EVALS
        || total_targets != FIXTURE_TOTAL_TARGETS
    {
        return Err(format!(
            "count mismatch: curves={}, evals={total_evals}, targets={total_targets}",
            out.len()
        ));
    }
    for c in &out {
        if c.evals.len() != FIXTURE_EVALS_PER_CURVE || c.targets.len() != FIXTURE_TARGETS_PER_CURVE
        {
            return Err(format!(
                "curve {}: evals={}, targets={}",
                c.name,
                c.evals.len(),
                c.targets.len()
            ));
        }
    }
    Ok(out)
}

#[test]
fn test_12_fixture_pin_schema_counts_hash_and_tamper_guard() {
    let raw = include_str!("fixtures/nearest_record_host_linux.tsv");
    let provenance = include_str!("fixtures/nearest_record_provenance.json");
    assert!(provenance.contains(FIXTURE_SHA256));
    assert!(provenance.contains("\"curves\": 23"));
    assert!(provenance.contains("\"searches\": 253"));
    assert!(provenance.contains("\"evaluations\": 575"));

    let curves = validate_fixture_pin(raw).expect("tracked fixture must satisfy pin");
    assert_eq!(curves.len(), FIXTURE_CURVES);
    assert_eq!(
        curves.iter().map(|c| c.evals.len()).sum::<usize>(),
        FIXTURE_TOTAL_EVALS
    );
    assert_eq!(
        curves.iter().map(|c| c.targets.len()).sum::<usize>(),
        FIXTURE_TOTAL_TARGETS
    );

    // Truncated copy must be rejected by the pin.
    let truncated = raw
        .lines()
        .take(FIXTURE_LINES - 1)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        validate_fixture_pin(&truncated).is_err(),
        "truncated fixture copy must fail pin"
    );

    // Edited copy (one hex character changed in a row) must be rejected by the pin.
    let mut edited = raw.to_owned();
    let pos = edited.find("fa7f0200").expect("record header");
    edited.replace_range(pos..pos + 1, "e");
    assert!(
        validate_fixture_pin(&edited).is_err(),
        "edited fixture copy must fail pin"
    );
}

#[test]
fn test_12_record_batch_literal_targets_and_single_parity() {
    let raw = include_str!("fixtures/nearest_record_host_linux.tsv");
    let curves = validate_fixture_pin(raw).expect("tracked fixture must satisfy pin");

    // 1. Literal batch targets on `line` from (0,0,0) to (10,3,1), domain [0, sqrt(110)].
    let line = curves
        .iter()
        .find(|c| c.name == "line")
        .expect("line curve");
    let len = 110.0_f64.sqrt();
    let line_targets = [
        -10.0, -3.0, -1.0, // outside start -> clamped to (0,0,0), t=0, at_end=1
        5.0, 2.5, -2.5, // midpoint (5,1.5,0.5) + normal (0,1,-3) -> dist sqrt(10), at_end=0
        20.0, 6.0, 2.0, // outside end -> clamped to (10,3,1), t=sqrt(110), at_end=1
    ];
    let (code, out, ends) = run(line, &line_targets);
    assert_eq!(code, 0);
    // Clamped start endpoint (0, 0, 0).
    assert_eq!(out[0], 0.0);
    assert_eq!([out[1], out[2], out[3]], [0.0, 0.0, 0.0]);
    assert!(close(out[4], len, len));
    assert_eq!(ends[0], 1);
    // Interior perpendicular foot (5, 1.5, 0.5).
    assert!(close(out[5], 0.5 * len, len));
    assert!(close(out[6], 5.0, 5.0));
    assert!(close(out[7], 1.5, 5.0));
    assert!(close(out[8], 0.5, 5.0));
    assert!(close(out[9], 10.0_f64.sqrt(), 5.0));
    assert_eq!(ends[1], 0);
    // Clamped end endpoint (10, 3, 1).
    assert!(close(out[10], len, len));
    assert!(close(out[11], 10.0, 10.0));
    assert!(close(out[12], 3.0, 10.0));
    assert!(close(out[13], 1.0, 10.0));
    assert!(close(out[14], len, len));
    assert_eq!(ends[2], 1);

    // 2. Literal batch targets on `circle`: center (1,2,3), radius 5, plane z=3, domain [0, 10*pi].
    let circle = curves
        .iter()
        .find(|c| c.name == "circle")
        .expect("circle curve");
    let circle_targets = [
        9.0, 8.0, 6.0, // radial 3-4-5 projection -> (5,5,3), dist sqrt(34)
        1.0, 2.0, 10.0, // on-axis ambiguity -> domain start t=0, (6,2,3), dist sqrt(74)
        1.0, 10.0, 3.0, // cardinal top -> (1,7,3), t=2.5*pi, dist 3
    ];
    let (code, out, ends) = run(circle, &circle_targets);
    assert_eq!(code, 0);
    assert!(close(out[1], 5.0, 10.0));
    assert!(close(out[2], 5.0, 10.0));
    assert!(close(out[3], 3.0, 10.0));
    assert!(close(out[4], 34.0_f64.sqrt(), 10.0));
    assert_eq!(ends[0], 0);
    assert_eq!(out[5], 0.0);
    assert!(close(out[6], 6.0, 10.0));
    assert!(close(out[7], 2.0, 10.0));
    assert!(close(out[8], 3.0, 10.0));
    assert!(close(out[9], 74.0_f64.sqrt(), 10.0));
    assert_eq!(ends[1], 0);
    assert!(close(out[10], 2.5 * std::f64::consts::PI, 10.0));
    assert!(close(out[11], 1.0, 10.0));
    assert!(close(out[12], 7.0, 10.0));
    assert!(close(out[13], 3.0, 10.0));
    assert!(close(out[14], 3.0, 10.0));
    assert_eq!(ends[2], 0);

    // 3. Literal batch targets on `polyline closed rectangle`: (0,0)-(4,0)-(4,2.5)-(0,2.5)-(0,0).
    let rect = curves
        .iter()
        .find(|c| c.name == "polyline closed rectangle")
        .expect("polyline closed rectangle curve");
    let rect_targets = [
        2.0, -1.0, 0.0, // bottom midpoint -> t=0.5, (2,0,0), dist 1.0
        6.0, 1.25, 0.0, // right midpoint -> t=1.5, (4,1.25,0), dist 2.0
        2.0, 4.0, 0.0, // top midpoint -> t=2.5, (2,2.5,0), dist 1.5
        -1.5, 1.25, 0.0, // left midpoint -> t=3.5, (0,1.25,0), dist 1.5
    ];
    let rect_expected: [(f64, [f64; 3], f64, u8); 4] = [
        (0.5, [2.0, 0.0, 0.0], 1.0, 0),
        (1.5, [4.0, 1.25, 0.0], 2.0, 0),
        (2.5, [2.0, 2.5, 0.0], 1.5, 0),
        (3.5, [0.0, 1.25, 0.0], 1.5, 0),
    ];
    let (code, out, ends) = run(rect, &rect_targets);
    assert_eq!(code, 0);
    for (i, (wt, wp, wd, we)) in rect_expected.iter().enumerate() {
        assert!(close(out[5 * i], *wt, 4.0));
        assert!(close(out[5 * i + 1], wp[0], 4.0));
        assert!(close(out[5 * i + 2], wp[1], 4.0));
        assert!(close(out[5 * i + 3], wp[2], 4.0));
        assert!(close(out[5 * i + 4], *wd, 4.0));
        assert_eq!(ends[i], *we);
    }

    // 4. After literal calibration, verify batch vs single bit-for-bit parity on every fixture row.
    let mut checked = 0usize;
    for c in &curves {
        let flat: Vec<f64> = c.targets.iter().flat_map(|t| t.0.clone()).collect();
        let (bcode, bout, bends) = run(c, &flat);
        assert_eq!(bcode, 0, "{}: batch refused", c.name);
        for (i, (target, _, _)) in c.targets.iter().enumerate() {
            let (scode, sout, sends) = run(c, target);
            assert_eq!(scode, 0, "{} target {i}: single refused", c.name);
            let bbits: Vec<u64> = bout[5 * i..5 * i + 5].iter().map(|v| v.to_bits()).collect();
            let sbits: Vec<u64> = sout.iter().map(|v| v.to_bits()).collect();
            assert_eq!(bbits, sbits, "{} target {i}: batch != single", c.name);
            assert_eq!(
                bends[i], sends[0],
                "{} target {i}: end flag mismatch",
                c.name
            );
            checked += 1;
        }
    }
    assert_eq!(checked, FIXTURE_TOTAL_TARGETS);
}
