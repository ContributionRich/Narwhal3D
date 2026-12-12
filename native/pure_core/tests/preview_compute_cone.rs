//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent deterministic controls and C ABI transactional/safety tests
//! for `narwhal_pure_core::preview_compute_cone`.

use narwhal_pure_core::preview_compute_cone::{
    compute_cone, narwhal_pure_core_preview_cone_v1, ConePacketMeta, CONE_INPUT_LEN,
    FLAG_EXPLICIT_RADIUS, MAX_CONE_POSITIONS, MAX_CONE_ROW_OFFSETS, MAX_SEGMENTS,
    STAGE_APEX_HEIGHT, STAGE_BASE_RADIUS, STAGE_EMPTY,
};

fn world_xy_input(center: [f64; 3], cursor: [f64; 3], explicit_radius: f64) -> [f64; 16] {
    [
        center[0],
        center[1],
        center[2],
        1.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        0.0,
        0.0,
        1.0,
        cursor[0],
        cursor[1],
        cursor[2],
        explicit_radius,
    ]
}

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
fn literal_control_world_xy_off_axis_apex_height_5() {
    // Issue #741 independent literal control:
    // world XY args=[(0,0,0), 2], cursor=(3,0,4) -> Euclidean height 5,
    // apex=(0,0,5), five rows, first spoke [(2,0,0), (0,0,5)].
    let data = world_xy_input([0.0, 0.0, 0.0], [3.0, 0.0, 4.0], 2.0);
    let rows = compute_cone(&data, 64, STAGE_APEX_HEIGHT, FLAG_EXPLICIT_RADIUS).unwrap();

    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].len(), 65);
    assert_eq!(rows[1], vec![[2.0, 0.0, 0.0], [0.0, 0.0, 5.0]]);

    // Exact integer apex on all four spokes.
    for (idx, spoke) in rows[1..].iter().enumerate() {
        assert_eq!(spoke.len(), 2, "spoke {idx} length");
        assert_eq!(spoke[1], [0.0, 0.0, 5.0], "spoke {idx} apex");
    }

    // Cardinal base points within <= 1e-12.
    assert_point_close(rows[1][0], [2.0, 0.0, 0.0], 1e-12, "spoke 0 base");
    assert_point_close(rows[2][0], [0.0, 2.0, 0.0], 1e-12, "spoke 1 base");
    assert_point_close(rows[3][0], [-2.0, 0.0, 0.0], 1e-12, "spoke 2 base");
    assert_point_close(rows[4][0], [0.0, -2.0, 0.0], 1e-12, "spoke 3 base");
    assert_eq!(rows[0][0], rows[1][0]);
    assert_eq!(rows[0][16], rows[2][0]);
    assert_eq!(rows[0][32], rows[3][0]);
    assert_eq!(rows[0][48], rows[4][0]);
}

#[test]
fn literal_control_stage1_base_radius_and_guide() {
    // Issue #741 independent literal control:
    // args=[center], cursor=(0,2,0) -> base radius 2 plus radius guide.
    let data = world_xy_input([0.0, 0.0, 0.0], [0.0, 2.0, 0.0], 0.0);
    let rows = compute_cone(&data, 64, STAGE_BASE_RADIUS, 0).unwrap();

    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].len(), 65);
    assert_eq!(rows[1], vec![[0.0, 0.0, 0.0], [0.0, 2.0, 0.0]]);
    assert_point_close(rows[0][0], [2.0, 0.0, 0.0], 1e-12, "base i=0");
    assert_point_close(rows[0][16], [0.0, 2.0, 0.0], 1e-12, "base i=16");
    assert_point_close(rows[0][32], [-2.0, 0.0, 0.0], 1e-12, "base i=32");
    assert_point_close(rows[0][48], [0.0, -2.0, 0.0], 1e-12, "base i=48");
    assert_point_close(rows[0][64], [2.0, 0.0, 0.0], 1e-12, "base closure");
}

#[test]
fn stage2_without_explicit_radius_uses_cursor_distance_for_both() {
    let data = world_xy_input([1.0, 2.0, 3.0], [4.0, 2.0, 7.0], 999.0);
    let rows = compute_cone(&data, 16, STAGE_APEX_HEIGHT, 0).unwrap();

    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].len(), 17);
    // |cursor - center| = sqrt(3^2 + 0 + 4^2) = 5.0
    assert_eq!(rows[1], vec![[6.0, 2.0, 3.0], [1.0, 2.0, 8.0]]);
    assert_point_close(rows[2][0], [1.0, 7.0, 3.0], 1e-12, "spoke 1 base");
    assert_eq!(rows[2][1], [1.0, 2.0, 8.0]);
}

