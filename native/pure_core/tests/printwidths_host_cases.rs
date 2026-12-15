//! Host/contract test cases retired from `spike/test_printwidths_contract.py`,
//! `spike/test_printwidths_owned.py`, and `spike/portfolio_review/test_metadata.py`
//! into `pure_core` Rust tests.

use narwhal_pure_core::printwidths::widths_from_text;

#[test]
fn standard_14_width_fixture_sorted_unique_no_warnings() {
    let fixture = "; Standard widths\n0.13\n0.18\n0.25\n0.30\n0.35\n0.50\n\
                   0.60\n0.70\n0.80\n0.90\n1.00\n1.20\n1.40\n2.00\n";
    let report = widths_from_text(fixture);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(
        report.widths,
        vec![0.13, 0.18, 0.25, 0.30, 0.35, 0.50, 0.60, 0.70, 0.80, 0.90, 1.00, 1.20, 1.40, 2.00]
    );
}

#[test]
fn comments_and_blank_lines_ignored() {
    let r1 = widths_from_text("; comment\n// another\n0.13\n0.18\n");
    assert_eq!(r1.widths, vec![0.13, 0.18]);
    assert!(r1.warnings.is_empty());

    let r2 = widths_from_text("\n   \n0.13\n\t\n0.18\n");
    assert_eq!(r2.widths, vec![0.13, 0.18]);
    assert!(r2.warnings.is_empty());

    let r3 = widths_from_text("   // indented comment\n  ; also a comment\n0.13\n");
    assert_eq!(r3.widths, vec![0.13]);
    assert!(r3.warnings.is_empty());

    let r4 = widths_from_text("; comment\n// another\n\n   \t\n0.13\n");
    assert_eq!(r4.widths, vec![0.13]);
    assert!(r4.warnings.is_empty());
}

#[test]
fn sorted_and_deduplicated() {
    let r = widths_from_text("2.00\n0.13\n1.00\n0.13\n1.00\n");
    assert_eq!(r.widths, vec![0.13, 1.0, 2.0]);
    assert!(r.warnings.is_empty());
}

#[test]
fn zero_negative_inf_nan_exact_warnings() {
    let r1 = widths_from_text("0\n-0.5\n0.0\n0.13\n");
    assert_eq!(r1.widths, vec![0.13]);
    assert_eq!(
        r1.warnings,
        vec![
            "line 1: 0.0 is not a finite number larger than 0",
            "line 2: -0.5 is not a finite number larger than 0",
            "line 3: 0.0 is not a finite number larger than 0",
        ]
    );

    let r2 = widths_from_text("inf\nnan\n0.13\n");
    assert_eq!(r2.widths, vec![0.13]);
    assert_eq!(
        r2.warnings,
        vec![
            "line 1: inf is not a finite number larger than 0",
            "line 2: nan is not a finite number larger than 0",
        ]
    );
}

#[test]
fn non_number_two_numbers_and_trailing_semicolon_exact_repr() {
    let r1 = widths_from_text("0.13\nabc\n0.18\n");
    assert_eq!(r1.widths, vec![0.13, 0.18]);
    assert_eq!(r1.warnings, vec!["line 2: 'abc' is not a number"]);

    let r2 = widths_from_text("0.13\n0.13 0.18\n0.25\n");
    assert_eq!(r2.widths, vec![0.13, 0.25]);
    assert_eq!(r2.warnings, vec!["line 2: '0.13 0.18' is not a number"]);

    let r3 = widths_from_text("0.13;\n0.18\n");
    assert_eq!(r3.widths, vec![0.18]);
    assert_eq!(r3.warnings, vec!["line 1: '0.13;' is not a number"]);

    let r4 = widths_from_text("0.13\nabc\n0.13 0.18\n0.25\n");
    assert_eq!(r4.widths, vec![0.13, 0.25]);
    assert_eq!(
        r4.warnings,
        vec![
            "line 2: 'abc' is not a number",
            "line 3: '0.13 0.18' is not a number",
        ]
    );
}

#[test]
fn unicode_digits_and_junk_exact_repr() {
    let r = widths_from_text("\u{0661}\u{0663}\n\u{03b1}\u{03b2}\u{03b3}\n0.13\n");
    assert_eq!(r.widths, vec![0.13, 13.0]);
    assert_eq!(
        r.warnings,
        vec!["line 2: '\u{03b1}\u{03b2}\u{03b3}' is not a number"]
    );
}

