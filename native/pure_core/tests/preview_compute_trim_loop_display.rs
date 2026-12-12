//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal, tolerance, curved-arc, refusal, and transactional C ABI
//! tests for `preview_compute_trim_loop_display`.

use std::mem::MaybeUninit;
use std::ptr;

use narwhal_pure_core::earclip;
use narwhal_pure_core::preview_compute_trim_loop_display::{
    narwhal_pure_core_trim_loop_stitch_v1, stitch_trim_loop, stitch_trim_loop_flat,
    TrimEdgeSamples, ERR_INPUT, ERR_NULL, ERR_SIZE, MAX_TOTAL_POINTS, MAX_TRIMS,
};

fn xy_signed_area(pts: &[[f64; 3]]) -> f64 {
    let poly2d: Vec<[f64; 2]> = pts.iter().map(|&[x, y, _]| [x, y]).collect();
    let n = poly2d.len();
    if n < 3 {
        return 0.0;
    }
    let mut s = 0.0;
    for i in 0..n {
        let [x0, y0] = poly2d[i];
        let [x1, y1] = poly2d[(i + 1) % n];
        s += x0 * y1 - x1 * y0;
    }
    0.5 * s
}

/// Exact rational degree-2 Bezier/NURBS evaluation for quarter-arc literal control.
/// CVs: [(1,0,0), (1,1,0), (0,1,0)], weights: [1, sqrt(0.5), 1].
fn eval_quarter_arc(t: f64) -> [f64; 3] {
    let u = 1.0 - t;
    let w0 = u * u;
    let w1 = 2.0 * u * t * 0.5_f64.sqrt();
    let w2 = t * t;
    let denom = w0 + w1 + w2;
    let x = (w0 * 1.0 + w1 * 1.0 + w2 * 0.0) / denom;
    let y = (w0 * 0.0 + w1 * 1.0 + w2 * 1.0) / denom;
    [x, y, 0.0]
}

#[test]
fn literal_oriented_three_edge_loop_and_area() {
    let a = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
    let b = [[2.0, 2.0, 0.0], [2.0, 0.0, 0.0]];
    let c = [[2.0, 2.0, 0.0], [0.0, 0.0, 0.0]];

    let trims = [
        TrimEdgeSamples {
            points: &a,
            reversed: false,
        },
        TrimEdgeSamples {
            points: &b,
            reversed: true,
        },
        TrimEdgeSamples {
            points: &c,
            reversed: false,
        },
    ];

    let got = stitch_trim_loop(&trims, 1e-7).expect("valid three-edge loop");
    let expected = vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 2.0, 0.0]];
    assert_eq!(got, expected);
    assert!((xy_signed_area(&got) - 2.0).abs() <= 1e-12);

    // Verify compatibility with existing earclip planar consumer.
    let poly2d: Vec<[f64; 2]> = got.iter().map(|&[x, y, _]| [x, y]).collect();
    assert_eq!(earclip::ear_clip(&poly2d), vec![[0, 1, 2]]);
}

#[test]
fn reversed_single_polyline_flips_oriented_area() {
    // Reversing a 3-point open trim must flip the stitched loop's oriented area.
    let edge = [[2.0, 0.0, 0.0], [2.0, 2.0, 0.0], [0.0, 0.0, 0.0]];
    let forward = stitch_trim_loop(
        &[TrimEdgeSamples {
            points: &edge,
            reversed: false,
        }],
        1e-7,
    )
    .expect("forward");
    let reversed = stitch_trim_loop(
        &[TrimEdgeSamples {
            points: &edge,
            reversed: true,
        }],
        1e-7,
    )
    .expect("reversed");

    assert_eq!(
        forward,
        vec![[2.0, 0.0, 0.0], [2.0, 2.0, 0.0], [0.0, 0.0, 0.0]]
    );
    assert_eq!(
        reversed,
        vec![[0.0, 0.0, 0.0], [2.0, 2.0, 0.0], [2.0, 0.0, 0.0]]
    );
    assert!((xy_signed_area(&forward) - 2.0).abs() <= 1e-12);
    assert!((xy_signed_area(&reversed) - (-2.0)).abs() <= 1e-12);
}

