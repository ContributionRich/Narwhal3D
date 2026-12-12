//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls and C ABI contract tests for
//! `preview_compute_polycurve_stitch`.

use std::mem::MaybeUninit;

use narwhal_pure_core::preview_compute_polycurve_stitch::{
    narwhal_pure_core_polycurve_display_stitch_v1, stitch_ordered_segments, ERR_INPUT, ERR_POINTER,
    ERR_SIZE, JOINT_TOLERANCE, MAX_POINTS, MAX_SEGMENTS,
};

fn pack_segments(segments: &[&[[f64; 3]]]) -> (Vec<f64>, Vec<usize>) {
    let mut points = Vec::new();
    let mut offsets = Vec::with_capacity(segments.len() + 1);
    offsets.push(0);
    let mut total = 0usize;
    for seg in segments {
        for p in *seg {
            points.extend_from_slice(p);
        }
        total += seg.len();
        offsets.push(total);
    }
    (points, offsets)
}

#[test]
fn literal_shared_joint_and_interior_corner_preserved() {
    // Issue #755 independent literal control:
    // segmentA=[(0,0,0),(1,0,0)], B=[(1,0,0),(1,1,0),(2,1,0)]
    // => [(0,0,0),(1,0,0),(1,1,0),(2,1,0)]
    let seg_a = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let seg_b = [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [2.0, 1.0, 0.0]];
    let (pts, offsets) = pack_segments(&[&seg_a, &seg_b]);

    let stitched = stitch_ordered_segments(&pts, &offsets).expect("valid stitch");
    assert_eq!(
        stitched,
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [2.0, 1.0, 0.0],
        ]
    );
}

#[test]
fn literal_disjoint_segment_retains_both_points_without_gap_repair() {
    // Issue #755 independent literal control:
    // A + B + disjoint C=[(5,1,0),(6,1,0)] must retain both points of C in order.
    let seg_a = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let seg_b = [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [2.0, 1.0, 0.0]];
    let seg_c = [[5.0, 1.0, 0.0], [6.0, 1.0, 0.0]];
    let (pts, offsets) = pack_segments(&[&seg_a, &seg_b, &seg_c]);

    let stitched = stitch_ordered_segments(&pts, &offsets).expect("valid stitch");
    assert_eq!(
        stitched,
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [2.0, 1.0, 0.0],
            [5.0, 1.0, 0.0],
            [6.0, 1.0, 0.0],
        ]
    );
}

