//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, refusal, and transactional C ABI tests for
//! the `Angle` four-point measurement guide family.

use std::mem::MaybeUninit;

use narwhal_pure_core::preview_compute_angle::{
    compute_angle_guide, narwhal_pure_core_preview_angle_v1, AnglePreviewMetadata,
    MAX_OUTPUT_CAPACITY,
};

const A: [f64; 3] = [1.0, 2.0, 3.0];
const B: [f64; 3] = [4.0, 2.0, 3.0];
const C: [f64; 3] = [8.0, 9.0, 3.0];
const D: [f64; 3] = [8.0, 12.0, 3.0];

fn run_two_pass_abi(points: &[[f64; 3]], cursor: [f64; 3]) -> Result<Vec<Vec<[f64; 3]>>, i32> {
    let flat_pts: Vec<f64> = points.iter().flatten().copied().collect();
    let pts_ptr = if flat_pts.is_empty() {
        std::ptr::null()
    } else {
        flat_pts.as_ptr()
    };
    let mut meta = AnglePreviewMetadata {
        values: 99,
        rows: 99,
    };
    let code = unsafe {
        narwhal_pure_core_preview_angle_v1(
            pts_ptr,
            points.len(),
            cursor.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    if code == 0 {
        assert_eq!(meta.rows, 0);
        assert_eq!(meta.values, 0);
        return Ok(Vec::new());
    }
    if code != -3 {
        return Err(code);
    }
    assert!(meta.rows > 0);
    assert_eq!(meta.values % 3, 0);

    let mut positions = vec![f64::NAN; meta.values];
    let mut row_offsets = vec![usize::MAX; meta.rows + 1];
    let mut meta2 = AnglePreviewMetadata::default();
    let code2 = unsafe {
        narwhal_pure_core_preview_angle_v1(
            pts_ptr,
            points.len(),
            cursor.as_ptr(),
            positions.as_mut_ptr(),
            positions.len(),
            row_offsets.as_mut_ptr(),
            row_offsets.len(),
            &mut meta2,
        )
    };
    assert_eq!(code2, 0);
    assert_eq!(meta2, meta, "pass-2 metadata must equal pass-1 metadata");
    assert_eq!(row_offsets[0], 0);
    assert_eq!(row_offsets[meta2.rows], meta2.values / 3);
    for w in row_offsets.windows(2) {
        assert!(w[0] <= w[1], "row_offsets must be monotonic");
    }

    let mut out = Vec::with_capacity(meta2.rows);
    for i in 0..meta2.rows {
        let start = row_offsets[i] * 3;
        let stop = row_offsets[i + 1] * 3;
        let row: Vec<[f64; 3]> = positions[start..stop]
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        out.push(row);
    }
    Ok(out)
}

#[test]
fn literal_controls_all_stages() {
    // 0 points (empty / object-name-only stage): no rows, not an error.
    assert_eq!(compute_angle_guide(&[], D), Ok(vec![]));
    assert_eq!(run_two_pass_abi(&[], D), Ok(vec![]));

    // 1 point [A] + cursor D -> [[A, D]].
    let one = vec![vec![A, D]];
    assert_eq!(compute_angle_guide(&[A], D), Ok(one.clone()));
    assert_eq!(run_two_pass_abi(&[A], D), Ok(one));

    // 2 points [A, B] + cursor D -> [[A, B], [A, D]], NOT [[A, B], [B, D]].
    let two = vec![vec![A, B], vec![A, D]];
    let got_two = compute_angle_guide(&[A, B], D).expect("2-point stage must succeed");
    assert_eq!(got_two, two);
    assert_eq!(
        got_two[1][0], A,
        "at exactly two picks, second line must anchor at A=(1,2,3), not B=(4,2,3)"
    );
    assert_ne!(got_two[1][0], B);
    assert_eq!(run_two_pass_abi(&[A, B], D), Ok(two));

    // 3 points [A, B, C] + cursor D -> [[A, B], [C, D]].
    let three = vec![vec![A, B], vec![C, D]];
    assert_eq!(compute_angle_guide(&[A, B, C], D), Ok(three.clone()));
    assert_eq!(run_two_pass_abi(&[A, B, C], D), Ok(three));

    // 4 points [A, B, C, D] -> preserves [[A, B], [C, D]] even if cursor moves.
    let four = vec![vec![A, B], vec![C, D]];
    for cursor in [[99.0, -4.0, 7.0], [-10.0, 25.0, 0.0], [0.0, 0.0, 0.0]] {
        assert_eq!(compute_angle_guide(&[A, B, C, D], cursor), Ok(four.clone()));
        assert_eq!(run_two_pass_abi(&[A, B, C, D], cursor), Ok(four.clone()));
    }
}

#[test]
fn refuses_malformed_stage_nonfinite_and_excess_capacity() {
    // > 4 points refused.
    let five = [A, B, C, D, [0.0, 0.0, 0.0]];
    assert_eq!(compute_angle_guide(&five, D), Err(-2));
    assert_eq!(run_two_pass_abi(&five, D), Err(-2));

    // Nonfinite cursor refused at every stage (including 0 and 4 points).
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let bad_cursor = [bad, 2.0, 3.0];
        assert_eq!(compute_angle_guide(&[], bad_cursor), Err(-2));
        assert_eq!(compute_angle_guide(&[A], bad_cursor), Err(-2));
        assert_eq!(compute_angle_guide(&[A, B], bad_cursor), Err(-2));
        assert_eq!(compute_angle_guide(&[A, B, C], bad_cursor), Err(-2));
        assert_eq!(compute_angle_guide(&[A, B, C, D], bad_cursor), Err(-2));

        // Nonfinite picked point refused.
        let bad_pt = [1.0, bad, 3.0];
        assert_eq!(compute_angle_guide(&[bad_pt], D), Err(-2));
        assert_eq!(compute_angle_guide(&[A, bad_pt], D), Err(-2));
    }

    // Excessive caller capacity refused without touching metadata.
    let sentinel = AnglePreviewMetadata {
        values: 17,
        rows: 19,
    };
    let mut meta = sentinel;
    let mut pos = [123.0_f64; 12];
    let mut off = [77_usize; 3];
    let flat = [1.0, 2.0, 3.0, 4.0, 2.0, 3.0];
    unsafe {
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                D.as_ptr(),
                pos.as_mut_ptr(),
                MAX_OUTPUT_CAPACITY + 1,
                off.as_mut_ptr(),
                3,
                &mut meta,
            ),
            -2
        );
        assert_eq!(meta, sentinel);
        assert_eq!(pos, [123.0; 12]);
        assert_eq!(off, [77; 3]);

        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                D.as_ptr(),
                pos.as_mut_ptr(),
                12,
                off.as_mut_ptr(),
                MAX_OUTPUT_CAPACITY + 1,
                &mut meta,
            ),
            -2
        );
        assert_eq!(meta, sentinel);
        assert_eq!(pos, [123.0; 12]);
        assert_eq!(off, [77; 3]);
    }
}

