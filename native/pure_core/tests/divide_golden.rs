//! Independent golden and property tests for `native/pure_core/src/divide.rs`.
//!
//! All expected values are derived analytically (closed-form line equations,
//! circle arc/chord trigonometry, square perimeter geometry, and explicit
//! refusal contracts) rather than captured from the producer.
use narwhal_pure_core::detmath::DetMath;

use narwhal_pure_core::divide::{
    divide_by_chord, divide_by_count, divide_by_length, narwhal_pure_core_divide_abi_version,
    narwhal_pure_core_divide_polyline_v1, DivideError, DIVIDE_MODE_CHORD, DIVIDE_MODE_COUNT,
    DIVIDE_MODE_LENGTH, ERR_ABI, ERR_CHORD_UNPLACEABLE, ERR_EMPTY_POINTS, ERR_INVALID_COUNT,
    ERR_NON_FINITE_POINT, ERR_NON_POSITIVE_STEP, ERR_SHORT, ERR_SINGLE_POINT, ERR_STEP_TOO_LONG,
    ERR_ZERO_LENGTH, OK,
};
use std::mem::MaybeUninit;

fn dist3(a: &[f64], b: &[f64]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn assert_points_close(actual: &[f64], expected: &[f64], tol: f64) {
    assert_eq!(
        actual.len(),
        expected.len(),
        "length mismatch: got {} values, expected {}",
        actual.len(),
        expected.len()
    );
    for (i, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        assert!(
            (a - e).abs() <= tol,
            "coord[{i}] mismatch: actual={a}, expected={e}, diff={}, tol={tol}",
            (a - e).abs()
        );
    }
}

fn call_ffi(pts: &[f64], dim: usize, mode: u32, count: usize, step: f64) -> Result<Vec<f64>, i32> {
    let n_points = pts.len() / dim;
    let mut needed = MaybeUninit::<usize>::uninit();
    let rc = unsafe {
        narwhal_pure_core_divide_polyline_v1(
            pts.as_ptr(),
            n_points,
            dim,
            mode,
            count,
            step,
            std::ptr::null_mut(),
            0,
            needed.as_mut_ptr(),
        )
    };
    if rc < 0 {
        return Err(rc);
    }
    assert_eq!(rc, ERR_SHORT);
    let cap = unsafe { needed.assume_init() };
    let mut buf: Vec<MaybeUninit<f64>> = vec![MaybeUninit::uninit(); cap];
    let mut written = MaybeUninit::<usize>::uninit();
    let rc2 = unsafe {
        narwhal_pure_core_divide_polyline_v1(
            pts.as_ptr(),
            n_points,
            dim,
            mode,
            count,
            step,
            buf.as_mut_ptr().cast::<f64>(),
            cap,
            written.as_mut_ptr(),
        )
    };
    assert_eq!(rc2, OK);
    assert_eq!(unsafe { written.assume_init() }, cap);
    Ok(buf
        .into_iter()
        .map(|v| unsafe { v.assume_init() })
        .collect())
}

#[test]
fn straight_polyline_chord_and_length_agree_exactly() {
    // 3-4-5 diagonal in 3D: length = 10.0 from (1, 2, 3) to (7, 10, 3).
    let line = [1.0, 2.0, 3.0, 4.0, 6.0, 3.0, 7.0, 10.0, 3.0];
    let by_len = divide_by_length(&line, 3, 2.5).unwrap();
    let by_chd = divide_by_chord(&line, 3, 2.5).unwrap();
    let by_cnt = divide_by_count(&line, 3, 4).unwrap();

    // Closed-form: P(k) = (1 + 1.5*k, 2 + 2.0*k, 3) for k = 0..=4.
    let expected = [
        1.0, 2.0, 3.0, 2.5, 4.0, 3.0, 4.0, 6.0, 3.0, 5.5, 8.0, 3.0, 7.0, 10.0, 3.0,
    ];
    assert_points_close(&by_len, &expected, 1e-12);
    assert_points_close(&by_chd, &expected, 1e-12);
    assert_points_close(&by_cnt, &expected, 1e-12);

    // 2D straight polyline also agrees exactly.
    let line_2d = [0.0, 0.0, 10.0, 0.0];
    let len_2d = call_ffi(&line_2d, 2, DIVIDE_MODE_LENGTH, 0, 2.5).unwrap();
    let chd_2d = call_ffi(&line_2d, 2, DIVIDE_MODE_CHORD, 0, 2.5).unwrap();
    assert_points_close(
        &len_2d,
        &[0.0, 0.0, 2.5, 0.0, 5.0, 0.0, 7.5, 0.0, 10.0, 0.0],
        1e-12,
    );
    assert_points_close(&chd_2d, &len_2d, 1e-12);
}

#[test]
fn quarter_circle_chord_and_length_differ_by_hand_computed_amount() {
    // Quarter circle of radius R = 10.0 in XY plane, sampled densely (2048 segments)
    // so polyline discretization error is < 1e-5 while the analytic arc-vs-chord
    // difference at step = 5.0 is ~0.0536 units (over 5,000x larger than discretization error).
    let r = 10.0_f64;
    let samples = 2048usize;
    let mut arc = Vec::with_capacity((samples + 1) * 3);
    for i in 0..=samples {
        let theta = (std::f64::consts::FRAC_PI_2) * (i as f64) / (samples as f64);
        arc.push(r * theta.dcos());
        arc.push(r * theta.dsin());
        arc.push(0.0);
    }

    let step = 5.0_f64;
    let by_len = divide_by_length(&arc, 3, step).unwrap();
    let by_chd = divide_by_chord(&arc, 3, step).unwrap();

    // Total arc length = 5*pi ~= 15.70796 -> floor(15.70796 / 5.0) = 3 steps -> 4 points.
    // Analytic angle per arc step: dtheta_arc = step / R = 0.5 rad.
    // Analytic angle per chord step: dtheta_chord = 2 * asin(step / (2 * R)) = 2 * asin(0.25) ~= 0.50536051 rad.
    // 3 * dtheta_chord ~= 1.51608 rad < pi/2 ~= 1.57080 rad -> 4 points placed, tail unmarked.
    assert_eq!(by_len.len(), 4 * 3);
    assert_eq!(by_chd.len(), 4 * 3);

    let dtheta_arc = step / r;
    let dtheta_chord = 2.0 * (step / (2.0 * r)).dasin();

    for k in 0..4 {
        let theta_l = (k as f64) * dtheta_arc;
        let expected_l = [r * theta_l.dcos(), r * theta_l.dsin(), 0.0];
        assert_points_close(&by_len[k * 3..(k + 1) * 3], &expected_l, 1e-4);

        let theta_c = (k as f64) * dtheta_chord;
        let expected_c = [r * theta_c.dcos(), r * theta_c.dsin(), 0.0];
        assert_points_close(&by_chd[k * 3..(k + 1) * 3], &expected_c, 1e-4);
    }

    // Verify the exact hand-computed separation at k = 1 and k = 3.
    let expected_sep_1 = 2.0 * r * ((dtheta_chord - dtheta_arc) / 2.0).dsin();
    let actual_sep_1 = dist3(&by_len[3..6], &by_chd[3..6]);
    assert!(
        (actual_sep_1 - expected_sep_1).abs() < 1e-4 && actual_sep_1 > 0.05,
        "k=1 arc-vs-chord separation: actual={actual_sep_1}, expected={expected_sep_1}"
    );

    let expected_sep_3 = 2.0 * r * ((3.0 * (dtheta_chord - dtheta_arc)) / 2.0).dsin();
    let actual_sep_3 = dist3(&by_len[9..12], &by_chd[9..12]);
    assert!(
        (actual_sep_3 - expected_sep_3).abs() < 2e-4 && actual_sep_3 > 0.15,
        "k=3 arc-vs-chord separation: actual={actual_sep_3}, expected={expected_sep_3}"
    );

    // Every consecutive pair in by_chord has straight-line distance == step.
    for k in 0..3 {
        let d = dist3(
            &by_chd[k * 3..(k + 1) * 3],
            &by_chd[(k + 1) * 3..(k + 2) * 3],
        );
        assert!(
            (d - step).abs() < 1e-5,
            "chord segment {k} distance={d}, expected {step}"
        );
    }
}

#[test]
fn count_one_returns_exact_two_ends() {
    let poly = [1.0, -2.0, 3.0, 4.0, 5.0, 6.0, 9.0, 0.0, -1.0];
    let res = call_ffi(&poly, 3, DIVIDE_MODE_COUNT, 1, 0.0).unwrap();
    assert_points_close(&res, &[1.0, -2.0, 3.0, 9.0, 0.0, -1.0], 0.0);
}

#[test]
fn tail_is_left_unmarked_for_length_and_chord() {
    let line = [0.0, 0.0, 0.0, 10.0, 0.0, 0.0];
    // 10 / 3 = 3 remainder 1 -> 4 points at 0, 3, 6, 9; end (10) is NOT marked.
    let expected = [0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 6.0, 0.0, 0.0, 9.0, 0.0, 0.0];
    let by_len = call_ffi(&line, 3, DIVIDE_MODE_LENGTH, 0, 3.0).unwrap();
    let by_chd = call_ffi(&line, 3, DIVIDE_MODE_CHORD, 0, 3.0).unwrap();
    assert_points_close(&by_len, &expected, 1e-12);
    assert_points_close(&by_chd, &expected, 1e-12);
}

#[test]
fn closed_polyline_count_length_and_chord_behaviour() {
    // Closed 10x10 square: perimeter = 40.0, max chord from (0,0,0) = 10*sqrt(2) ~= 14.1421.
    let square = [
        0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 10.0, 10.0, 0.0, 0.0, 10.0, 0.0, 0.0, 0.0, 0.0,
    ];

    // by_count(4) -> 5 points at the 4 corners, closing back to (0, 0, 0).
    let by_cnt = divide_by_count(&square, 3, 4).unwrap();
    assert_points_close(&by_cnt, &square, 1e-12);

    // by_length(12.0) -> 4 points at s = 0, 12, 24, 36; 4-unit tail left unmarked.
    let by_len = divide_by_length(&square, 3, 12.0).unwrap();
    let expected_len = [
        0.0, 0.0, 0.0, // s = 0
        10.0, 2.0, 0.0, // s = 12
        6.0, 10.0, 0.0, // s = 24
        0.0, 4.0, 0.0, // s = 36
    ];
    assert_points_close(&by_len, &expected_len, 1e-12);

    // by_chord(10.0) -> hits each corner at distance 10.0, closing back to (0, 0, 0).
    let by_chd = divide_by_chord(&square, 3, 10.0).unwrap();
    assert_points_close(&by_chd, &square, 1e-12);

    // by_chord(15.0) -> shorter than perimeter (40.0), but longer than max diagonal (14.1421)
    // so no forward chord can be placed -> explicit refusal.
    assert_eq!(
        divide_by_chord(&square, 3, 15.0),
        Err(DivideError::ChordUnplaceable)
    );
}

#[test]
fn every_refusal_case_is_reported_explicitly() {
    assert_eq!(narwhal_pure_core_divide_abi_version(), 1);
    let line = [0.0, 0.0, 0.0, 10.0, 0.0, 0.0];
    let zero = [3.0, 4.0, 5.0, 3.0, 4.0, 5.0, 3.0, 4.0, 5.0];
    let nan_pt = [0.0, 0.0, 0.0, f64::NAN, 0.0, 0.0];

    // Empty and single-point polylines.
    assert_eq!(
        call_ffi(&[], 3, DIVIDE_MODE_COUNT, 2, 0.0),
        Err(ERR_EMPTY_POINTS)
    );
    assert_eq!(
        call_ffi(&[1.0, 2.0, 3.0], 3, DIVIDE_MODE_COUNT, 2, 0.0),
        Err(ERR_SINGLE_POINT)
    );

    // Count < 1.
    assert_eq!(
        call_ffi(&line, 3, DIVIDE_MODE_COUNT, 0, 0.0),
        Err(ERR_INVALID_COUNT)
    );

    // Non-positive or non-finite length / chord.
    for &bad in &[0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            call_ffi(&line, 3, DIVIDE_MODE_LENGTH, 0, bad),
            Err(ERR_NON_POSITIVE_STEP)
        );
        assert_eq!(
            call_ffi(&line, 3, DIVIDE_MODE_CHORD, 0, bad),
            Err(ERR_NON_POSITIVE_STEP)
        );
    }

    // Zero-length curve across all three modes.
    assert_eq!(
        call_ffi(&zero, 3, DIVIDE_MODE_COUNT, 2, 0.0),
        Err(ERR_ZERO_LENGTH)
    );
    assert_eq!(
        call_ffi(&zero, 3, DIVIDE_MODE_LENGTH, 0, 1.0),
        Err(ERR_ZERO_LENGTH)
    );
    assert_eq!(
        call_ffi(&zero, 3, DIVIDE_MODE_CHORD, 0, 1.0),
        Err(ERR_ZERO_LENGTH)
    );

    // Length / chord longer than the curve.
    assert_eq!(
        call_ffi(&line, 3, DIVIDE_MODE_LENGTH, 0, 10.1),
        Err(ERR_STEP_TOO_LONG)
    );
    assert_eq!(
        call_ffi(&line, 3, DIVIDE_MODE_CHORD, 0, 10.1),
        Err(ERR_STEP_TOO_LONG)
    );

    // Chord shorter than total arc length but unplaceable on closed unit circle (diameter 2 < 3 < 2*pi).
    let mut circle = Vec::new();
    for i in 0..=64 {
        let a = std::f64::consts::TAU * (i as f64) / 64.0;
        circle.extend_from_slice(&[a.dcos(), a.dsin(), 0.0]);
    }
    assert_eq!(
        call_ffi(&circle, 3, DIVIDE_MODE_CHORD, 0, 3.0),
        Err(ERR_CHORD_UNPLACEABLE)
    );

    // Non-finite point coordinates.
    assert_eq!(
        call_ffi(&nan_pt, 3, DIVIDE_MODE_COUNT, 2, 0.0),
        Err(ERR_NON_FINITE_POINT)
    );

    // Invalid dim or unknown mode.
    assert_eq!(
        call_ffi(&[0.0, 1.0], 1, DIVIDE_MODE_COUNT, 2, 0.0),
        Err(ERR_ABI)
    );
    assert_eq!(call_ffi(&line, 3, 99, 2, 0.0), Err(ERR_ABI));
}
