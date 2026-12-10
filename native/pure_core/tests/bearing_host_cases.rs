//! Migrated surveyor-bearing behaviour, error-span, OURS safety-bound, and direct C ABI
//! tests from retired Python suites (`spike/test_bearing.py`, `spike/test_bearing_owned.py`,
//! and computational cases from `spike/test_native_bearing.py`).
//!
//! All calls exercise the real C ABI (`narwhal_pure_core_bearing_v2`).
use narwhal_pure_core::bearing_owned::{
    narwhal_pure_core_bearing_abi2, narwhal_pure_core_bearing_v2, Reply, ANGLE, BEARING, QUADRANT,
    SURVEYOR,
};
use std::mem::size_of;

fn u32s(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn call_bearing(text: &str, mode: u32) -> Reply {
    let input = u32s(text);
    let mut out = Reply {
        code: u32::MAX,
        reserved: u32::MAX,
        value: f64::NAN,
        distance: f64::NAN,
        start: u32::MAX,
        end: u32::MAX,
    };
    let rc = unsafe {
        narwhal_pure_core_bearing_v2(
            input.as_ptr(),
            input.len(),
            mode,
            151,
            &mut out,
            size_of::<Reply>(),
        )
    };
    assert_eq!(rc, 0, "bearing ABI rc={rc} for {text:?} mode={mode}");
    assert_eq!(out.reserved, 0, "reserved nonzero for {text:?}");
    out
}

fn span_of(text: &str, reply: &Reply) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars[reply.start as usize..reply.end as usize]
        .iter()
        .collect()
}

#[test]
fn documented_quadrants_dms_unicode_and_surveyor_examples() {
    assert_eq!(narwhal_pure_core::narwhal_pure_core_abi_version(), 1);
    assert_eq!(narwhal_pure_core_bearing_abi2(), 2);
    assert_eq!(size_of::<Reply>(), 32);

    let dms = 30.0 + 22.0 / 60.0 + 54.43 / 3600.0;
    let long_bearing = format!("{}N30E", " ".repeat(124));
    let long_zero_bearing = format!("N{}E", "0".repeat(4093));

    let valid_bearing: &[(&str, f64)] = &[
        ("N0E", 90.0),
        ("N90E", 0.0),
        ("N90W", 180.0),
        ("S0W", 270.0),
        ("S90E", 0.0),
        ("n30e", 60.0),
        ("n30w", 120.0),
        ("s30e", 300.0),
        ("s30w", 240.0),
        ("N45W", 135.0),
        ("S45W", 225.0),
        ("S45E", 315.0),
        ("N30W", 120.0),
        ("N30.5E", 59.5),
        ("N 30 E", 60.0),
        ("S 45 W", 225.0),
        ("N30d22'W", 120.36666666666667),
        ("N30d22'54.43\"W", 90.0 + dms),
        // Unicode & DMS edge cases (test_native_bearing.py::EXTRA_BEARING)
        ("\u{017f}30E", 300.0),
        ("\u{2003}N\u{0663}\u{0660}E\u{0085}", 60.0),
        ("N30d22'\"W", 120.36666666666667),
        (&long_bearing, 60.0),
        (&long_zero_bearing, 90.0),
    ];
    for &(text, expected) in valid_bearing {
        let r = call_bearing(text, 0);
        assert_eq!(r.code, 0, "{text:?}: {r:?}");
        assert_eq!(
            r.value.to_bits(),
            expected.to_bits(),
            "{text:?}: got {} != {expected}",
            r.value
        );
        assert_eq!(r.distance.to_bits(), 0.0f64.to_bits());
        assert_eq!((r.start, r.end), (0, 0));
    }

    let long_zero_surveyor = format!("1<N{}E", "0".repeat(4091));
    let valid_surveyor: &[(&str, f64, f64)] = &[
        ("11<N30d22'54.43\"W", 11.0, 90.0 + dms),
        ("5<N45E", 5.0, 45.0),
        ("2.5<S30W", 2.5, 240.0),
        ("-2<S30W", -2.0, 240.0),
        ("1<N30E\n", 1.0, 60.0),
        (&long_zero_surveyor, 1.0, 90.0),
    ];
    for &(text, dist, angle) in valid_surveyor {
        let r = call_bearing(text, 1);
        assert_eq!(r.code, 0, "{text:?}: {r:?}");
        assert_eq!(r.distance.to_bits(), dist.to_bits(), "{text:?}: distance");
        assert_eq!(r.value.to_bits(), angle.to_bits(), "{text:?}: angle");
        assert_eq!((r.start, r.end), (0, 0));
    }
}