#[test]
fn literal_strict_threshold_at_exact_1e_9_and_5e_10() {
    assert_eq!(JOINT_TOLERANCE, 1e-9);

    // At joint distance exactly 1e-9: MUST retain both points (strict `< 1e-9`).
    let seg_a = [[-1.0, 0.0, 0.0], [0.0, 0.0, 0.0]];
    let seg_exact = [[1e-9, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let (pts_exact, off_exact) = pack_segments(&[&seg_a, &seg_exact]);
    let stitched_exact = stitch_ordered_segments(&pts_exact, &off_exact).expect("valid exact");
    assert_eq!(
        stitched_exact,
        vec![
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [1e-9, 0.0, 0.0],
            [1.0, 0.0, 0.0],
        ]
    );

    // At joint distance 5e-10 (< 1e-9): MUST suppress only the second segment's first point.
    let seg_below = [[5e-10, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let (pts_below, off_below) = pack_segments(&[&seg_a, &seg_below]);
    let stitched_below = stitch_ordered_segments(&pts_below, &off_below).expect("valid below");
    assert_eq!(
        stitched_below,
        vec![[-1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]
    );

    // 3D diagonal distance strictly below 1e-9 vs strictly above 1e-9.
    let seg_3d_near = [[5e-10, 5e-10, 5e-10], [2.0, 3.0, 4.0]]; // dist = sqrt(75)*1e-10 ~ 8.66e-10 < 1e-9
    let (pts_near, off_near) = pack_segments(&[&seg_a, &seg_3d_near]);
    let stitched_near = stitch_ordered_segments(&pts_near, &off_near).expect("valid 3d near");
    assert_eq!(
        stitched_near,
        vec![[-1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [2.0, 3.0, 4.0]]
    );

    let seg_3d_far = [[6e-10, 6e-10, 6e-10], [2.0, 3.0, 4.0]]; // dist = sqrt(108)*1e-10 ~ 1.039e-9 >= 1e-9
    let (pts_far, off_far) = pack_segments(&[&seg_a, &seg_3d_far]);
    let stitched_far = stitch_ordered_segments(&pts_far, &off_far).expect("valid 3d far");
    assert_eq!(
        stitched_far,
        vec![
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [6e-10, 6e-10, 6e-10],
            [2.0, 3.0, 4.0],
        ]
    );
}

#[test]
fn literal_rational_quarter_arc_interior_point_preserved() {
    // Issue #755 curved segment fixture:
    // Degree 2 rational quarter arc with CV [(1,0,0), (1,1,0), (0,1,0)],
    // weights [1, sqrt(0.5), 1], full knots [0,0,0,1,1,1].
    // Midpoint at t = 0.5 is analytically (sqrt(0.5), sqrt(0.5), 0).
    let s = 0.5_f64.sqrt();
    let lead_line = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let quarter_arc = [[1.0, 0.0, 0.0], [s, s, 0.0], [0.0, 1.0, 0.0]];
    let tail_line = [[0.0, 1.0, 0.0], [-1.0, 1.0, 0.0]];
    let (pts, offsets) = pack_segments(&[&lead_line, &quarter_arc, &tail_line]);

    let stitched = stitch_ordered_segments(&pts, &offsets).expect("valid arc stitch");
    assert_eq!(
        stitched,
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [s, s, 0.0],
            [0.0, 1.0, 0.0],
            [-1.0, 1.0, 0.0],
        ]
    );
}

#[test]
fn empty_segments_single_point_segments_and_closed_loop_preserved() {
    // 0 segments => empty output
    assert_eq!(
        stitch_ordered_segments(&[], &[0]).expect("empty"),
        Vec::<[f64; 3]>::new()
    );

    // Interspersed empty segments do not break joint detection
    let s1 = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let s2 = [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0]];
    let s3 = [[1.0, 1.0, 0.0], [0.0, 0.0, 0.0]]; // closes loop back to s1[0]
    let (pts, offsets) = pack_segments(&[&[], &s1, &[], &s2, &[], &s3, &[]]);
    let stitched = stitch_ordered_segments(&pts, &offsets).expect("closed loop");
    assert_eq!(
        stitched,
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
        ]
    );

    // Single-point segment matching previous point is suppressed; disjoint single-point is kept
    let p_same = [[1.0, 0.0, 0.0]];
    let p_disjoint = [[4.0, 0.0, 0.0]];
    let (pts2, off2) = pack_segments(&[&s1, &p_same, &p_disjoint]);
    let stitched2 = stitch_ordered_segments(&pts2, &off2).expect("single-point segments");
    assert_eq!(
        stitched2,
        vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [4.0, 0.0, 0.0]]
    );
}

#[test]
fn malformed_lengths_indices_nonfinite_and_overflow_refused() {
    // Empty offsets
    assert_eq!(stitch_ordered_segments(&[], &[]), Err(ERR_INPUT));

    // Points length not multiple of 3
    assert_eq!(
        stitch_ordered_segments(&[0.0, 1.0], &[0, 0]),
        Err(ERR_INPUT)
    );

    // First offset != 0
    assert_eq!(
        stitch_ordered_segments(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0], &[1, 2]),
        Err(ERR_INPUT)
    );

    // Non-monotonic offsets
    assert_eq!(
        stitch_ordered_segments(
            &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0],
            &[0, 2, 1, 3]
        ),
        Err(ERR_INPUT)
    );

    // Last offset != point_count (too small and too large)
    assert_eq!(
        stitch_ordered_segments(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0], &[0, 1]),
        Err(ERR_INPUT)
    );
    assert_eq!(
        stitch_ordered_segments(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0], &[0, 3]),
        Err(ERR_INPUT)
    );

    // Non-finite coordinates (NaN, +inf, -inf)
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            stitch_ordered_segments(&[0.0, bad, 0.0, 1.0, 0.0, 0.0], &[0, 2]),
            Err(ERR_INPUT)
        );
    }

    // Overflowing distance between extreme finite coordinates
    let extreme_a = [[-1e200, 0.0, 0.0]];
    let extreme_b = [[1e200, 0.0, 0.0]];
    let (pts_ext, off_ext) = pack_segments(&[&extreme_a, &extreme_b]);
    assert_eq!(stitch_ordered_segments(&pts_ext, &off_ext), Err(ERR_INPUT));
}

