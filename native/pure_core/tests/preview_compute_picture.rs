//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, refusal cases, and transactional C ABI tests
//! for the Picture defining-corner preview packet (`preview_compute_picture.rs`).
use narwhal_pure_core::detmath::DetMath;

use narwhal_pure_core::preview_compute_picture::{
    self as picture, Frame, PacketMetadata, Point3, MAX_INPUT_POINTS, MAX_OUTPUT_CAPACITY,
};

fn literal_control_frame() -> Frame {
    Frame {
        origin: [10.0, 20.0, 30.0],
        xaxis: [0.0, 1.0, 0.0],
        yaxis: [0.0, 0.0, 1.0],
        zaxis: [1.0, 0.0, 0.0],
    }
}

fn frame_to_array(frame: Frame) -> [f64; 12] {
    [
        frame.origin[0],
        frame.origin[1],
        frame.origin[2],
        frame.xaxis[0],
        frame.xaxis[1],
        frame.xaxis[2],
        frame.yaxis[0],
        frame.yaxis[1],
        frame.yaxis[2],
        frame.zaxis[0],
        frame.zaxis[1],
        frame.zaxis[2],
    ]
}

fn packet_points(positions: &[f64]) -> Vec<Point3> {
    positions
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect()
}

#[test]
fn literal_control_defining_corners_from_cursor() {
    let frame = literal_control_frame();
    let first = [12.0, 21.0, 31.0];
    let opposite = [99.0, 24.0, 35.0];

    let packet = picture::compute_picture_packet(frame, &[first], opposite).unwrap();
    assert_eq!(packet.rows, 1);
    assert_eq!(packet.row_offsets, vec![0, 5]);
    assert_eq!(packet.positions.len(), 15);

    let corners = packet_points(&packet.positions);
    let expected = vec![
        [12.0, 21.0, 31.0],
        [12.0, 24.0, 31.0],
        [12.0, 24.0, 35.0],
        [12.0, 21.0, 35.0],
        [12.0, 21.0, 31.0],
    ];
    for (idx, corner) in corners.iter().enumerate() {
        assert_eq!(
            corner[0], 12.0,
            "corner {idx} must preserve first-corner elevation x=12, got {corner:?}"
        );
    }
    assert_eq!(corners, expected);
}

#[test]
fn fixed_second_corner_overrides_cursor() {
    let frame = literal_control_frame();
    let first = [12.0, 21.0, 31.0];
    let fixed_opposite = [99.0, 24.0, 35.0];
    let unrelated_cursor = [500.0, -400.0, 900.0];

    let packet =
        picture::compute_picture_packet(frame, &[first, fixed_opposite], unrelated_cursor).unwrap();
    let corners = packet_points(&packet.positions);
    let expected = vec![
        [12.0, 21.0, 31.0],
        [12.0, 24.0, 31.0],
        [12.0, 24.0, 35.0],
        [12.0, 21.0, 35.0],
        [12.0, 21.0, 31.0],
    ];
    for (idx, corner) in corners.iter().enumerate() {
        assert_eq!(
            corner[0], 12.0,
            "corner {idx} must preserve first-corner elevation x=12, got {corner:?}"
        );
    }
    assert_eq!(corners, expected);

    // Extra trailing picks beyond the second corner do not alter the defining rectangle.
    let packet3 = picture::compute_picture_packet(
        frame,
        &[first, fixed_opposite, [1.0, 2.0, 3.0]],
        unrelated_cursor,
    )
    .unwrap();
    assert_eq!(packet3, packet);
}

#[test]
fn empty_stage_returns_zero_rows_without_error() {
    let frame = literal_control_frame();
    let packet = picture::compute_picture_packet(frame, &[], [1.0, 2.0, 3.0]).unwrap();
    assert_eq!(packet.rows, 0);
    assert!(packet.positions.is_empty());
    assert!(packet.row_offsets.is_empty());
}

