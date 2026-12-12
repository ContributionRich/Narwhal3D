//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, refusal cases, and C ABI transactional tests
//! for `preview_compute_revolve` (#745).

use std::mem::MaybeUninit;

use narwhal_pure_core::preview_compute_revolve::{
    compute_revolve_preview, narwhal_pure_core_preview_revolve_v1, RevolvePreviewMetadata,
    MAX_POSITIONS_VALUES, MAX_ROW_OFFSETS_CAPACITY, MAX_SEGMENTS, STAGE_AXIS_END, STAGE_AXIS_START,
    STAGE_EMPTY, STATUS_CAPACITY, STATUS_INPUT_ERROR, STATUS_OK, STATUS_POINTER_ERROR,
};

fn assert_point_close(actual: [f64; 3], expected: [f64; 3], tol: f64, label: &str) {
    for i in 0..3 {
        let diff = (actual[i] - expected[i]).abs();
        assert!(
            diff <= tol,
            "{label}: coord {i} actual={} expected={} diff={diff} > {tol}",
            actual[i],
            expected[i]
        );
    }
}

#[test]
fn literal_control_axis_circle_and_projection_guide() {
    // Issue #745 DERIVED literal control:
    // O=(1,2,3), E=(1,4,3), supplied axis=(0,1,0), cursor=(4,9,7)
    // projects to Q=(4,2,7), radius 5.
    let o = [1.0, 2.0, 3.0];
    let e = [1.0, 4.0, 3.0];
    let axis = [0.0, 1.0, 0.0];
    let cursor = [4.0, 9.0, 7.0];
    let q = [4.0, 2.0, 7.0];
    let opposite = [-2.0, 2.0, -1.0];
    let quarter = [5.0, 2.0, 0.0];

    let data = [
        o[0], o[1], o[2], e[0], e[1], e[2], o[0], o[1], o[2], axis[0], axis[1], axis[2], cursor[0],
        cursor[1], cursor[2],
    ];
    let rows = compute_revolve_preview(STAGE_AXIS_END, 1, &data, 64).unwrap();
    assert_eq!(rows.len(), 3, "axis + circle + projection guide");

    // Row 0: exact axis [O, E]
    assert_eq!(rows[0], vec![o, e]);

    // Row 1: closed circle of 65 points
    let circle = &rows[1];
    assert_eq!(circle.len(), 65);
    assert_point_close(circle[0], q, 1e-12, "circle first point Q");
    assert_point_close(circle[16], quarter, 1e-12, "circle quarter point");
    assert_point_close(circle[32], opposite, 1e-12, "circle opposite point");
    assert_point_close(circle[64], q, 1e-12, "circle closing point Q");

    for (idx, p) in circle.iter().enumerate() {
        // Plane through O perpendicular to (0,1,0) has y == 2.
        assert!(
            (p[1] - 2.0).abs() <= 1e-12,
            "circle point {idx} off plane: y={}",
            p[1]
        );
        let dx = p[0] - o[0];
        let dy = p[1] - o[1];
        let dz = p[2] - o[2];
        let r = (dx * dx + dy * dy + dz * dz).sqrt();
        assert!(
            (r - 5.0).abs() <= 1e-12,
            "circle point {idx} radius={r}, expected 5"
        );
    }

    // Row 2: exact guide [O, Q]
    assert_eq!(rows[2].len(), 2);
    assert_eq!(rows[2][0], o);
    assert_eq!(rows[2][1], q);
}