#[test]
fn c_abi_two_pass_query_write_and_transactional_capacity_guards() {
    let seg_a = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let seg_b = [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [2.0, 1.0, 0.0]];
    let seg_c = [[5.0, 1.0, 0.0], [6.0, 1.0, 0.0]];
    let (pts, offsets) = pack_segments(&[&seg_a, &seg_b, &seg_c]);
    let point_count = pts.len() / 3;
    let segment_count = offsets.len() - 1;

    // Pass 1: size query with null output and 0 capacity
    let mut out_count: usize = 999;
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            pts.as_ptr(),
            point_count,
            offsets.as_ptr(),
            segment_count,
            std::ptr::null_mut(),
            0,
            &mut out_count,
        )
    };
    assert_eq!(code, ERR_SIZE);
    assert_eq!(out_count, 6);

    // Undersized buffer: returns ERR_SIZE, updates out_count, leaves out_points untouched
    let mut short_buf = [777.0_f64; 15]; // capacity 5 < 6
    let mut short_count: usize = 123;
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            pts.as_ptr(),
            point_count,
            offsets.as_ptr(),
            segment_count,
            short_buf.as_mut_ptr(),
            5,
            &mut short_count,
        )
    };
    assert_eq!(code, ERR_SIZE);
    assert_eq!(short_count, 6);
    assert!(short_buf.iter().all(|&v| v == 777.0));

    // Pass 2: oversized buffer writes exact 6 points and leaves trailing sentinels untouched
    let mut out_buf = [888.0_f64; 24]; // capacity 8 > 6
    let mut written: usize = 0;
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            pts.as_ptr(),
            point_count,
            offsets.as_ptr(),
            segment_count,
            out_buf.as_mut_ptr(),
            8,
            &mut written,
        )
    };
    assert_eq!(code, 0);
    assert_eq!(written, 6);
    assert_eq!(
        &out_buf[..18],
        &[
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 2.0, 1.0, 0.0, 5.0, 1.0, 0.0, 6.0, 1.0,
            0.0,
        ]
    );
    assert!(out_buf[18..].iter().all(|&v| v == 888.0));

    // Empty input with 0 capacity succeeds with out_count = 0
    let zero_offsets = [0usize];
    let mut empty_count: usize = 42;
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            std::ptr::null(),
            0,
            zero_offsets.as_ptr(),
            0,
            std::ptr::null_mut(),
            0,
            &mut empty_count,
        )
    };
    assert_eq!(code, 0);
    assert_eq!(empty_count, 0);
}