#[test]
fn abi_transactional_capacity_pointer_alignment_and_aliasing() {
    let flat = [1.0, 2.0, 3.0, 4.0, 2.0, 3.0];
    let sentinel_meta = AnglePreviewMetadata {
        values: 31,
        rows: 37,
    };
    let mut pos = [123.0_f64; 16];
    let mut off = [88_usize; 6];
    let mut meta = sentinel_meta;

    unsafe {
        // Undersized positions_capacity (11 < 12) -> -3, updates meta only, buffers untouched.
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                D.as_ptr(),
                pos.as_mut_ptr(),
                11,
                off.as_mut_ptr(),
                3,
                &mut meta,
            ),
            -3
        );
        assert_eq!(
            meta,
            AnglePreviewMetadata {
                values: 12,
                rows: 2
            }
        );
        assert_eq!(pos, [123.0; 16]);
        assert_eq!(off, [88; 6]);

        // Undersized row_offsets_capacity (2 < 3) -> -3, updates meta only, buffers untouched.
        meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                D.as_ptr(),
                pos.as_mut_ptr(),
                12,
                off.as_mut_ptr(),
                2,
                &mut meta,
            ),
            -3
        );
        assert_eq!(
            meta,
            AnglePreviewMetadata {
                values: 12,
                rows: 2
            }
        );
        assert_eq!(pos, [123.0; 16]);
        assert_eq!(off, [88; 6]);

        // Nonfinite input -> -2, metadata and buffers completely untouched.
        meta = sentinel_meta;
        let bad_cursor = [f64::NAN, 0.0, 0.0];
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                bad_cursor.as_ptr(),
                pos.as_mut_ptr(),
                12,
                off.as_mut_ptr(),
                3,
                &mut meta,
            ),
            -2
        );
        assert_eq!(meta, sentinel_meta);
        assert_eq!(pos, [123.0; 16]);
        assert_eq!(off, [88; 6]);

        // Null pointer refusals -> -1, buffers and metadata untouched.
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                D.as_ptr(),
                pos.as_mut_ptr(),
                12,
                off.as_mut_ptr(),
                3,
                std::ptr::null_mut(),
            ),
            -1
        );
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                std::ptr::null(),
                pos.as_mut_ptr(),
                12,
                off.as_mut_ptr(),
                3,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                std::ptr::null(),
                1,
                D.as_ptr(),
                pos.as_mut_ptr(),
                12,
                off.as_mut_ptr(),
                3,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                D.as_ptr(),
                std::ptr::null_mut(),
                12,
                off.as_mut_ptr(),
                3,
                &mut meta,
            ),
            -1
        );
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                D.as_ptr(),
                pos.as_mut_ptr(),
                12,
                std::ptr::null_mut(),
                3,
                &mut meta,
            ),
            -1
        );

        // Misaligned pointer refusals -> -1.
        let unaligned_f64 = (flat.as_ptr() as usize + 1) as *const f64;
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                unaligned_f64,
                1,
                D.as_ptr(),
                pos.as_mut_ptr(),
                12,
                off.as_mut_ptr(),
                3,
                &mut meta,
            ),
            -1
        );
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                unaligned_f64,
                pos.as_mut_ptr(),
                12,
                off.as_mut_ptr(),
                3,
                &mut meta,
            ),
            -1
        );

        // Aliasing refusals -> -1.
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                D.as_ptr(),
                flat.as_ptr() as *mut f64,
                6,
                off.as_mut_ptr(),
                3,
                &mut meta,
            ),
            -1
        );
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                D.as_ptr(),
                pos.as_mut_ptr(),
                12,
                pos.as_mut_ptr() as *mut usize,
                3,
                &mut meta,
            ),
            -1
        );
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                D.as_ptr(),
                pos.as_mut_ptr(),
                12,
                off.as_mut_ptr(),
                3,
                pos.as_mut_ptr() as *mut AnglePreviewMetadata,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);
        assert_eq!(pos, [123.0; 16]);
        assert_eq!(off, [88; 6]);

        // Larger-than-needed buffer succeeds and leaves tail sentinels untouched.
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                D.as_ptr(),
                pos.as_mut_ptr(),
                16,
                off.as_mut_ptr(),
                6,
                &mut meta,
            ),
            0
        );
        assert_eq!(
            meta,
            AnglePreviewMetadata {
                values: 12,
                rows: 2
            }
        );
        assert_eq!(
            &pos[..12],
            &[1.0, 2.0, 3.0, 4.0, 2.0, 3.0, 1.0, 2.0, 3.0, 8.0, 12.0, 3.0]
        );
        assert_eq!(&pos[12..], &[123.0; 4]);
        assert_eq!(&off[..3], &[0, 2, 4]);
        assert_eq!(&off[3..], &[88; 3]);
    }
}