#[test]
fn strict_less_than_tolerance_boundary() {
    let tol = 0.125;

    // Consecutive distance exactly 0.125 is retained; distance 0.0625 is removed.
    let join_edge = [
        [0.0, 0.0, 0.0],
        [0.125, 0.0, 0.0],
        [0.1875, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
    ];
    let got_join = stitch_trim_loop(
        &[TrimEdgeSamples {
            points: &join_edge,
            reversed: false,
        }],
        tol,
    )
    .expect("join boundary");
    assert_eq!(
        got_join,
        vec![
            [0.0, 0.0, 0.0],
            [0.125, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
        ]
    );

    // Closure distance exactly 0.125 is retained.
    let closure_keep = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 0.125, 0.0],
    ];
    let got_keep = stitch_trim_loop(
        &[TrimEdgeSamples {
            points: &closure_keep,
            reversed: false,
        }],
        tol,
    )
    .expect("closure keep");
    assert_eq!(got_keep.len(), 4);
    assert_eq!(got_keep[3], [0.0, 0.125, 0.0]);

    // Closure distance 0.0625 is removed.
    let closure_drop = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 0.0625, 0.0],
    ];
    let got_drop = stitch_trim_loop(
        &[TrimEdgeSamples {
            points: &closure_drop,
            reversed: false,
        }],
        tol,
    )
    .expect("closure drop");
    assert_eq!(
        got_drop,
        vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]]
    );

    // Zero tolerance retains even coincident points (0.0 < 0.0 is false).
    let zero_tol = [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let got_zero = stitch_trim_loop(
        &[TrimEdgeSamples {
            points: &zero_tol,
            reversed: false,
        }],
        0.0,
    )
    .expect("zero tol");
    assert_eq!(got_zero.len(), 3);
}

#[test]
fn curved_quarter_arc_retains_interior_samples() {
    let arc_samples: Vec<[f64; 3]> = [0.0, 0.25, 0.5, 0.75, 1.0]
        .into_iter()
        .map(eval_quarter_arc)
        .collect();
    let edge_y = [[0.0, 1.0, 0.0], [0.0, 0.0, 0.0]];
    let edge_x = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];

    let trims = [
        TrimEdgeSamples {
            points: &arc_samples,
            reversed: false,
        },
        TrimEdgeSamples {
            points: &edge_y,
            reversed: false,
        },
        TrimEdgeSamples {
            points: &edge_x,
            reversed: false,
        },
    ];

    let got = stitch_trim_loop(&trims, 1e-7).expect("quarter arc loop");
    // 5 arc samples + origin (0,0,0); joins at (0,1,0), (0,0,0), and closing (1,0,0) deduplicated.
    assert_eq!(got.len(), 6);
    assert_eq!(got[0], [1.0, 0.0, 0.0]);
    assert_eq!(got[4], [0.0, 1.0, 0.0]);
    assert_eq!(got[5], [0.0, 0.0, 0.0]);

    // Midpoint at t=0.5 must lie on the unit quarter circle at (sqrt(0.5), sqrt(0.5), 0).
    let s = 0.5_f64.sqrt();
    assert!((got[2][0] - s).abs() <= 1e-12);
    assert!((got[2][1] - s).abs() <= 1e-12);
    assert_eq!(got[2][2], 0.0);

    // Every interior arc sample must stay on radius 1 (not collapsed onto the chord).
    for p in &got[1..4] {
        let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
        assert!((r - 1.0).abs() <= 1e-12);
    }

    // Oriented area must strictly exceed the chord triangle area (0.5).
    assert!(xy_signed_area(&got) > 0.75);
}