#[test]
fn non_world_plane_lifts_apex_along_plane_normal() {
    // Front/XZ-like frame: xaxis=(1,0,0), yaxis=(0,0,1), zaxis=(0,-1,0)
    let data = [
        10.0, 20.0, 30.0, // center
        1.0, 0.0, 0.0, // xaxis
        0.0, 0.0, 1.0, // yaxis
        0.0, -1.0, 0.0, // zaxis
        13.0, 24.0, 30.0, // cursor (delta = (3, 4, 0), dist = 5)
        2.5,  // explicit radius
    ];
    let rows = compute_cone(&data, 8, STAGE_APEX_HEIGHT, FLAG_EXPLICIT_RADIUS).unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].len(), 9);
    // apex = center + zaxis * 5 = (10, 15, 30)
    assert_eq!(rows[1], vec![[12.5, 20.0, 30.0], [10.0, 15.0, 30.0]]);
    assert_point_close(rows[2][0], [10.0, 20.0, 32.5], 1e-12, "spoke 1 base");
    assert_eq!(rows[2][1], [10.0, 15.0, 30.0]);
}

#[test]
fn empty_and_degenerate_stages_are_ordinary_non_errors() {
    let data = world_xy_input([0.0, 0.0, 0.0], [3.0, 0.0, 4.0], 2.0);
    assert_eq!(
        compute_cone(&data, 64, STAGE_EMPTY, 0).unwrap(),
        vec![] as Vec<Vec<[f64; 3]>>
    );

    // Stage 1 with cursor == center -> radius 0 -> empty.
    let zero_r = world_xy_input([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], 0.0);
    assert!(compute_cone(&zero_r, 64, STAGE_BASE_RADIUS, 0)
        .unwrap()
        .is_empty());

    // Stage 2 with non-positive explicit radius -> empty.
    let neg_r = world_xy_input([0.0, 0.0, 0.0], [3.0, 0.0, 4.0], -1.0);
    assert!(
        compute_cone(&neg_r, 64, STAGE_APEX_HEIGHT, FLAG_EXPLICIT_RADIUS)
            .unwrap()
            .is_empty()
    );

    // Stage 2 with positive explicit radius and cursor == center -> height 0 -> base only (1 row).
    let zero_h = world_xy_input([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], 2.0);
    let rows = compute_cone(&zero_h, 16, STAGE_APEX_HEIGHT, FLAG_EXPLICIT_RADIUS).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].len(), 17);
}

#[test]
fn malformed_and_refusal_inputs_return_minus_two() {
    let valid = world_xy_input([0.0, 0.0, 0.0], [3.0, 0.0, 4.0], 2.0);

    // Wrong data length.
    assert_eq!(
        compute_cone(&valid[..15], 64, STAGE_APEX_HEIGHT, 1),
        Err(-2)
    );
    assert_eq!(compute_cone(&[], 64, STAGE_EMPTY, 0), Err(-2));

    // Segments out of bounds.
    assert_eq!(compute_cone(&valid, 0, STAGE_APEX_HEIGHT, 1), Err(-2));
    assert_eq!(
        compute_cone(&valid, MAX_SEGMENTS + 1, STAGE_APEX_HEIGHT, 1),
        Err(-2)
    );

    // Unknown stage or unknown flags.
    assert_eq!(compute_cone(&valid, 64, 3, 0), Err(-2));
    assert_eq!(compute_cone(&valid, 64, STAGE_APEX_HEIGHT, 2), Err(-2));
    assert_eq!(
        compute_cone(&valid, 64, STAGE_BASE_RADIUS, FLAG_EXPLICIT_RADIUS),
        Err(-2)
    );
    assert_eq!(
        compute_cone(&valid, 64, STAGE_EMPTY, FLAG_EXPLICIT_RADIUS),
        Err(-2)
    );

    // Nonfinite inputs.
    for idx in 0..CONE_INPUT_LEN {
        let mut bad = valid;
        bad[idx] = f64::NAN;
        assert_eq!(
            compute_cone(&bad, 64, STAGE_APEX_HEIGHT, FLAG_EXPLICIT_RADIUS),
            Err(-2)
        );
        bad[idx] = f64::INFINITY;
        assert_eq!(
            compute_cone(&bad, 64, STAGE_APEX_HEIGHT, FLAG_EXPLICIT_RADIUS),
            Err(-2)
        );
    }

    // Overflow to nonfinite computed apex.
    let overflow = [
        0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1e308, 1e308, 0.0, 0.0, 2.0,
    ];
    assert_eq!(
        compute_cone(&overflow, 8, STAGE_APEX_HEIGHT, FLAG_EXPLICIT_RADIUS),
        Err(-2)
    );
}

