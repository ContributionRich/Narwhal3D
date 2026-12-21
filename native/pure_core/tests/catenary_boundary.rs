//! Direct caller-owned ABI safety, independent of Python validation.
use narwhal_detmath::DetMath;
use narwhal_pure_core::coil::narwhal_pure_core_catenary_plan_v2 as plan;
fn invoke(a: &[f64; 13]) -> (i32, u32, u64, u64, u64, f64, Vec<f64>, Vec<f64>) {
    let (mut poles, mut knots) = (vec![123.; 1155], vec![456.; 387]);
    let (mut np, mut nk, mut ns, mut dev, mut reason) = (99, 99, 99, 99., 99);
    let code = unsafe {
        plan(
            a.as_ptr(),
            a[3..].as_ptr(),
            a[6..].as_ptr(),
            a[9..].as_ptr(),
            a[12],
            poles.as_mut_ptr(),
            poles.len(),
            knots.as_mut_ptr(),
            knots.len(),
            &mut np,
            &mut nk,
            &mut ns,
            &mut dev,
            &mut reason,
        )
    };
    (code, reason, np, nk, ns, dev, poles, knots)
}
const VALID: [f64; 13] = [-5., 0., 0., 5., 0., 0., 0., -1., 0., 0., -2., 0., 0.001];
#[test]
fn nonfinite_inputs_and_nonpositive_tolerances_publish_nothing() {
    for index in 0..13 {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut a = VALID;
            a[index] = bad;
            let (code, reason, np, nk, ns, dev, poles, knots) = invoke(&a);
            assert_eq!(
                (code, reason, np, nk, ns, dev),
                (-2, 1, 0, 0, 0, 0.),
                "index {index}"
            );
            assert!(poles.iter().all(|&v| v == 123.) && knots.iter().all(|&v| v == 456.));
        }
    }
    for bad in [0., -0.0, -1.] {
        let mut a = VALID;
        a[12] = bad;
        let r = invoke(&a);
        assert_eq!((r.0, r.1, r.2, r.3, r.4, r.5), (-2, 1, 0, 0, 0, 0.));
    }
}
#[test]
fn overflowing_finite_arithmetic_never_publishes_garbage() {
    for (a, expected_reason) in [
        (
            [
                1e308, 0., 0., 1e308, 1., 0., 1e308, 0., 1., 0., 0., 0., 0.001,
            ],
            6,
        ),
        (
            [
                -1e308, 0., 0., 1e308, 0., 0., 0., -1., 0., 0., -2., 0., 0.001,
            ],
            6,
        ),
        (
            [-5., 0., 0., 5., 0., 0., 0., -1., 0., 0., -1e308, 0., 0.001],
            5,
        ),
    ] {
        let (code, reason, np, nk, ns, dev, poles, knots) = invoke(&a);
        assert_eq!(
            (code, reason, np, nk, ns, dev),
            (
                if expected_reason == 5 { -4 } else { -2 },
                expected_reason,
                0,
                0,
                0,
                0.
            )
        );
        assert!(poles.iter().all(|&v| v == 123.) && knots.iter().all(|&v| v == 456.));
    }
}
#[test]
fn nulls_and_insufficient_capacities_reset_scalars_and_preserve_arrays() {
    for null in 0..11 {
        let a = VALID;
        let (mut poles, mut knots) = (vec![123.; 1155], vec![456.; 387]);
        let (mut np, mut nk, mut ns, mut dev, mut reason) = (99, 99, 99, 99., 99);
        let mut inputs = [
            a.as_ptr(),
            a[3..].as_ptr(),
            a[6..].as_ptr(),
            a[9..].as_ptr(),
        ];
        if null < 4 {
            inputs[null] = std::ptr::null();
        }
        let code = unsafe {
            plan(
                inputs[0],
                inputs[1],
                inputs[2],
                inputs[3],
                a[12],
                if null == 4 {
                    std::ptr::null_mut()
                } else {
                    poles.as_mut_ptr()
                },
                poles.len(),
                if null == 5 {
                    std::ptr::null_mut()
                } else {
                    knots.as_mut_ptr()
                },
                knots.len(),
                if null == 6 {
                    std::ptr::null_mut()
                } else {
                    &mut np
                },
                if null == 7 {
                    std::ptr::null_mut()
                } else {
                    &mut nk
                },
                if null == 8 {
                    std::ptr::null_mut()
                } else {
                    &mut ns
                },
                if null == 9 {
                    std::ptr::null_mut()
                } else {
                    &mut dev
                },
                if null == 10 {
                    std::ptr::null_mut()
                } else {
                    &mut reason
                },
            )
        };
        assert_eq!(code, -1, "null {null}");
        for (index, value) in [(6, np), (7, nk), (8, ns)] {
            assert_eq!(value, if index == null { 99 } else { 0 });
        }
        assert_eq!(dev, if null == 9 { 99. } else { 0. });
        assert_eq!(reason, if null == 10 { 99 } else { 0 });
        assert!(poles.iter().all(|&v| v == 123.) && knots.iter().all(|&v| v == 456.));
    }
    for (pc, kc) in [(0, 387), (74, 387), (1155, 26)] {
        let a = VALID;
        let (mut poles, mut knots) = (vec![123.; 1155], vec![456.; 387]);
        let (mut np, mut nk, mut ns, mut dev, mut reason) = (99, 99, 99, 99., 99);
        let code = unsafe {
            plan(
                a.as_ptr(),
                a[3..].as_ptr(),
                a[6..].as_ptr(),
                a[9..].as_ptr(),
                a[12],
                poles.as_mut_ptr(),
                pc,
                knots.as_mut_ptr(),
                kc,
                &mut np,
                &mut nk,
                &mut ns,
                &mut dev,
                &mut reason,
            )
        };
        assert_eq!((code, reason, np, nk, ns, dev), (-3, 0, 0, 0, 0, 0.));
        assert!(poles.iter().all(|&v| v == 123.) && knots.iter().all(|&v| v == 456.));
    }
}

