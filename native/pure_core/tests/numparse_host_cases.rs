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

    // Deterministic multi-hundred-bit large-fraction exact IEEE-754 ties-to-even rounding
    // (migrated from spike/test_numparse_owned.py::test_exact_large_fraction_rounding).
    // Independent binary big-int oracle: converts a/b (both up to 1800 bits) directly to f64.
    fn big_bit_len(limbs: &[u64]) -> usize {
        for (i, &w) in limbs.iter().enumerate().rev() {
            if w != 0 {
                return i * 64 + (64 - w.leading_zeros() as usize);
            }
        }
        0
    }
    fn big_shl(limbs: &[u64], shift: usize) -> Vec<u64> {
        let words = shift / 64;
        let bits = shift % 64;
        let mut out = vec![0u64; words];
        let mut carry = 0u64;
        for &w in limbs {
            out.push((w << bits) | carry);
            carry = if bits == 0 { 0 } else { w >> (64 - bits) };
        }
        if carry != 0 {
            out.push(carry);
        }
        while out.len() > 1 && out.last() == Some(&0) {
            out.pop();
        }
        out
    }
    fn big_cmp(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
        let al = a.iter().rposition(|&w| w != 0).map_or(0, |i| i + 1);
        let bl = b.iter().rposition(|&w| w != 0).map_or(0, |i| i + 1);
        al.cmp(&bl)
            .then_with(|| a[..al].iter().rev().cmp(b[..bl].iter().rev()))
    }
    fn big_sub_in_place(a: &mut [u64], b: &[u64]) {
        let mut borrow = 0u128;
        for (i, slot) in a.iter_mut().enumerate() {
            let rhs = u128::from(*b.get(i).unwrap_or(&0)) + borrow;
            let lhs = u128::from(*slot);
            if lhs >= rhs {
                *slot = (lhs - rhs) as u64;
                borrow = 0;
            } else {
                *slot = ((1u128 << 64) + lhs - rhs) as u64;
                borrow = 1;
            }
        }
        assert_eq!(borrow, 0);
    }
    fn big_div_u64_rem_nonzero(num: &[u64], den: &[u64]) -> (u64, Vec<u64>) {
        // Quotient is guaranteed < 2^54 (at most 54 bits) by exponent scaling.
        let mut rem = num.to_vec();
        let mut q = 0u64;
        let shift_max = big_bit_len(num).saturating_sub(big_bit_len(den));
        for bit in (0..=shift_max).rev() {
            let shifted = big_shl(den, bit);
            if big_cmp(&rem, &shifted) != std::cmp::Ordering::Less {
                big_sub_in_place(&mut rem, &shifted);
                q |= 1u64 << bit;
            }
        }
        (q, rem)
    }
    fn big_ratio_to_f64(a: &[u64], b: &[u64]) -> Option<f64> {
        let ab = big_bit_len(a);
        let bb = big_bit_len(b);
        if ab == 0 {
            return Some(0.0);
        }
        // Estimate floor(log2(a/b)) in [ab - bb - 1, ab - bb].
        let mut exp = (ab as isize) - (bb as isize);
        let cmp = if exp >= 0 {
            big_cmp(a, &big_shl(b, exp as usize))
        } else {
            big_cmp(&big_shl(a, (-exp) as usize), b)
        };
        if cmp == std::cmp::Ordering::Less {
            exp -= 1;
        }
        if exp > 1023 {
            return None; // overflow
        }
        if exp < -1075 {
            return Some(0.0);
        }
        // Number of mantissa bits to extract: 53 for normal, fewer for subnormal.
        let shift = if exp >= -1022 { 52 - exp } else { 1074 };
        let (num, den) = if shift >= 0 {
            (big_shl(a, shift as usize), b.to_vec())
        } else {
            (a.to_vec(), big_shl(b, (-shift) as usize))
        };
        let (mut sig, rem) = big_div_u64_rem_nonzero(&num, &den);
        // Ties-to-even rounding: compare 2*rem vs den.
        let twice_rem = big_shl(&rem, 1);
        let round_up = match big_cmp(&twice_rem, &den) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Equal => (sig & 1) == 1,
            std::cmp::Ordering::Less => false,
        };
        if round_up {
            sig += 1;
        }
        if exp >= -1022 {
            let mut biased = (exp + 1023) as u64;
            if sig == (1u64 << 53) {
                sig >>= 1;
                biased += 1;
                if biased >= 2047 {
                    return None; // rounded to infinity
                }
            }
            Some(f64::from_bits((biased << 52) | (sig & ((1u64 << 52) - 1))))
        } else if sig >= (1u64 << 52) {
            // Rounded up from max subnormal to min normal.
            Some(f64::from_bits(1u64 << 52))
        } else {
            Some(f64::from_bits(sig))
        }
    }
    fn big_to_decimal(limbs: &[u64]) -> String {
        if big_bit_len(limbs) == 0 {
            return "0".to_owned();
        }
        let mut cur = limbs.to_vec();
        let mut chunks = Vec::new();
        while big_bit_len(&cur) > 0 {
            let mut rem = 0u128;
            for w in cur.iter_mut().rev() {
                let v = (rem << 64) | u128::from(*w);
                *w = (v / 1_000_000_000) as u64;
                rem = v % 1_000_000_000;
            }
            chunks.push(rem as u32);
        }
        let mut out = chunks.pop().unwrap().to_string();
        for c in chunks.into_iter().rev() {
            out.push_str(&format!("{c:09}"));
        }
        out
    }

    // SplitMix64 PRNG (seed 8072, matching test_numparse_owned.py).
    fn next_u64(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn rand_big(state: &mut u64, bits: usize) -> Vec<u64> {
        let words = bits.div_ceil(64);
        let mut limbs = vec![0u64; words];
        for w in &mut limbs {
            *w = next_u64(state);
        }
        let rem = bits % 64;
        if rem != 0 {
            *limbs.last_mut().unwrap() &= (1u64 << rem) - 1;
        }
        limbs
    }

    let mut state = 8072u64;
    let mut checked_large = 0usize;
    for _ in 0..300 {
        let abits = 1 + (next_u64(&mut state) as usize % 1799);
        let bbits = 1 + (next_u64(&mut state) as usize % 1799);
        let a = rand_big(&mut state, abits);
        let mut b = rand_big(&mut state, bbits);
        if big_bit_len(&b) == 0 {
            b[0] = 1;
        }
        let Some(want) = big_ratio_to_f64(&a, &b) else {
            continue;
        };
        let expr = format!("{}/{}", big_to_decimal(&a), big_to_decimal(&b));
        let r = call_parse(&u32s(&expr), None, 151);
        assert_eq!(r.code, 0, "{expr}: {r:?}");
        assert_eq!(
            r.value.to_bits(),
            want.to_bits(),
            "large fraction mismatch for {abits}b/{bbits}b: got {:016x}, expected {:016x}",
            r.value.to_bits(),
            want.to_bits()
        );
        checked_large += 1;
    }
    assert!(
        checked_large >= 200,
        "too few finite large fractions: {checked_large}"
    );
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
fn frozen_numparse_golden_json_all_rows_unicode_151_and_160() {
    const DIGEST: &str = "9016730b186ee2f394449b0eaa0c6761c7b5b101b66e89331f005ca0ab2203dd";
    let raw = include_bytes!("../../../spike/fixtures/numparse_golden.json");
    let lf_bytes: Vec<u8> = raw.iter().copied().filter(|&b| b != b'\r').collect();
    assert_eq!(sha256_hex(&lf_bytes), DIGEST);
    let mut cur = JsonCursor::new(&lf_bytes);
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
