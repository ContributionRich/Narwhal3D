//! Frozen behaviour parity trace for Issue #389 (pickconstraint parse, ortho,
//! describe, and typed_size_cursor) captured from the untouched Python twin
//! prior to retirement, plus independent checks.
use narwhal_pure_core::pickconstraint::{
    describe_constraint, narwhal_pure_core_pickconstraint_ortho_effective_v1,
    narwhal_pure_core_pickconstraint_v1, parse_constraint, size_cursor, PARSE_KIND_ANGLE,
    PARSE_KIND_DISTANCE, PARSE_KIND_ERROR, PARSE_KIND_NONE,
};

const FIXTURE: &str = include_str!("fixtures/pickconstraint_ui_parity.txt");
const UI_PARITY_LF_BYTES: usize = 6067;
const UI_PARITY_LF_SHA256: &str =
    "a0fccb83906b5b46ebcb7b942c3bb253afd75c60a82f6a1b9a7fd64fcd4031cd";
const UI_PARITY_TAG_COUNTS: [usize; 6] = [30, 27, 4, 8, 2, 9];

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

fn validate_ui_parity_fixture(raw: &str) -> Result<[usize; 6], String> {
    let lf_bytes: Vec<u8> = raw
        .as_bytes()
        .iter()
        .copied()
        .filter(|&b| b != b'\r')
        .collect();
    if lf_bytes.len() != UI_PARITY_LF_BYTES {
        return Err(format!(
            "byte length mismatch: got {} expected {UI_PARITY_LF_BYTES}",
            lf_bytes.len()
        ));
    }
    let digest = sha256_hex(&lf_bytes);
    if digest != UI_PARITY_LF_SHA256 {
        return Err(format!(
            "sha256 mismatch: got {digest} expected {UI_PARITY_LF_SHA256}"
        ));
    }
    let mut saw_commit = false;
    let mut saw_format = false;
    let mut counts = [0usize; 6];
    for line in raw.lines() {
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            if line == "# commit: ae1327c4f2d8fa905774a6756c76e24d6a80d714" {
                saw_commit = true;
            } else if line == "# format: TAG|fields..." {
                saw_format = true;
            }
            continue;
        }
        let cols: Vec<&str> = line.split('|').collect();
        let (slot, expected_cols) = match cols[0] {
            "PARSE" => (0, 5),
            "ORTHO" => (1, 9),
            "ORTHO_EFF" => (2, 4),
            "DESCRIBE" => (3, 9),
            "SIZE_AXIS" => (4, 5),
            "SIZE_RADIAL" => (5, 7),
            other => return Err(format!("unknown tag {other:?}")),
        };
        if cols.len() != expected_cols {
            return Err(format!(
                "bad {} column count: got {} expected {expected_cols}",
                cols[0],
                cols.len()
            ));
        }
        counts[slot] += 1;
    }
    if !saw_commit || !saw_format {
        return Err("missing required fixture provenance/schema headers".to_string());
    }
    if counts != UI_PARITY_TAG_COUNTS {
        return Err(format!(
            "tag counts mismatch: got {counts:?} expected {UI_PARITY_TAG_COUNTS:?}"
        ));
    }
    Ok(counts)
}