#[test]
fn c_abi_two_pass_and_transactional_contract() {
    let data = world_xy_input([0.0, 0.0, 0.0], [3.0, 0.0, 4.0], 2.0);
    let sentinel_meta = ConePacketMeta {
        positions_len: 17,
        row_offsets_len: 19,
        rows: 23,
    };

    unsafe {
        // Pass 1: size query with null output buffers and 0 capacities.
        let mut meta = sentinel_meta;
        let code = narwhal_pure_core_preview_cone_v1(
            data.as_ptr(),
            CONE_INPUT_LEN,
            64,
            STAGE_APEX_HEIGHT,
            FLAG_EXPLICIT_RADIUS,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        );
        assert_eq!(code, -3);
        // 65 base points + 4 * 2 spoke points = 73 points = 219 f64s, 5 rows => 6 offsets.
        assert_eq!(
            meta,
            ConePacketMeta {
                positions_len: 219,
                row_offsets_len: 6,
                rows: 5,
            }
        );

        // Undersized positions_cap by 1: must return -3 without touching output buffers.
        let mut pos_sentinel = vec![-999.0_f64; 219];
        let mut off_sentinel = vec![777_usize; 6];
        let mut meta_under = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                pos_sentinel.as_mut_ptr(),
                218,
                off_sentinel.as_mut_ptr(),
                6,
                &mut meta_under,
            ),
            -3
        );
        assert_eq!(meta_under, meta);
        assert!(pos_sentinel.iter().all(|&v| v == -999.0));
        assert!(off_sentinel.iter().all(|&v| v == 777));

        // Undersized row_offsets_cap by 1: must return -3 without touching output buffers.
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                pos_sentinel.as_mut_ptr(),
                219,
                off_sentinel.as_mut_ptr(),
                5,
                &mut meta_under,
            ),
            -3
        );
        assert!(pos_sentinel.iter().all(|&v| v == -999.0));
        assert!(off_sentinel.iter().all(|&v| v == 777));

        // Pass 2: exact capacities succeed and match pass 1 metadata.
        let mut meta2 = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                pos_sentinel.as_mut_ptr(),
                219,
                off_sentinel.as_mut_ptr(),
                6,
                &mut meta2,
            ),
            0
        );
        assert_eq!(meta2, meta);
        assert_eq!(off_sentinel, vec![0, 65, 67, 69, 71, 73]);
        // First spoke: points 65..67 => [(2,0,0), (0,0,5)]
        assert_eq!(
            &pos_sentinel[65 * 3..67 * 3],
            &[2.0, 0.0, 0.0, 0.0, 0.0, 5.0]
        );

        // Empty stage succeeds on pass 1 with null buffers and zeroed metadata.
        let mut meta_empty = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_EMPTY,
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut meta_empty,
            ),
            0
        );
        assert_eq!(meta_empty, ConePacketMeta::default());
    }
}

#[test]
fn c_abi_pointer_alignment_aliasing_and_error_transactionality() {
    let data = world_xy_input([0.0, 0.0, 0.0], [3.0, 0.0, 4.0], 2.0);
    let sentinel_meta = ConePacketMeta {
        positions_len: 31,
        row_offsets_len: 37,
        rows: 41,
    };
    let mut pos = vec![-123.0_f64; 219];
    let mut off = vec![555_usize; 6];

    unsafe {
        // Null metadata -> -1.
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                std::ptr::null_mut(),
            ),
            -1
        );

        // Null data -> -1, metadata untouched.
        let mut meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                std::ptr::null(),
                CONE_INPUT_LEN,
                64,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Null positions with nonzero cap -> -1.
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                std::ptr::null_mut(),
                10,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Null row_offsets with nonzero cap -> -1.
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                pos.as_mut_ptr(),
                pos.len(),
                std::ptr::null_mut(),
                2,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Unaligned positions pointer -> -1.
        let unaligned_pos = (pos.as_mut_ptr() as *mut u8).add(1) as *mut f64;
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                unaligned_pos,
                1,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Overlapping data and positions -> -1.
        let mut shared = data;
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                shared.as_ptr(),
                CONE_INPUT_LEN,
                4,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                shared.as_mut_ptr(),
                16,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Overlapping positions and row_offsets -> -1.
        let mut shared_buf = vec![0_usize; 32];
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                4,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                shared_buf.as_mut_ptr() as *mut f64,
                16,
                shared_buf.as_mut_ptr(),
                6,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Excessive capacities -> -2, metadata untouched.
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                pos.as_mut_ptr(),
                MAX_CONE_POSITIONS + 1,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            -2
        );
        assert_eq!(meta, sentinel_meta);

        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                MAX_CONE_ROW_OFFSETS + 1,
                &mut meta,
            ),
            -2
        );
        assert_eq!(meta, sentinel_meta);

        // Sentinel output buffers remain completely untouched across all error paths.
        assert!(pos.iter().all(|&v| v == -123.0));
        assert!(off.iter().all(|&v| v == 555));
    }
}

