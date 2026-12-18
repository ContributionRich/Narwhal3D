//! Hand-derived cases from the retired v1 calculator, bearing and coordinate
//! modules (`calc.rs`, `bearing.rs`, `coords.rs`), replayed against the CURRENT
//! production exports before the v1 code was deleted. Every expected value is a
//! closed form written by hand (trigonometry, unit factors, degree/minute/second
//! sums), not a native capture. The original-Python golden corpora stay in
//! `calc_golden.rs`, `bearing_golden.rs` and `coords_golden.rs`.
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::{
    bearing_owned::{narwhal_pure_core_bearing_v2, Reply as BearingReply},
    calc_owned::{narwhal_pure_core_calc_v2, Reply as CalcReply},
    coords_owned::{narwhal_pure_core_coords_owned_v1, Reply as CoordsReply},
};
use std::mem::size_of;

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn calc(text: &str, model: &str) -> CalcReply {
    let (text, model) = (cps(text), cps(model));
    let mut out = CalcReply::default();
    let status = unsafe {
        narwhal_pure_core_calc_v2(
            text.as_ptr(),
            text.len(),
            model.as_ptr(),
            model.len(),
            1,
            151,
            &mut out,
            size_of::<CalcReply>(),
        )
    };
    assert_eq!(status, 0, "transport {text:?}");
    out
}

fn bearing(text: &str, mode: u32) -> BearingReply {
    let text = cps(text);
    let mut out = BearingReply::default();
    let status = unsafe {
        narwhal_pure_core_bearing_v2(
            text.as_ptr(),
            text.len(),
            mode,
            151,
            &mut out,
            size_of::<BearingReply>(),
        )
    };
    assert_eq!(status, 0, "transport {text:?}");
    out
}

fn coords(text: &str, model: &str) -> CoordsReply {
    let (text, model) = (cps(text), cps(model));
    let mut out = CoordsReply::default();
    let status = unsafe {
        narwhal_pure_core_coords_owned_v1(
            text.as_ptr(),
            text.len(),
            model.as_ptr(),
            model.len(),
            1,
            0,
            151,
            &mut out,
            size_of::<CoordsReply>(),
        )
    };
    assert_eq!(status, 0, "transport {text:?}");
    out
}

fn close(a: f64, b: f64, what: &str) {
    assert!(
        (a - b).abs() <= 1e-9 * 1.0_f64.max(a.abs()).max(b.abs()),
        "{what}: {a} != {b}"
    );
}

fn calc_ok(text: &str, model: &str, want: f64) {
    let r = calc(text, model);
    assert_eq!(r.code, 0, "{text} ({model}) rejected: {r:?}");
    close(r.value, want, text);
}

fn calc_err(text: &str, model: &str) {
    let r = calc(text, model);
    assert_ne!(r.code, 0, "{text} ({model}) accepted: {r:?}");
}

#[test]
fn calculator_arithmetic_functions_and_units() {
    let mm = "Millimeters";
    for (text, want) in [
        ("1+2*3", 7.0),
        ("(1+2)*3", 9.0),
        ("10/4", 2.5),
        ("2-3-4", -5.0),
        ("-5+2", -3.0),
        ("+5", 5.0),
        ("--5", 5.0),
        ("5/16", 5.0 / 16.0),
        ("1-3/4+1", 2.75),
        ("pi", std::f64::consts::PI),
        ("1.23456e-3+1", 1.00123456),
        ("sin(0)", 0.0),
        ("cos(pi)", -1.0),
        ("tan(pi/4)", 1.0),
        ("asin(1)", std::f64::consts::FRAC_PI_2),
        ("atan2(1,1)", std::f64::consts::FRAC_PI_4),
        ("ln(exp(1))", 1.0),
        ("log10(1000)", 3.0),
        ("sqrt(16)", 4.0),
        ("pow(2,10)", 1024.0),
        ("pow(9,1/2)", 3.0),
        ("10*sin(30degrees)", 5.0),
        ("sin(pi/6)", 0.5),
        ("sin(30d)", 0.5),
        ("cos(90d)", 0.0),
        ("tan(45d)", 1.0),
        ("10m", 10000.0),
        ("16'5\"", 5003.8),
        ("16'5\"+1", 5004.8),
        ("10+2'6\"", 772.0),
        ("2.5'3\"", 838.2),
        ("1'2-3/4\"", 374.65),
        ("1'2-3/4\"+1", 375.65),
        ("(16'5\")", 5003.8),
        ("16'5\"*2", 10007.6),
    ] {
        calc_ok(text, mm, want);
    }
    calc_ok("27cm", "Meters", 0.27);
    calc_ok("27cm+10cm", "Meters", 0.37);
    calc_ok("1'6\"", "Feet", 1.5);
}

#[test]
fn calculator_rejections() {
    for text in [
        "2'6\"mm",
        "2'6\"5",
        "1/0",
        "5/(3-3)",
        "sqrt(-1)",
        "asin(2)",
        "ln(0)",
        "acos(-2)",
        "abc",
        "(1+2",
        "1+2)",
        "",
        "1 + 2",
        "1+*2",
        "pow(2)",
        "foo(1)",
        "__import__('os')",
    ] {
        calc_err(text, "Millimeters");
    }
    let deep = format!("{}1{}", "(".repeat(80), ")".repeat(80));
    calc_err(&deep, "Millimeters");
}