#[test]
fn stages_no_frame_on_axis_and_degenerate_axis() {
    let o = [1.0, 2.0, 3.0];
    let e = [1.0, 4.0, 3.0];
    let axis = [0.0, 1.0, 0.0];
    let cursor = [4.0, 9.0, 7.0];

    // Stage 0 (empty): ordinary no-preview stage.
    let empty = compute_revolve_preview(STAGE_EMPTY, 0, &[], 64).unwrap();
    assert!(empty.is_empty());

    // Stage 1 (axis start picked): rubber-band [O, cursor].
    let stage1_data = [o[0], o[1], o[2], cursor[0], cursor[1], cursor[2]];
    let stage1 = compute_revolve_preview(STAGE_AXIS_START, 0, &stage1_data, 64).unwrap();
    assert_eq!(stage1, vec![vec![o, cursor]]);

    // Stage 2 without angle frame: returns only [O, E].
    let no_frame_data = [
        o[0], o[1], o[2], e[0], e[1], e[2], cursor[0], cursor[1], cursor[2],
    ];
    let no_frame = compute_revolve_preview(STAGE_AXIS_END, 0, &no_frame_data, 64).unwrap();
    assert_eq!(no_frame, vec![vec![o, e]]);

    // Cursor directly on axis: returns only [O, E] (no circle, no guide).
    let on_axis_cursor = [1.0, 9.0, 3.0];
    let on_axis_data = [
        o[0],
        o[1],
        o[2],
        e[0],
        e[1],
        e[2],
        o[0],
        o[1],
        o[2],
        axis[0],
        axis[1],
        axis[2],
        on_axis_cursor[0],
        on_axis_cursor[1],
        on_axis_cursor[2],
    ];
    let on_axis = compute_revolve_preview(STAGE_AXIS_END, 1, &on_axis_data, 64).unwrap();
    assert_eq!(on_axis, vec![vec![o, e]]);

    // Cursor within 1e-9 radial threshold of axis: returns only [O, E].
    let near_axis_data = [
        o[0],
        o[1],
        o[2],
        e[0],
        e[1],
        e[2],
        o[0],
        o[1],
        o[2],
        axis[0],
        axis[1],
        axis[2],
        1.0 + 5e-10,
        9.0,
        3.0,
    ];
    let near_axis = compute_revolve_preview(STAGE_AXIS_END, 1, &near_axis_data, 64).unwrap();
    assert_eq!(near_axis, vec![vec![o, e]]);

    // Degenerate zero-length axis: returns only [O, E].
    let degen_axis_data = [
        o[0], o[1], o[2], e[0], e[1], e[2], o[0], o[1], o[2], 0.0, 0.0, 0.0, cursor[0], cursor[1],
        cursor[2],
    ];
    let degen_axis = compute_revolve_preview(STAGE_AXIS_END, 1, &degen_axis_data, 64).unwrap();
    assert_eq!(degen_axis, vec![vec![o, e]]);
}

#[test]
fn non_unit_axis_and_distinct_frame_origin() {
    // Non-unit axis (0, 10, 0) normalizes to (0, 1, 0), and distinct frame origin (1, 10, 3)
    // places circle and projection guide in y = 10 plane while preserving axis row [O, E].
    let o = [1.0, 2.0, 3.0];
    let e = [1.0, 4.0, 3.0];
    let frame_origin = [1.0, 10.0, 3.0];
    let data = [
        o[0],
        o[1],
        o[2],
        e[0],
        e[1],
        e[2],
        frame_origin[0],
        frame_origin[1],
        frame_origin[2],
        0.0,
        10.0,
        0.0,
        4.0,
        9.0,
        7.0,
    ];
    let rows = compute_revolve_preview(STAGE_AXIS_END, 1, &data, 32).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0], vec![o, e]);
    assert_eq!(rows[1].len(), 33);
    assert_point_close(rows[1][0], [4.0, 10.0, 7.0], 1e-12, "distinct origin Q");
    assert_point_close(
        rows[1][16],
        [-2.0, 10.0, -1.0],
        1e-12,
        "distinct origin opposite",
    );
    assert_eq!(rows[2], vec![frame_origin, [4.0, 10.0, 7.0]]);
}

