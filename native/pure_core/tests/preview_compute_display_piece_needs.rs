//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent deterministic and C ABI contract tests for generalized display
//! probe-turn demand helpers (`preview_compute_display_piece_needs`).

use narwhal_pure_core::preview_compute_display_piece_needs::{
    compute_piece_needs, compute_piece_segments_for, narwhal_pure_core_display_piece_needs_v1,
    narwhal_pure_core_display_piece_segments_v1, PieceNeedsError, DEFAULT_MAXIMUM,
    DEFAULT_MAX_ANGLE_DEG, DEFAULT_MIN_CHORD_FACTOR, ERR_INPUT, ERR_NULL, ERR_SIZE, MAX_POINTS,
    MAX_SEGMENTS,
};
use std::f64::consts::PI;
use std::mem::{size_of, MaybeUninit};
use std::ptr;

const X: [f64; 3] = [1.0, 0.0, 0.0];
const Y: [f64; 3] = [0.0, 1.0, 0.0];

#[test]
fn literal_single_right_angle_interval_angle_only() {
    let pts = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let tans = [X, Y];
    let needs = compute_piece_needs(&pts, &tans, 0.0, 90.0, DEFAULT_MIN_CHORD_FACTOR).unwrap();
    assert_eq!(needs.len(), 1);
    assert!((needs[0] - 1.0).abs() <= 1e-12, "got {}", needs[0]);

    let count =
        compute_piece_segments_for(&pts, &tans, 0.0, 90.0, DEFAULT_MIN_CHORD_FACTOR, 1024).unwrap();
    assert_eq!(count, 1);
}

#[test]
fn literal_two_intervals_uses_k_times_worst_not_sum() {
    let pts = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
    let tans = [X, Y, Y];
    let needs = compute_piece_needs(&pts, &tans, 0.0, 90.0, DEFAULT_MIN_CHORD_FACTOR).unwrap();
    assert_eq!(needs.len(), 2);
    assert!((needs[0] - 1.0).abs() <= 1e-12, "got {}", needs[0]);
    assert_eq!(needs[1], 0.0);

    // count = ceil(2 * max(1.0, 0.0) - 1e-9) = 2, NOT sum(needs) = 1.
    let count =
        compute_piece_segments_for(&pts, &tans, 0.0, 90.0, DEFAULT_MIN_CHORD_FACTOR, 1024).unwrap();
    assert_eq!(count, 2);
}