fn u32s(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn from_u32s(s: &[u32]) -> String {
    s.iter().filter_map(|&c| char::from_u32(c)).collect()
}

fn parse_v3(s: &str) -> [f64; 3] {
    let parts: Vec<f64> = s.split(',').map(|p| p.parse::<f64>().unwrap()).collect();
    assert_eq!(parts.len(), 3, "expected 3 floats in {s:?}");
    [parts[0], parts[1], parts[2]]
}

fn assert_close3(actual: [f64; 3], expected: [f64; 3], ctx: &str) {
    for i in 0..3 {
        let diff = (actual[i] - expected[i]).abs();
        let tol = 1e-10_f64.max(2e-12 * expected[i].abs());
        assert!(
            diff <= tol,
            "{ctx}: axis {i} actual={actual:?} expected={expected:?} diff={diff}"
        );
    }
}

#[test]
fn frozen_parity_fixture_matches_rust() {
    let pinned_counts = validate_ui_parity_fixture(FIXTURE)
        .expect("pickconstraint_ui_parity.txt failed calibration pin");
    assert_eq!(pinned_counts, UI_PARITY_TAG_COUNTS);
    let mut counts = [0usize; 6];
    for line in FIXTURE.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('|').collect();
        match cols[0] {
            "PARSE" => {
                assert_eq!(cols.len(), 5, "bad PARSE row: {line}");
                let (reply, err) = parse_constraint(&u32s(cols[1]), &u32s(cols[2]), true);
                match cols[3] {
                    "none" => {
                        assert_eq!(reply.kind, PARSE_KIND_NONE, "row: {line}");
                        assert!(err.is_none());
                    }
                    "distance" => {
                        assert_eq!(reply.kind, PARSE_KIND_DISTANCE, "row: {line}");
                        let expected: f64 = cols[4].parse().unwrap();
                        assert!(
                            (reply.value - expected).abs() <= 1e-12_f64.max(1e-12 * expected.abs()),
                            "row: {line}, actual={}",
                            reply.value
                        );
                    }
                    "angle" => {
                        assert_eq!(reply.kind, PARSE_KIND_ANGLE, "row: {line}");
                        let expected: f64 = cols[4].parse().unwrap();
                        assert!(
                            (reply.value - expected).abs() <= 1e-12_f64.max(1e-12 * expected.abs()),
                            "row: {line}, actual={}",
                            reply.value
                        );
                    }
                    "error" => {
                        assert_eq!(reply.kind, PARSE_KIND_ERROR, "row: {line}");
                        assert_eq!(from_u32s(err.as_ref().unwrap()), cols[4], "row: {line}");
                    }
                    other => panic!("unexpected parse kind {other:?}"),
                }
                counts[0] += 1;
            }
            "ORTHO" => {
                assert_eq!(cols.len(), 9, "bad ORTHO row: {line}");
                let origin = parse_v3(cols[1]);
                let xaxis = parse_v3(cols[2]);
                let yaxis = parse_v3(cols[3]);
                let zaxis = parse_v3(cols[4]);
                let base = parse_v3(cols[5]);
                let pt = parse_v3(cols[6]);
                let ang: f64 = cols[7].parse().unwrap();
                let expected = parse_v3(cols[8]);
                let mut a = [0.0; 32];
                a[0..3].copy_from_slice(&base);
                a[3..6].copy_from_slice(&pt);
                a[6..9].copy_from_slice(&origin);
                a[9..12].copy_from_slice(&xaxis);
                a[12..15].copy_from_slice(&yaxis);
                a[15..18].copy_from_slice(&zaxis);
                a[30] = ang;
                let mut out = [0.0; 4];
                let rc = unsafe {
                    narwhal_pure_core_pickconstraint_v1(4, a.as_ptr(), 32, out.as_mut_ptr(), 4)
                };
                assert_eq!(rc, 0, "row: {line}");
                assert_close3([out[0], out[1], out[2]], expected, line);
                counts[1] += 1;
            }
            "ORTHO_EFF" => {
                assert_eq!(cols.len(), 4, "bad ORTHO_EFF row: {line}");
                let o: u32 = cols[1].parse().unwrap();
                let s: u32 = cols[2].parse().unwrap();
                let exp: u32 = cols[3].parse().unwrap();
                assert_eq!(
                    narwhal_pure_core_pickconstraint_ortho_effective_v1(o, s),
                    exp
                );
                counts[2] += 1;
            }
            "DESCRIBE" => {
                assert_eq!(cols.len(), 9, "bad DESCRIBE row: {line}");
                let actual = describe_constraint(
                    cols[1] == "1",
                    cols[2].parse().unwrap(),
                    cols[3] == "1",
                    cols[4].parse().unwrap(),
                    cols[5] == "1",
                    cols[6].parse().unwrap(),
                    cols[7].parse().unwrap(),
                )
                .unwrap();
                assert_eq!(actual, cols[8], "row: {line}");
                counts[3] += 1;
            }
            "SIZE_AXIS" => {
                assert_eq!(cols.len(), 5, "bad SIZE_AXIS row: {line}");
                let origin = parse_v3(cols[1]);
                let axis = parse_v3(cols[2]);
                let val: f64 = cols[3].parse().unwrap();
                let expected = parse_v3(cols[4]);
                let mut inp = [0.0; 13];
                inp[0..3].copy_from_slice(&origin);
                inp[3..6].copy_from_slice(&axis);
                inp[12] = val;
                let actual = size_cursor(0, &inp).unwrap();
                assert_close3(actual, expected, line);
                counts[4] += 1;
            }
            "SIZE_RADIAL" => {
                assert_eq!(cols.len(), 7, "bad SIZE_RADIAL row: {line}");
                let base = parse_v3(cols[1]);
                let cursor = parse_v3(cols[2]);
                let xaxis = parse_v3(cols[3]);
                let zaxis = parse_v3(cols[4]);
                let val: f64 = cols[5].parse().unwrap();
                let expected = parse_v3(cols[6]);
                let mut inp = [0.0; 13];
                inp[0..3].copy_from_slice(&base);
                inp[3..6].copy_from_slice(&cursor);
                inp[6..9].copy_from_slice(&xaxis);
                inp[9..12].copy_from_slice(&zaxis);
                inp[12] = val;
                let actual = size_cursor(1, &inp).unwrap();
                assert_close3(actual, expected, line);
                counts[5] += 1;
            }
            other => panic!("unknown fixture tag {other:?}"),
        }
    }
    assert_eq!(counts, [30, 27, 4, 8, 2, 9]);
}

