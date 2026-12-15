//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, malformed/refusal cases, and transactional
//! C ABI contract tests for `SrfPt` staged boundary preview packets.

use std::mem::MaybeUninit;

use narwhal_pure_core::preview_compute_srfpt::{
    build_srfpt_preview, narwhal_pure_core_preview_srfpt_v1, Point, SrfPtPreviewMetaV1,
    MAX_OFFSETS_CAPACITY, MAX_POSITIONS_CAPACITY, MAX_SRFPT_PICKS,
};

const A: Point = [1.0, 2.0, 3.0];
const B: Point = [5.0, 2.0, 3.0];
const C: Point = [5.0, 7.0, 3.0];
const D: Point = [1.0, 7.0, 4.0];
const E: Point = [9.0, -4.0, 11.0];

#[test]
fn literal_controls_zero_one_two_three_and_four_picks() {
    // 0 picks -> empty packet (ordinary no-preview stage, not an error).
    let zero = build_srfpt_preview(&[], D).expect("0 picks is a valid empty stage");
    assert_eq!(zero.row_count(), 0);
    assert!(zero.positions.is_empty());
    assert!(zero.row_offsets.is_empty());
    assert_eq!(zero.row_points(0), None);

    // 1 pick -> [A, D]
    let one = build_srfpt_preview(&[A], D).expect("1 pick");
    assert_eq!(one.row_count(), 1);
    assert_eq!(one.row_offsets, vec![0, 2]);
    assert_eq!(one.row_points(0), Some(vec![A, D]));

    // 2 picks -> [A, B, D, A]
    let two = build_srfpt_preview(&[A, B], D).expect("2 picks");
    assert_eq!(two.row_count(), 1);
    assert_eq!(two.row_offsets, vec![0, 4]);
    assert_eq!(two.row_points(0), Some(vec![A, B, D, A]));

    // 3 picks -> [A, B, C, D, A], non-planar D=(1,7,4) preserved without flattening.
    let three = build_srfpt_preview(&[A, B, C], D).expect("3 picks");
    assert_eq!(three.row_count(), 1);
    assert_eq!(three.row_offsets, vec![0, 5]);
    let pts = three.row_points(0).expect("row 0");
    assert_eq!(pts, vec![A, B, C, D, A]);
    // Explicit closing-endpoint check for producer mutation (must equal literal A=(1,2,3)).
    assert_eq!(pts.last().copied(), Some([1.0, 2.0, 3.0]));
    // Non-planar z=4.0 preserved verbatim (no planar projection or flattening).
    assert_eq!(pts[3], [1.0, 7.0, 4.0]);

    // 4 picks -> capped to first three [A, B, C], yielding [A, B, C, D, A] (not a committed surface).
    let four = build_srfpt_preview(&[A, B, C, E], D).expect("4 picks capped to first three");
    assert_eq!(four, three);
    assert_eq!(
        four.row_points(0).and_then(|v| v.last().copied()),
        Some([1.0, 2.0, 3.0])
    );

    // 5 picks -> still capped to first three in preserved pick order.
    let five = build_srfpt_preview(&[A, B, C, E, [0.0, 0.0, 0.0]], D).expect("5 picks capped");
    assert_eq!(five, three);
}

#[test]
fn preserves_pick_order_and_negative_or_zero_coordinates() {
    let p0 = [-12.5, 0.0, 3.25];
    let p1 = [0.0, -8.75, -1.5];
    let p2 = [4.0, 9.5, 0.0];
    let cur = [-3.0, 2.0, -7.5];

    let forward = build_srfpt_preview(&[p0, p1, p2], cur).expect("forward");
    let reversed = build_srfpt_preview(&[p2, p1, p0], cur).expect("reversed");
    assert_eq!(forward.row_points(0), Some(vec![p0, p1, p2, cur, p0]));
    assert_eq!(reversed.row_points(0), Some(vec![p2, p1, p0, cur, p2]));
    assert_ne!(forward, reversed);
}