#[test]
fn empty_singular_and_multi_trailing_closure_stages() {
    // Ordinary empty stage: zero trims -> empty output, not an error.
    assert_eq!(
        stitch_trim_loop(&[], 1e-7).expect("empty"),
        Vec::<[f64; 3]>::new()
    );

    // Trims with zero points (e.g. singular/seam trims) produce empty output cleanly.
    let empty_trims = [
        TrimEdgeSamples {
            points: &[],
            reversed: false,
        },
        TrimEdgeSamples {
            points: &[],
            reversed: true,
        },
    ];
    assert_eq!(
        stitch_trim_loop(&empty_trims, 1e-7).expect("all empty trims"),
        Vec::<[f64; 3]>::new()
    );

    // Multiple trailing points within tol of pts[0] are all stripped, keeping at least 1 point.
    let all_close = [[0.0, 0.0, 0.0], [0.01, 0.0, 0.0], [0.02, 0.0, 0.0]];
    assert_eq!(
        stitch_trim_loop(
            &[TrimEdgeSamples {
                points: &all_close,
                reversed: false,
            }],
            0.1,
        )
        .expect("single point preserved"),
        vec![[0.0, 0.0, 0.0]]
    );
}

#[test]
fn flat_validation_refuses_malformed_and_nonfinite_inputs() {
    // Negative and non-finite tol.
    assert_eq!(stitch_trim_loop_flat(&[], &[], &[], -1e-7), Err(ERR_INPUT));
    assert_eq!(
        stitch_trim_loop_flat(&[], &[], &[], f64::NAN),
        Err(ERR_INPUT)
    );
    assert_eq!(
        stitch_trim_loop_flat(&[], &[], &[], f64::INFINITY),
        Err(ERR_INPUT)
    );

    // Non-finite coordinate.
    assert_eq!(
        stitch_trim_loop_flat(&[0.0, f64::NAN, 0.0], &[1], &[0], 1e-7),
        Err(ERR_INPUT)
    );
    assert_eq!(
        stitch_trim_loop_flat(&[0.0, f64::INFINITY, 0.0], &[1], &[0], 1e-7),
        Err(ERR_INPUT)
    );

    // Overflowing coordinate difference.
    assert_eq!(
        stitch_trim_loop_flat(&[f64::MAX, 0.0, 0.0, -f64::MAX, 0.0, 0.0], &[2], &[0], 1e-7),
        Err(ERR_INPUT)
    );

    // Large finite coordinates whose squared difference overflows still stitch cleanly via scaling.
    let scaled = stitch_trim_loop_flat(&[1e200, 0.0, 0.0, -1e200, 0.0, 0.0], &[2], &[0], 1e-7)
        .expect("scaled finite distance");
    assert_eq!(scaled, vec![[1e200, 0.0, 0.0], [-1e200, 0.0, 0.0]]);

    // Unknown reversed flag variant (> 1).
    assert_eq!(
        stitch_trim_loop_flat(&[0.0, 0.0, 0.0], &[1], &[2], 1e-7),
        Err(ERR_INPUT)
    );

    // Count/length mismatches.
    assert_eq!(
        stitch_trim_loop_flat(&[0.0, 0.0], &[1], &[0], 1e-7),
        Err(ERR_INPUT)
    );
    assert_eq!(
        stitch_trim_loop_flat(&[0.0, 0.0, 0.0], &[2], &[0], 1e-7),
        Err(ERR_INPUT)
    );
    assert_eq!(
        stitch_trim_loop_flat(&[0.0, 0.0, 0.0], &[1], &[], 1e-7),
        Err(ERR_INPUT)
    );
}