#[test]
fn tilted_axis_circle_is_planar_and_constant_radius() {
    let o = [0.0, 0.0, 0.0];
    let e = [1.0, 1.0, 1.0];
    let cursor = [3.0, 0.0, 0.0];
    let data = [
        o[0], o[1], o[2], e[0], e[1], e[2], o[0], o[1], o[2], 1.0, 1.0, 1.0, cursor[0], cursor[1],
        cursor[2],
    ];
    // Projection of (3,0,0) perpendicular to (1,1,1)/sqrt(3):
    // k = 3/sqrt(3) = sqrt(3), radial = (3,0,0) - (1,1,1) = (2,-1,-1), radius = sqrt(6).
    let expected_q = [2.0, -1.0, -1.0];
    let expected_r = 6.0_f64.sqrt();

    let rows = compute_revolve_preview(STAGE_AXIS_END, 1, &data, 48).unwrap();
    assert_eq!(rows.len(), 3);
    assert_point_close(rows[2][1], expected_q, 1e-12, "tilted projection Q");
    assert_point_close(rows[1][0], expected_q, 1e-12, "tilted circle start");
    assert_point_close(
        rows[1][24],
        [-2.0, 1.0, 1.0],
        1e-12,
        "tilted circle opposite",
    );
    for p in &rows[1] {
        let axial = p[0] + p[1] + p[2];
        assert!(axial.abs() <= 1e-12, "off plane: x+y+z={axial}");
        let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
        assert!((r - expected_r).abs() <= 1e-12, "radius={r}");
    }
}

#[test]
fn malformed_stage_segments_nonfinite_and_overflow_refused() {
    let valid_15 = [
        1.0, 2.0, 3.0, 1.0, 4.0, 3.0, 1.0, 2.0, 3.0, 0.0, 1.0, 0.0, 4.0, 9.0, 7.0,
    ];

    // Invalid stages and stage/has_frame combinations.
    assert_eq!(
        compute_revolve_preview(3, 0, &[], 64),
        Err(STATUS_INPUT_ERROR)
    );
    assert_eq!(
        compute_revolve_preview(STAGE_EMPTY, 1, &valid_15, 64),
        Err(STATUS_INPUT_ERROR)
    );
    assert_eq!(
        compute_revolve_preview(STAGE_AXIS_START, 1, &valid_15, 64),
        Err(STATUS_INPUT_ERROR)
    );
    assert_eq!(
        compute_revolve_preview(STAGE_AXIS_END, 2, &valid_15, 64),
        Err(STATUS_INPUT_ERROR)
    );

    // Wrong data lengths.
    assert_eq!(
        compute_revolve_preview(STAGE_EMPTY, 0, &[0.0], 64),
        Err(STATUS_INPUT_ERROR)
    );
    assert_eq!(
        compute_revolve_preview(STAGE_AXIS_START, 0, &valid_15[..5], 64),
        Err(STATUS_INPUT_ERROR)
    );
    assert_eq!(
        compute_revolve_preview(STAGE_AXIS_END, 0, &valid_15[..8], 64),
        Err(STATUS_INPUT_ERROR)
    );
    assert_eq!(
        compute_revolve_preview(STAGE_AXIS_END, 1, &valid_15[..14], 64),
        Err(STATUS_INPUT_ERROR)
    );

    // Out-of-bounds segment counts.
    for bad_segments in [0, MAX_SEGMENTS + 1, usize::MAX] {
        assert_eq!(
            compute_revolve_preview(STAGE_AXIS_END, 1, &valid_15, bad_segments),
            Err(STATUS_INPUT_ERROR)
        );
        assert_eq!(
            compute_revolve_preview(STAGE_EMPTY, 0, &[], bad_segments),
            Err(STATUS_INPUT_ERROR)
        );
    }

    // Non-finite inputs.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut d = valid_15;
        d[12] = bad;
        assert_eq!(
            compute_revolve_preview(STAGE_AXIS_END, 1, &d, 64),
            Err(STATUS_INPUT_ERROR)
        );
    }

    // Overflowing finite inputs (cursor - origin overflows f64).
    let overflow = [
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        -f64::MAX,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        f64::MAX,
        0.0,
        0.0,
    ];
    assert_eq!(
        compute_revolve_preview(STAGE_AXIS_END, 1, &overflow, 64),
        Err(STATUS_INPUT_ERROR)
    );
}

