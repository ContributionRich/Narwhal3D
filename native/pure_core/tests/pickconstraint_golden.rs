//! Frozen behaviour parity trace for Issue #389 (pickconstraint parse, ortho,
//! describe, and typed_size_cursor) captured from the untouched Python twin
//! prior to retirement, plus independent checks.
use narwhal_pure_core::pickconstraint::{
    describe_constraint, narwhal_pure_core_pickconstraint_ortho_effective_v1,
    narwhal_pure_core_pickconstraint_v1, parse_constraint, size_cursor, PARSE_KIND_ANGLE,
    PARSE_KIND_DISTANCE, PARSE_KIND_ERROR, PARSE_KIND_NONE,
};

const FIXTURE: &str = include_str!("fixtures/pickconstraint_ui_parity.txt");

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