#[test]
fn literal_collinear_tangents_give_zero_needs_and_count_one() {
    let pts = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
    let tans = [X, X, X];
    let needs = compute_piece_needs(
        &pts,
        &tans,
        0.01,
        DEFAULT_MAX_ANGLE_DEG,
        DEFAULT_MIN_CHORD_FACTOR,
    )
    .unwrap();
    assert_eq!(needs, vec![0.0, 0.0]);

    let count = compute_piece_segments_for(
        &pts,
        &tans,
        0.01,
        DEFAULT_MAX_ANGLE_DEG,
        DEFAULT_MIN_CHORD_FACTOR,
        DEFAULT_MAXIMUM,
    )
    .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn literal_right_angle_chord_demand_with_angle_disabled() {
    let pts = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let tans = [X, Y];
    let tol = PI / 16.0;
    // chord_need = sqrt((pi/2) * 1.0 / (8 * pi/16)) = sqrt(1) = 1.0
    let needs = compute_piece_needs(&pts, &tans, tol, 0.0, DEFAULT_MIN_CHORD_FACTOR).unwrap();
    assert_eq!(needs.len(), 1);
    assert!((needs[0] - 1.0).abs() <= 1e-12, "got {}", needs[0]);

    let count =
        compute_piece_segments_for(&pts, &tans, tol, 0.0, DEFAULT_MIN_CHORD_FACTOR, 1024).unwrap();
    assert_eq!(count, 1);
}

#[test]
fn matched_empty_and_single_point_return_empty_needs_and_count_one() {
    assert_eq!(
        compute_piece_needs(
            &[],
            &[],
            0.01,
            DEFAULT_MAX_ANGLE_DEG,
            DEFAULT_MIN_CHORD_FACTOR
        ),
        Ok(vec![])
    );
    assert_eq!(
        compute_piece_segments_for(
            &[],
            &[],
            0.01,
            DEFAULT_MAX_ANGLE_DEG,
            DEFAULT_MIN_CHORD_FACTOR,
            DEFAULT_MAXIMUM
        ),
        Ok(1)
    );

    let one_p = [[1.0, 2.0, 3.0]];
    let one_t = [X];
    assert_eq!(
        compute_piece_needs(
            &one_p,
            &one_t,
            0.01,
            DEFAULT_MAX_ANGLE_DEG,
            DEFAULT_MIN_CHORD_FACTOR
        ),
        Ok(vec![])
    );
    assert_eq!(
        compute_piece_segments_for(
            &one_p,
            &one_t,
            0.01,
            DEFAULT_MAX_ANGLE_DEG,
            DEFAULT_MIN_CHORD_FACTOR,
            DEFAULT_MAXIMUM
        ),
        Ok(1)
    );
}

#[test]
fn short_chord_cap_and_disable_control() {
    // Small segment length 0.01, 90-degree turn, tolerance 0.01, max_angle_deg 5.0:
    // angle_need raw = 90 / 5 = 18.0
    // chord_need = sqrt((pi/2) * 0.01 / (8 * 0.01)) = sqrt(pi / 16) ~= 0.443113462726
    // With min_chord_factor = 4.0: cap = 0.01 / (4.0 * 0.01) = 0.25 -> angle_need capped to 0.25,
    // so max(chord_need, angle_need) = chord_need.
    // With min_chord_factor = 0.0: cap disabled -> angle_need remains 18.0.
    let pts = [[0.0, 0.0, 0.0], [0.01, 0.0, 0.0]];
    let tans = [X, Y];
    let capped = compute_piece_needs(&pts, &tans, 0.01, 5.0, 4.0).unwrap();
    let expected_chord = (PI / 16.0).sqrt();
    assert!((capped[0] - expected_chord).abs() <= 1e-12);

    let uncapped = compute_piece_needs(&pts, &tans, 0.01, 5.0, 0.0).unwrap();
    assert!((uncapped[0] - 18.0).abs() <= 1e-12);

    let count_clamped = compute_piece_segments_for(&pts, &tans, 0.01, 5.0, 0.0, 10).unwrap();
    assert_eq!(count_clamped, 10);
}

#[test]
fn degenerate_zero_tangent_produces_zero_need() {
    let pts = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let tans = [[0.0, 0.0, 0.0], Y];
    let needs = compute_piece_needs(&pts, &tans, 0.01, 5.0, 4.0).unwrap();
    assert_eq!(needs, vec![0.0]);
    let count = compute_piece_segments_for(&pts, &tans, 0.01, 5.0, 4.0, 1024).unwrap();
    assert_eq!(count, 1);
}

#[test]
fn rust_api_refuses_mismatched_lengths_nonfinite_and_invalid_maximum() {
    let pts2 = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let tans1 = [X];
    assert_eq!(
        compute_piece_needs(&pts2, &tans1, 0.01, 5.0, 4.0),
        Err(PieceNeedsError::LengthMismatch)
    );
    assert_eq!(
        compute_piece_segments_for(&pts2, &tans1, 0.01, 5.0, 4.0, 1024),
        Err(PieceNeedsError::LengthMismatch)
    );

    let bad_pts = [[f64::NAN, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let tans2 = [X, Y];
    assert_eq!(
        compute_piece_needs(&bad_pts, &tans2, 0.01, 5.0, 4.0),
        Err(PieceNeedsError::NonFiniteInput)
    );
    assert_eq!(
        compute_piece_needs(&pts2, &tans2, f64::INFINITY, 5.0, 4.0),
        Err(PieceNeedsError::NonFiniteInput)
    );
    assert_eq!(
        compute_piece_needs(&pts2, &tans2, 0.01, f64::NAN, 4.0),
        Err(PieceNeedsError::NonFiniteInput)
    );
    assert_eq!(
        compute_piece_needs(&pts2, &tans2, 0.01, 5.0, f64::NEG_INFINITY),
        Err(PieceNeedsError::NonFiniteInput)
    );

    assert_eq!(
        compute_piece_segments_for(&pts2, &tans2, 0.01, 5.0, 4.0, 0),
        Err(PieceNeedsError::InvalidMaximum)
    );
    assert_eq!(
        compute_piece_segments_for(&pts2, &tans2, 0.01, 5.0, 4.0, MAX_SEGMENTS + 1),
        Err(PieceNeedsError::InvalidMaximum)
    );

    // Overflowing chord demand: huge segment / tiny positive tolerance -> infinite need
    let huge_pts = [[0.0, 0.0, 0.0], [1e308, 0.0, 0.0]];
    assert_eq!(
        compute_piece_needs(&huge_pts, &tans2, 1e-308, 0.0, 0.0),
        Err(PieceNeedsError::NonFiniteResult)
    );
    assert_eq!(
        compute_piece_segments_for(&huge_pts, &tans2, 1e-308, 0.0, 0.0, 1024),
        Err(PieceNeedsError::NonFiniteResult)
    );
}

#[test]
fn c_abi_two_pass_size_query_write_and_transactional_sentinels() {
    let pts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0];
    let tans = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0];

    // Pass 1: pure size query with null output and 0 capacity.
    let mut out_len = u64::MAX;
    let status = unsafe {
        narwhal_pure_core_display_piece_needs_v1(
            pts.as_ptr(),
            3,
            tans.as_ptr(),
            3,
            0.0,
            90.0,
            DEFAULT_MIN_CHORD_FACTOR,
            ptr::null_mut(),
            0,
            &mut out_len,
        )
    };
    assert_eq!(status, ERR_SIZE);
    assert_eq!(out_len, 2);

    // Undersized non-null buffer: returns ERR_SIZE, updates out_len, leaves buffer sentinel untouched.
    let mut tiny_buf = [42.25_f64];
    out_len = u64::MAX;
    let status = unsafe {
        narwhal_pure_core_display_piece_needs_v1(
            pts.as_ptr(),
            3,
            tans.as_ptr(),
            3,
            0.0,
            90.0,
            DEFAULT_MIN_CHORD_FACTOR,
            tiny_buf.as_mut_ptr(),
            tiny_buf.len(),
            &mut out_len,
        )
    };
    assert_eq!(status, ERR_SIZE);
    assert_eq!(out_len, 2);
    assert_eq!(tiny_buf, [42.25_f64]);

    // Pass 2: exact capacity writes expected values.
    let mut out_buf = [-1.0_f64; 2];
    out_len = u64::MAX;
    let status = unsafe {
        narwhal_pure_core_display_piece_needs_v1(
            pts.as_ptr(),
            3,
            tans.as_ptr(),
            3,
            0.0,
            90.0,
            DEFAULT_MIN_CHORD_FACTOR,
            out_buf.as_mut_ptr(),
            out_buf.len(),
            &mut out_len,
        )
    };
    assert_eq!(status, 0);
    assert_eq!(out_len, 2);
    assert!((out_buf[0] - 1.0).abs() <= 1e-12);
    assert_eq!(out_buf[1], 0.0);

    // Segment count C ABI on the same two-interval literal -> 2.
    let mut out_seg = u64::MAX;
    let status = unsafe {
        narwhal_pure_core_display_piece_segments_v1(
            pts.as_ptr(),
            3,
            tans.as_ptr(),
            3,
            0.0,
            90.0,
            DEFAULT_MIN_CHORD_FACTOR,
            1024,
            &mut out_seg,
        )
    };
    assert_eq!(status, 0);
    assert_eq!(out_seg, 2);
}

#[test]
fn c_abi_matched_empty_and_single_point_accept_null_empty_spans() {
    let mut out_len = u64::MAX;
    let status = unsafe {
        narwhal_pure_core_display_piece_needs_v1(
            ptr::null(),
            0,
            ptr::null(),
            0,
            0.01,
            5.0,
            4.0,
            ptr::null_mut(),
            0,
            &mut out_len,
        )
    };
    assert_eq!(status, 0);
    assert_eq!(out_len, 0);

    let mut out_seg = u64::MAX;
    let status = unsafe {
        narwhal_pure_core_display_piece_segments_v1(
            ptr::null(),
            0,
            ptr::null(),
            0,
            0.01,
            5.0,
            4.0,
            1024,
            &mut out_seg,
        )
    };
    assert_eq!(status, 0);
    assert_eq!(out_seg, 1);
}

#[test]
fn c_abi_refusals_preserve_sentinels_for_null_alignment_aliasing_and_input_errors() {
    let mut pts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut tans = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let mut out_buf = [77.5_f64; 2];
    let mut out_len = 0xDEAD_BEEF_u64;
    let mut out_seg = 0xCAFE_BABE_u64;

    // Null output count pointers.
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_needs_v1(
                pts.as_ptr(),
                2,
                tans.as_ptr(),
                2,
                0.0,
                90.0,
                4.0,
                out_buf.as_mut_ptr(),
                2,
                ptr::null_mut(),
            )
        },
        ERR_NULL
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_segments_v1(
                pts.as_ptr(),
                2,
                tans.as_ptr(),
                2,
                0.0,
                90.0,
                4.0,
                1024,
                ptr::null_mut(),
            )
        },
        ERR_NULL
    );

    // Mismatched lengths leave sentinels untouched.
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_needs_v1(
                pts.as_ptr(),
                2,
                tans.as_ptr(),
                1,
                0.0,
                90.0,
                4.0,
                out_buf.as_mut_ptr(),
                2,
                &mut out_len,
            )
        },
        ERR_INPUT
    );
    assert_eq!(out_len, 0xDEAD_BEEF_u64);
    assert_eq!(out_buf, [77.5_f64; 2]);

    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_segments_v1(
                pts.as_ptr(),
                2,
                tans.as_ptr(),
                1,
                0.0,
                90.0,
                4.0,
                1024,
                &mut out_seg,
            )
        },
        ERR_INPUT
    );
    assert_eq!(out_seg, 0xCAFE_BABE_u64);

    // Aliasing: out_needs aliases points or tangents.
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_needs_v1(
                pts.as_ptr(),
                2,
                tans.as_ptr(),
                2,
                0.0,
                90.0,
                4.0,
                pts.as_mut_ptr(),
                1,
                &mut out_len,
            )
        },
        ERR_NULL
    );
    assert_eq!(out_len, 0xDEAD_BEEF_u64);

    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_needs_v1(
                pts.as_ptr(),
                2,
                tans.as_ptr(),
                2,
                0.0,
                90.0,
                4.0,
                tans.as_mut_ptr(),
                1,
                &mut out_len,
            )
        },
        ERR_NULL
    );
    assert_eq!(out_len, 0xDEAD_BEEF_u64);

    // Misaligned output pointer.
    let mut unaligned = [0u8; 32];
    let bad_ptr = unsafe { unaligned.as_mut_ptr().add(1) }.cast::<f64>();
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_needs_v1(
                pts.as_ptr(),
                2,
                tans.as_ptr(),
                2,
                0.0,
                90.0,
                4.0,
                bad_ptr,
                1,
                &mut out_len,
            )
        },
        ERR_NULL
    );
    assert_eq!(out_len, 0xDEAD_BEEF_u64);

    // Exceeding MAX_POINTS / invalid maximum leave sentinels untouched.
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_segments_v1(
                pts.as_ptr(),
                2,
                tans.as_ptr(),
                2,
                0.0,
                90.0,
                4.0,
                0,
                &mut out_seg,
            )
        },
        ERR_INPUT
    );
    assert_eq!(out_seg, 0xCAFE_BABE_u64);

    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_needs_v1(
                pts.as_ptr(),
                MAX_POINTS + 1,
                tans.as_ptr(),
                MAX_POINTS + 1,
                0.0,
                90.0,
                4.0,
                out_buf.as_mut_ptr(),
                2,
                &mut out_len,
            )
        },
        ERR_INPUT
    );
    assert_eq!(out_len, 0xDEAD_BEEF_u64);
    assert_eq!(out_buf, [77.5_f64; 2]);
}