#[test]
fn c_abi_pointer_alignment_aliasing_bounds_and_atomic_error_output() {
    let pts = [0.0_f64, 0.0, 0.0, 1.0, 0.0, 0.0];
    let offsets = [0usize, 2];
    let mut out_buf = [555.0_f64; 6];
    let mut out_count: usize = 333;

    // Null out_count
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            pts.as_ptr(),
            2,
            offsets.as_ptr(),
            1,
            out_buf.as_mut_ptr(),
            2,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(code, ERR_POINTER);
    assert!(out_buf.iter().all(|&v| v == 555.0));

    // Null segment_offsets
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            pts.as_ptr(),
            2,
            std::ptr::null(),
            1,
            out_buf.as_mut_ptr(),
            2,
            &mut out_count,
        )
    };
    assert_eq!(code, ERR_POINTER);
    assert_eq!(out_count, 333);
    assert!(out_buf.iter().all(|&v| v == 555.0));

    // Null points with non-zero point_count
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            std::ptr::null(),
            2,
            offsets.as_ptr(),
            1,
            out_buf.as_mut_ptr(),
            2,
            &mut out_count,
        )
    };
    assert_eq!(code, ERR_POINTER);
    assert_eq!(out_count, 333);

    // Null out_points with non-zero out_capacity
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            pts.as_ptr(),
            2,
            offsets.as_ptr(),
            1,
            std::ptr::null_mut(),
            2,
            &mut out_count,
        )
    };
    assert_eq!(code, ERR_POINTER);
    assert_eq!(out_count, 333);

    // Misaligned pointers (+1 byte)
    let raw_bytes = [0u8; 64];
    let misaligned_f64 = unsafe { raw_bytes.as_ptr().add(1) } as *const f64;
    let misaligned_usize = unsafe { raw_bytes.as_ptr().add(1) } as *const usize;
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            misaligned_f64,
            1,
            offsets.as_ptr(),
            1,
            out_buf.as_mut_ptr(),
            2,
            &mut out_count,
        )
    };
    assert_eq!(code, ERR_POINTER);
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            pts.as_ptr(),
            2,
            misaligned_usize,
            1,
            out_buf.as_mut_ptr(),
            2,
            &mut out_count,
        )
    };
    assert_eq!(code, ERR_POINTER);

    // Excessive bounds (MAX_POINTS + 1, MAX_SEGMENTS + 1, usize::MAX)
    for (pc, sc, cap) in [
        (MAX_POINTS + 1, 1, 2),
        (2, MAX_SEGMENTS + 1, 2),
        (2, 1, MAX_POINTS + 1),
        (usize::MAX, 1, 2),
        (2, usize::MAX, 2),
    ] {
        let code = unsafe {
            narwhal_pure_core_polycurve_display_stitch_v1(
                pts.as_ptr(),
                pc,
                offsets.as_ptr(),
                sc,
                out_buf.as_mut_ptr(),
                cap,
                &mut out_count,
            )
        };
        assert_eq!(code, ERR_INPUT);
        assert_eq!(out_count, 333);
        assert!(out_buf.iter().all(|&v| v == 555.0));
    }

    // Aliasing: out_points overlaps points
    let mut aliased = [0.0_f64, 0.0, 0.0, 1.0, 0.0, 0.0];
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            aliased.as_ptr(),
            2,
            offsets.as_ptr(),
            1,
            aliased.as_mut_ptr(),
            2,
            &mut out_count,
        )
    };
    assert_eq!(code, ERR_POINTER);
    assert_eq!(out_count, 333);
    assert_eq!(aliased, [0.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    // Aliasing: out_count overlaps out_points
    let mut shared_buf = [0usize; 8];
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            pts.as_ptr(),
            2,
            offsets.as_ptr(),
            1,
            shared_buf.as_mut_ptr() as *mut f64,
            2,
            shared_buf.as_mut_ptr(),
        )
    };
    assert_eq!(code, ERR_POINTER);

    // Transactional untouched output on ERR_INPUT (NaN coordinate)
    let bad_pts = [0.0_f64, f64::NAN, 0.0, 1.0, 0.0, 0.0];
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            bad_pts.as_ptr(),
            2,
            offsets.as_ptr(),
            1,
            out_buf.as_mut_ptr(),
            2,
            &mut out_count,
        )
    };
    assert_eq!(code, ERR_INPUT);
    assert_eq!(out_count, 333);
    assert!(out_buf.iter().all(|&v| v == 555.0));
}

