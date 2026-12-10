//! Migrated number-parsing behaviour, golden JSON replay, large-rational rounding,
//! and direct C ABI tests from retired Python suites (`spike/test_numparse.py`,
//! `spike/test_native_numparse.py`, and computational cases from
//! `spike/test_numparse_owned.py`).
use narwhal_pure_core::coords_message::py_repr_str;
use narwhal_pure_core::numparse_owned::{
    narwhal_pure_core_parse_abi, narwhal_pure_core_parse_v2, Reply, LIMIT,
};
use std::mem::size_of;

fn u32s(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn call_parse(text: &[u32], model: Option<&[u32]>, unicode: u32) -> Reply {
    let mut out = Reply {
        code: i32::MAX,
        reserved: u32::MAX,
        value: f64::NAN,
        start: u32::MAX,
        end: u32::MAX,
    };
    let (m_ptr, m_len, is_len) = match model {
        Some(m) => (m.as_ptr(), m.len(), 1u32),
        None => (std::ptr::null(), 0usize, 0u32),
    };
    let rc = unsafe {
        narwhal_pure_core_parse_v2(
            text.as_ptr(),
            text.len(),
            m_ptr,
            m_len,
            is_len,
            unicode,
            &mut out,
            size_of::<Reply>(),
        )
    };
    assert_eq!(rc, 0, "parse_v2 rc={rc}");
    assert_eq!(out.reserved, 0, "reserved nonzero");
    out
}

fn format_error(text: &[u32], model: Option<&[u32]>, reply: &Reply) -> String {
    let s = reply.start as usize;
    let e = reply.end as usize;
    match reply.code {
        -1 => "no spaces are permitted in a number".to_owned(),
        -2 => format!("not a number: {}", py_repr_str(&text[s..e])),
        -3 => format!("not a length: {}", py_repr_str(&text[s..e])),
        -4 => format!("unknown unit suffix: {}", py_repr_str(&text[s..e])),
        -5 => format!("unknown model unit: {}", py_repr_str(model.unwrap())),
        -7 => format!("number input exceeds {LIMIT} characters"),
        -8 => format!("number outside finite range: {}", py_repr_str(&text[s..e])),
        other => panic!("unexpected numparse error code {other}"),
    }
}

#[test]
fn documented_bare_numbers_and_lengths_from_test_numparse() {
    assert_eq!(narwhal_pure_core::narwhal_pure_core_abi_version(), 1);
    assert_eq!(narwhal_pure_core_parse_abi(), 2);
    assert_eq!(size_of::<Reply>(), 24);

    // Bare numbers (spike/test_numparse.py)
    let ok_bare: &[(&str, f64)] = &[
        ("123", 123.0),
        ("123.456", 123.456),
        ("0.456", 0.456),
        (".456", 0.456),
        ("-1.23456e10", -1.23456e10),
        ("1.23456E10", 1.23456e10),
        ("5/16", 5.0 / 16.0),
        ("1-3/4", 1.75),
        ("+123", 123.0),
        ("-123", -123.0),
        ("-5/16", -(5.0 / 16.0)),
    ];
    for &(text, expected) in ok_bare {
        let r = call_parse(&u32s(text), None, 151);
        assert_eq!(r.code, 0, "{text:?}: {r:?}");
        assert!((r.value - expected).abs() < 1e-9, "{text:?}: {}", r.value);
    }

    for &bad in &["1-3", "1/0", "5/", "abc", "", "1 3"] {
        let r = call_parse(&u32s(bad), None, 151);
        assert!(r.code < 0, "{bad:?} should fail, got {r:?}");
    }

    // Lengths with units (spike/test_numparse.py)
    let ok_len: &[(&str, &str, f64)] = &[
        ("1.235millimeters", "Millimeters", 1.235),
        ("-1.234cm", "Millimeters", -12.34),
        ("27cm", "Meters", 0.27),
        ("+16'5\"", "Millimeters", 5003.8),
        ("1'2-3/4\"", "Millimeters", 304.8 + 2.75 * 25.4),
        ("42", "Meters", 42.0),
        ("42", "Millimeters", 42.0),
        ("10m", "Millimeters", 10000.0),
        ("2km", "Meters", 2000.0),
        ("1000um", "Millimeters", 1.0),
        ("1in", "Millimeters", 25.4),
        ("1ft", "Millimeters", 304.8),
        ("1yd", "Millimeters", 914.4),
        ("1mi", "Millimeters", 1609344.0),
        ("5CM", "Millimeters", 50.0),
        ("27cm", "meters", 0.27),
        ("1'6\"", "Feet", 1.5),
    ];
    for &(text, unit, expected) in ok_len {
        let r = call_parse(&u32s(text), Some(&u32s(unit)), 151);
        assert_eq!(r.code, 0, "{text:?} ({unit}): {r:?}");
        assert!(
            (r.value - expected).abs() < 1e-9,
            "{text:?} ({unit}): got {}, expected {expected}",
            r.value
        );
    }

    for &(text, unit) in &[
        ("5xyz", "Millimeters"),
        ("10", "Furlongs"),
        ("16'5", "Millimeters"),
    ] {
        let r = call_parse(&u32s(text), Some(&u32s(unit)), 151);
        assert!(r.code < 0, "{text:?} ({unit}) should fail, got {r:?}");
    }
}

#[test]
fn invalid_inputs_finite_policy_surrogates_and_direct_ffi_bounds() {
    for &text in &["1e999", &"9".repeat(400), "1e308km"] {
        let r = call_parse(&u32s(text), Some(&u32s("Millimeters")), 151);
        assert_eq!(r.code, -8, "{text:?} expected RANGE (-8), got {r:?}");
    }

    let long = vec![b'1' as u32; 4097];
    let r = call_parse(&long, None, 151);
    assert_eq!(r.code, -7);

    let neg_zero = call_parse(&u32s("-0"), None, 151);
    assert_eq!(neg_zero.code, 0);
    assert_eq!(neg_zero.value.to_bits(), (-0.0f64).to_bits());

    let r = call_parse(&u32s(""), Some(&u32s("bad")), 151);
    assert_eq!(
        format_error(&u32s(""), Some(&u32s("bad")), &r),
        "unknown model unit: 'bad'"
    );

    let r = call_parse(&u32s(" "), Some(&u32s("bad")), 151);
    assert_eq!(
        format_error(&u32s(" "), Some(&u32s("bad")), &r),
        "no spaces are permitted in a number"
    );

    let r = call_parse(&u32s(" "), Some(&[0xd800]), 151);
    assert_eq!(
        format_error(&u32s(" "), Some(&[0xd800]), &r),
        "no spaces are permitted in a number"
    );

    let r = call_parse(&u32s("1"), Some(&[0xd800]), 151);
    assert_eq!(
        format_error(&u32s("1"), Some(&[0xd800]), &r),
        "unknown model unit: '\\ud800'"
    );

    // Direct FFI bounds (migrated from test_numparse_owned.py::test_direct_ffi_bounds_and_output)
    let mut out = Reply {
        value: 7.0,
        ..Reply::default()
    };
    unsafe {
        assert_eq!(
            narwhal_pure_core_parse_v2(
                std::ptr::null(),
                1,
                std::ptr::null(),
                0,
                0,
                160,
                &mut out,
                24,
            ),
            1
        );
        assert_eq!(out.value, 0.0);
        assert_eq!(
            narwhal_pure_core_parse_v2(
                std::ptr::null(),
                4097,
                std::ptr::null(),
                0,
                0,
                160,
                &mut out,
                24,
            ),
            0
        );
        assert_eq!(out.code, -7);
        assert_eq!(
            narwhal_pure_core_parse_v2(
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                0,
                999,
                &mut out,
                24,
            ),
            2
        );
        assert_eq!(
            narwhal_pure_core_parse_v2(
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                0,
                160,
                &mut out,
                23,
            ),
            1
        );
    }
}

#[test]
fn exact_large_fraction_ties_to_even_and_subnormals() {
    // Exact boundary cases migrated from test_numparse_owned.py::test_exact_large_fraction_rounding.
    let two_53 = (1u64 << 53).to_string();
    let two_53_p1 = ((1u64 << 53) + 1).to_string();
    let two_53_p3 = ((1u64 << 53) + 3).to_string();

    // 2^1074 and 2^1075 computed independently as decimal strings via repeated doubling.
    fn pow2_decimal(exp: usize) -> String {
        let mut digits = vec![1u8];
        for _ in 0..exp {
            let mut carry = 0u8;
            for d in &mut digits {
                let v = *d * 2 + carry;
                *d = v % 10;
                carry = v / 10;
            }
            if carry > 0 {
                digits.push(carry);
            }
        }
        digits
            .into_iter()
            .rev()
            .map(|d| (b'0' + d) as char)
            .collect()
    }
    let two_1074 = pow2_decimal(1074);
    let two_1075 = pow2_decimal(1075);

    let exact_cases: &[(&str, f64)] = &[
        // (2^53 + 1) / 2^53 -> ties to even = 1.0
        (&format!("{two_53_p1}/{two_53}"), 1.0),
        // (2^53 + 3) / 2^53 -> ties to even = 1.0 + 2 ulp
        (
            &format!("{two_53_p3}/{two_53}"),
            f64::from_bits(1.0f64.to_bits() + 2),
        ),
        // 1 / 2^1075 -> exact half of min subnormal -> ties to even = 0.0
        (&format!("1/{two_1075}"), 0.0),
        // 3 / 2^1075 -> 1.5 * min subnormal -> ties to even = 2 * min subnormal
        (&format!("3/{two_1075}"), f64::from_bits(2)),
        // 1 / 2^1074 -> min positive subnormal
        (&format!("1/{two_1074}"), f64::from_bits(1)),
    ];
    for &(expr, expected) in exact_cases {
        let r = call_parse(&u32s(expr), None, 151);
        assert_eq!(r.code, 0, "{expr}: {r:?}");
        assert_eq!(
            r.value.to_bits(),
            expected.to_bits(),
            "{expr}: got {:016x}, expected {:016x}",
            r.value.to_bits(),
            expected.to_bits()
        );
    }
}

// Minimal self-contained JSON decoder for spike/fixtures/numparse_golden.json
// (preserves unpaired surrogates in JSON \uXXXX escapes as u32 code points).
struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }
    fn peek(&mut self) -> u8 {
        self.skip_ws();
        self.bytes[self.pos]
    }
    fn expect(&mut self, b: u8) {
        self.skip_ws();
        assert_eq!(
            self.bytes[self.pos], b,
            "expected '{}' at byte {}",
            b as char, self.pos
        );
        self.pos += 1;
    }
    fn parse_hex4(&mut self) -> u32 {
        let slice = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).unwrap();
        self.pos += 4;
        u32::from_str_radix(slice, 16).unwrap()
    }
    fn parse_string_u32(&mut self) -> Vec<u32> {
        self.expect(b'"');
        let mut out = Vec::new();
        while self.bytes[self.pos] != b'"' {
            let b = self.bytes[self.pos];
            if b == b'\\' {
                self.pos += 1;
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push(b'"' as u32),
                    b'\\' => out.push(b'\\' as u32),
                    b'/' => out.push(b'/' as u32),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'n' => out.push(b'\n' as u32),
                    b'r' => out.push(b'\r' as u32),
                    b't' => out.push(b'\t' as u32),
                    b'u' => {
                        let first = self.parse_hex4();
                        if (0xd800..=0xdbff).contains(&first)
                            && self.pos + 2 <= self.bytes.len()
                            && self.bytes[self.pos] == b'\\'
                            && self.bytes[self.pos + 1] == b'u'
                        {
                            let saved = self.pos;
                            self.pos += 2;
                            let second = self.parse_hex4();
                            if (0xdc00..=0xdfff).contains(&second) {
                                let cp = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
                                out.push(cp);
                            } else {
                                self.pos = saved;
                                out.push(first);
                            }
                        } else {
                            out.push(first);
                        }
                    }
                    other => panic!("unexpected escape \\{}", other as char),
                }
            } else {
                let s = std::str::from_utf8(&self.bytes[self.pos..]).unwrap();
                let ch = s.chars().next().unwrap();
                out.push(ch as u32);
                self.pos += ch.len_utf8();
            }
        }
        self.pos += 1; // closing '"'
        out
    }
    fn parse_string(&mut self) -> String {
        self.parse_string_u32()
            .into_iter()
            .map(|cp| char::from_u32(cp).unwrap())
            .collect()
    }
    fn parse_null(&mut self) {
        self.skip_ws();
        assert_eq!(&self.bytes[self.pos..self.pos + 4], b"null");
        self.pos += 4;
    }
    fn parse_opt_string_u32(&mut self) -> Option<Vec<u32>> {
        if self.peek() == b'n' {
            self.parse_null();
            None
        } else {
            Some(self.parse_string_u32())
        }
    }
    fn parse_opt_string(&mut self) -> Option<String> {
        if self.peek() == b'n' {
            self.parse_null();
            None
        } else {
            Some(self.parse_string())
        }
    }
    fn parse_opt_f64(&mut self) -> Option<f64> {
        if self.peek() == b'n' {
            self.parse_null();
            None
        } else {
            let start = self.pos;
            while self.pos < self.bytes.len()
                && !matches!(
                    self.bytes[self.pos],
                    b',' | b']' | b'}' | b' ' | b'\n' | b'\r'
                )
            {
                self.pos += 1;
            }
            let s = std::str::from_utf8(&self.bytes[start..self.pos]).unwrap();
            Some(s.parse::<f64>().unwrap())
        }
    }
}