#[test]
fn rotated_frame_preserves_first_corner_elevation_within_1e12() {
    let angle = std::f64::consts::FRAC_PI_6; // 30 deg
    let (s, c) = angle.dsin_cos();
    let frame = Frame {
        origin: [5.0, -3.0, 2.0],
        xaxis: [c, s, 0.0],
        yaxis: [-s, c, 0.0],
        zaxis: [0.0, 0.0, 1.0],
    };
    // Local (u1=2, v1=3, w1=4) -> world
    let first = [5.0 + 2.0 * c - 3.0 * s, -3.0 + 2.0 * s + 3.0 * c, 6.0];
    // Local (u2=7, v2=-1, w2=25) -> world (different elevation w2=25)
    let opposite = [5.0 + 7.0 * c + 1.0 * s, -3.0 + 7.0 * s - 1.0 * c, 27.0];

    let packet = picture::compute_picture_packet(frame, &[first], opposite).unwrap();
    let corners = packet_points(&packet.positions);
    assert_eq!(corners.len(), 5);

    let expected_local = [
        [2.0, 3.0, 4.0],
        [7.0, 3.0, 4.0],
        [7.0, -1.0, 4.0],
        [2.0, -1.0, 4.0],
        [2.0, 3.0, 4.0],
    ];
    for (idx, (got, loc)) in corners.iter().zip(expected_local.iter()).enumerate() {
        let ex = 5.0 + loc[0] * c - loc[1] * s;
        let ey = -3.0 + loc[0] * s + loc[1] * c;
        let ez = 2.0 + loc[2];
        assert!(
            (got[0] - ex).abs() <= 1e-12
                && (got[1] - ey).abs() <= 1e-12
                && (got[2] - ez).abs() <= 1e-12,
            "corner {idx}: got {got:?}, expected [{ex}, {ey}, {ez}]"
        );
    }
}

#[test]
fn refuses_nonfinite_degenerate_and_overflow_inputs() {
    let good_frame = literal_control_frame();
    let good_pt = [12.0, 21.0, 31.0];
    let good_cur = [99.0, 24.0, 35.0];

    // Non-finite cursor even on empty stage.
    assert_eq!(
        picture::compute_picture_packet(good_frame, &[], [f64::NAN, 0.0, 0.0]),
        Err(-2)
    );
    assert_eq!(
        picture::compute_picture_packet(good_frame, &[good_pt], [f64::INFINITY, 0.0, 0.0]),
        Err(-2)
    );
    // Non-finite picked point.
    assert_eq!(
        picture::compute_picture_packet(good_frame, &[[0.0, f64::NEG_INFINITY, 0.0]], good_cur),
        Err(-2)
    );
    // Degenerate zero-length axis in frame.
    let mut bad_frame = good_frame;
    bad_frame.zaxis = [0.0, 0.0, 0.0];
    assert_eq!(
        picture::compute_picture_packet(bad_frame, &[good_pt], good_cur),
        Err(-2)
    );
    // Non-finite frame origin.
    let mut nan_frame = good_frame;
    nan_frame.origin[1] = f64::NAN;
    assert_eq!(
        picture::compute_picture_packet(nan_frame, &[], good_cur),
        Err(-2)
    );
    // Arithmetic overflow during projection/reconstruction.
    let huge_frame = Frame {
        origin: [0.0, 0.0, 0.0],
        xaxis: [1e200, 0.0, 0.0],
        yaxis: [0.0, 1.0, 0.0],
        zaxis: [0.0, 0.0, 1.0],
    };
    assert_eq!(
        picture::compute_picture_packet(huge_frame, &[[1e200, 0.0, 0.0]], [1.0, 1.0, 0.0]),
        Err(-2)
    );
    // Exceeding MAX_INPUT_POINTS.
    let too_many = vec![good_pt; MAX_INPUT_POINTS + 1];
    assert_eq!(
        picture::compute_picture_packet(good_frame, &too_many, good_cur),
        Err(-2)
    );
}

