//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, degenerate/refusal cases, and transactional C ABI tests
//! for `preview_compute_rotate3d` (Issue #746).
use narwhal_pure_core::detmath::DetMath;

use narwhal_pure_core::preview_compute_rotate3d::{
    compute_rotate3d, narwhal_pure_core_preview_rotate3d_v1, Rotate3dMetadata, MAX_PICKS,
    MAX_ROW_OFFSETS, MAX_SEGMENTS, MAX_VALUES,
};
use std::mem::MaybeUninit;
use std::ptr;

const TRIG_TOL: f64 = 1e-12;

fn assert_point_near(actual: [f64; 3], expected: [f64; 3], tol: f64, label: &str) {
    for i in 0..3 {
        let diff = (actual[i] - expected[i]).abs();
        assert!(
            diff <= tol,
            "{label}: coord {i} actual={} expected={} diff={} > tol={}",
            actual[i],
            expected[i],
            diff,
            tol
        );
    }
}

#[test]
fn literal_control_two_picks_axis_perpendicular_ring_and_guide() {
    let a = [0.0, 0.0, 0.0];
    let b = [0.0, 2.0, 0.0];
    let cursor = [3.0, 8.0, 4.0];
    let segments = 64;

    let rows = compute_rotate3d(&[a, b], cursor, segments).expect("valid 2-pick Rotate3D");
    assert_eq!(rows.len(), 3, "expected [axis, ring, radial guide]");
    assert_eq!(rows[0], vec![a, b], "row 0 must be exact axis [A, B]");
    assert_eq!(
        rows[1].len(),
        segments + 1,
        "ring must have segments + 1 samples"
    );

    // First point (3, 0, 4) and opposite point (-3, 0, -4)
    assert_point_near(rows[1][0], [3.0, 0.0, 4.0], TRIG_TOL, "ring first point");
    assert_point_near(
        rows[1][segments / 2],
        [-3.0, 0.0, -4.0],
        TRIG_TOL,
        "ring opposite point",
    );
    assert_point_near(
        rows[1][segments],
        [3.0, 0.0, 4.0],
        TRIG_TOL,
        "ring closing point",
    );

    for (idx, pt) in rows[1].iter().enumerate() {
        assert!(
            pt[1].abs() <= TRIG_TOL,
            "ring point {idx} must lie in y=0 plane, got y={}",
            pt[1]
        );
        let r = pt[0].dhypot(pt[2]);
        assert!(
            (r - 5.0).abs() <= TRIG_TOL,
            "ring point {idx} must have radius 5.0, got {r}"
        );
    }

    assert_eq!(
        rows[2],
        vec![[0.0, 0.0, 0.0], [3.0, 0.0, 4.0]],
        "row 2 must be exact radial guide [A, (3,0,4)]"
    );
}

#[test]
fn literal_control_one_pick_and_three_picks() {
    let a = [0.0, 0.0, 0.0];
    let b = [0.0, 2.0, 0.0];
    let c = [1.0, 0.0, 0.0];
    let cursor = [3.0, 8.0, 4.0];

    let one = compute_rotate3d(&[a], cursor, 64).expect("valid 1-pick");
    assert_eq!(one, vec![vec![a, cursor]]);

    let three = compute_rotate3d(&[a, b, c], cursor, 64).expect("valid 3-pick");
    assert_eq!(three, vec![vec![a, b], vec![a, c], vec![a, cursor]]);
}