#[test]
fn refuses_nonfinite_and_excessive_inputs() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(build_srfpt_preview(&[], [bad, 0.0, 0.0]), Err(-2));
        assert_eq!(build_srfpt_preview(&[[bad, 0.0, 0.0]], D), Err(-2));
        assert_eq!(build_srfpt_preview(&[A, [0.0, bad, 0.0]], D), Err(-2));
        assert_eq!(build_srfpt_preview(&[A, B, [0.0, 0.0, bad]], D), Err(-2));
        // Even a 4th pick beyond the 3-pick cap is rejected if nonfinite.
        assert_eq!(build_srfpt_preview(&[A, B, C, [0.0, 0.0, bad]], D), Err(-2));
    }

    let too_many = vec![A; MAX_SRFPT_PICKS + 1];
    assert_eq!(build_srfpt_preview(&too_many, D), Err(-2));

    // Exact bound is accepted and capped to first three picks.
    let at_limit = vec![A; MAX_SRFPT_PICKS];
    let ok = build_srfpt_preview(&at_limit, D).expect("at MAX_SRFPT_PICKS");
    assert_eq!(ok.row_points(0), Some(vec![A, A, A, D, A]));
}

#[test]
fn c_abi_two_pass_size_query_and_write_for_all_stages() {
    let flat_picks: [f64; 12] = [
        A[0], A[1], A[2], B[0], B[1], B[2], C[0], C[1], C[2], E[0], E[1], E[2],
    ];
    let cursor = D;

    // 0 picks with null picks pointer and zero capacities succeeds immediately with empty metadata.
    let mut meta = SrfPtPreviewMetaV1 {
        values: 99,
        rows: 99,
        offsets_len: 99,
    };
    let status = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            std::ptr::null(),
            0,
            cursor.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(status, 0);
    assert_eq!(
        meta,
        SrfPtPreviewMetaV1 {
            values: 0,
            rows: 0,
            offsets_len: 0,
        }
    );

    let cases: [(usize, Vec<Point>); 4] = [
        (1, vec![A, D]),
        (2, vec![A, B, D, A]),
        (3, vec![A, B, C, D, A]),
        (4, vec![A, B, C, D, A]),
    ];

    for (pick_count, expected_pts) in cases {
        // Pass 1: size query with null outputs and zero capacity -> -3 with exact required metadata.
        let mut qmeta = SrfPtPreviewMetaV1::default();
        let rc_query = unsafe {
            narwhal_pure_core_preview_srfpt_v1(
                flat_picks.as_ptr(),
                pick_count,
                cursor.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut qmeta,
            )
        };
        assert_eq!(rc_query, -3);
        assert_eq!(qmeta.rows, 1);
        assert_eq!(qmeta.values, expected_pts.len() * 3);
        assert_eq!(qmeta.offsets_len, 2);

        // Pass 2: allocate exact buffers and write.
        let mut pos = vec![-999.0; qmeta.values];
        let mut offsets = vec![999usize; qmeta.offsets_len];
        let mut wmeta = SrfPtPreviewMetaV1::default();
        let rc_write = unsafe {
            narwhal_pure_core_preview_srfpt_v1(
                flat_picks.as_ptr(),
                pick_count,
                cursor.as_ptr(),
                pos.as_mut_ptr(),
                pos.len(),
                offsets.as_mut_ptr(),
                offsets.len(),
                &mut wmeta,
            )
        };
        assert_eq!(rc_write, 0);
        assert_eq!(wmeta, qmeta);
        assert_eq!(offsets, vec![0, expected_pts.len()]);
        let got_pts: Vec<Point> = pos.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
        assert_eq!(got_pts, expected_pts);
    }
}