#[test]
fn c_abi_maybe_uninit_outputs_succeed_for_exact_oversized_empty_and_segments() {
    let pts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0];
    let tans = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0];

    // Pass 1 size query with uninitialized out_len.
    let mut uninit_len = MaybeUninit::<u64>::uninit();
    let status = unsafe {
        narwhal_pure_core_display_piece_needs_v1(
            pts.as_ptr(),
            3,
            tans.as_ptr(),
            3,
            0.0,
            90.0,
            DEFAULT_MIN_CHORD_FACTOR,
            ptr::null_mut(),
            0,
            uninit_len.as_mut_ptr(),
        )
    };
    assert_eq!(status, ERR_SIZE);
    assert_eq!(unsafe { uninit_len.assume_init() }, 2);

    // Short non-null uninitialized output buffer also reports ERR_SIZE and writes out_len.
    let mut short_uninit = MaybeUninit::<[f64; 1]>::uninit();
    let mut short_len = MaybeUninit::<u64>::uninit();
    let status = unsafe {
        narwhal_pure_core_display_piece_needs_v1(
            pts.as_ptr(),
            3,
            tans.as_ptr(),
            3,
            0.0,
            90.0,
            DEFAULT_MIN_CHORD_FACTOR,
            short_uninit.as_mut_ptr().cast::<f64>(),
            1,
            short_len.as_mut_ptr(),
        )
    };
    assert_eq!(status, ERR_SIZE);
    assert_eq!(unsafe { short_len.assume_init() }, 2);

    // Exact uninitialized output buffer and uninitialized out_len.
    let mut uninit_needs = MaybeUninit::<[f64; 2]>::uninit();
    let mut exact_len = MaybeUninit::<u64>::uninit();
    let status = unsafe {
        narwhal_pure_core_display_piece_needs_v1(
            pts.as_ptr(),
            3,
            tans.as_ptr(),
            3,
            0.0,
            90.0,
            DEFAULT_MIN_CHORD_FACTOR,
            uninit_needs.as_mut_ptr().cast::<f64>(),
            2,
            exact_len.as_mut_ptr(),
        )
    };
    assert_eq!(status, 0);
    assert_eq!(unsafe { exact_len.assume_init() }, 2);
    let init_needs = unsafe { uninit_needs.assume_init() };
    assert!((init_needs[0] - 1.0).abs() <= 1e-12);
    assert_eq!(init_needs[1], 0.0);

    // Oversized uninitialized output buffer: only the required prefix is initialized.
    let mut oversized = MaybeUninit::<[f64; 4]>::uninit();
    let mut oversized_len = MaybeUninit::<u64>::uninit();
    let status = unsafe {
        narwhal_pure_core_display_piece_needs_v1(
            pts.as_ptr(),
            3,
            tans.as_ptr(),
            3,
            0.0,
            90.0,
            DEFAULT_MIN_CHORD_FACTOR,
            oversized.as_mut_ptr().cast::<f64>(),
            4,
            oversized_len.as_mut_ptr(),
        )
    };
    assert_eq!(status, 0);
    assert_eq!(unsafe { oversized_len.assume_init() }, 2);
    let head0 = unsafe { oversized.as_ptr().cast::<f64>().read() };
    let head1 = unsafe { oversized.as_ptr().cast::<f64>().add(1).read() };
    assert!((head0 - 1.0).abs() <= 1e-12);
    assert_eq!(head1, 0.0);

    // Single-point input (0 intervals) with non-null uninitialized output allocation.
    let mut zero_req_buf = MaybeUninit::<[f64; 1]>::uninit();
    let mut zero_req_len = MaybeUninit::<u64>::uninit();
    let status = unsafe {
        narwhal_pure_core_display_piece_needs_v1(
            pts.as_ptr(),
            1,
            tans.as_ptr(),
            1,
            0.0,
            90.0,
            DEFAULT_MIN_CHORD_FACTOR,
            zero_req_buf.as_mut_ptr().cast::<f64>(),
            1,
            zero_req_len.as_mut_ptr(),
        )
    };
    assert_eq!(status, 0);
    assert_eq!(unsafe { zero_req_len.assume_init() }, 0);

    // Segment count C ABI into uninitialized u64.
    let mut uninit_seg = MaybeUninit::<u64>::uninit();
    let status = unsafe {
        narwhal_pure_core_display_piece_segments_v1(
            pts.as_ptr(),
            3,
            tans.as_ptr(),
            3,
            0.0,
            90.0,
            DEFAULT_MIN_CHORD_FACTOR,
            1024,
            uninit_seg.as_mut_ptr(),
        )
    };
    assert_eq!(status, 0);
    assert_eq!(unsafe { uninit_seg.assume_init() }, 2);
}