#[test]
fn test_24_frozen_ui_parity_fixture_calibration_and_tamper_refusal() {
    let counts = validate_ui_parity_fixture(FIXTURE)
        .expect("canonical tracked fixture must pass calibration");
    assert_eq!(counts, UI_PARITY_TAG_COUNTS);
    assert_eq!(counts.iter().sum::<usize>(), 80);

    // Truncated copy (drop final data row) must fail calibration.
    let truncated: String = FIXTURE
        .lines()
        .take(FIXTURE.lines().count() - 1)
        .map(|l| format!("{l}\n"))
        .collect();
    assert!(
        validate_ui_parity_fixture(&truncated).is_err(),
        "truncated fixture copy must fail calibration"
    );

    // Same-length edited copy must fail SHA-256 calibration.
    let edited = FIXTURE.replacen(
        "PARSE|<45|Millimeters|angle|45",
        "PARSE|<45|Millimeters|angle|46",
        1,
    );
    assert_ne!(edited, FIXTURE);
    assert!(
        validate_ui_parity_fixture(&edited).is_err(),
        "edited fixture copy must fail calibration"
    );
}

#[test]
fn test_24_parse_typed_tokens_hand_derived_and_describe_and_radial_overflow() {
    let mm = u32s("Millimeters");

    // Literal hand-derived token cases retired from spike/test_native_pickconstraint.py L86-106.
    let (reply, err) = parse_constraint(&u32s("<45"), &mm, true);
    assert_eq!(reply.kind, PARSE_KIND_ANGLE);
    assert_eq!(reply.value, 45.0);
    assert!(err.is_none());

    let (reply, err) = parse_constraint(&u32s("10"), &mm, true);
    assert_eq!(reply.kind, PARSE_KIND_DISTANCE);
    assert_eq!(reply.value, 10.0);
    assert!(err.is_none());

    let (reply, err) = parse_constraint(&u32s("-5"), &mm, true);
    assert_eq!(reply.kind, PARSE_KIND_DISTANCE);
    assert_eq!(reply.value, -5.0);
    assert!(err.is_none());

    for ignored in ["10<30", "0", "-0", "1,2", "@5,5", "Radius", ""] {
        let (reply, err) = parse_constraint(&u32s(ignored), &mm, true);
        assert_eq!(reply.kind, PARSE_KIND_NONE, "token {ignored:?}");
        assert!(err.is_none(), "token {ignored:?}");
    }

    let (reply, err) = parse_constraint(&u32s("27cm"), &mm, true);
    assert_eq!(reply.kind, PARSE_KIND_DISTANCE);
    assert!((reply.value - 270.0).abs() <= 1e-12, "got {}", reply.value);
    assert!(err.is_none());

    let (reply, err) = parse_constraint(&u32s("10*sin(30d)"), &mm, true);
    assert_eq!(reply.kind, PARSE_KIND_DISTANCE);
    assert!((reply.value - 5.0).abs() <= 1e-12, "got {}", reply.value);
    assert!(err.is_none());

    let (reply, err) = parse_constraint(&u32s("<"), &mm, true);
    assert_eq!(reply.kind, PARSE_KIND_ERROR);
    assert_eq!(from_u32s(err.as_ref().unwrap()), "no angle given");

    let (reply, err) = parse_constraint(&u32s("<abc"), &mm, true);
    assert_eq!(reply.kind, PARSE_KIND_ERROR);
    assert_eq!(from_u32s(err.as_ref().unwrap()), "'abc' is not an angle");

    // Non-string model unit (native.parse("10", None)) -> model_string = false.
    let (reply, err) = parse_constraint(&u32s("10"), &[], false);
    assert_eq!(reply.kind, PARSE_KIND_DISTANCE);
    assert_eq!(reply.value, 10.0);
    assert!(err.is_none());

    // Literal describe_constraint cases retired from test_public_contract and L107-109.
    assert_eq!(
        describe_constraint(true, 90.0, true, 4.0, false, 0, 0.0).unwrap(),
        "angle 90, distance 4"
    );
    assert_eq!(
        describe_constraint(false, 0.0, false, 0.0, false, 1, 0.0).unwrap(),
        "direction locked"
    );
    assert_eq!(
        describe_constraint(false, 0.0, false, 0.0, false, 2, 10.0).unwrap(),
        "circle locked (r=10)"
    );
    assert_eq!(
        describe_constraint(false, 0.0, false, 0.0, false, 0, 0.0).unwrap(),
        ""
    );
    assert_eq!(
        describe_constraint(false, 0.0, true, 2.0, true, 0, 0.0).unwrap(),
        "increment 2"
    );
    assert_eq!(
        describe_constraint(true, -0.0, false, 0.0, false, 0, 0.0).unwrap(),
        "angle -0"
    );

    // Overflow-safe radial cursor scaling retired from L111.
    let mut inp = [0.0; 13];
    inp[3..6].copy_from_slice(&[1e155, 0.0, 0.0]);
    inp[6..9].copy_from_slice(&[1.0, 0.0, 0.0]);
    inp[9..12].copy_from_slice(&[0.0, 0.0, 1.0]);
    inp[12] = 5.0;
    let actual = size_cursor(1, &inp).unwrap();
    assert_close3(actual, [5.0, 0.0, 0.0], "radial 1e155 overflow-safe");
}