#[test]
fn c_abi_two_pass_and_transactional_guarantees() {
    let flat = [
        0.0, 0.0, 0.0, 2.0, 0.0, 0.0, // A forward
        2.0, 2.0, 0.0, 2.0, 0.0, 0.0, // B reversed
        2.0, 2.0, 0.0, 0.0, 0.0, 0.0, // C forward
    ];
    let counts = [2usize, 2, 2];
    let rev = [0u8, 1, 0];

    // Pass 1: size query with null output and 0 capacity.
    let mut needed = 999usize;
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            flat.as_ptr(),
            6,
            counts.as_ptr(),
            rev.as_ptr(),
            3,
            1e-7,
            ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    assert_eq!(status, ERR_SIZE);
    assert_eq!(needed, 3);

    // Undersized non-zero capacity must return ERR_SIZE, publish needed count, and not write out_points.
    let mut short_out = [-77.0_f64; 6];
    let mut short_count = 999usize;
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            flat.as_ptr(),
            6,
            counts.as_ptr(),
            rev.as_ptr(),
            3,
            1e-7,
            short_out.as_mut_ptr(),
            2,
            &mut short_count,
        )
    };
    assert_eq!(status, ERR_SIZE);
    assert_eq!(short_count, 3);
    assert_eq!(short_out, [-77.0_f64; 6]);

    // Pass 2: exact capacity writes expected 9 doubles and count 3.
    let mut out = [-1.0_f64; 9];
    let mut out_count = 999usize;
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            flat.as_ptr(),
            6,
            counts.as_ptr(),
            rev.as_ptr(),
            3,
            1e-7,
            out.as_mut_ptr(),
            3,
            &mut out_count,
        )
    };
    assert_eq!(status, 0);
    assert_eq!(out_count, 3);
    assert_eq!(out, [0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 2.0, 2.0, 0.0]);

    // Empty input via C ABI succeeds with count 0 even with null input/output pointers.
    let mut empty_count = 999usize;
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            ptr::null(),
            0,
            ptr::null(),
            ptr::null(),
            0,
            1e-7,
            ptr::null_mut(),
            0,
            &mut empty_count,
        )
    };
    assert_eq!(status, 0);
    assert_eq!(empty_count, 0);
}

#[test]
fn c_abi_pointer_aliasing_and_bound_refusals_write_nothing() {
    let mut buf = [0.0_f64, 0.0, 0.0, 1.0, 0.0, 0.0];
    let counts = [2usize];
    let rev = [0u8];
    let mut out_sentinel = [-99.0_f64; 6];
    let mut count_sentinel = 12345usize;

    // Null out_point_count -> ERR_NULL.
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            buf.as_ptr(),
            2,
            counts.as_ptr(),
            rev.as_ptr(),
            1,
            1e-7,
            out_sentinel.as_mut_ptr(),
            2,
            ptr::null_mut(),
        )
    };
    assert_eq!(status, ERR_NULL);
    assert_eq!(out_sentinel, [-99.0_f64; 6]);

    // Null points with total_points > 0 -> ERR_NULL, no writes.
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            ptr::null(),
            2,
            counts.as_ptr(),
            rev.as_ptr(),
            1,
            1e-7,
            out_sentinel.as_mut_ptr(),
            2,
            &mut count_sentinel,
        )
    };
    assert_eq!(status, ERR_NULL);
    assert_eq!(out_sentinel, [-99.0_f64; 6]);
    assert_eq!(count_sentinel, 12345);

    // Null out_points with out_point_capacity > 0 -> ERR_NULL, no writes.
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            buf.as_ptr(),
            2,
            counts.as_ptr(),
            rev.as_ptr(),
            1,
            1e-7,
            ptr::null_mut(),
            2,
            &mut count_sentinel,
        )
    };
    assert_eq!(status, ERR_NULL);
    assert_eq!(count_sentinel, 12345);

    // Overlapping out_points with points -> ERR_NULL, no writes.
    let before = buf;
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            buf.as_ptr(),
            2,
            counts.as_ptr(),
            rev.as_ptr(),
            1,
            1e-7,
            buf.as_mut_ptr(),
            2,
            &mut count_sentinel,
        )
    };
    assert_eq!(status, ERR_NULL);
    assert_eq!(buf, before);
    assert_eq!(count_sentinel, 12345);

    // Misaligned points pointer -> ERR_NULL, no writes.
    let misaligned = (buf.as_ptr() as usize + 1) as *const f64;
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            misaligned,
            2,
            counts.as_ptr(),
            rev.as_ptr(),
            1,
            1e-7,
            out_sentinel.as_mut_ptr(),
            2,
            &mut count_sentinel,
        )
    };
    assert_eq!(status, ERR_NULL);
    assert_eq!(out_sentinel, [-99.0_f64; 6]);
    assert_eq!(count_sentinel, 12345);

    // Exceeding MAX_TRIMS or MAX_TOTAL_POINTS -> ERR_INPUT, no writes.
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            buf.as_ptr(),
            2,
            counts.as_ptr(),
            rev.as_ptr(),
            MAX_TRIMS + 1,
            1e-7,
            out_sentinel.as_mut_ptr(),
            2,
            &mut count_sentinel,
        )
    };
    assert_eq!(status, ERR_INPUT);
    assert_eq!(out_sentinel, [-99.0_f64; 6]);
    assert_eq!(count_sentinel, 12345);

    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            buf.as_ptr(),
            2,
            counts.as_ptr(),
            rev.as_ptr(),
            1,
            1e-7,
            out_sentinel.as_mut_ptr(),
            MAX_TOTAL_POINTS + 1,
            &mut count_sentinel,
        )
    };
    assert_eq!(status, ERR_INPUT);
    assert_eq!(out_sentinel, [-99.0_f64; 6]);
    assert_eq!(count_sentinel, 12345);

    // Invalid input (bad flag) leaves both out_points and out_point_count untouched.
    let bad_rev = [3u8];
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            buf.as_ptr(),
            2,
            counts.as_ptr(),
            bad_rev.as_ptr(),
            1,
            1e-7,
            out_sentinel.as_mut_ptr(),
            2,
            &mut count_sentinel,
        )
    };
    assert_eq!(status, ERR_INPUT);
    assert_eq!(out_sentinel, [-99.0_f64; 6]);
    assert_eq!(count_sentinel, 12345);
}