#[test]
fn c_abi_two_pass_and_transactional_contract() {
    let frame = frame_to_array(literal_control_frame());
    let first = [12.0, 21.0, 31.0];
    let opposite = [99.0, 24.0, 35.0];

    let sentinel_meta = PacketMetadata {
        values: 777,
        rows: 888,
    };
    let sentinel_pos = [123.5_f64; 15];
    let sentinel_off = [999_usize; 2];

    unsafe {
        // 1. Pass-1 size query with NULL outputs and 0 capacities -> -3 and exact metadata.
        let mut meta1 = sentinel_meta;
        let rc = picture::narwhal_pure_core_preview_picture_v1(
            frame.as_ptr(),
            12,
            first.as_ptr(),
            1,
            opposite.as_ptr(),
            3,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta1,
        );
        assert_eq!(rc, -3);
        assert_eq!(
            meta1,
            PacketMetadata {
                values: 15,
                rows: 1
            }
        );

        // 2. Undersized positions capacity -> -3, buffers untouched.
        let mut pos = sentinel_pos;
        let mut off = sentinel_off;
        let mut meta = sentinel_meta;
        let rc = picture::narwhal_pure_core_preview_picture_v1(
            frame.as_ptr(),
            12,
            first.as_ptr(),
            1,
            opposite.as_ptr(),
            3,
            pos.as_mut_ptr(),
            14,
            off.as_mut_ptr(),
            2,
            &mut meta,
        );
        assert_eq!(rc, -3);
        assert_eq!(meta, meta1);
        assert_eq!(pos, sentinel_pos);
        assert_eq!(off, sentinel_off);

        // 3. Undersized row_offsets capacity -> -3, buffers untouched.
        meta = sentinel_meta;
        let rc = picture::narwhal_pure_core_preview_picture_v1(
            frame.as_ptr(),
            12,
            first.as_ptr(),
            1,
            opposite.as_ptr(),
            3,
            pos.as_mut_ptr(),
            15,
            off.as_mut_ptr(),
            1,
            &mut meta,
        );
        assert_eq!(rc, -3);
        assert_eq!(meta, meta1);
        assert_eq!(pos, sentinel_pos);
        assert_eq!(off, sentinel_off);

        // 4. Pass-2 exact capacities -> 0, exact metadata equality and literal control corners.
        let mut meta2 = sentinel_meta;
        let rc = picture::narwhal_pure_core_preview_picture_v1(
            frame.as_ptr(),
            12,
            first.as_ptr(),
            1,
            opposite.as_ptr(),
            3,
            pos.as_mut_ptr(),
            15,
            off.as_mut_ptr(),
            2,
            &mut meta2,
        );
        assert_eq!(rc, 0);
        assert_eq!(meta2, meta1);
        assert_eq!(off, [0, 5]);
        assert_eq!(
            packet_points(&pos),
            vec![
                [12.0, 21.0, 31.0],
                [12.0, 24.0, 31.0],
                [12.0, 24.0, 35.0],
                [12.0, 21.0, 35.0],
                [12.0, 21.0, 31.0],
            ]
        );

        // 5. Empty stage with NULL points and zero capacities -> 0, rows=0, values=0.
        let mut empty_meta = sentinel_meta;
        let rc = picture::narwhal_pure_core_preview_picture_v1(
            frame.as_ptr(),
            12,
            std::ptr::null(),
            0,
            opposite.as_ptr(),
            3,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut empty_meta,
        );
        assert_eq!(rc, 0);
        assert_eq!(empty_meta, PacketMetadata { values: 0, rows: 0 });
    }
}