#[test]
fn abi_accepts_uninitialized_maybe_uninit_outputs_and_preserves_sentinels() {
    let flat = [1.0, 2.0, 3.0, 4.0, 2.0, 3.0];

    // 1. 0-point OK path into uninitialized metadata with uninitialized output buffers.
    let mut meta_zero = MaybeUninit::<AnglePreviewMetadata>::uninit();
    let mut pos_zero = [MaybeUninit::<f64>::uninit(); 4];
    let mut off_zero = [MaybeUninit::<usize>::uninit(); 2];
    unsafe {
        let code = narwhal_pure_core_preview_angle_v1(
            std::ptr::null(),
            0,
            D.as_ptr(),
            pos_zero.as_mut_ptr().cast::<f64>(),
            pos_zero.len(),
            off_zero.as_mut_ptr().cast::<usize>(),
            off_zero.len(),
            meta_zero.as_mut_ptr(),
        );
        assert_eq!(code, 0);
        assert_eq!(
            meta_zero.assume_init(),
            AnglePreviewMetadata { values: 0, rows: 0 }
        );
    }

    // 2. Pass-1 size query (-3) into uninitialized metadata, plus short-buffer (-3)
    //    sentinel controls proving positions and row_offsets are never touched on -3.
    let mut meta_query = MaybeUninit::<AnglePreviewMetadata>::uninit();
    let mut pos_sentinel = [123.0_f64; 16];
    let mut off_sentinel = [88_usize; 6];
    unsafe {
        let code_query = narwhal_pure_core_preview_angle_v1(
            flat.as_ptr(),
            2,
            D.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            meta_query.as_mut_ptr(),
        );
        assert_eq!(code_query, -3);
        let req = meta_query.assume_init();
        assert_eq!(
            req,
            AnglePreviewMetadata {
                values: 12,
                rows: 2
            }
        );

        let mut meta_short = MaybeUninit::<AnglePreviewMetadata>::uninit();
        let code_short_pos = narwhal_pure_core_preview_angle_v1(
            flat.as_ptr(),
            2,
            D.as_ptr(),
            pos_sentinel.as_mut_ptr(),
            11,
            off_sentinel.as_mut_ptr(),
            3,
            meta_short.as_mut_ptr(),
        );
        assert_eq!(code_short_pos, -3);
        assert_eq!(meta_short.assume_init(), req);
        assert_eq!(pos_sentinel, [123.0; 16]);
        assert_eq!(off_sentinel, [88; 6]);

        let mut meta_short_off = MaybeUninit::<AnglePreviewMetadata>::uninit();
        let code_short_off = narwhal_pure_core_preview_angle_v1(
            flat.as_ptr(),
            2,
            D.as_ptr(),
            pos_sentinel.as_mut_ptr(),
            12,
            off_sentinel.as_mut_ptr(),
            2,
            meta_short_off.as_mut_ptr(),
        );
        assert_eq!(code_short_off, -3);
        assert_eq!(meta_short_off.assume_init(), req);
        assert_eq!(pos_sentinel, [123.0; 16]);
        assert_eq!(off_sentinel, [88; 6]);
    }

    // 3. Pass-2 OK path writing into truly uninitialized MaybeUninit arrays + metadata.
    let mut pos_uninit = [MaybeUninit::<f64>::uninit(); 16];
    let mut off_uninit = [MaybeUninit::<usize>::uninit(); 6];
    let mut meta_uninit = MaybeUninit::<AnglePreviewMetadata>::uninit();
    unsafe {
        let code = narwhal_pure_core_preview_angle_v1(
            flat.as_ptr(),
            2,
            D.as_ptr(),
            pos_uninit.as_mut_ptr().cast::<f64>(),
            pos_uninit.len(),
            off_uninit.as_mut_ptr().cast::<usize>(),
            off_uninit.len(),
            meta_uninit.as_mut_ptr(),
        );
        assert_eq!(code, 0);
        let meta = meta_uninit.assume_init();
        assert_eq!(
            meta,
            AnglePreviewMetadata {
                values: 12,
                rows: 2
            }
        );

        let written_pos: Vec<f64> = pos_uninit[..meta.values]
            .iter()
            .map(|slot| slot.assume_init())
            .collect();
        assert_eq!(
            written_pos,
            vec![1.0, 2.0, 3.0, 4.0, 2.0, 3.0, 1.0, 2.0, 3.0, 8.0, 12.0, 3.0]
        );
        let written_off: Vec<usize> = off_uninit[..=meta.rows]
            .iter()
            .map(|slot| slot.assume_init())
            .collect();
        assert_eq!(written_off, vec![0, 2, 4]);
    }

    // 4. Error sentinel controls (-1 aliasing/null, -2 nonfinite/excess) leave all
    //    output sentinels untouched.
    let sentinel_meta = AnglePreviewMetadata {
        values: 41,
        rows: 43,
    };
    let mut meta_sentinel = sentinel_meta;
    let bad_cursor = [f64::INFINITY, 0.0, 0.0];
    unsafe {
        // -2 nonfinite cursor
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                bad_cursor.as_ptr(),
                pos_sentinel.as_mut_ptr(),
                pos_sentinel.len(),
                off_sentinel.as_mut_ptr(),
                off_sentinel.len(),
                &mut meta_sentinel,
            ),
            -2
        );
        assert_eq!(meta_sentinel, sentinel_meta);
        assert_eq!(pos_sentinel, [123.0; 16]);
        assert_eq!(off_sentinel, [88; 6]);

        // -1 output-vs-output overlap using raw sentinel storage
        assert_eq!(
            narwhal_pure_core_preview_angle_v1(
                flat.as_ptr(),
                2,
                D.as_ptr(),
                pos_sentinel.as_mut_ptr(),
                12,
                pos_sentinel.as_mut_ptr().cast::<usize>(),
                3,
                &mut meta_sentinel,
            ),
            -1
        );
        assert_eq!(meta_sentinel, sentinel_meta);
        assert_eq!(pos_sentinel, [123.0; 16]);
        assert_eq!(off_sentinel, [88; 6]);
    }
}