#[test]
fn c_abi_maybe_uninit_outputs_and_sentinel_controls() {
    let flat = [
        0.0, 0.0, 0.0, 2.0, 0.0, 0.0, // A forward
        2.0, 2.0, 0.0, 2.0, 0.0, 0.0, // B reversed
        2.0, 2.0, 0.0, 0.0, 0.0, 0.0, // C forward
    ];
    let counts = [2usize, 2, 2];
    let rev = [0u8, 1, 0];

    // Pass 1 size query into uninitialized `MaybeUninit<usize>` count slot.
    let mut query_count = MaybeUninit::<usize>::uninit();
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            flat.as_ptr(),
            6,
            counts.as_ptr(),
            rev.as_ptr(),
            3,
            1e-7,
            ptr::null_mut(),
            0,
            query_count.as_mut_ptr(),
        )
    };
    assert_eq!(status, ERR_SIZE);
    assert_eq!(unsafe { query_count.assume_init() }, 3);

    // Short capacity (`ERR_SIZE`): initializes `MaybeUninit<usize>` count with required
    // count (3) while leaving the sentinel `out_points` buffer completely untouched.
    let mut short_out = [-77.0_f64; 9];
    let mut short_count = MaybeUninit::<usize>::uninit();
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            flat.as_ptr(),
            6,
            counts.as_ptr(),
            rev.as_ptr(),
            3,
            1e-7,
            short_out.as_mut_ptr(),
            2,
            short_count.as_mut_ptr(),
        )
    };
    assert_eq!(status, ERR_SIZE);
    assert_eq!(unsafe { short_count.assume_init() }, 3);
    assert_eq!(short_out, [-77.0_f64; 9]);

    // Pass 2 (`OK`): genuinely uninitialized `[MaybeUninit<f64>; 12]` output buffer
    // (capacity 4 points, 3 points needed) and `MaybeUninit<usize>` count slot.
    let mut uninit_out = [MaybeUninit::<f64>::uninit(); 12];
    let mut uninit_count = MaybeUninit::<usize>::uninit();
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            flat.as_ptr(),
            6,
            counts.as_ptr(),
            rev.as_ptr(),
            3,
            1e-7,
            uninit_out.as_mut_ptr().cast::<f64>(),
            4,
            uninit_count.as_mut_ptr(),
        )
    };
    assert_eq!(status, 0);
    let written_points = unsafe { uninit_count.assume_init() };
    assert_eq!(written_points, 3);
    let initialized: Vec<f64> = uninit_out[..written_points * 3]
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_eq!(
        initialized,
        vec![0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 2.0, 2.0, 0.0]
    );

    // Empty loop (`OK`): initializes `MaybeUninit<usize>` count to 0 without touching
    // uninitialized `out_points` storage.
    let mut empty_out = [MaybeUninit::<f64>::uninit(); 3];
    let mut empty_count = MaybeUninit::<usize>::uninit();
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            ptr::null(),
            0,
            ptr::null(),
            ptr::null(),
            0,
            1e-7,
            empty_out.as_mut_ptr().cast::<f64>(),
            1,
            empty_count.as_mut_ptr(),
        )
    };
    assert_eq!(status, 0);
    assert_eq!(unsafe { empty_count.assume_init() }, 0);

    // Sentinel controls for `ERR_INPUT` and `ERR_NULL` (including output overlap & misalignment).
    let mut sentinel_out = [-55.0_f64; 9];
    let mut sentinel_count = 54321usize;

    // Negative tolerance -> ERR_INPUT, no writes.
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            flat.as_ptr(),
            6,
            counts.as_ptr(),
            rev.as_ptr(),
            3,
            -1e-7,
            sentinel_out.as_mut_ptr(),
            3,
            &mut sentinel_count,
        )
    };
    assert_eq!(status, ERR_INPUT);
    assert_eq!(sentinel_out, [-55.0_f64; 9]);
    assert_eq!(sentinel_count, 54321);

    // Overlapping `out_points` and `out_point_count` -> ERR_NULL, no writes.
    let mut shared_buf = [-11.0_f64; 9];
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            flat.as_ptr(),
            6,
            counts.as_ptr(),
            rev.as_ptr(),
            3,
            1e-7,
            shared_buf.as_mut_ptr(),
            3,
            shared_buf.as_mut_ptr().cast::<usize>(),
        )
    };
    assert_eq!(status, ERR_NULL);
    assert_eq!(shared_buf, [-11.0_f64; 9]);

    // Misaligned `out_points` -> ERR_NULL, no writes.
    let mut aligned_backing = [0u64; 10];
    let misaligned_out = unsafe {
        aligned_backing
            .as_mut_ptr()
            .cast::<u8>()
            .add(1)
            .cast::<f64>()
    };
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            flat.as_ptr(),
            6,
            counts.as_ptr(),
            rev.as_ptr(),
            3,
            1e-7,
            misaligned_out,
            3,
            &mut sentinel_count,
        )
    };
    assert_eq!(status, ERR_NULL);
    assert_eq!(sentinel_count, 54321);
    assert!(aligned_backing.iter().all(|&w| w == 0));

    // Misaligned `out_point_count` -> ERR_NULL, no writes.
    let mut aligned_count_backing = [0usize; 2];
    let misaligned_count = unsafe {
        aligned_count_backing
            .as_mut_ptr()
            .cast::<u8>()
            .add(1)
            .cast::<usize>()
    };
    let status = unsafe {
        narwhal_pure_core_trim_loop_stitch_v1(
            flat.as_ptr(),
            6,
            counts.as_ptr(),
            rev.as_ptr(),
            3,
            1e-7,
            sentinel_out.as_mut_ptr(),
            3,
            misaligned_count,
        )
    };
    assert_eq!(status, ERR_NULL);
    assert_eq!(sentinel_out, [-55.0_f64; 9]);
    assert_eq!(aligned_count_backing, [0usize; 2]);
}