#[test]
fn source_compatible_x_axis_and_offset_z_axis() {
    // Matches P23 Rotate3D host case: axis along X from (0,0,0) to (4,0,0), cursor (1,5,0)
    let rows = compute_rotate3d(&[[0.0, 0.0, 0.0], [4.0, 0.0, 0.0]], [1.0, 5.0, 0.0], 64)
        .expect("P23 X-axis case");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0], vec![[0.0, 0.0, 0.0], [4.0, 0.0, 0.0]]);
    for pt in &rows[1] {
        assert!(pt[0].abs() <= TRIG_TOL);
        assert!((pt[1].dhypot(pt[2]) - 5.0).abs() <= TRIG_TOL);
    }
    assert_eq!(rows[2], vec![[0.0, 0.0, 0.0], [0.0, 5.0, 0.0]]);

    // Offset origin A=(1,2,3), B=(1,2,5), cursor=(4,6,10) => radial=(3,4,0), radius=5
    let rows_z = compute_rotate3d(&[[1.0, 2.0, 3.0], [1.0, 2.0, 5.0]], [4.0, 6.0, 10.0], 32)
        .expect("offset Z-axis case");
    assert_eq!(rows_z.len(), 3);
    assert_point_near(rows_z[1][0], [4.0, 6.0, 3.0], TRIG_TOL, "offset ring first");
    assert_point_near(
        rows_z[1][16],
        [-2.0, -2.0, 3.0],
        TRIG_TOL,
        "offset ring opposite",
    );
    assert_eq!(rows_z[2], vec![[1.0, 2.0, 3.0], [4.0, 6.0, 3.0]]);
}

#[test]
fn empty_stage_and_degenerate_axis_or_radial() {
    // 0 picks -> ordinary no-preview stage
    let empty = compute_rotate3d(&[], [3.0, 8.0, 4.0], 64).expect("0 picks is empty stage");
    assert!(empty.is_empty());

    // Degenerate zero-length axis -> axis row only, no ring
    let zero_axis = compute_rotate3d(&[[1.0, 2.0, 3.0], [1.0, 2.0, 3.0]], [4.0, 5.0, 6.0], 64)
        .expect("degenerate axis yields axis row only");
    assert_eq!(zero_axis, vec![vec![[1.0, 2.0, 3.0], [1.0, 2.0, 3.0]]]);

    // Cursor directly on the axis (radius == 0 <= 1e-9) -> axis row only, no ring
    let on_axis = compute_rotate3d(&[[0.0, 0.0, 0.0], [0.0, 2.0, 0.0]], [0.0, 7.5, 0.0], 64)
        .expect("cursor on axis yields axis row only");
    assert_eq!(on_axis, vec![vec![[0.0, 0.0, 0.0], [0.0, 2.0, 0.0]]]);
}

#[test]
fn malformed_nonfinite_and_resource_refusals() {
    let a = [0.0, 0.0, 0.0];
    let b = [0.0, 2.0, 0.0];
    let cursor = [3.0, 8.0, 4.0];

    assert_eq!(compute_rotate3d(&[a, b], cursor, 0), Err(-2));
    assert_eq!(compute_rotate3d(&[a, b], cursor, MAX_SEGMENTS + 1), Err(-2));
    assert_eq!(
        compute_rotate3d(&[a, b, [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]], cursor, 64),
        Err(-2)
    );
    assert_eq!(compute_rotate3d(&[a, b], [f64::NAN, 0.0, 0.0], 64), Err(-2));
    assert_eq!(
        compute_rotate3d(&[a, b], [f64::INFINITY, 0.0, 0.0], 64),
        Err(-2)
    );
    assert_eq!(
        compute_rotate3d(&[[f64::NEG_INFINITY, 0.0, 0.0], b], cursor, 64),
        Err(-2)
    );
    // Overflowing coordinates that produce nonfinite intermediates
    assert_eq!(
        compute_rotate3d(&[[-f64::MAX, 0.0, 0.0], [f64::MAX, 0.0, 0.0]], cursor, 64),
        Err(-2)
    );
    assert_eq!(
        compute_rotate3d(&[[0.0, 0.0, 0.0], [0.0, 1e200, 0.0]], cursor, 64),
        Err(-2)
    );
}