#[test]
fn documented_rejections_and_exact_error_spans() {
    // Bearing rejections (mode 0): (input, code, expected_span)
    let bearing_errors: &[(&str, u32, &str)] = &[
        ("E30N", BEARING, "E30N"),
        ("N30", BEARING, "N30"),
        ("30W", BEARING, "30W"),
        ("N-5E", ANGLE, "-5"),
        ("NabcE", ANGLE, "abc"),
        ("N30wE", BEARING, "N30wE"),
        ("N E", ANGLE, " "),
        ("", BEARING, ""),
        ("N\nE", ANGLE, "\n"),
        ("N  bad  E", ANGLE, "bad  "),
    ];
    for &(text, code, expected_span) in bearing_errors {
        let r = call_bearing(text, 0);
        assert_eq!(r.code, code, "{text:?}: {r:?}");
        assert_eq!(span_of(text, &r), expected_span, "{text:?}: span");
    }

    // Quadrant > 90 rejection (mode 0 and mode 1)
    for &(mode, text) in &[(0, "N95E"), (1, "5<N95E")] {
        let r = call_bearing(text, mode);
        assert_eq!(r.code, QUADRANT, "{text:?}: {r:?}");
        assert_eq!(r.value, 95.0, "{text:?}: offending angle");
        assert_eq!(r.distance, 0.0);
    }

    // Surveyor rejections (mode 1)
    let surveyor_errors: &[(&str, u32, &str)] = &[
        ("5<E30N", BEARING, "E30N"),
        ("5<N30", BEARING, "N30"),
        ("5<30W", BEARING, "30W"),
        ("N30E", SURVEYOR, "N30E"),
        ("11<", SURVEYOR, "11<"),
        ("", SURVEYOR, ""),
        ("1<N30E\n\n", SURVEYOR, "1<N30E\n\n"),
        ("1<\n ", BEARING, " "),
        ("1< N bad E  ", ANGLE, "bad "),
    ];
    for &(text, code, expected_span) in surveyor_errors {
        let r = call_bearing(text, 1);
        assert_eq!(r.code, code, "{text:?}: {r:?}");
        assert_eq!(span_of(text, &r), expected_span, "{text:?}: span");
    }
}

#[test]
fn ours_safety_bounds_and_direct_abi_protocol() {
    // OURS safety bounds (migrated from test_bearing_owned.py::test_ours_safety)
    let too_long = "x".repeat(4097);
    for mode in [0u32, 1u32] {
        let r = call_bearing(&too_long, mode);
        assert_eq!(r.code, 5, "mode {mode} >4096 must return BOUND (5)");
        let nonfinite = if mode == 1 {
            format!("{}<N30E", "9".repeat(400))
        } else {
            format!("N{}E", "9".repeat(400))
        };
        let r = call_bearing(&nonfinite, mode);
        assert_eq!(r.code, 6, "mode {mode} nonfinite must return RANGE (6)");
    }

    // Direct C ABI protocol checks (migrated from test_bearing_owned.py::test_required_and_protocol)
    let mut reply = Reply {
        code: 99,
        ..Reply::default()
    };
    unsafe {
        assert_eq!(
            narwhal_pure_core_bearing_v2(std::ptr::null(), 1, 0, 151, &mut reply, 32),
            2
        );
        assert_eq!(reply.code, 0);
        assert_eq!(
            narwhal_pure_core_bearing_v2(std::ptr::null(), 0, 2, 151, &mut reply, 32),
            2
        );
        assert_eq!(
            narwhal_pure_core_bearing_v2(std::ptr::null(), 0, 0, 160, &mut reply, 32),
            2
        );
        assert_eq!(
            narwhal_pure_core_bearing_v2(std::ptr::null(), 0, 0, 151, std::ptr::null_mut(), 32),
            1
        );
        assert_eq!(
            narwhal_pure_core_bearing_v2(std::ptr::null(), 0, 0, 151, &mut reply, 31),
            1
        );
        assert_eq!(
            narwhal_pure_core_bearing_v2(std::ptr::null(), 4097, 0, 151, &mut reply, 32),
            0
        );
        assert_eq!(reply.code, 5);
        let unaligned = (&reply as *const Reply as *const u8).add(1).cast::<u32>();
        assert_eq!(
            narwhal_pure_core_bearing_v2(unaligned, 1, 0, 151, &mut reply, 32),
            2
        );
    }
}