#[test]
fn c_abi_rejects_null_misaligned_aliasing_and_bad_lengths_transactionally() {
    let frame = frame_to_array(literal_control_frame());
    let first = [12.0, 21.0, 31.0];
    let opposite = [99.0, 24.0, 35.0];

    let sentinel_meta = PacketMetadata {
        values: 33,
        rows: 44,
    };
    let sentinel_pos = [55.0_f64; 15];
    let sentinel_off = [66_usize; 2];

    unsafe {
        let mut pos = sentinel_pos;
        let mut off = sentinel_off;
        let mut meta = sentinel_meta;

        // Null metadata -> -1.
        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                frame.as_ptr(),
                12,
                first.as_ptr(),
                1,
                opposite.as_ptr(),
                3,
                pos.as_mut_ptr(),
                15,
                off.as_mut_ptr(),
                2,
                std::ptr::null_mut(),
            ),
            -1
        );
        assert_eq!(pos, sentinel_pos);
        assert_eq!(off, sentinel_off);

        // Null frame -> -1.
        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                std::ptr::null(),
                12,
                first.as_ptr(),
                1,
                opposite.as_ptr(),
                3,
                pos.as_mut_ptr(),
                15,
                off.as_mut_ptr(),
                2,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Null cursor -> -1.
        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                frame.as_ptr(),
                12,
                first.as_ptr(),
                1,
                std::ptr::null(),
                3,
                pos.as_mut_ptr(),
                15,
                off.as_mut_ptr(),
                2,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Null points with non-zero point_count -> -1.
        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                frame.as_ptr(),
                12,
                std::ptr::null(),
                1,
                opposite.as_ptr(),
                3,
                pos.as_mut_ptr(),
                15,
                off.as_mut_ptr(),
                2,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Null positions with non-zero capacity -> -1.
        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                frame.as_ptr(),
                12,
                first.as_ptr(),
                1,
                opposite.as_ptr(),
                3,
                std::ptr::null_mut(),
                15,
                off.as_mut_ptr(),
                2,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Null row_offsets with non-zero capacity -> -1.
        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                frame.as_ptr(),
                12,
                first.as_ptr(),
                1,
                opposite.as_ptr(),
                3,
                pos.as_mut_ptr(),
                15,
                std::ptr::null_mut(),
                2,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Misaligned positions pointer -> -1.
        let unaligned_pos = (pos.as_mut_ptr() as *mut u8).add(1) as *mut f64;
        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                frame.as_ptr(),
                12,
                first.as_ptr(),
                1,
                opposite.as_ptr(),
                3,
                unaligned_pos,
                14,
                off.as_mut_ptr(),
                2,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);
        assert_eq!(pos, sentinel_pos);

        // Aliasing: positions overlaps frame -> -1.
        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                frame.as_ptr(),
                12,
                first.as_ptr(),
                1,
                opposite.as_ptr(),
                3,
                frame.as_ptr() as *mut f64,
                12,
                off.as_mut_ptr(),
                2,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Aliasing: row_offsets overlaps positions -> -1.
        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                frame.as_ptr(),
                12,
                first.as_ptr(),
                1,
                opposite.as_ptr(),
                3,
                pos.as_mut_ptr(),
                15,
                pos.as_mut_ptr() as *mut usize,
                2,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);
        assert_eq!(pos, sentinel_pos);

        // Aliasing: metadata overlaps frame -> -1.
        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                frame.as_ptr(),
                12,
                first.as_ptr(),
                1,
                opposite.as_ptr(),
                3,
                pos.as_mut_ptr(),
                15,
                off.as_mut_ptr(),
                2,
                frame.as_ptr() as *mut PacketMetadata,
            ),
            -1
        );
        assert_eq!(pos, sentinel_pos);

        // Bad lengths -> -2, sentinels untouched.
        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                frame.as_ptr(),
                11,
                first.as_ptr(),
                1,
                opposite.as_ptr(),
                3,
                pos.as_mut_ptr(),
                15,
                off.as_mut_ptr(),
                2,
                &mut meta,
            ),
            -2
        );
        assert_eq!(meta, sentinel_meta);
        assert_eq!(pos, sentinel_pos);

        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                frame.as_ptr(),
                12,
                first.as_ptr(),
                1,
                opposite.as_ptr(),
                2,
                pos.as_mut_ptr(),
                15,
                off.as_mut_ptr(),
                2,
                &mut meta,
            ),
            -2
        );
        assert_eq!(meta, sentinel_meta);

        // Resource excess -> -2, sentinels untouched.
        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                frame.as_ptr(),
                12,
                first.as_ptr(),
                MAX_INPUT_POINTS + 1,
                opposite.as_ptr(),
                3,
                pos.as_mut_ptr(),
                15,
                off.as_mut_ptr(),
                2,
                &mut meta,
            ),
            -2
        );
        assert_eq!(meta, sentinel_meta);

        assert_eq!(
            picture::narwhal_pure_core_preview_picture_v1(
                frame.as_ptr(),
                12,
                first.as_ptr(),
                1,
                opposite.as_ptr(),
                3,
                pos.as_mut_ptr(),
                MAX_OUTPUT_CAPACITY + 1,
                off.as_mut_ptr(),
                2,
                &mut meta,
            ),
            -2
        );
        assert_eq!(meta, sentinel_meta);
    }
}