#[test]
fn c_abi_transactional_no_writes_on_error_or_undersized_buffer() {
    let flat_picks: [f64; 9] = [A[0], A[1], A[2], B[0], B[1], B[2], C[0], C[1], C[2]];
    let sentinel_meta = SrfPtPreviewMetaV1 {
        values: 17,
        rows: 19,
        offsets_len: 23,
    };

    // Undersized positions (14 < 15) leaves BOTH output buffers untouched, publishes required meta.
    let mut pos = [123.0; 15];
    let mut offsets = [77usize; 2];
    let mut meta = sentinel_meta;
    let rc = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            flat_picks.as_ptr(),
            3,
            D.as_ptr(),
            pos.as_mut_ptr(),
            14,
            offsets.as_mut_ptr(),
            2,
            &mut meta,
        )
    };
    assert_eq!(rc, -3);
    assert_eq!(pos, [123.0; 15]);
    assert_eq!(offsets, [77usize; 2]);
    assert_eq!(
        meta,
        SrfPtPreviewMetaV1 {
            values: 15,
            rows: 1,
            offsets_len: 2,
        }
    );

    // Undersized offsets (1 < 2) leaves BOTH output buffers untouched, publishes required meta.
    meta = sentinel_meta;
    let rc = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            flat_picks.as_ptr(),
            3,
            D.as_ptr(),
            pos.as_mut_ptr(),
            15,
            offsets.as_mut_ptr(),
            1,
            &mut meta,
        )
    };
    assert_eq!(rc, -3);
    assert_eq!(pos, [123.0; 15]);
    assert_eq!(offsets, [77usize; 2]);
    assert_eq!(
        meta,
        SrfPtPreviewMetaV1 {
            values: 15,
            rows: 1,
            offsets_len: 2,
        }
    );

    // Nonfinite cursor -> -2, outputs AND metadata untouched.
    meta = sentinel_meta;
    let bad_cursor = [1.0, f64::NAN, 4.0];
    let rc = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            flat_picks.as_ptr(),
            3,
            bad_cursor.as_ptr(),
            pos.as_mut_ptr(),
            15,
            offsets.as_mut_ptr(),
            2,
            &mut meta,
        )
    };
    assert_eq!(rc, -2);
    assert_eq!(pos, [123.0; 15]);
    assert_eq!(offsets, [77usize; 2]);
    assert_eq!(meta, sentinel_meta);

    // Excessive capacity -> -2, outputs AND metadata untouched.
    let rc = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            flat_picks.as_ptr(),
            3,
            D.as_ptr(),
            pos.as_mut_ptr(),
            MAX_POSITIONS_CAPACITY + 1,
            offsets.as_mut_ptr(),
            2,
            &mut meta,
        )
    };
    assert_eq!(rc, -2);
    assert_eq!(meta, sentinel_meta);

    let rc = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            flat_picks.as_ptr(),
            3,
            D.as_ptr(),
            pos.as_mut_ptr(),
            15,
            offsets.as_mut_ptr(),
            MAX_OFFSETS_CAPACITY + 1,
            &mut meta,
        )
    };
    assert_eq!(rc, -2);
    assert_eq!(meta, sentinel_meta);

    // Null pointers -> -1, metadata untouched (except when metadata itself is null).
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_srfpt_v1(
                flat_picks.as_ptr(),
                3,
                D.as_ptr(),
                pos.as_mut_ptr(),
                15,
                offsets.as_mut_ptr(),
                2,
                std::ptr::null_mut(),
            )
        },
        -1
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_srfpt_v1(
                std::ptr::null(),
                1,
                D.as_ptr(),
                pos.as_mut_ptr(),
                15,
                offsets.as_mut_ptr(),
                2,
                &mut meta,
            )
        },
        -1
    );
    assert_eq!(meta, sentinel_meta);
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_srfpt_v1(
                flat_picks.as_ptr(),
                3,
                std::ptr::null(),
                pos.as_mut_ptr(),
                15,
                offsets.as_mut_ptr(),
                2,
                &mut meta,
            )
        },
        -1
    );
    assert_eq!(meta, sentinel_meta);
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_srfpt_v1(
                flat_picks.as_ptr(),
                3,
                D.as_ptr(),
                std::ptr::null_mut(),
                15,
                offsets.as_mut_ptr(),
                2,
                &mut meta,
            )
        },
        -1
    );
    assert_eq!(meta, sentinel_meta);
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_srfpt_v1(
                flat_picks.as_ptr(),
                3,
                D.as_ptr(),
                pos.as_mut_ptr(),
                15,
                std::ptr::null_mut(),
                2,
                &mut meta,
            )
        },
        -1
    );
    assert_eq!(meta, sentinel_meta);
}