#[test]
fn c_abi_two_pass_transactional_and_pointer_safety() {
    let data = [
        1.0, 2.0, 3.0, 1.0, 4.0, 3.0, 1.0, 2.0, 3.0, 0.0, 1.0, 0.0, 4.0, 9.0, 7.0,
    ];
    // 2 (axis) + 65 (ring for 64 segments) + 2 (guide) = 69 points = 207 f64 values, 3 rows, 4 offsets.
    const EXPECTED_VALUES: usize = 69 * 3;
    const EXPECTED_ROWS: usize = 3;
    const EXPECTED_OFFSETS: usize = 4;

    let sentinel_meta = RevolvePreviewMetadata {
        values: 777,
        rows: 555,
    };

    unsafe {
        // 1. Empty stage succeeds with zero-capacity null outputs.
        let mut meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_EMPTY,
                0,
                std::ptr::null(),
                0,
                64,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut meta,
            ),
            STATUS_OK
        );
        assert_eq!(meta, RevolvePreviewMetadata { values: 0, rows: 0 });

        // 2. Pass-1 size query with null/zero output buffers returns -3 and publishes metadata.
        meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut meta,
            ),
            STATUS_CAPACITY
        );
        assert_eq!(
            meta,
            RevolvePreviewMetadata {
                values: EXPECTED_VALUES,
                rows: EXPECTED_ROWS,
            }
        );

        // 3. Undersized positions buffer leaves both output buffers untouched.
        let mut pos = [123.0_f64; EXPECTED_VALUES];
        let mut off = [999_usize; EXPECTED_OFFSETS];
        meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                EXPECTED_VALUES - 1,
                off.as_mut_ptr(),
                EXPECTED_OFFSETS,
                &mut meta,
            ),
            STATUS_CAPACITY
        );
        assert_eq!(pos, [123.0; EXPECTED_VALUES]);
        assert_eq!(off, [999; EXPECTED_OFFSETS]);
        assert_eq!(meta.values, EXPECTED_VALUES);
        assert_eq!(meta.rows, EXPECTED_ROWS);

        // 4. Undersized row_offsets buffer leaves both output buffers untouched.
        meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                EXPECTED_VALUES,
                off.as_mut_ptr(),
                EXPECTED_OFFSETS - 1,
                &mut meta,
            ),
            STATUS_CAPACITY
        );
        assert_eq!(pos, [123.0; EXPECTED_VALUES]);
        assert_eq!(off, [999; EXPECTED_OFFSETS]);
        assert_eq!(meta.values, EXPECTED_VALUES);
        assert_eq!(meta.rows, EXPECTED_ROWS);

        // 5. Non-finite input returns -2 without touching pos, off, or meta.
        let mut bad_data = data;
        bad_data[13] = f64::NAN;
        meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                bad_data.as_ptr(),
                bad_data.len(),
                64,
                pos.as_mut_ptr(),
                EXPECTED_VALUES,
                off.as_mut_ptr(),
                EXPECTED_OFFSETS,
                &mut meta,
            ),
            STATUS_INPUT_ERROR
        );
        assert_eq!(pos, [123.0; EXPECTED_VALUES]);
        assert_eq!(off, [999; EXPECTED_OFFSETS]);
        assert_eq!(meta, sentinel_meta);

        // 6. Excessive capacities return -2 without touching sentinels.
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                MAX_POSITIONS_VALUES + 1,
                off.as_mut_ptr(),
                EXPECTED_OFFSETS,
                &mut meta,
            ),
            STATUS_INPUT_ERROR
        );
        assert_eq!(meta, sentinel_meta);

        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                EXPECTED_VALUES,
                off.as_mut_ptr(),
                MAX_ROW_OFFSETS_CAPACITY + 1,
                &mut meta,
            ),
            STATUS_INPUT_ERROR
        );
        assert_eq!(meta, sentinel_meta);

        // 7. Null, misaligned, and aliasing pointer rejections (-1), zero writes.
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                EXPECTED_VALUES,
                off.as_mut_ptr(),
                EXPECTED_OFFSETS,
                std::ptr::null_mut(),
            ),
            STATUS_POINTER_ERROR
        );
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                std::ptr::null(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                EXPECTED_VALUES,
                off.as_mut_ptr(),
                EXPECTED_OFFSETS,
                &mut meta,
            ),
            STATUS_POINTER_ERROR
        );
        assert_eq!(meta, sentinel_meta);

        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                std::ptr::null_mut(),
                EXPECTED_VALUES,
                off.as_mut_ptr(),
                EXPECTED_OFFSETS,
                &mut meta,
            ),
            STATUS_POINTER_ERROR
        );
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                EXPECTED_VALUES,
                std::ptr::null_mut(),
                EXPECTED_OFFSETS,
                &mut meta,
            ),
            STATUS_POINTER_ERROR
        );

        // Misaligned metadata pointer
        let mut raw_meta = [0_u64; 4];
        let misaligned_meta =
            (raw_meta.as_mut_ptr() as *mut u8).add(1) as *mut RevolvePreviewMetadata;
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                EXPECTED_VALUES,
                off.as_mut_ptr(),
                EXPECTED_OFFSETS,
                misaligned_meta,
            ),
            STATUS_POINTER_ERROR
        );

        // Aliasing: positions overlaps data
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                data.as_ptr() as *mut f64,
                15,
                off.as_mut_ptr(),
                EXPECTED_OFFSETS,
                &mut meta,
            ),
            STATUS_POINTER_ERROR
        );

        // Aliasing: row_offsets overlaps positions
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                EXPECTED_VALUES,
                pos.as_mut_ptr() as *mut usize,
                EXPECTED_OFFSETS,
                &mut meta,
            ),
            STATUS_POINTER_ERROR
        );

        // Aliasing: metadata overlaps positions
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                EXPECTED_VALUES,
                off.as_mut_ptr(),
                EXPECTED_OFFSETS,
                pos.as_mut_ptr() as *mut RevolvePreviewMetadata,
            ),
            STATUS_POINTER_ERROR
        );
        assert_eq!(pos, [123.0; EXPECTED_VALUES]);
        assert_eq!(off, [999; EXPECTED_OFFSETS]);
        assert_eq!(meta, sentinel_meta);

        // 8. Pass-2 exact capacity write succeeds and matches literal control.
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                EXPECTED_VALUES,
                off.as_mut_ptr(),
                EXPECTED_OFFSETS,
                &mut meta,
            ),
            STATUS_OK
        );
        assert_eq!(
            meta,
            RevolvePreviewMetadata {
                values: EXPECTED_VALUES,
                rows: EXPECTED_ROWS,
            }
        );
        assert_eq!(off, [0, 2, 67, 69]);
        // Axis row: O=(1,2,3), E=(1,4,3)
        assert_eq!(&pos[0..6], &[1.0, 2.0, 3.0, 1.0, 4.0, 3.0]);
        // Guide row: O=(1,2,3), Q=(4,2,7)
        let guide_start = off[2] * 3;
        assert_eq!(
            &pos[guide_start..guide_start + 6],
            &[1.0, 2.0, 3.0, 4.0, 2.0, 7.0]
        );
    }
}