#[test]
fn empty_bom_linebreaks_underscores_and_infinity() {
    let empty = widths_from_text("");
    assert!(empty.widths.is_empty() && empty.warnings.is_empty());

    let bom = widths_from_text("\u{feff}0.5");
    assert!(bom.widths.is_empty());
    assert_eq!(bom.warnings, vec!["line 1: '\\ufeff0.5' is not a number"]);

    let crlf = widths_from_text(";comment\r\n0.5\r0.5\rNaN");
    assert_eq!(crlf.widths, vec![0.5]);
    assert_eq!(
        crlf.warnings,
        vec!["line 4: nan is not a finite number larger than 0"]
    );

    let mixed = widths_from_text("1_0\n\u{0661}.\u{0665}\nInfinity");
    assert_eq!(mixed.widths, vec![1.5, 10.0]);
    assert_eq!(
        mixed.warnings,
        vec!["line 3: inf is not a finite number larger than 0"]
    );

    let unicode_breaks = widths_from_text("2\x1c1\u{2028}\u{00a0}0.5\u{00a0}\n0\nbad");
    assert_eq!(unicode_breaks.widths, vec![0.5, 1.0, 2.0]);
    assert_eq!(
        unicode_breaks.warnings,
        vec![
            "line 4: 0.0 is not a finite number larger than 0",
            "line 5: 'bad' is not a number",
        ]
    );
}

#[test]
fn large_input_within_1mib_parses_identically() {
    let body = "0.13\n0.18\n".repeat(25_000);
    let r = widths_from_text(&body);
    assert_eq!(r.widths, vec![0.13, 0.18]);
    assert!(r.warnings.is_empty());
}

#[cfg(feature = "c-abi")]
#[test]
fn printwidths_c_abi_packed_decode_short_buffer_and_bounds() {
    extern "C" {
        fn narwhal_pure_core_printwidths(
            input: *const u8,
            length: usize,
            output: *mut u8,
            capacity: usize,
            needed: *mut usize,
        ) -> i32;
    }

    fn decode_report(buf: &[u8]) -> (Vec<f64>, Vec<String>) {
        let mut pos = 0usize;
        let w_count = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let mut widths = Vec::with_capacity(w_count);
        for _ in 0..w_count {
            widths.push(f64::from_le_bytes(buf[pos..pos + 8].try_into().unwrap()));
            pos += 8;
        }
        let warn_count = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let mut warnings = Vec::with_capacity(warn_count);
        for _ in 0..warn_count {
            let len = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            warnings.push(String::from_utf8(buf[pos..pos + len].to_vec()).unwrap());
            pos += len;
        }
        assert_eq!(pos, buf.len());
        (widths, warnings)
    }

    // 1-byte input
    let one = b"7";
    let mut needed = 0usize;
    let mut out = vec![0u8; 64];
    unsafe {
        assert_eq!(
            narwhal_pure_core_printwidths(
                one.as_ptr(),
                one.len(),
                out.as_mut_ptr(),
                out.len(),
                &mut needed
            ),
            0
        );
    }
    assert_eq!(decode_report(&out[..needed]), (vec![7.0], vec![]));

    // Size query + short buffer + full decode
    let sample = b"2\n1\n2\nNaN\nabc\n";
    let mut sentinel = [0x55u8; 256];
    unsafe {
        assert_eq!(
            narwhal_pure_core_printwidths(
                sample.as_ptr(),
                sample.len(),
                sentinel.as_mut_ptr(),
                0,
                &mut needed
            ),
            1
        );
        assert!(needed > 20);
        assert!(sentinel.iter().all(|&b| b == 0x55));

        assert_eq!(
            narwhal_pure_core_printwidths(
                sample.as_ptr(),
                sample.len(),
                sentinel.as_mut_ptr(),
                needed - 1,
                &mut needed
            ),
            1
        );
        assert!(sentinel.iter().all(|&b| b == 0x55));

        assert_eq!(
            narwhal_pure_core_printwidths(
                sample.as_ptr(),
                sample.len(),
                sentinel.as_mut_ptr(),
                sentinel.len(),
                &mut needed
            ),
            0
        );
    }
    assert_eq!(
        decode_report(&sentinel[..needed]),
        (
            vec![1.0, 2.0],
            vec![
                "line 4: nan is not a finite number larger than 0".to_string(),
                "line 5: 'abc' is not a number".to_string(),
            ]
        )
    );

    // Over 1 MiB input bound refused with -1
    let oversized = vec![b'1'; 1024 * 1024 + 1];
    unsafe {
        assert_eq!(
            narwhal_pure_core_printwidths(
                oversized.as_ptr(),
                oversized.len(),
                sentinel.as_mut_ptr(),
                sentinel.len(),
                &mut needed
            ),
            -1
        );
        // Invalid UTF-8 and null pointer refusals
        assert_eq!(
            narwhal_pure_core_printwidths(
                [0xff].as_ptr(),
                1,
                sentinel.as_mut_ptr(),
                sentinel.len(),
                &mut needed
            ),
            -1
        );
        assert_eq!(
            narwhal_pure_core_printwidths(
                std::ptr::null(),
                1,
                sentinel.as_mut_ptr(),
                sentinel.len(),
                &mut needed
            ),
            -1
        );
        assert_eq!(
            narwhal_pure_core_printwidths(
                sample.as_ptr(),
                sample.len(),
                sentinel.as_mut_ptr(),
                sentinel.len(),
                std::ptr::null_mut()
            ),
            -1
        );
    }
}