#[test]
fn c_abi_uninit_and_sentinel_controls_preserve_buffers_on_short_and_error_paths() {
    let mut pts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0];
    let mut tans = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0];

    // Short buffer sentinel control: ERR_SIZE writes out_len but leaves out_needs untouched.
    let mut short_sentinel = [42.25_f64; 2];
    let mut out_len = u64::MAX;
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_needs_v1(
                pts.as_ptr(),
                3,
                tans.as_ptr(),
                3,
                0.0,
                90.0,
                DEFAULT_MIN_CHORD_FACTOR,
                short_sentinel.as_mut_ptr(),
                1,
                &mut out_len,
            )
        },
        ERR_SIZE
    );
    assert_eq!(out_len, 2);
    assert_eq!(short_sentinel, [42.25_f64; 2]);

    // Output-vs-output aliasing (out_len overlaps out_needs) leaves shared sentinel untouched.
    let mut shared_u64 = 0x1122_3344_5566_7788_u64;
    let shared_f64_ptr = (&mut shared_u64 as *mut u64).cast::<f64>();
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_needs_v1(
                pts.as_ptr(),
                3,
                tans.as_ptr(),
                3,
                0.0,
                90.0,
                DEFAULT_MIN_CHORD_FACTOR,
                shared_f64_ptr,
                1,
                &mut shared_u64,
            )
        },
        ERR_NULL
    );
    assert_eq!(shared_u64, 0x1122_3344_5566_7788_u64);

    // Output capacity byte-span overflow (> isize::MAX) returns ERR_NULL and leaves out_len untouched.
    out_len = 0xDEAD_BEEF_u64;
    let too_many_f64 = (isize::MAX as usize / size_of::<f64>()) + 1;
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_needs_v1(
                pts.as_ptr(),
                3,
                tans.as_ptr(),
                3,
                0.0,
                90.0,
                DEFAULT_MIN_CHORD_FACTOR,
                short_sentinel.as_mut_ptr(),
                too_many_f64,
                &mut out_len,
            )
        },
        ERR_NULL
    );
    assert_eq!(out_len, 0xDEAD_BEEF_u64);
    assert_eq!(short_sentinel, [42.25_f64; 2]);

    // Segment output aliasing points or tangents returns ERR_NULL and leaves input untouched.
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_segments_v1(
                pts.as_ptr(),
                3,
                tans.as_ptr(),
                3,
                0.0,
                90.0,
                DEFAULT_MIN_CHORD_FACTOR,
                1024,
                pts.as_mut_ptr().cast::<u64>(),
            )
        },
        ERR_NULL
    );
    assert_eq!(pts[0], 0.0);
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_segments_v1(
                pts.as_ptr(),
                3,
                tans.as_ptr(),
                3,
                0.0,
                90.0,
                DEFAULT_MIN_CHORD_FACTOR,
                1024,
                tans.as_mut_ptr().cast::<u64>(),
            )
        },
        ERR_NULL
    );
    assert_eq!(tans[0], 1.0);

    // Non-finite input and non-finite result leave sentinels untouched.
    let nan_pts = [f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0];
    let two_tans = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_needs_v1(
                nan_pts.as_ptr(),
                2,
                two_tans.as_ptr(),
                2,
                0.01,
                5.0,
                4.0,
                short_sentinel.as_mut_ptr(),
                2,
                &mut out_len,
            )
        },
        ERR_INPUT
    );
    assert_eq!(out_len, 0xDEAD_BEEF_u64);
    assert_eq!(short_sentinel, [42.25_f64; 2]);

    let huge_pts = [0.0, 0.0, 0.0, 1e308, 0.0, 0.0];
    let mut out_seg = 0xCAFE_BABE_u64;
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_needs_v1(
                huge_pts.as_ptr(),
                2,
                two_tans.as_ptr(),
                2,
                1e-308,
                0.0,
                0.0,
                short_sentinel.as_mut_ptr(),
                2,
                &mut out_len,
            )
        },
        ERR_INPUT
    );
    assert_eq!(out_len, 0xDEAD_BEEF_u64);
    assert_eq!(short_sentinel, [42.25_f64; 2]);
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_segments_v1(
                huge_pts.as_ptr(),
                2,
                two_tans.as_ptr(),
                2,
                1e-308,
                0.0,
                0.0,
                1024,
                &mut out_seg,
            )
        },
        ERR_INPUT
    );
    assert_eq!(out_seg, 0xCAFE_BABE_u64);

    // Uninitialized buffers reused across an error call then a valid OK call.
    let mut reuse_needs = MaybeUninit::<[f64; 2]>::uninit();
    let mut reuse_len = MaybeUninit::<u64>::uninit();
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_needs_v1(
                nan_pts.as_ptr(),
                2,
                two_tans.as_ptr(),
                2,
                0.0,
                90.0,
                4.0,
                reuse_needs.as_mut_ptr().cast::<f64>(),
                2,
                reuse_len.as_mut_ptr(),
            )
        },
        ERR_INPUT
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_display_piece_needs_v1(
                pts.as_ptr(),
                3,
                tans.as_ptr(),
                3,
                0.0,
                90.0,
                DEFAULT_MIN_CHORD_FACTOR,
                reuse_needs.as_mut_ptr().cast::<f64>(),
                2,
                reuse_len.as_mut_ptr(),
            )
        },
        0
    );
    assert_eq!(unsafe { reuse_len.assume_init() }, 2);
    let init_reuse = unsafe { reuse_needs.assume_init() };
    assert!((init_reuse[0] - 1.0).abs() <= 1e-12);
    assert_eq!(init_reuse[1], 0.0);
}