#[test]
fn c_abi_rejects_unaligned_and_overlapping_buffers() {
    let mut shared = [
        A[0], A[1], A[2], B[0], B[1], B[2], C[0], C[1], C[2], 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
    ];
    let mut offsets = [0usize; 2];
    let sentinel = SrfPtPreviewMetaV1 {
        values: 5,
        rows: 6,
        offsets_len: 7,
    };
    let mut meta = sentinel;

    // Overlapping picks and positions_out -> -1, untouched.
    let rc = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            shared.as_ptr(),
            3,
            D.as_ptr(),
            shared.as_mut_ptr(),
            15,
            offsets.as_mut_ptr(),
            2,
            &mut meta,
        )
    };
    assert_eq!(rc, -1);
    assert_eq!(meta, sentinel);

    // Overlapping cursor and positions_out -> -1, untouched.
    let mut cur_buf = [D[0], D[1], D[2], 0.0, 0.0, 0.0];
    let rc = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            shared.as_ptr(),
            1,
            cur_buf.as_ptr(),
            cur_buf.as_mut_ptr(),
            6,
            offsets.as_mut_ptr(),
            2,
            &mut meta,
        )
    };
    assert_eq!(rc, -1);
    assert_eq!(meta, sentinel);

    // Unaligned cursor pointer -> -1, untouched.
    let aligned_buf = [0.0f64; 8];
    let unaligned_ptr = unsafe { (aligned_buf.as_ptr() as *const u8).add(1) as *const f64 };
    let rc = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            shared.as_ptr(),
            1,
            unaligned_ptr,
            shared.as_mut_ptr(),
            0,
            offsets.as_mut_ptr(),
            0,
            &mut meta,
        )
    };
    assert_eq!(rc, -1);
    assert_eq!(meta, sentinel);

    // Output-vs-output overlap: positions_out overlaps row_offsets_out -> -1, untouched.
    #[repr(C)]
    union OverlapStorage {
        f64_buf: [f64; 16],
        usize_buf: [usize; 16],
        meta_buf: [SrfPtPreviewMetaV1; 4],
    }
    let mut storage = OverlapStorage { f64_buf: [7.0; 16] };
    meta = sentinel;
    let rc = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            flat_picks_const().as_ptr(),
            1,
            D.as_ptr(),
            storage.f64_buf.as_mut_ptr(),
            6,
            storage.usize_buf.as_mut_ptr(),
            2,
            &mut meta,
        )
    };
    assert_eq!(rc, -1);
    assert_eq!(meta, sentinel);

    // Output-vs-output overlap: metadata overlaps positions_out -> -1, untouched.
    let mut pos_buf = [11.0; 15];
    let rc = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            flat_picks_const().as_ptr(),
            3,
            D.as_ptr(),
            pos_buf.as_mut_ptr(),
            15,
            offsets.as_mut_ptr(),
            2,
            pos_buf.as_mut_ptr().cast::<SrfPtPreviewMetaV1>(),
        )
    };
    assert_eq!(rc, -1);
    assert_eq!(pos_buf, [11.0; 15]);

    // Output-vs-output overlap: metadata overlaps row_offsets_out -> -1, untouched.
    let rc = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            flat_picks_const().as_ptr(),
            1,
            D.as_ptr(),
            pos_buf.as_mut_ptr(),
            6,
            storage.usize_buf.as_mut_ptr(),
            2,
            storage.meta_buf.as_mut_ptr(),
        )
    };
    assert_eq!(rc, -1);
}

fn flat_picks_const() -> [f64; 12] {
    [
        A[0], A[1], A[2], B[0], B[1], B[2], C[0], C[1], C[2], E[0], E[1], E[2],
    ]
}