/// Points of the planned curve: 3 * spans + 1 Bezier control points, 64 steps a span.
fn sampled(poles: &[f64], spans: usize) -> Vec<[f64; 3]> {
    let control = |i: usize| [0, 1, 2].map(|k| poles[3 * i + k]);
    let mut out = Vec::new();
    for span in 0..spans {
        let c = [0, 1, 2, 3].map(|i| control(3 * span + i));
        for step in 0..=64 {
            let t = f64::from(step) / 64.;
            let s = 1. - t;
            let b = [s * s * s, 3. * s * s * t, 3. * s * t * t, t * t * t];
            out.push([0, 1, 2].map(|k| (0..4).map(|i| b[i] * c[i][k]).sum()));
        }
    }
    out
}

/// Worked out by hand, not captured: the chain y = cosh x - cosh 1 over -1..1 has span 2,
/// sag cosh 1 - 1, end slope sinh 1 and length 2 sinh 1 (parameter a = 1).
#[test]
fn unit_catenary_from_span_and_sag_matches_the_closed_form() {
    const SAG: f64 = 0.543_080_634_815_243_7;
    const DROP_AT_HALF: f64 = 0.415_454_669_608_863;
    const END_SLOPE: f64 = 1.175_201_193_643_801_4;
    const LENGTH: f64 = 2.350_402_387_287_602_8;
    const TOLERANCE: f64 = 1e-6;
    let (code, reason, np, nk, ns, dev, poles, knots) = invoke(&[
        -1., 0., 0., 1., 0., 0., 0., -1., 0., 0., -SAG, 0., TOLERANCE,
    ]);
    assert_eq!((code, reason), (0, 0));
    assert_eq!((np, nk), (3 * (3 * ns + 1), 3 * ns + 3));
    assert!(dev <= TOLERANCE, "reported deviation {dev}");
    let last = np as usize - 3;
    assert_eq!(poles[..3], [-1., 0., 0.]);
    assert_eq!(poles[last..last + 3], [1., 0., 0.]);
    assert_eq!((knots[0], knots[nk as usize - 1]), (0., 1.));
    let slope = (poles[4] - poles[1]) / (poles[3] - poles[0]);
    assert!((slope + END_SLOPE).abs() < 1e-9, "end slope {slope}");

    let points = sampled(&poles, ns as usize);
    let height_at = |x: f64| {
        let i = points.partition_point(|p| p[0] < x).max(1);
        let (a, b) = (points[i - 1], points[i]);
        a[1] + (b[1] - a[1]) * (x - a[0]) / (b[0] - a[0])
    };
    for (x, y) in [(0., -SAG), (0.5, -DROP_AT_HALF), (-0.5, -DROP_AT_HALF)] {
        let got = height_at(x);
        assert!((got - y).abs() < 1e-5, "height at {x}: {got}, not {y}");
    }
    assert!(points.iter().all(|p| p[2] == 0.));
    let length: f64 = points
        .windows(2)
        .map(|w| (w[1][0] - w[0][0]).dhypot(w[1][1] - w[0][1]))
        .sum();
    assert!((length - LENGTH).abs() < 1e-5, "length {length}");
}