#[test]
fn c_abi_two_pass_and_transactional_contracts() {
    let picks = [0.0_f64, 0.0, 0.0, 0.0, 2.0, 0.0];
    let cursor = [3.0_f64, 8.0, 4.0];
    let segments = 16;
    let expected_points = 2 + (segments + 1) + 2;
    let expected_values = expected_points * 3;
    let expected_rows = 3;

    // Pass 1: size query with null/zero output buffers
    let mut meta = Rotate3dMetadata {
        values: 999,
        rows: 999,
    };
    let status = unsafe {
        narwhal_pure_core_preview_rotate3d_v1(
            picks.as_ptr(),
            2,
            cursor.as_ptr(),
            segments,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(status, -3);
    assert_eq!(
        meta,
        Rotate3dMetadata {
            values: expected_values,
            rows: expected_rows,
        }
    );

    // Undersized values buffer with valid offsets buffer: transactional -3, no writes
    let mut short_vals = vec![-777.0_f64; expected_values - 1];
    let mut offs_sentinel = [888_usize; 4];
    let mut meta_short = Rotate3dMetadata::default();
    let status = unsafe {
        narwhal_pure_core_preview_rotate3d_v1(
            picks.as_ptr(),
            2,
            cursor.as_ptr(),
            segments,
            short_vals.as_mut_ptr(),
            short_vals.len(),
            offs_sentinel.as_mut_ptr(),
            offs_sentinel.len(),
            &mut meta_short,
        )
    };
    assert_eq!(status, -3);
    assert_eq!(meta_short, meta);
    assert!(short_vals.iter().all(|&v| v == -777.0));
    assert!(offs_sentinel.iter().all(|&v| v == 888));

    // Undersized offsets buffer with valid values buffer: transactional -3, no writes
    let mut vals_sentinel = vec![-555.0_f64; expected_values];
    let mut short_offs = [777_usize; 3];
    let mut meta_short_offs = Rotate3dMetadata::default();
    let status = unsafe {
        narwhal_pure_core_preview_rotate3d_v1(
            picks.as_ptr(),
            2,
            cursor.as_ptr(),
            segments,
            vals_sentinel.as_mut_ptr(),
            vals_sentinel.len(),
            short_offs.as_mut_ptr(),
            short_offs.len(),
            &mut meta_short_offs,
        )
    };
    assert_eq!(status, -3);
    assert_eq!(meta_short_offs, meta);
    assert!(vals_sentinel.iter().all(|&v| v == -555.0));
    assert!(short_offs.iter().all(|&v| v == 777));

    // Pass 2: exact buffers succeed and write monotonic row offsets + coordinates
    let mut out_vals = vec![0.0_f64; expected_values];
    let mut out_offs = [0_usize; 4];
    let mut meta2 = Rotate3dMetadata::default();
    let status = unsafe {
        narwhal_pure_core_preview_rotate3d_v1(
            picks.as_ptr(),
            2,
            cursor.as_ptr(),
            segments,
            out_vals.as_mut_ptr(),
            out_vals.len(),
            out_offs.as_mut_ptr(),
            out_offs.len(),
            &mut meta2,
        )
    };
    assert_eq!(status, 0);
    assert_eq!(meta2, meta);
    assert_eq!(out_offs, [0, 2, 2 + segments + 1, expected_points]);
    // Verify ring first point at point index 2 -> float index 6..9
    assert_point_near(
        [out_vals[6], out_vals[7], out_vals[8]],
        [3.0, 0.0, 4.0],
        TRIG_TOL,
        "ABI ring first point",
    );

    // 0-pick query succeeds directly with 0 rows and 0 values
    let mut meta0 = Rotate3dMetadata {
        values: 42,
        rows: 7,
    };
    let status = unsafe {
        narwhal_pure_core_preview_rotate3d_v1(
            ptr::null(),
            0,
            cursor.as_ptr(),
            segments,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            &mut meta0,
        )
    };
    assert_eq!(status, 0);
    assert_eq!(meta0, Rotate3dMetadata { values: 0, rows: 0 });
}

#[test]
fn c_abi_pointer_alignment_aliasing_and_bounds_errors() {
    let picks = [0.0_f64, 0.0, 0.0, 0.0, 2.0, 0.0];
    let cursor = [3.0_f64, 8.0, 4.0];
    let sentinel = Rotate3dMetadata {
        values: 123,
        rows: 45,
    };
    let mut meta = sentinel;
    let mut out_vals = [99.0_f64; 64];
    let mut out_offs = [77_usize; 4];

    // Null metadata -> -1
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_rotate3d_v1(
                picks.as_ptr(),
                2,
                cursor.as_ptr(),
                8,
                out_vals.as_mut_ptr(),
                out_vals.len(),
                out_offs.as_mut_ptr(),
                out_offs.len(),
                ptr::null_mut(),
            )
        },
        -1
    );

    // Null cursor -> -1, metadata untouched
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_rotate3d_v1(
                picks.as_ptr(),
                2,
                ptr::null(),
                8,
                out_vals.as_mut_ptr(),
                out_vals.len(),
                out_offs.as_mut_ptr(),
                out_offs.len(),
                &mut meta,
            )
        },
        -1
    );
    assert_eq!(meta, sentinel);

    // Null picks with pick_count > 0 -> -1
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_rotate3d_v1(
                ptr::null(),
                1,
                cursor.as_ptr(),
                8,
                out_vals.as_mut_ptr(),
                out_vals.len(),
                out_offs.as_mut_ptr(),
                out_offs.len(),
                &mut meta,
            )
        },
        -1
    );
    assert_eq!(meta, sentinel);

    // Overflowing pick_count -> -1
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_rotate3d_v1(
                picks.as_ptr(),
                usize::MAX,
                cursor.as_ptr(),
                8,
                out_vals.as_mut_ptr(),
                out_vals.len(),
                out_offs.as_mut_ptr(),
                out_offs.len(),
                &mut meta,
            )
        },
        -1
    );
    assert_eq!(meta, sentinel);

    // Misaligned cursor pointer -> -1
    let unaligned_bytes = [0u8; 64];
    let misaligned_cursor = unsafe { unaligned_bytes.as_ptr().add(1) }.cast::<f64>();
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_rotate3d_v1(
                picks.as_ptr(),
                2,
                misaligned_cursor,
                8,
                out_vals.as_mut_ptr(),
                out_vals.len(),
                out_offs.as_mut_ptr(),
                out_offs.len(),
                &mut meta,
            )
        },
        -1
    );
    assert_eq!(meta, sentinel);

    // Aliasing out_values with picks -> -1
    let mut shared = [0.0_f64; 64];
    shared[4] = 2.0;
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_rotate3d_v1(
                shared.as_ptr(),
                2,
                cursor.as_ptr(),
                8,
                shared.as_mut_ptr(),
                shared.len(),
                out_offs.as_mut_ptr(),
                out_offs.len(),
                &mut meta,
            )
        },
        -1
    );
    assert_eq!(meta, sentinel);

    // Aliasing out_values with out_row_offsets -> -1
    let mut dual = [0_usize; 64];
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_rotate3d_v1(
                picks.as_ptr(),
                2,
                cursor.as_ptr(),
                8,
                dual.as_mut_ptr().cast::<f64>(),
                32,
                dual.as_mut_ptr(),
                4,
                &mut meta,
            )
        },
        -1
    );
    assert_eq!(meta, sentinel);

    // Excessive capacity / pick_count -> -2, metadata untouched
    let many_picks = [0.0_f64; (MAX_PICKS + 1) * 3];
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_rotate3d_v1(
                many_picks.as_ptr(),
                MAX_PICKS + 1,
                cursor.as_ptr(),
                8,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                &mut meta,
            )
        },
        -2
    );
    assert_eq!(meta, sentinel);

    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_rotate3d_v1(
                picks.as_ptr(),
                2,
                cursor.as_ptr(),
                8,
                out_vals.as_mut_ptr(),
                MAX_VALUES + 1,
                out_offs.as_mut_ptr(),
                out_offs.len(),
                &mut meta,
            )
        },
        -2
    );
    assert_eq!(meta, sentinel);

    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_rotate3d_v1(
                picks.as_ptr(),
                2,
                cursor.as_ptr(),
                8,
                out_vals.as_mut_ptr(),
                out_vals.len(),
                out_offs.as_mut_ptr(),
                MAX_ROW_OFFSETS + 1,
                &mut meta,
            )
        },
        -2
    );
    assert_eq!(meta, sentinel);

    // Confirm no stray writes happened to out_vals or out_offs across all error calls
    assert!(out_vals.iter().all(|&v| v == 99.0));
    assert!(out_offs.iter().all(|&v| v == 77));
}