#[test]
fn c_abi_writes_to_uninitialized_maybe_uninit_outputs_and_preserves_sentinels() {
    let flat_picks = flat_picks_const();

    // 0-pick stage into uninitialized MaybeUninit metadata with null outputs.
    let mut uninit_zero_meta = MaybeUninit::<SrfPtPreviewMetaV1>::uninit();
    let rc = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            std::ptr::null(),
            0,
            D.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            uninit_zero_meta.as_mut_ptr(),
        )
    };
    assert_eq!(rc, 0);
    let zero_meta = unsafe { uninit_zero_meta.assume_init() };
    assert_eq!(
        zero_meta,
        SrfPtPreviewMetaV1 {
            values: 0,
            rows: 0,
            offsets_len: 0,
        }
    );

    // 1-, 2-, 3-, and 4-pick stages into completely uninitialized MaybeUninit storage.
    let cases: [(usize, Vec<Point>); 4] = [
        (1, vec![A, D]),
        (2, vec![A, B, D, A]),
        (3, vec![A, B, C, D, A]),
        (4, vec![A, B, C, D, A]),
    ];
    for (pick_count, expected_pts) in cases {
        let mut qmeta = MaybeUninit::<SrfPtPreviewMetaV1>::uninit();
        let rc_query = unsafe {
            narwhal_pure_core_preview_srfpt_v1(
                flat_picks.as_ptr(),
                pick_count,
                D.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                qmeta.as_mut_ptr(),
            )
        };
        assert_eq!(rc_query, -3);
        let qmeta = unsafe { qmeta.assume_init() };
        assert_eq!(qmeta.values, expected_pts.len() * 3);
        assert_eq!(qmeta.rows, 1);
        assert_eq!(qmeta.offsets_len, 2);

        // Allocate oversized uninitialized MaybeUninit arrays; only written prefix is initialized.
        let mut pos_uninit = [MaybeUninit::<f64>::uninit(); 18];
        let mut offsets_uninit = [MaybeUninit::<usize>::uninit(); 4];
        let mut wmeta = MaybeUninit::<SrfPtPreviewMetaV1>::uninit();
        let rc_write = unsafe {
            narwhal_pure_core_preview_srfpt_v1(
                flat_picks.as_ptr(),
                pick_count,
                D.as_ptr(),
                pos_uninit[0].as_mut_ptr(),
                pos_uninit.len(),
                offsets_uninit[0].as_mut_ptr(),
                offsets_uninit.len(),
                wmeta.as_mut_ptr(),
            )
        };
        assert_eq!(rc_write, 0);
        let wmeta = unsafe { wmeta.assume_init() };
        assert_eq!(wmeta, qmeta);

        let written_offsets: Vec<usize> = offsets_uninit[..wmeta.offsets_len]
            .iter()
            .map(|slot| unsafe { slot.assume_init() })
            .collect();
        assert_eq!(written_offsets, vec![0, expected_pts.len()]);

        let written_pos: Vec<f64> = pos_uninit[..wmeta.values]
            .iter()
            .map(|slot| unsafe { slot.assume_init() })
            .collect();
        let got_pts: Vec<Point> = written_pos
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        assert_eq!(got_pts, expected_pts);
    }

    // Short-buffer and error sentinel controls using MaybeUninit-wrapped sentinels.
    let sentinel_meta = SrfPtPreviewMetaV1 {
        values: 31,
        rows: 37,
        offsets_len: 41,
    };
    let mut pos_sentinel = [MaybeUninit::new(-77.5_f64); 15];
    let mut off_sentinel = [MaybeUninit::new(555_usize); 2];
    let mut meta_sentinel = MaybeUninit::new(sentinel_meta);

    // Short capacity (-3): outputs stay at sentinel values, metadata updated.
    let rc_short = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            flat_picks.as_ptr(),
            3,
            D.as_ptr(),
            pos_sentinel[0].as_mut_ptr(),
            14,
            off_sentinel[0].as_mut_ptr(),
            2,
            meta_sentinel.as_mut_ptr(),
        )
    };
    assert_eq!(rc_short, -3);
    assert!(pos_sentinel
        .iter()
        .all(|s| unsafe { s.assume_init() } == -77.5));
    assert!(off_sentinel
        .iter()
        .all(|s| unsafe { s.assume_init() } == 555));
    assert_eq!(
        unsafe { meta_sentinel.assume_init() },
        SrfPtPreviewMetaV1 {
            values: 15,
            rows: 1,
            offsets_len: 2,
        }
    );

    // Error (-2 nonfinite cursor): outputs AND metadata stay at sentinel values.
    meta_sentinel = MaybeUninit::new(sentinel_meta);
    let bad_cursor = [1.0, f64::INFINITY, 3.0];
    let rc_err = unsafe {
        narwhal_pure_core_preview_srfpt_v1(
            flat_picks.as_ptr(),
            3,
            bad_cursor.as_ptr(),
            pos_sentinel[0].as_mut_ptr(),
            15,
            off_sentinel[0].as_mut_ptr(),
            2,
            meta_sentinel.as_mut_ptr(),
        )
    };
    assert_eq!(rc_err, -2);
    assert!(pos_sentinel
        .iter()
        .all(|s| unsafe { s.assume_init() } == -77.5));
    assert!(off_sentinel
        .iter()
        .all(|s| unsafe { s.assume_init() } == 555));
    assert_eq!(unsafe { meta_sentinel.assume_init() }, sentinel_meta);
}
