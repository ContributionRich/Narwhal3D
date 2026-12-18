//! Migrated calculator behaviour, rejection, and Windows MSVC error-format tests
//! from retired Python suites (`spike/test_calc.py`, `spike/test_calc_owned.py`,
//! `spike/test_native_math_error_format.py`, and computational cases from
//! `spike/test_native_calc.py`).
//!
//! All calls exercise the real C ABI (`narwhal_pure_core_calc_v2`, and
//! `narwhal_pure_core_coords_owned_v1` for the shared code-23 ERANGE rows).
use narwhal_pure_core::calc_owned::{
    narwhal_pure_core_calc_abi2, narwhal_pure_core_calc_v2, Reply as CalcReply,
};
use narwhal_pure_core::coords_owned::{narwhal_pure_core_coords_owned_v1, Reply as CoordsReply};
use narwhal_pure_core::detmath::DetMath;
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::mem::size_of;

fn u32s(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn cps(s: &str) -> Vec<u32> {
    s.split(',')
        .filter(|s| !s.is_empty())
        .map(|s| u32::from_str_radix(s, 16).unwrap())
        .collect()
}

fn decode_text(s: &str) -> String {
    cps(s)
        .into_iter()
        .map(|cp| char::from_u32(cp).unwrap())
        .collect()
}

fn eval_calc(text: &str, model_unit: &str) -> CalcReply {
    let text_u32 = u32s(text);
    let model_u32 = u32s(model_unit);
    let mut out = CalcReply {
        code: u32::MAX,
        aux: u32::MAX,
        value: f64::NAN,
        start: u32::MAX,
        end: u32::MAX,
        reserved: u64::MAX,
    };
    let rc = unsafe {
        narwhal_pure_core_calc_v2(
            text_u32.as_ptr(),
            text_u32.len(),
            model_u32.as_ptr(),
            model_u32.len(),
            1,
            151,
            &mut out,
            size_of::<CalcReply>(),
        )
    };
    assert_eq!(rc, 0, "calc ABI failed for {text:?} ({model_unit})");
    assert_eq!(out.reserved, 0, "reserved nonzero for {text:?}");
    out
}

fn eval_calc_raw(text: &[u32], model: &[u32], has_model: u32) -> CalcReply {
    let mut out = CalcReply {
        code: u32::MAX,
        aux: u32::MAX,
        value: f64::NAN,
        start: u32::MAX,
        end: u32::MAX,
        reserved: u64::MAX,
    };
    let rc = unsafe {
        narwhal_pure_core_calc_v2(
            text.as_ptr(),
            text.len(),
            model.as_ptr(),
            model.len(),
            has_model,
            151,
            &mut out,
            size_of::<CalcReply>(),
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(out.reserved, 0);
    out
}

fn eval_coords_scalar_raw(text: &[u32], model: &[u32], has_model: u32) -> CoordsReply {
    let mut out = CoordsReply::default();
    let rc = unsafe {
        narwhal_pure_core_coords_owned_v1(
            text.as_ptr(),
            text.len(),
            model.as_ptr(),
            model.len(),
            has_model,
            1, // scalar mode
            151,
            &mut out,
            size_of::<CoordsReply>(),
        )
    };
    assert_eq!(rc, 0);
    out
}

#[test]
fn documented_examples_arithmetic_functions_angles_and_units() {
    assert_eq!(narwhal_pure_core::narwhal_pure_core_abi_version(), 1);
    assert_eq!(narwhal_pure_core_calc_abi2(), 2);
    assert_eq!(size_of::<CalcReply>(), 32);

    let cases: &[(&str, &str, f64, f64)] = &[
        // Documented reference examples (spike/test_calc.py)
        ("10*sin(30degrees)", "Millimeters", 5.0, 1e-9),
        ("sin(pi/6)", "Millimeters", 0.5, 1e-9),
        ("pi/2radians", "Millimeters", PI / 2.0, 1e-9),
        (
            "(10*sin(pi/4)+63.00)/1.234e12+-56.3",
            "Millimeters",
            (10.0 * (PI / 4.0).dsin() + 63.00) / 1.234e12 + -56.3,
            1e-6,
        ),
        // Arithmetic, precedence, unary, fractions, constants
        ("1+2*3", "Millimeters", 7.0, 1e-9),
        ("(1+2)*3", "Millimeters", 9.0, 1e-9),
        ("10/4", "Millimeters", 2.5, 1e-9),
        ("2-3-4", "Millimeters", -5.0, 1e-9),
        ("-5+2", "Millimeters", -3.0, 1e-9),
        ("+5", "Millimeters", 5.0, 1e-9),
        ("--5", "Millimeters", 5.0, 1e-9),
        ("5/16", "Millimeters", 5.0 / 16.0, 1e-9),
        ("1-3/4+1", "Millimeters", 2.75, 1e-9),
        ("1.23456e-3+1", "Millimeters", 1.00123456, 1e-9),
        ("pi", "Millimeters", PI, 1e-9),
        ("pi/4", "Millimeters", PI / 4.0, 1e-9),
        // Functions
        ("sin(0)", "Millimeters", 0.0, 1e-9),
        ("cos(pi)", "Millimeters", -1.0, 1e-12),
        ("tan(pi/4)", "Millimeters", 1.0, 1e-12),
        ("asin(1)", "Millimeters", PI / 2.0, 1e-12),
        ("acos(0)", "Millimeters", PI / 2.0, 1e-12),
        ("atan(1)", "Millimeters", PI / 4.0, 1e-12),
        ("atan2(1,1)", "Millimeters", PI / 4.0, 1e-12),
        ("ln(exp(1))", "Millimeters", 1.0, 1e-12),
        ("log10(1000)", "Millimeters", 3.0, 1e-12),
        ("exp(0)", "Millimeters", 1.0, 1e-9),
        ("sinh(0)", "Millimeters", 0.0, 1e-9),
        ("cosh(0)", "Millimeters", 1.0, 1e-9),
        ("tanh(0)", "Millimeters", 0.0, 1e-9),
        ("sqrt(16)", "Millimeters", 4.0, 1e-9),
        ("sqrt(2)", "Millimeters", 2.0f64.sqrt(), 1e-9),
        ("pow(2,10)", "Millimeters", 1024.0, 1e-9),
        ("pow(9,1/2)", "Millimeters", 3.0, 1e-9),
        // Angle units
        ("sin(30d)", "Millimeters", 0.5, 1e-9),
        ("sin(30degrees)", "Millimeters", 0.5, 1e-9),
        (
            "sin(30grade)",
            "Millimeters",
            27.0f64.to_radians().dsin(),
            1e-9,
        ),
        ("cos(90d)", "Millimeters", 0.0, 1e-12),
        ("sin(pi)", "Millimeters", 0.0, 1e-12),
        ("tan(45d)", "Millimeters", 1.0, 1e-12),
        // Length units converted to model unit + feet-inches combinations
        ("27cm", "Meters", 0.27, 1e-9),
        ("27cm+10cm", "Meters", 0.37, 1e-9),
        ("10m", "Millimeters", 10000.0, 1e-9),
        ("1'6\"", "Feet", 1.5, 1e-9),
        ("16'5\"", "Millimeters", 5003.8, 1e-9),
        ("16'5\"+1", "Millimeters", 5004.8, 1e-9),
        ("10+2'6\"", "Millimeters", 772.0, 1e-9),
        ("2.5'3\"", "Millimeters", 838.2, 1e-9),
        ("1'2-3/4\"", "Millimeters", 374.65, 1e-9),
        ("1'2-3/4\"+1", "Millimeters", 375.65, 1e-9),
        ("(16'5\")", "Millimeters", 5003.8, 1e-9),
        ("16'5\"*2", "Millimeters", 10007.6, 1e-9),
    ];

    for &(expr, unit, expected, tol) in cases {
        let out = eval_calc(expr, unit);
        assert_eq!(
            out.code, 0,
            "expected OK for {expr:?} ({unit}), got {out:?}"
        );
        assert!(out.value.is_finite(), "non-finite for {expr:?}");
        assert!(
            (out.value - expected).abs() <= tol * expected.abs().max(1.0),
            "{expr:?} ({unit}): got {}, expected {expected}",
            out.value
        );
    }
}

#[test]
fn documented_rejections_no_eval_and_contract_pins() {
    // Exact reply codes, aux, and spans for documented contract pins (test_calc.py & test_native_calc.py).
    let exact_pins: &[(&str, u32, u32, &str)] = &[
        // code 1: "no spaces in formulas" (span points to the offending space)
        ("1 + 2", 1, 0, " "),
        // code 3: "bad number: '1/0'"
        ("1/0", 3, 0, "1/0"),
        // code 16: "division by zero"
        ("5/(3-3)", 16, 0, ""),
        // code 9: "unexpected token: '*'"
        ("1+*2", 9, 0, "*"),
        // code 14: "pow takes 2 argument(s), got 1" (aux = (2 << 16) | 1, span = "pow")
        ("pow(2)", 14, (2 << 16) | 1, "pow"),
        // code 6: "empty formula"
        ("", 6, 0, ""),
        // code 15: "unbalanced parentheses" (span points to the unmatched '(')
        ("(1+2", 15, 0, "("),
        // code 9: "unexpected token: ')'"
        ("1+2)", 9, 0, ")"),
        // code 8: "unknown name: ..."
        ("abc", 8, 0, "abc"),
        ("foo(1)", 8, 0, "foo"),
        // No eval/exec: __import__('os') must be refused cleanly (code 2: bad number at "'os')").
        ("__import__('os')", 2, 0, "'os')"),
        // Domain / overflow / arity / nonfinite rejections
        ("sqrt(-1)", 18, 0, "sqrt"),
        ("asin(2)", 18, 0, "asin"),
        ("acos(-2)", 18, 0, "acos"),
        ("ln(0)", 18, 0, "ln"),
        ("pow(-8,1/3)", 20, 0, "pow"),
        ("pow(0,-1)", 22, 0, "pow"),
        ("exp(1000)", 19, 0, "exp"),
        ("sinh(1000)", 19, 0, "sinh"),
        ("cosh(1000)", 19, 0, "cosh"),
        ("pow(1e308,2)", 23, 0, "pow"),
        ("pow(-1e308,1.5)", 21, 0, "pow"),
        ("1e308*2", 17, 0, ""),
        ("sin(1e308*2)", 18, 0, "sin"),
        ("ln(1e308*2)", 17, 0, ""),
        ("1e999", 3, 0, "1e999"),
        ("1.", 2, 0, "."),
        // code 10: numeric unexpected token ('5' after feet-inches)
        ("2'6\"5", 10, 0, "5"),
        // code 9: unexpected token 'mm' after feet-inches
        ("2'6\"mm", 9, 0, "mm"),
        // code 12: "sin requires at least one argument"
        ("sin()", 12, 0, "sin"),
        ("sin(1,2)", 14, (1 << 16) | 2, "sin"),
        ("atan2(1)", 14, (2 << 16) | 1, "atan2"),
        ("pow(1,2,3)", 14, (2 << 16) | 3, "pow"),
        ("sqrt(-1)@", 5, 0, "@"),
    ];

    for &(expr, expected_code, expected_aux, expected_span) in exact_pins {
        let out = eval_calc(expr, "Millimeters");
        assert_eq!(
            out.code, expected_code,
            "{expr:?}: code {} != {expected_code} ({out:?})",
            out.code
        );
        assert_eq!(out.aux, expected_aux, "{expr:?}: aux mismatch ({out:?})");
        let chars: Vec<char> = expr.chars().collect();
        let span: String = chars[out.start as usize..out.end as usize].iter().collect();
        assert_eq!(
            span, expected_span,
            "{expr:?}: span {span:?} != {expected_span:?}"
        );
    }
}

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

#[test]
fn windows_msvc_math_error_capture_and_code23_parity() {
    // Migrated from spike/test_native_math_error_format.py:
    // verifies math_error_windows_msvc.txt SHA-256 + completeness and replays all 40 code-23 rows
    // through both narwhal_pure_core_calc_v2 and narwhal_pure_core_coords_owned_v1.
    const CAPTURE_SHA256: &str = "c1d3a28fb8309c3afcbf904f1d8377fd69aef18e411aad64f3d5bd2b2f496440";
    let windows_raw = include_str!("fixtures/math_error_windows_msvc.txt");
    let windows_lf = format!("{}\n", windows_raw.lines().collect::<Vec<_>>().join("\n"));
    assert_eq!(sha256_hex(windows_lf.as_bytes()), CAPTURE_SHA256);
    let linux_golden = include_str!("fixtures/calc_golden.txt");

    let linux_code23: BTreeMap<&str, Vec<&str>> = linux_golden
        .lines()
        .map(|line| line.split('|').collect::<Vec<_>>())
        .filter(|r| r[8] == "23")
        .map(|r| (r[0], r))
        .collect();

    let windows_rows: Vec<Vec<&str>> = windows_raw
        .lines()
        .map(|line| line.split('|').collect())
        .collect();
    assert_eq!(windows_rows.len(), 40);

    let mut seen_ids = BTreeSet::new();
    for row in &windows_rows {
        assert_eq!(row.len(), 5, "row framing {row:?}");
        let id = row[0];
        assert!(seen_ids.insert(id), "duplicate id {id}");
        let original = linux_code23
            .get(id)
            .unwrap_or_else(|| panic!("id {id} missing from linux code-23 set"));
        assert_eq!(&row[1..3], &original[2..4], "input/model mismatch {id}");

        let calc_msg = decode_text(row[3]);
        assert_eq!(calc_msg, "pow: (34, 'Result too large')", "id {id}");
        let coords_msg = decode_text(row[4]);
        assert!(
            coords_msg.ends_with(" is not a number (pow: (34, 'Result too large'))"),
            "id {id}: {coords_msg}"
        );

        let text = cps(original[2]);
        let has_model: u32 = original[4].parse().unwrap();
        let model = cps(original[5]);
        let calc_reply = eval_calc_raw(&text, &model, has_model);
        assert_eq!(calc_reply.code, 23, "calc code 23 for {id}");
        assert_eq!(
            calc_reply.start,
            original[10].parse::<u32>().unwrap(),
            "calc start {id}"
        );
        assert_eq!(
            calc_reply.end,
            original[11].parse::<u32>().unwrap(),
            "calc end {id}"
        );

        let coords_reply = eval_coords_scalar_raw(&text, &model, has_model);
        assert_eq!(coords_reply.code, 20, "coords code 20 for {id}");
        assert_eq!(coords_reply.calc.code, 23, "nested calc code 23 for {id}");
        assert_eq!(
            coords_reply.calc.start, calc_reply.start,
            "nested calc start {id}"
        );
        assert_eq!(
            coords_reply.calc.end, calc_reply.end,
            "nested calc end {id}"
        );
    }
    assert_eq!(seen_ids.len(), linux_code23.len());
}

#[test]
fn retired_python_host_smoke_values_at_the_abi() {
    // The exact live values the deleted spike/test_native_calc.py smoke asserted through the
    // deleted narwhal3d/calc.py wrapper, pinned here at the C ABI instead.
    let r = eval_calc("1+2*3", "Meters");
    assert_eq!((r.code, r.value), (0, 7.0));
    let r = eval_calc("27cm", "Meters");
    assert_eq!(r.code, 0);
    assert!((r.value - 0.27).abs() < 1e-12, "{r:?}");
    let r = eval_calc("1/0", "Meters");
    assert_eq!((r.code, r.start, r.end), (3, 0, 3));
    let r = eval_calc("pow(1e308,2)", "Meters");
    assert_eq!((r.code, r.start, r.end), (23, 0, 3));
    // A non-string model unit reaches Rust as model kind 0 with no unit text.
    let r = eval_calc_raw(&u32s("1+2*3"), &[], 0);
    assert_eq!((r.code, r.value), (0, 7.0));
    let r = eval_calc_raw(&u32s("1mm"), &[], 0);
    assert_eq!((r.code, r.start, r.end), (4, 1, 3), "{r:?}");
    let r = eval_calc_raw(&u32s("16'5\""), &[], 0);
    assert_eq!(r.code, 24, "{r:?}");
}
