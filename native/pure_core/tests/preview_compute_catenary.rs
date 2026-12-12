//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, guide-outcome preservation, refusal cases, and
//! transactional C ABI contract tests for `preview_compute_catenary`.

use narwhal_pure_core::preview_compute_catenary::{
    narwhal_pure_core_preview_catenary_v1, preview_catenary_rows, PreviewCatenaryMeta,
    CATENARY_PREVIEW_SAMPLES,
};

fn assert_point_close(actual: [f64; 3], expected: [f64; 3], tol: f64, label: &str) {
    for k in 0..3 {
        let diff = (actual[k] - expected[k]).abs();
        assert!(
            diff <= tol,
            "{label}: axis {k} actual={} expected={} diff={diff} > {tol}",
            actual[k],
            expected[k]
        );
    }
}

#[test]
fn literal_control_a_equals_one_endpoints_midpoint_and_samples() {
    // Independent analytic control from Issue #747:
    // starts = (-1, 0, 0), (1, 0, 0), gravity-point = (0, -1, 0),
    // cursor = (0, -(cosh(1) - 1), 0) = (0, -0.5430806348152437, 0) => a = 1.
    let expected_sag = 0.543_080_634_815_243_7_f64;
    let rows = preview_catenary_rows(
        &[[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        [0.0, -expected_sag, 0.0],
    )
    .expect("valid symmetric catenary");

    assert_eq!(rows.len(), 1);
    let curve = &rows[0];
    assert_eq!(curve.len(), CATENARY_PREVIEW_SAMPLES);
    assert_eq!(curve.len(), 65);

    // Exact endpoints.
    assert_eq!(curve[0], [-1.0, 0.0, 0.0]);
    assert_eq!(curve[64], [1.0, 0.0, 0.0]);

    // Midpoint y must match negative literal within 1e-12.
    assert!(
        curve[32][1] < 0.0,
        "midpoint y must be negative along gravity, got {}",
        curve[32][1]
    );
    assert_point_close(
        curve[32],
        [0.0, -expected_sag, 0.0],
        1.0e-12,
        "a=1 midpoint",
    );

    // Independent analytic checks at x = -0.5 (index 16) and x = +0.5 (index 48).
    let expected_quarter_y = -(1.0_f64.cosh() - 0.5_f64.cosh());
    assert_point_close(
        curve[16],
        [-0.5, expected_quarter_y, 0.0],
        1.0e-12,
        "a=1 quarter left",
    );
    assert_point_close(
        curve[48],
        [0.5, expected_quarter_y, 0.0],
        1.0e-12,
        "a=1 quarter right",
    );
}

#[test]
fn host_fixture_midpoint_sag_and_3d_gravity_frame() {
    // Matches spike/test_catenary.py live preview fixture.
    let rows = preview_catenary_rows(
        &[[-5.0, 0.0, 0.0], [5.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        [0.0, -2.0, 0.0],
    )
    .expect("host fixture catenary");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].len(), 65);
    assert_eq!(rows[0][0], [-5.0, 0.0, 0.0]);
    assert_eq!(rows[0][64], [5.0, 0.0, 0.0]);
    assert_point_close(rows[0][32], [0.0, -2.0, 0.0], 1.0e-12, "host midpoint");

    // 3D frame: span along Y from (1, -1, 2) to (1, 1, 2), gravity along -Z.
    let sag = 0.543_080_634_815_243_7_f64;
    let rows_3d = preview_catenary_rows(
        &[[1.0, -1.0, 2.0], [1.0, 1.0, 2.0], [1.0, 0.0, 1.0]],
        [1.0, 0.0, 2.0 - sag],
    )
    .expect("3D frame catenary");
    assert_eq!(rows_3d.len(), 1);
    assert_eq!(rows_3d[0].len(), 65);
    assert_point_close(rows_3d[0][0], [1.0, -1.0, 2.0], 1.0e-12, "3D start");
    assert_point_close(rows_3d[0][64], [1.0, 1.0, 2.0], 1.0e-12, "3D end");
    assert_point_close(
        rows_3d[0][32],
        [1.0, 0.0, 2.0 - sag],
        1.0e-12,
        "3D midpoint",
    );
}

#[test]
fn empty_and_rubber_band_stages() {
    let empty = preview_catenary_rows(&[], [1.0, 2.0, 3.0]).expect("stage 0");
    assert!(empty.is_empty());

    let one = preview_catenary_rows(&[[0.0, 0.0, 0.0]], [1.0, 2.0, 3.0]).expect("stage 1");
    assert_eq!(one, vec![vec![[0.0, 0.0, 0.0], [1.0, 2.0, 3.0]]]);

    let two = preview_catenary_rows(&[[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]], [0.0, -1.0, 0.0])
        .expect("stage 2");
    assert_eq!(
        two,
        vec![vec![[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, -1.0, 0.0]]]
    );
}

#[test]
fn unsupported_guide_outcomes_are_preserved_explicitly() {
    let start = [-1.0, 0.0, 0.0];
    let end = [1.0, 0.0, 0.0];
    let axis = [0.0, -1.0, 0.0];

    // Off-midspan cursor x = 0.1 retains [start, end, through] guide.
    let off_midspan = [0.1, -0.543_080_634_815_243_7, 0.0];
    let rows = preview_catenary_rows(&[start, end, axis], off_midspan).expect("off-midspan guide");
    assert_eq!(rows, vec![vec![start, end, off_midspan]]);

    // Non-positive sag (zero or opposite gravity) retains [start, end, through].
    let zero_sag = [0.0, 0.0, 0.0];
    assert_eq!(
        preview_catenary_rows(&[start, end, axis], zero_sag).expect("zero sag"),
        vec![vec![start, end, zero_sag]]
    );
    let upward = [0.0, 0.5, 0.0];
    assert_eq!(
        preview_catenary_rows(&[start, end, axis], upward).expect("negative sag"),
        vec![vec![start, end, upward]]
    );

    // Unequal endpoint heights along gravity retain [start, end, through].
    let end_tilted = [1.0, -0.25, 0.0];
    let through = [0.0, -1.0, 0.0];
    assert_eq!(
        preview_catenary_rows(&[start, end_tilted, axis], through).expect("unequal height"),
        vec![vec![start, end_tilted, through]]
    );

    // Zero horizontal span retains [start, end, through].
    assert_eq!(
        preview_catenary_rows(&[start, start, axis], through).expect("zero span"),
        vec![vec![start, start, through]]
    );

    // Degenerate gravity (axis_point == midpoint) retains [start, end, axis_point].
    let middle = [0.0, 0.0, 0.0];
    assert_eq!(
        preview_catenary_rows(&[start, end, middle], through).expect("degenerate gravity"),
        vec![vec![start, end, middle]]
    );
}

#[test]
fn malformed_and_nonfinite_inputs_are_refused() {
    assert_eq!(
        preview_catenary_rows(
            &[
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.5, -1.0, 0.0],
                [0.5, -2.0, 0.0],
            ],
            [0.5, -0.5, 0.0],
        ),
        Err(-2)
    );
    assert_eq!(
        preview_catenary_rows(&[[f64::NAN, 0.0, 0.0]], [0.0, 0.0, 0.0]),
        Err(-2)
    );
    assert_eq!(
        preview_catenary_rows(&[[0.0, 0.0, 0.0]], [f64::INFINITY, 0.0, 0.0]),
        Err(-2)
    );
    assert_eq!(
        preview_catenary_rows(
            &[[-1.0e308, 0.0, 0.0], [1.0e308, 0.0, 0.0], [0.0, -1.0, 0.0]],
            [0.0, -1.0, 0.0],
        ),
        Err(-2)
    );
}

#[test]
fn c_abi_two_pass_query_write_and_transactional_errors() {
    let points = [-1.0_f64, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, -1.0, 0.0];
    let cursor = [0.0_f64, -0.543_080_634_815_243_7, 0.0];

    // Pass 1: size query with null output buffers.
    let mut meta = PreviewCatenaryMeta {
        values: 999,
        rows: 999,
    };
    let status1 = unsafe {
        narwhal_pure_core_preview_catenary_v1(
            points.as_ptr(),
            3,
            cursor.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(status1, -3);
    assert_eq!(meta.values, 65 * 3);
    assert_eq!(meta.rows, 1);

    // Undersized positions buffer leaves sentinel untouched and publishes exact metadata.
    let mut small_pos = [42.0_f64; 194];
    let mut small_off = [777usize; 2];
    let mut meta_small = PreviewCatenaryMeta::default();
    let status_small_pos = unsafe {
        narwhal_pure_core_preview_catenary_v1(
            points.as_ptr(),
            3,
            cursor.as_ptr(),
            small_pos.as_mut_ptr(),
            small_pos.len(),
            small_off.as_mut_ptr(),
            small_off.len(),
            &mut meta_small,
        )
    };
    assert_eq!(status_small_pos, -3);
    assert_eq!(meta_small, meta);
    assert!(small_pos.iter().all(|&v| v == 42.0));
    assert!(small_off.iter().all(|&v| v == 777));

    // Undersized row_offsets buffer leaves sentinel untouched.
    let mut exact_pos = [42.0_f64; 195];
    let mut tiny_off = [777usize; 1];
    let status_small_off = unsafe {
        narwhal_pure_core_preview_catenary_v1(
            points.as_ptr(),
            3,
            cursor.as_ptr(),
            exact_pos.as_mut_ptr(),
            exact_pos.len(),
            tiny_off.as_mut_ptr(),
            tiny_off.len(),
            &mut meta_small,
        )
    };
    assert_eq!(status_small_off, -3);
    assert_eq!(meta_small, meta);
    assert!(exact_pos.iter().all(|&v| v == 42.0));
    assert_eq!(tiny_off[0], 777);

    // Pass 2: exact capacities succeed and populate monotonic offsets & exact coordinates.
    let mut offsets = [0usize; 2];
    let mut meta2 = PreviewCatenaryMeta::default();
    let status2 = unsafe {
        narwhal_pure_core_preview_catenary_v1(
            points.as_ptr(),
            3,
            cursor.as_ptr(),
            exact_pos.as_mut_ptr(),
            exact_pos.len(),
            offsets.as_mut_ptr(),
            offsets.len(),
            &mut meta2,
        )
    };
    assert_eq!(status2, 0);
    assert_eq!(meta2, meta);
    assert_eq!(offsets, [0, 65]);
    assert_eq!([exact_pos[0], exact_pos[1], exact_pos[2]], [-1.0, 0.0, 0.0]);
    assert_eq!(
        [
            exact_pos[64 * 3],
            exact_pos[64 * 3 + 1],
            exact_pos[64 * 3 + 2]
        ],
        [1.0, 0.0, 0.0]
    );
    assert_point_close(
        [
            exact_pos[32 * 3],
            exact_pos[32 * 3 + 1],
            exact_pos[32 * 3 + 2],
        ],
        [0.0, -0.543_080_634_815_243_7, 0.0],
        1.0e-12,
        "c-abi midpoint",
    );

    // Empty stage succeeds on pass 1 with null points/positions/offsets.
    let mut meta_empty = PreviewCatenaryMeta {
        values: 123,
        rows: 456,
    };
    let status_empty = unsafe {
        narwhal_pure_core_preview_catenary_v1(
            std::ptr::null(),
            0,
            cursor.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta_empty,
        )
    };
    assert_eq!(status_empty, 0);
    assert_eq!(meta_empty, PreviewCatenaryMeta { values: 0, rows: 0 });
}

#[test]
fn c_abi_pointer_alignment_overflow_aliasing_and_refusal_transaction() {
    let points = [-1.0_f64, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, -1.0, 0.0];
    let cursor = [0.0_f64, -0.543_080_634_815_243_7, 0.0];
    let mut pos = [99.0_f64; 195];
    let mut off = [88usize; 2];
    let mut meta = PreviewCatenaryMeta {
        values: 77,
        rows: 66,
    };

    // Null metadata -> -1.
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_catenary_v1(
                points.as_ptr(),
                3,
                cursor.as_ptr(),
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                std::ptr::null_mut(),
            )
        },
        -1
    );

    // Null cursor -> -1, metadata untouched.
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_catenary_v1(
                points.as_ptr(),
                3,
                std::ptr::null(),
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            )
        },
        -1
    );
    assert_eq!(
        meta,
        PreviewCatenaryMeta {
            values: 77,
            rows: 66
        }
    );

    // Null points with point_count > 0 -> -1.
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_catenary_v1(
                std::ptr::null(),
                1,
                cursor.as_ptr(),
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            )
        },
        -1
    );

    // Null positions with nonzero capacity -> -1.
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_catenary_v1(
                points.as_ptr(),
                3,
                cursor.as_ptr(),
                std::ptr::null_mut(),
                195,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            )
        },
        -1
    );

    // Null row_offsets with nonzero capacity -> -1.
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_catenary_v1(
                points.as_ptr(),
                3,
                cursor.as_ptr(),
                pos.as_mut_ptr(),
                pos.len(),
                std::ptr::null_mut(),
                2,
                &mut meta,
            )
        },
        -1
    );

    // Misaligned positions pointer -> -1.
    let misaligned = (pos.as_mut_ptr() as usize + 1) as *mut f64;
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_catenary_v1(
                points.as_ptr(),
                3,
                cursor.as_ptr(),
                misaligned,
                195,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            )
        },
        -1
    );

    // Overflowing capacity -> -1.
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_catenary_v1(
                points.as_ptr(),
                3,
                cursor.as_ptr(),
                pos.as_mut_ptr(),
                usize::MAX,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            )
        },
        -1
    );

    // Aliasing: positions overlaps points -> -1.
    let mut aliased = [-1.0_f64; 195];
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_catenary_v1(
                aliased.as_ptr(),
                3,
                cursor.as_ptr(),
                aliased.as_mut_ptr(),
                195,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            )
        },
        -1
    );

    // Refusal (-2) leaves metadata, positions, and row_offsets untouched.
    let bad_cursor = [f64::NAN, 0.0, 0.0];
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_catenary_v1(
                points.as_ptr(),
                3,
                bad_cursor.as_ptr(),
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            )
        },
        -2
    );
    assert_eq!(
        meta,
        PreviewCatenaryMeta {
            values: 77,
            rows: 66
        }
    );
    assert!(pos.iter().all(|&v| v == 99.0));
    assert!(off.iter().all(|&v| v == 88));
}