#[test]
fn c_abi_uninitialized_maybe_uninit_outputs_and_short_error_sentinels() {
    use std::mem::MaybeUninit;

    let data = world_xy_input([0.0, 0.0, 0.0], [3.0, 0.0, 4.0], 2.0);
    unsafe {
        // Pass 1 into uninitialized metadata.
        let mut meta_uninit = MaybeUninit::<ConePacketMeta>::uninit();
        let code = narwhal_pure_core_preview_cone_v1(
            data.as_ptr(),
            CONE_INPUT_LEN,
            64,
            STAGE_APEX_HEIGHT,
            FLAG_EXPLICIT_RADIUS,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            meta_uninit.as_mut_ptr(),
        );
        assert_eq!(code, -3);
        let meta = meta_uninit.assume_init();
        assert_eq!(
            meta,
            ConePacketMeta {
                positions_len: 219,
                row_offsets_len: 6,
                rows: 5,
            }
        );

        // Pass 2 into completely uninitialized MaybeUninit arrays and metadata.
        let mut pos_uninit = [MaybeUninit::<f64>::uninit(); 219];
        let mut off_uninit = [MaybeUninit::<usize>::uninit(); 6];
        let mut meta2_uninit = MaybeUninit::<ConePacketMeta>::uninit();
        let code2 = narwhal_pure_core_preview_cone_v1(
            data.as_ptr(),
            CONE_INPUT_LEN,
            64,
            STAGE_APEX_HEIGHT,
            FLAG_EXPLICIT_RADIUS,
            pos_uninit.as_mut_ptr().cast::<f64>(),
            pos_uninit.len(),
            off_uninit.as_mut_ptr().cast::<usize>(),
            off_uninit.len(),
            meta2_uninit.as_mut_ptr(),
        );
        assert_eq!(code2, 0);
        assert_eq!(meta2_uninit.assume_init(), meta);

        let off_init: Vec<usize> = off_uninit.iter().map(|slot| slot.assume_init()).collect();
        assert_eq!(off_init, vec![0, 65, 67, 69, 71, 73]);
        let pos_init: Vec<f64> = pos_uninit.iter().map(|slot| slot.assume_init()).collect();
        // First spoke: points 65..67 => [(2,0,0), (0,0,5)]
        assert_eq!(&pos_init[65 * 3..67 * 3], &[2.0, 0.0, 0.0, 0.0, 0.0, 5.0]);
        assert_point_close(
            [pos_init[0], pos_init[1], pos_init[2]],
            [2.0, 0.0, 0.0],
            1e-12,
            "uninit base i=0",
        );

        // Empty stage into uninitialized metadata.
        let mut meta_empty = MaybeUninit::<ConePacketMeta>::uninit();
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_EMPTY,
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                meta_empty.as_mut_ptr(),
            ),
            0
        );
        assert_eq!(meta_empty.assume_init(), ConePacketMeta::default());

        // Short-buffer sentinel controls: buffers remain untouched on -3.
        let mut short_pos = [-777.0_f64; 219];
        let mut short_off = [999_usize; 6];
        let mut short_meta = MaybeUninit::<ConePacketMeta>::uninit();
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                short_pos.as_mut_ptr(),
                218,
                short_off.as_mut_ptr(),
                6,
                short_meta.as_mut_ptr(),
            ),
            -3
        );
        assert_eq!(short_meta.assume_init(), meta);
        assert!(short_pos.iter().all(|&v| v == -777.0));
        assert!(short_off.iter().all(|&v| v == 999));

        // Domain error (-2) sentinel controls: buffers AND metadata remain untouched.
        let sentinel_meta = ConePacketMeta {
            positions_len: 11,
            row_offsets_len: 13,
            rows: 17,
        };
        let mut err_meta = sentinel_meta;
        let mut bad_data = data;
        bad_data[0] = f64::NAN;
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                bad_data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_APEX_HEIGHT,
                FLAG_EXPLICIT_RADIUS,
                short_pos.as_mut_ptr(),
                short_pos.len(),
                short_off.as_mut_ptr(),
                short_off.len(),
                &mut err_meta,
            ),
            -2
        );
        assert_eq!(
            narwhal_pure_core_preview_cone_v1(
                data.as_ptr(),
                CONE_INPUT_LEN,
                64,
                STAGE_BASE_RADIUS,
                FLAG_EXPLICIT_RADIUS,
                short_pos.as_mut_ptr(),
                short_pos.len(),
                short_off.as_mut_ptr(),
                short_off.len(),
                &mut err_meta,
            ),
            -2
        );
        assert_eq!(err_meta, sentinel_meta);
        assert!(short_pos.iter().all(|&v| v == -777.0));
        assert!(short_off.iter().all(|&v| v == 999));
    }
}