#[test]
fn c_abi_publishes_to_uninitialized_maybe_uninit_outputs_and_preserves_short_error_sentinels() {
    use std::mem::MaybeUninit;

    let frame = frame_to_array(literal_control_frame());
    let first = [12.0, 21.0, 31.0];
    let opposite = [99.0, 24.0, 35.0];

    let sentinel_meta = PacketMetadata {
        values: 777,
        rows: 888,
    };
    let sentinel_pos = [123.5_f64; 15];
    let sentinel_off = [999_usize; 2];

    unsafe {
        // 1. Pass-1 query with uninitialized metadata -> -3 and exact initialized metadata.
        let mut uninit_meta1 = MaybeUninit::<PacketMetadata>::uninit();
        let rc = picture::narwhal_pure_core_preview_picture_v1(
            frame.as_ptr(),
            12,
            first.as_ptr(),
            1,
            opposite.as_ptr(),
            3,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            uninit_meta1.as_mut_ptr(),
        );
        assert_eq!(rc, -3);
        let meta1 = uninit_meta1.assume_init();
        assert_eq!(
            meta1,
            PacketMetadata {
                values: 15,
                rows: 1,
            }
        );

        // 2. Short-capacity sentinel control with uninitialized metadata -> -3,
        //    metadata initialized with required sizes, caller output sentinels untouched.
        let mut short_pos = sentinel_pos;
        let mut short_off = sentinel_off;
        let mut uninit_meta_short = MaybeUninit::<PacketMetadata>::uninit();
        let rc = picture::narwhal_pure_core_preview_picture_v1(
            frame.as_ptr(),
            12,
            first.as_ptr(),
            1,
            opposite.as_ptr(),
            3,
            short_pos.as_mut_ptr(),
            14,
            short_off.as_mut_ptr(),
            2,
            uninit_meta_short.as_mut_ptr(),
        );
        assert_eq!(rc, -3);
        assert_eq!(uninit_meta_short.assume_init(), meta1);
        assert_eq!(short_pos, sentinel_pos);
        assert_eq!(short_off, sentinel_off);

        // 3. Error (-1 overlap and -2 malformed) sentinel control -> outputs & metadata untouched.
        let mut err_meta = sentinel_meta;
        let rc = picture::narwhal_pure_core_preview_picture_v1(
            frame.as_ptr(),
            12,
            first.as_ptr(),
            1,
            opposite.as_ptr(),
            3,
            short_pos.as_mut_ptr(),
            15,
            short_pos.as_mut_ptr() as *mut usize,
            2,
            &mut err_meta,
        );
        assert_eq!(rc, -1);
        assert_eq!(err_meta, sentinel_meta);
        assert_eq!(short_pos, sentinel_pos);

        let rc = picture::narwhal_pure_core_preview_picture_v1(
            frame.as_ptr(),
            12,
            first.as_ptr(),
            1,
            opposite.as_ptr(),
            2,
            short_pos.as_mut_ptr(),
            15,
            short_off.as_mut_ptr(),
            2,
            &mut err_meta,
        );
        assert_eq!(rc, -2);
        assert_eq!(err_meta, sentinel_meta);
        assert_eq!(short_pos, sentinel_pos);
        assert_eq!(short_off, sentinel_off);

        // 4. Success with uninitialized MaybeUninit arrays (plus trailing sentinel slot
        //    to verify exact write bounds with no overrun).
        let mut uninit_pos = [MaybeUninit::<f64>::uninit(); 16];
        uninit_pos[15] = MaybeUninit::new(-987.25);
        let mut uninit_off = [MaybeUninit::<usize>::uninit(); 3];
        uninit_off[2] = MaybeUninit::new(4242);
        let mut uninit_meta2 = MaybeUninit::<PacketMetadata>::uninit();

        let rc = picture::narwhal_pure_core_preview_picture_v1(
            frame.as_ptr(),
            12,
            first.as_ptr(),
            1,
            opposite.as_ptr(),
            3,
            uninit_pos.as_mut_ptr().cast::<f64>(),
            uninit_pos.len(),
            uninit_off.as_mut_ptr().cast::<usize>(),
            uninit_off.len(),
            uninit_meta2.as_mut_ptr(),
        );
        assert_eq!(rc, 0);
        assert_eq!(uninit_meta2.assume_init(), meta1);

        let initialized_pos: Vec<f64> = uninit_pos[..15]
            .iter()
            .map(|slot| slot.assume_init())
            .collect();
        assert_eq!(
            packet_points(&initialized_pos),
            vec![
                [12.0, 21.0, 31.0],
                [12.0, 24.0, 31.0],
                [12.0, 24.0, 35.0],
                [12.0, 21.0, 35.0],
                [12.0, 21.0, 31.0],
            ]
        );
        assert_eq!(uninit_pos[15].assume_init(), -987.25);
        assert_eq!(
            [uninit_off[0].assume_init(), uninit_off[1].assume_init()],
            [0, 5]
        );
        assert_eq!(uninit_off[2].assume_init(), 4242);

        // 5. Empty stage with uninitialized metadata and trailing sentinel buffers -> 0,
        //    sentinels untouched.
        let mut empty_meta = MaybeUninit::<PacketMetadata>::uninit();
        let rc = picture::narwhal_pure_core_preview_picture_v1(
            frame.as_ptr(),
            12,
            std::ptr::null(),
            0,
            opposite.as_ptr(),
            3,
            short_pos.as_mut_ptr(),
            short_pos.len(),
            short_off.as_mut_ptr(),
            short_off.len(),
            empty_meta.as_mut_ptr(),
        );
        assert_eq!(rc, 0);
        assert_eq!(
            empty_meta.assume_init(),
            PacketMetadata { values: 0, rows: 0 }
        );
        assert_eq!(short_pos, sentinel_pos);
        assert_eq!(short_off, sentinel_off);
    }
}