#[test]
fn c_abi_supports_uninitialized_maybeuninit_outputs_and_preserves_controls() {
    let seg_a = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let seg_b = [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [2.0, 1.0, 0.0]];
    let seg_c = [[5.0, 1.0, 0.0], [6.0, 1.0, 0.0]];
    let (pts, offsets) = pack_segments(&[&seg_a, &seg_b, &seg_c]);
    let point_count = pts.len() / 3;
    let segment_count = offsets.len() - 1;
    let expected = [
        0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 2.0, 1.0, 0.0, 5.0, 1.0, 0.0, 6.0, 1.0, 0.0,
    ];

    // 1. Capacity query into uninitialized `MaybeUninit<usize>`.
    let mut query_count = MaybeUninit::<usize>::uninit();
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            pts.as_ptr(),
            point_count,
            offsets.as_ptr(),
            segment_count,
            std::ptr::null_mut(),
            0,
            query_count.as_mut_ptr(),
        )
    };
    assert_eq!(code, ERR_SIZE);
    assert_eq!(unsafe { query_count.assume_init() }, 6);

    // 2. Successful write into completely uninitialized `MaybeUninit<f64>` and `MaybeUninit<usize>`
    //    (oversized buffer: trailing elements remain uninitialized and unread).
    let mut uninit_points = [MaybeUninit::<f64>::uninit(); 24];
    let mut uninit_count = MaybeUninit::<usize>::uninit();
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            pts.as_ptr(),
            point_count,
            offsets.as_ptr(),
            segment_count,
            uninit_points.as_mut_ptr().cast::<f64>(),
            8,
            uninit_count.as_mut_ptr(),
        )
    };
    assert_eq!(code, 0);
    let written = unsafe { uninit_count.assume_init() };
    assert_eq!(written, 6);
    let initialized: Vec<f64> = uninit_points[..written * 3]
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_eq!(initialized, expected);

    // 3. Exact-capacity write into uninitialized `MaybeUninit` storage.
    let mut exact_points = [MaybeUninit::<f64>::uninit(); 18];
    let mut exact_count = MaybeUninit::<usize>::uninit();
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            pts.as_ptr(),
            point_count,
            offsets.as_ptr(),
            segment_count,
            exact_points.as_mut_ptr().cast::<f64>(),
            6,
            exact_count.as_mut_ptr(),
        )
    };
    assert_eq!(code, 0);
    assert_eq!(unsafe { exact_count.assume_init() }, 6);
    let exact_init: Vec<f64> = exact_points
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_eq!(exact_init, expected);

    // 4. Empty input with non-null uninitialized output buffer succeeds with count = 0.
    let zero_offsets = [0usize];
    let mut empty_points = [MaybeUninit::<f64>::uninit(); 3];
    let mut empty_count = MaybeUninit::<usize>::uninit();
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            std::ptr::null(),
            0,
            zero_offsets.as_ptr(),
            0,
            empty_points.as_mut_ptr().cast::<f64>(),
            1,
            empty_count.as_mut_ptr(),
        )
    };
    assert_eq!(code, 0);
    assert_eq!(unsafe { empty_count.assume_init() }, 0);

    // 5. Short buffer sentinel control: ERR_SIZE writes required count without touching out_points.
    let mut short_sentinel = [777.0_f64; 15];
    let mut short_uninit_count = MaybeUninit::<usize>::uninit();
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            pts.as_ptr(),
            point_count,
            offsets.as_ptr(),
            segment_count,
            short_sentinel.as_mut_ptr(),
            5,
            short_uninit_count.as_mut_ptr(),
        )
    };
    assert_eq!(code, ERR_SIZE);
    assert_eq!(unsafe { short_uninit_count.assume_init() }, 6);
    assert!(short_sentinel.iter().all(|&v| v == 777.0));

    // 6. Error sentinel and aliasing controls remain no-write on ERR_INPUT and ERR_POINTER.
    let mut err_sentinel = [555.0_f64; 18];
    let mut err_count_sentinel: usize = 333;
    let bad_pts = [0.0_f64, f64::NAN, 0.0, 1.0, 0.0, 0.0];
    let bad_offsets = [0usize, 2];
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            bad_pts.as_ptr(),
            2,
            bad_offsets.as_ptr(),
            1,
            err_sentinel.as_mut_ptr(),
            6,
            &mut err_count_sentinel,
        )
    };
    assert_eq!(code, ERR_INPUT);
    assert_eq!(err_count_sentinel, 333);
    assert!(err_sentinel.iter().all(|&v| v == 555.0));

    let mut aliased = [0.0_f64, 0.0, 0.0, 1.0, 0.0, 0.0];
    let code = unsafe {
        narwhal_pure_core_polycurve_display_stitch_v1(
            aliased.as_ptr(),
            2,
            bad_offsets.as_ptr(),
            1,
            aliased.as_mut_ptr(),
            2,
            &mut err_count_sentinel,
        )
    };
    assert_eq!(code, ERR_POINTER);
    assert_eq!(err_count_sentinel, 333);
    assert_eq!(aliased, [0.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
}