#[test]
fn c_abi_maybe_uninit_outputs_ok_short_and_error_controls() {
    let picks = [0.0_f64, 0.0, 0.0, 0.0, 2.0, 0.0, 1.0, 0.0, 0.0];
    let cursor = [3.0_f64, 8.0, 4.0];
    let segments = 16;
    let expected_points = 2 + (segments + 1) + 2;
    let expected_values = expected_points * 3;
    let expected_rows = 3;

    // 1. Two-pass query with uninitialized MaybeUninit metadata on -3 (null buffers).
    let mut query_meta = MaybeUninit::<Rotate3dMetadata>::uninit();
    let status = unsafe {
        narwhal_pure_core_preview_rotate3d_v1(
            picks.as_ptr(),
            2,
            cursor.as_ptr(),
            segments,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            query_meta.as_mut_ptr(),
        )
    };
    assert_eq!(status, -3);
    let query_meta = unsafe { query_meta.assume_init() };
    assert_eq!(
        query_meta,
        Rotate3dMetadata {
            values: expected_values,
            rows: expected_rows,
        }
    );

    // 2. Undersized MaybeUninit sentinel outputs on -3: metadata initialized, buffers untouched.
    let mut short_vals = vec![MaybeUninit::new(-777.0_f64); expected_values - 1];
    let mut offs_sentinel = [MaybeUninit::new(888_usize); 4];
    let mut short_meta = MaybeUninit::<Rotate3dMetadata>::uninit();
    let status = unsafe {
        narwhal_pure_core_preview_rotate3d_v1(
            picks.as_ptr(),
            2,
            cursor.as_ptr(),
            segments,
            short_vals.as_mut_ptr().cast::<f64>(),
            short_vals.len(),
            offs_sentinel.as_mut_ptr().cast::<usize>(),
            offs_sentinel.len(),
            short_meta.as_mut_ptr(),
        )
    };
    assert_eq!(status, -3);
    assert_eq!(unsafe { short_meta.assume_init() }, query_meta);
    assert!(short_vals
        .iter()
        .all(|v| unsafe { v.assume_init() } == -777.0));
    assert!(offs_sentinel
        .iter()
        .all(|v| unsafe { v.assume_init() } == 888));

    // 3. Truly uninitialized MaybeUninit outputs on OK (2 picks: axis + ring + radial guide).
    let mut out_vals = vec![MaybeUninit::<f64>::uninit(); expected_values];
    let mut out_offs = [MaybeUninit::<usize>::uninit(); 4];
    let mut ok_meta = MaybeUninit::<Rotate3dMetadata>::uninit();
    let status = unsafe {
        narwhal_pure_core_preview_rotate3d_v1(
            picks.as_ptr(),
            2,
            cursor.as_ptr(),
            segments,
            out_vals.as_mut_ptr().cast::<f64>(),
            out_vals.len(),
            out_offs.as_mut_ptr().cast::<usize>(),
            out_offs.len(),
            ok_meta.as_mut_ptr(),
        )
    };
    assert_eq!(status, 0);
    let ok_meta = unsafe { ok_meta.assume_init() };
    assert_eq!(ok_meta, query_meta);
    let offs_init: [usize; 4] = [
        unsafe { out_offs[0].assume_init() },
        unsafe { out_offs[1].assume_init() },
        unsafe { out_offs[2].assume_init() },
        unsafe { out_offs[3].assume_init() },
    ];
    assert_eq!(offs_init, [0, 2, 2 + segments + 1, expected_points]);
    let vals_init: Vec<f64> = out_vals
        .iter()
        .map(|v| unsafe { v.assume_init() })
        .collect();
    assert_eq!(&vals_init[0..6], &[0.0, 0.0, 0.0, 0.0, 2.0, 0.0]);
    assert_point_near(
        [vals_init[6], vals_init[7], vals_init[8]],
        [3.0, 0.0, 4.0],
        TRIG_TOL,
        "MaybeUninit ring first point",
    );
    let tail_start = (2 + segments + 1) * 3;
    assert_eq!(
        &vals_init[tail_start..tail_start + 6],
        &[0.0, 0.0, 0.0, 3.0, 0.0, 4.0]
    );

    // 4. Truly uninitialized MaybeUninit outputs on 0-pick and 3-pick OK paths.
    let mut meta0 = MaybeUninit::<Rotate3dMetadata>::uninit();
    let status0 = unsafe {
        narwhal_pure_core_preview_rotate3d_v1(
            ptr::null(),
            0,
            cursor.as_ptr(),
            segments,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            meta0.as_mut_ptr(),
        )
    };
    assert_eq!(status0, 0);
    assert_eq!(
        unsafe { meta0.assume_init() },
        Rotate3dMetadata { values: 0, rows: 0 }
    );

    let mut vals3 = [MaybeUninit::<f64>::uninit(); 18];
    let mut offs3 = [MaybeUninit::<usize>::uninit(); 4];
    let mut meta3 = MaybeUninit::<Rotate3dMetadata>::uninit();
    let status3 = unsafe {
        narwhal_pure_core_preview_rotate3d_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            segments,
            vals3.as_mut_ptr().cast::<f64>(),
            vals3.len(),
            offs3.as_mut_ptr().cast::<usize>(),
            offs3.len(),
            meta3.as_mut_ptr(),
        )
    };
    assert_eq!(status3, 0);
    assert_eq!(
        unsafe { meta3.assume_init() },
        Rotate3dMetadata {
            values: 18,
            rows: 3
        }
    );
    assert_eq!(offs3.map(|v| unsafe { v.assume_init() }), [0, 2, 4, 6]);
    assert_eq!(
        vals3.map(|v| unsafe { v.assume_init() }),
        [
            0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 3.0, 8.0,
            4.0,
        ]
    );

    // 5. Error (-1/-2) sentinel controls with MaybeUninit storage: no output or metadata writes.
    let sentinel_meta = Rotate3dMetadata {
        values: 321,
        rows: 65,
    };
    let mut err_meta = MaybeUninit::new(sentinel_meta);
    let mut err_vals = [MaybeUninit::new(-999.0_f64); 24];
    let mut err_offs = [MaybeUninit::new(12345_usize); 4];

    // -1: aliasing output and metadata
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_rotate3d_v1(
                picks.as_ptr(),
                2,
                cursor.as_ptr(),
                segments,
                err_vals.as_mut_ptr().cast::<f64>(),
                err_vals.len(),
                err_offs.as_mut_ptr().cast::<usize>(),
                err_offs.len(),
                err_vals.as_mut_ptr().cast::<Rotate3dMetadata>(),
            )
        },
        -1
    );
    assert_eq!(unsafe { err_meta.assume_init() }, sentinel_meta);

    // -2: nonfinite cursor
    let bad_cursor = [f64::NAN, 0.0, 0.0];
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_rotate3d_v1(
                picks.as_ptr(),
                2,
                bad_cursor.as_ptr(),
                segments,
                err_vals.as_mut_ptr().cast::<f64>(),
                err_vals.len(),
                err_offs.as_mut_ptr().cast::<usize>(),
                err_offs.len(),
                err_meta.as_mut_ptr(),
            )
        },
        -2
    );
    assert_eq!(unsafe { err_meta.assume_init() }, sentinel_meta);
    assert!(err_vals
        .iter()
        .all(|v| unsafe { v.assume_init() } == -999.0));
    assert!(err_offs.iter().all(|v| unsafe { v.assume_init() } == 12345));
}