#[test]
fn c_abi_accepts_uninitialized_outputs_and_preserves_short_error_sentinels() {
    let o = [1.0, 2.0, 3.0];
    let e = [1.0, 4.0, 3.0];
    let axis = [0.0, 1.0, 0.0];
    let cursor = [4.0, 9.0, 7.0];
    let data = [
        o[0], o[1], o[2], e[0], e[1], e[2], o[0], o[1], o[2], axis[0], axis[1], axis[2], cursor[0],
        cursor[1], cursor[2],
    ];
    const EXPECTED_VALUES: usize = 69 * 3;
    const EXPECTED_ROWS: usize = 3;
    const EXPECTED_OFFSETS: usize = 4;

    unsafe {
        // 1. Pass-1 capacity query into uninitialized MaybeUninit metadata.
        let mut uninit_meta = MaybeUninit::<RevolvePreviewMetadata>::uninit();
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                uninit_meta.as_mut_ptr(),
            ),
            STATUS_CAPACITY
        );
        assert_eq!(
            uninit_meta.assume_init(),
            RevolvePreviewMetadata {
                values: EXPECTED_VALUES,
                rows: EXPECTED_ROWS,
            }
        );

        // 2. Short-capacity sentinel controls leave output buffers untouched while updating metadata.
        let mut pos_sentinel = [-987.654_f64; EXPECTED_VALUES];
        let mut off_sentinel = [0xDEAD_BEEF_usize; EXPECTED_OFFSETS];
        let mut short_meta = MaybeUninit::<RevolvePreviewMetadata>::uninit();
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                pos_sentinel.as_mut_ptr(),
                EXPECTED_VALUES - 1,
                off_sentinel.as_mut_ptr(),
                EXPECTED_OFFSETS,
                short_meta.as_mut_ptr(),
            ),
            STATUS_CAPACITY
        );
        assert_eq!(pos_sentinel, [-987.654_f64; EXPECTED_VALUES]);
        assert_eq!(off_sentinel, [0xDEAD_BEEF_usize; EXPECTED_OFFSETS]);
        assert_eq!(
            short_meta.assume_init(),
            RevolvePreviewMetadata {
                values: EXPECTED_VALUES,
                rows: EXPECTED_ROWS,
            }
        );

        let mut short_meta2 = MaybeUninit::<RevolvePreviewMetadata>::uninit();
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                pos_sentinel.as_mut_ptr(),
                EXPECTED_VALUES,
                off_sentinel.as_mut_ptr(),
                EXPECTED_OFFSETS - 1,
                short_meta2.as_mut_ptr(),
            ),
            STATUS_CAPACITY
        );
        assert_eq!(pos_sentinel, [-987.654_f64; EXPECTED_VALUES]);
        assert_eq!(off_sentinel, [0xDEAD_BEEF_usize; EXPECTED_OFFSETS]);
        assert_eq!(
            short_meta2.assume_init(),
            RevolvePreviewMetadata {
                values: EXPECTED_VALUES,
                rows: EXPECTED_ROWS,
            }
        );

        // 3. Error sentinel controls (-2 input error and -1 overlap) leave all sentinels untouched.
        let meta_sentinel = RevolvePreviewMetadata {
            values: 321,
            rows: 123,
        };
        let mut err_meta = meta_sentinel;
        let mut bad_data = data;
        bad_data[0] = f64::INFINITY;
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                bad_data.as_ptr(),
                bad_data.len(),
                64,
                pos_sentinel.as_mut_ptr(),
                EXPECTED_VALUES,
                off_sentinel.as_mut_ptr(),
                EXPECTED_OFFSETS,
                &mut err_meta,
            ),
            STATUS_INPUT_ERROR
        );
        assert_eq!(pos_sentinel, [-987.654_f64; EXPECTED_VALUES]);
        assert_eq!(off_sentinel, [0xDEAD_BEEF_usize; EXPECTED_OFFSETS]);
        assert_eq!(err_meta, meta_sentinel);

        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                pos_sentinel.as_mut_ptr(),
                EXPECTED_VALUES,
                pos_sentinel.as_mut_ptr() as *mut usize,
                EXPECTED_OFFSETS,
                &mut err_meta,
            ),
            STATUS_POINTER_ERROR
        );
        assert_eq!(pos_sentinel, [-987.654_f64; EXPECTED_VALUES]);
        assert_eq!(off_sentinel, [0xDEAD_BEEF_usize; EXPECTED_OFFSETS]);
        assert_eq!(err_meta, meta_sentinel);

        // 4. Pass-2 write into completely uninitialized MaybeUninit output storage.
        let mut uninit_pos = [MaybeUninit::<f64>::uninit(); EXPECTED_VALUES];
        let mut uninit_off = [MaybeUninit::<usize>::uninit(); EXPECTED_OFFSETS];
        let mut uninit_meta2 = MaybeUninit::<RevolvePreviewMetadata>::uninit();
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_END,
                1,
                data.as_ptr(),
                data.len(),
                64,
                uninit_pos.as_mut_ptr().cast::<f64>(),
                EXPECTED_VALUES,
                uninit_off.as_mut_ptr().cast::<usize>(),
                EXPECTED_OFFSETS,
                uninit_meta2.as_mut_ptr(),
            ),
            STATUS_OK
        );
        let init_meta = uninit_meta2.assume_init();
        assert_eq!(
            init_meta,
            RevolvePreviewMetadata {
                values: EXPECTED_VALUES,
                rows: EXPECTED_ROWS,
            }
        );
        let init_off: [usize; EXPECTED_OFFSETS] = uninit_off.map(|elem| elem.assume_init());
        assert_eq!(init_off, [0, 2, 67, 69]);
        let init_pos: [f64; EXPECTED_VALUES] = uninit_pos.map(|elem| elem.assume_init());
        assert_eq!(&init_pos[0..6], &[1.0, 2.0, 3.0, 1.0, 4.0, 3.0]);
        assert_point_close(
            [init_pos[6], init_pos[7], init_pos[8]],
            [4.0, 2.0, 7.0],
            1e-12,
            "uninit circle start Q",
        );
        let opp_start = 6 + 32 * 3;
        assert_point_close(
            [
                init_pos[opp_start],
                init_pos[opp_start + 1],
                init_pos[opp_start + 2],
            ],
            [-2.0, 2.0, -1.0],
            1e-12,
            "uninit circle opposite",
        );
        let guide_start = init_off[2] * 3;
        assert_eq!(
            &init_pos[guide_start..guide_start + 6],
            &[1.0, 2.0, 3.0, 4.0, 2.0, 7.0]
        );

        // 5. Stage 1 write into uninitialized MaybeUninit buffers.
        let stage1_data = [o[0], o[1], o[2], cursor[0], cursor[1], cursor[2]];
        let mut s1_pos = [MaybeUninit::<f64>::uninit(); 6];
        let mut s1_off = [MaybeUninit::<usize>::uninit(); 2];
        let mut s1_meta = MaybeUninit::<RevolvePreviewMetadata>::uninit();
        assert_eq!(
            narwhal_pure_core_preview_revolve_v1(
                STAGE_AXIS_START,
                0,
                stage1_data.as_ptr(),
                stage1_data.len(),
                64,
                s1_pos.as_mut_ptr().cast::<f64>(),
                6,
                s1_off.as_mut_ptr().cast::<usize>(),
                2,
                s1_meta.as_mut_ptr(),
            ),
            STATUS_OK
        );
        assert_eq!(
            s1_meta.assume_init(),
            RevolvePreviewMetadata { values: 6, rows: 1 }
        );
        assert_eq!(s1_off.map(|elem| elem.assume_init()), [0, 2]);
        assert_eq!(
            s1_pos.map(|elem| elem.assume_init()),
            [o[0], o[1], o[2], cursor[0], cursor[1], cursor[2]]
        );
    }
}
