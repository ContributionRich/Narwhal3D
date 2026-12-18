//! Migrated coordinate parsing, prefix, polar/spherical, scalar/angle, error-contract,
//! and OURS finite-safety tests from retired Python suites (`spike/test_coords.py`,
//! `spike/test_coords_owned.py`, and computational cases from `spike/test_native_coords.py`).
//!
//! All calls exercise the real C ABI (`narwhal_pure_core_coords_owned_v1`) and
//! `coords_message::message`.
use narwhal_pure_core::coords_message::message;
use narwhal_pure_core::coords_owned::{
    narwhal_pure_core_coords_owned_abi1, narwhal_pure_core_coords_owned_v1 as owned, Reply,
};
use narwhal_pure_core::detmath::DetMath;
use std::mem::size_of;

fn u32s(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn call_coords(text: &str, model_unit: &str, mode: u32) -> Reply {
    let text_u32 = u32s(text);
    let model_u32 = u32s(model_unit);
    let mut out = Reply::default();
    let rc = unsafe {
        owned(
            text_u32.as_ptr(),
            text_u32.len(),
            model_u32.as_ptr(),
            model_u32.len(),
            1,
            mode,
            151,
            &mut out,
            size_of::<Reply>(),
        )
    };
    assert_eq!(rc, 0, "coords ABI rc={rc} for {text:?} mode={mode}");
    out
}

fn render_error(text: &str, model_unit: &str, reply: &Reply) -> String {
    let text_u32 = u32s(text);
    let model_u32 = u32s(model_unit);
    let rendered = message(&text_u32, Some(&model_u32), reply, None)
        .unwrap()
        .expect("expected error message");
    rendered
        .into_iter()
        .map(|cp| char::from_u32(cp).unwrap())
        .collect()
}

fn close3(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
    (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol && (a[2] - b[2]).abs() <= tol
}

#[test]
fn documented_cartesian_world_relative_polar_spherical_and_formulas() {
    assert_eq!(narwhal_pure_core::narwhal_pure_core_abi_version(), 1);
    assert_eq!(narwhal_pure_core_coords_owned_abi1(), 1);
    assert_eq!(size_of::<Reply>(), 104);

    // Flags: bit 0 = is_world, bit 1 = is_relative.
    let cases: &[(&str, &str, [f64; 3], u32)] = &[
        ("1,2", "Millimeters", [1.0, 2.0, 0.0], 0),
        ("3,4,10", "Millimeters", [3.0, 4.0, 10.0], 0),
        ("2,-11", "Millimeters", [2.0, -11.0, 0.0], 0),
        ("w3,4,10", "Millimeters", [3.0, 4.0, 10.0], 1),
        ("w12,6,10", "Millimeters", [12.0, 6.0, 10.0], 1),
        ("W5,5", "Millimeters", [5.0, 5.0, 0.0], 1),
        ("0", "Millimeters", [0.0, 0.0, 0.0], 0),
        ("w0", "Millimeters", [0.0, 0.0, 0.0], 1),
        ("r2,3", "Millimeters", [2.0, 3.0, 0.0], 2),
        ("@3,4", "Millimeters", [3.0, 4.0, 0.0], 2),
        ("r0,5", "Millimeters", [0.0, 5.0, 0.0], 2),
        ("rw0,5", "Millimeters", [0.0, 5.0, 0.0], 3),
        ("rw1,2", "Millimeters", [1.0, 2.0, 0.0], 3),
        ("rw1+2,4", "Millimeters", [3.0, 4.0, 0.0], 3),
        // Polar & spherical
        (
            "17<45",
            "Millimeters",
            [17.0 / 2.0f64.sqrt(), 17.0 / 2.0f64.sqrt(), 0.0],
            0,
        ),
        ("10<90", "Millimeters", [0.0, 10.0, 0.0], 0),
        // Fractions, unit suffixes, formulas with commas inside functions
        ("5/16,1-3/4", "Millimeters", [0.3125, 1.75, 0.0], 0),
        ("1.234cm,2", "Millimeters", [12.34, 2.0, 0.0], 0),
        ("16'5\",0", "Millimeters", [5003.8, 0.0, 0.0], 0),
        ("10*sin(30d),pow(2,3)", "Millimeters", [5.0, 8.0, 0.0], 0),
        ("25.4mm,1", "Inches", [1.0, 1.0, 0.0], 0),
    ];
    for &(text, unit, expected, flags) in cases {
        let r = call_coords(text, unit, 0);
        assert_eq!(r.code, 0, "{text:?} ({unit}): {r:?}");
        assert_eq!(r.flags, flags, "{text:?}: flags");
        assert!(
            close3(r.values, expected, 1e-9),
            "{text:?}: got {:?}, expected {expected:?}",
            r.values
        );
    }

    // Spherical radius invariant from test_coords.py: 5<30<45 has radius 5.
    let sph = call_coords("5<30<45", "Millimeters", 0);
    assert_eq!(sph.code, 0);
    let norm = (sph.values[0].dpowi(2) + sph.values[1].dpowi(2) + sph.values[2].dpowi(2)).sqrt();
    assert!((norm - 5.0).abs() < 1e-9, "spherical norm {norm}");
}

#[test]
fn prefix_order_all_24_relative_world_combinations() {
    let prefixes: &[(&str, u32)] = &[
        ("", 0),
        ("w", 1),
        ("r", 2),
        ("@", 2),
        ("rw", 3),
        ("@w", 3),
        ("RW", 3),
        ("@W", 3),
    ];
    let bodies: &[(&str, [f64; 3])] = &[
        ("0,5", [0.0, 5.0, 0.0]),
        ("1,2", [1.0, 2.0, 0.0]),
        ("0", [0.0, 0.0, 0.0]),
    ];
    for &(prefix, expected_flags) in prefixes {
        for &(body, expected_pt) in bodies {
            let text = format!("{prefix}{body}");
            let r = call_coords(&text, "Millimeters", 0);
            assert_eq!(r.code, 0, "{text:?}: {r:?}");
            assert_eq!(r.flags, expected_flags, "{text:?}: flags");
            assert_eq!(r.values, expected_pt, "{text:?}: values");
        }
    }
    // Invalid prefix combinations must be refused.
    for &bad in &["wr1,2", "rr1,2", "r@1,2", "@rw1,2"] {
        let r = call_coords(bad, "Millimeters", 0);
        assert_ne!(r.code, 0, "{bad:?} should be refused");
    }
}

#[test]
fn documented_rejections_and_exact_contract_pins() {
    let exact_pins: &[(&str, &str)] = &[
        (
            "5",
            "a bare number is a distance constraint in the reference CAD application (it locks the next pick's distance from the last point), not a coordinate; type x,y or x,y,z for a point",
        ),
        (".x", "point filters like '.x' are not supported yet"),
        (".wxy", "point filters like '.wxy' are not supported yet"),
        ("w", "'w' has a prefix but no coordinates"),
        ("1, 2", "a coordinate may not contain spaces"),
        ("1,2,3,4", "'1,2,3,4' has more than three coordinates"),
    ];
    for &(text, expected_msg) in exact_pins {
        let r = call_coords(text, "Millimeters", 0);
        assert_ne!(r.code, 0, "{text:?} should fail");
        assert_eq!(render_error(text, "Millimeters", &r), expected_msg);
    }

    for &bad in &["", "   ", "abc,1", "<45", "17<45<20<30"] {
        let r = call_coords(bad, "Millimeters", 0);
        assert_ne!(r.code, 0, "{bad:?} should fail");
        assert!(!render_error(bad, "Millimeters", &r).is_empty());
    }
}

#[test]
fn scalar_angle_grammars_bounds_and_ours_finite_safety() {
    // Scalar & angle successes (test_native_coords.py)
    let r = call_coords("1_2", "Millimeters", 1);
    assert_eq!((r.code, r.values[0]), (0, 12.0));
    let r = call_coords("1-3/4", "Millimeters", 1);
    assert_eq!((r.code, r.values[0]), (0, 1.75));
    let r = call_coords("1cm", "Millimeters", 1);
    assert_eq!((r.code, r.values[0]), (0, 10.0));

    let r = call_coords("30d", "Millimeters", 2);
    assert_eq!((r.code, r.values[0]), (0, 30.0));
    let r = call_coords("0d20'50\"", "Millimeters", 2);
    assert_eq!(r.code, 0);
    assert!((r.values[0] - (20.0 / 60.0 + 50.0 / 3600.0)).abs() < 1e-12);

    // Scalar & angle rejections
    for &(mode, bad) in &[
        (1, "bad"),
        (1, "sqrt(-1)"),
        (1, ""),
        (2, "bad"),
        (2, "pi"),
        (2, ""),
    ] {
        let r = call_coords(bad, "Millimeters", mode);
        assert_ne!(r.code, 0, "mode={mode} {bad:?} should fail");
    }

    // OURS finite manufacturing safety policy (test_native_coords.py & test_coords_owned.py)
    for &text in &[
        "nan",
        "NaN",
        "inf",
        "-inf",
        "+Infinity",
        "-Infinity",
        "1e999",
        "-1e999",
        "1_0e999",
    ] {
        let rs = call_coords(text, "Millimeters", 1);
        assert_ne!(rs.code, 0, "scalar {text:?} must fail");
        assert_eq!(
            render_error(text, "Millimeters", &rs),
            "coordinate number outside finite range"
        );

        let pt = format!("{text},2");
        let rp = call_coords(&pt, "Millimeters", 0);
        assert_ne!(rp.code, 0, "point {pt:?} must fail");
        assert_eq!(
            render_error(&pt, "Millimeters", &rp),
            "coordinate number outside finite range"
        );
    }
    let ra = call_coords("1e999", "Millimeters", 2);
    assert_eq!(
        render_error("1e999", "Millimeters", &ra),
        "coordinate number outside finite range"
    );

    // Extreme polar/spherical coordinates must never leak non-finite values.
    for &text in &["1<1e999", "1e308,1e308<89", "1e308<1<1"] {
        let r = call_coords(text, "Millimeters", 0);
        if r.code == 0 {
            assert!(
                r.values.iter().all(|v| v.is_finite()),
                "{text:?}: {:?}",
                r.values
            );
        }
    }

    // Length & nesting bounds (test_coords_owned.py)
    let r = call_coords(&"a".repeat(4097), "Millimeters", 0);
    assert_eq!(
        render_error(&"a".repeat(4097), "Millimeters", &r),
        "coordinate input exceeds 4096 characters"
    );
    let r = call_coords("1", &"m".repeat(4097), 1);
    assert_eq!(
        render_error("1", &"m".repeat(4097), &r),
        "coordinate input exceeds 4096 characters"
    );
    let nest64 = format!("{}1{}", "(".repeat(64), ")".repeat(64));
    let r = call_coords(&nest64, "Millimeters", 1);
    assert_eq!((r.code, r.values[0]), (0, 1.0));

    let nest65 = format!("{}1{}", "(".repeat(65), ")".repeat(65));
    let r = call_coords(&nest65, "Millimeters", 1);
    assert_eq!(
        render_error(&nest65, "Millimeters", &r),
        format!("'{nest65}' is not a number (calculator nesting exceeds 64 levels)")
    );
}