#[test]
fn bearing_quadrants_dms_and_rejections() {
    let dms = 30.0 + 22.0 / 60.0 + 54.43 / 3600.0;
    for (text, want) in [
        ("n30e", 60.0),
        ("n30w", 120.0),
        ("s30e", 300.0),
        ("s30w", 240.0),
        ("N0E", 90.0),
        ("N90E", 0.0),
        ("N90W", 180.0),
        ("S0W", 270.0),
        ("S90E", 0.0),
        ("N45W", 135.0),
        ("S45W", 225.0),
        ("S45E", 315.0),
        ("N30d22'54.43\"W", 90.0 + dms),
        ("N30d22'W", 90.0 + 30.0 + 22.0 / 60.0),
        ("N30.5E", 90.0 - 30.5),
        ("N 30 E", 60.0),
        ("S 45 W", 225.0),
        ("n 30 w", 120.0),
    ] {
        let r = bearing(text, 0);
        assert_eq!(r.code, 0, "{text} rejected: {r:?}");
        close(r.value, want, text);
    }
    for text in [
        "N95E", "E30N", "N30", "30W", "N-5E", "NabcE", "N30wE", "", "N E",
    ] {
        assert_ne!(bearing(text, 0).code, 0, "{text} accepted");
    }
    for (text, distance, angle) in [
        ("11<N30d22'54.43\"W", 11.0, 90.0 + dms),
        ("5<N45E", 5.0, 45.0),
        ("2.5<S30W", 2.5, 240.0),
    ] {
        let r = bearing(text, 1);
        assert_eq!(r.code, 0, "{text} rejected: {r:?}");
        close(r.distance, distance, text);
        close(r.value, angle, text);
    }
    for text in ["5<N95E", "5<E30N", "5<N30", "5<30W", "N30E", "", "11<"] {
        assert_ne!(bearing(text, 1).code, 0, "{text} accepted");
    }
}

const WORLD: u32 = 1;
const RELATIVE: u32 = 2;

fn coord_ok(text: &str, model: &str, want: [f64; 3], flags: u32) {
    let r = coords(text, model);
    assert_eq!(r.code, 0, "{text} ({model}) rejected: {r:?}");
    for (got, want) in r.values.iter().zip(want) {
        close(*got, want, text);
    }
    assert_eq!(r.flags, flags, "{text} world/relative flags");
}

#[test]
fn coordinates_cartesian_polar_spherical_and_units() {
    let mm = "Millimeters";
    for (text, want, flags) in [
        ("1,2", [1.0, 2.0, 0.0], 0),
        ("1,2,3", [1.0, 2.0, 3.0], 0),
        ("w1,2", [1.0, 2.0, 0.0], WORLD),
        ("r2,3", [2.0, 3.0, 0.0], RELATIVE),
        ("rw1,2", [1.0, 2.0, 0.0], WORLD | RELATIVE),
        ("@w1,2", [1.0, 2.0, 0.0], WORLD | RELATIVE),
        ("@1,2", [1.0, 2.0, 0.0], RELATIVE),
        ("rw0,5", [0.0, 5.0, 0.0], WORLD | RELATIVE),
        ("0", [0.0; 3], 0),
        ("w0", [0.0; 3], WORLD),
        ("5/16,1-3/4", [0.3125, 1.75, 0.0], 0),
        ("1.234cm,2", [12.34, 2.0, 0.0], 0),
        ("16'5\",0", [5003.8, 0.0, 0.0], 0),
        ("10*sin(30d),pow(2,3)", [5.0, 8.0, 0.0], 0),
    ] {
        coord_ok(text, mm, want, flags);
    }
    coord_ok("25.4mm,1", "Inches", [1.0, 1.0, 0.0], 0);
    let a = 45.0_f64.to_radians();
    coord_ok("17<45", mm, [17.0 * a.dcos(), 17.0 * a.dsin(), 0.0], 0);
    coord_ok("17<45,8", mm, [17.0 * a.dcos(), 17.0 * a.dsin(), 8.0], 0);
    let e = 15.0_f64.to_radians();
    coord_ok("5,6<15", mm, [5.0, 6.0, 61.0_f64.sqrt() * e.dtan()], 0);
    let spherical = coords("5<30<45", mm);
    assert_eq!(spherical.code, 0, "{spherical:?}");
    let v = spherical.values;
    close(
        (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt(),
        5.0,
        "5<30<45 radius",
    );
    let w = (90.0 + 30.0 + 22.0 / 60.0 + 54.43 / 3600.0_f64).to_radians();
    coord_ok(
        "11<N30d22'54.43\"W",
        mm,
        [11.0 * w.dcos(), 11.0 * w.dsin(), 0.0],
        0,
    );
}

#[test]
fn coordinate_rejections() {
    for text in [
        "5",
        "abc,1",
        "1,2,3,4",
        "w",
        "",
        "1, 2",
        ".x",
        ".wxy",
        "<45",
        "17<45<20<30",
    ] {
        let r = coords(text, "Millimeters");
        assert_ne!(r.code, 0, "{text} accepted: {r:?}");
    }
}