#[test]
fn frozen_numparse_golden_json_all_rows_unicode_151_and_160() {
    let raw = include_bytes!("../../../spike/fixtures/numparse_golden.json");
    let mut cur = JsonCursor::new(raw);
    cur.expect(b'{');
    let mut checked_151 = 0usize;
    let mut checked_160 = 0usize;

    loop {
        if cur.peek() == b'}' {
            break;
        }
        let version = cur.parse_string();
        let unicode = match version.as_str() {
            "15.1.0" => 151u32,
            "16.0.0" => 160u32,
            other => panic!("unexpected Unicode version key {other:?}"),
        };
        cur.expect(b':');
        cur.expect(b'[');
        let mut count = 0usize;
        while cur.peek() != b']' {
            cur.expect(b'[');
            let text = cur.parse_string_u32();
            cur.expect(b',');
            let model = cur.parse_opt_string_u32();
            cur.expect(b',');
            cur.expect(b'[');
            let want_val = cur.parse_opt_f64();
            cur.expect(b',');
            let want_err = cur.parse_opt_string();
            cur.expect(b']');
            cur.expect(b']');

            let reply = call_parse(&text, model.as_deref(), unicode);
            match (want_val, want_err) {
                (Some(expected), None) => {
                    assert_eq!(reply.code, 0, "v={version} row={count} reply={reply:?}");
                    assert_eq!(
                        reply.value.to_bits(),
                        expected.to_bits(),
                        "v={version} row={count}: got {} ({:016x}) != expected {} ({:016x})",
                        reply.value,
                        reply.value.to_bits(),
                        expected,
                        expected.to_bits()
                    );
                }
                (None, Some(expected_err)) => {
                    assert!(reply.code < 0, "v={version} row={count} expected error");
                    let got_err = format_error(&text, model.as_deref(), &reply);
                    assert_eq!(got_err, expected_err, "v={version} row={count}");
                }
                other => panic!("invalid golden outcome {other:?}"),
            }
            count += 1;
            if cur.peek() == b',' {
                cur.pos += 1;
            }
        }
        cur.expect(b']');
        if unicode == 151 {
            checked_151 = count;
        } else {
            checked_160 = count;
        }
        if cur.peek() == b',' {
            cur.pos += 1;
        }
    }
    cur.expect(b'}');
    assert_eq!(checked_151, 2544);
    assert_eq!(checked_160, 2624);
}
