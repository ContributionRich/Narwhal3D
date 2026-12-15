//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, option/stage coverage, and transactional C ABI
//! tests for `preview_compute_coil`.

use std::mem::MaybeUninit;

use narwhal_pure_core::coil::narwhal_pure_core_coil_preview;
use narwhal_pure_core::preview_compute_coil::{
    compute_coil_preview, narwhal_pure_core_preview_compute_coil_v1, CoilPreviewMetadata,
    CoilPreviewRequest, AXIS_KIND_LIVE_CURSOR, AXIS_KIND_POINT, AXIS_KIND_VERTICAL,
    COIL_MODE_PITCH, COIL_MODE_TURNS, ERR_INPUT, ERR_POINTER, ERR_SIZE, FLAG_FLAT,
    FLAG_HAS_ARG2_SCALAR, FLAG_HAS_ARG3_SCALAR, FLAG_HAS_LOCKED_RADIUS, FLAG_REVERSE_TWIST,
    FLAG_SPIRAL, SIZE_MODE_DIAMETER, SIZE_MODE_RADIUS,
};

fn base_request() -> CoilPreviewRequest {
    CoilPreviewRequest {
        start: [0.0, 0.0, 0.0],
        axis_end: [0.0, 0.0, 4.0],
        cursor: [2.0, 0.0, 0.0],
        plane_xaxis: [1.0, 0.0, 0.0],
        plane_yaxis: [0.0, 1.0, 0.0],
        plane_zaxis: [0.0, 0.0, 1.0],
        vertical_length: 0.0,
        locked_radius: 0.0,
        arg2_scalar: 0.0,
        arg3_scalar: 0.0,
        turns_opt: 1.0,
        pitch_opt: 1.0,
        axis_kind: AXIS_KIND_POINT,
        coil_mode: COIL_MODE_TURNS,
        size_mode: SIZE_MODE_RADIUS,
        flags: 0,
    }
}

fn assert_point_close(actual: [f64; 3], expected: [f64; 3], tol: f64, label: &str) {
    for i in 0..3 {
        let diff = (actual[i] - expected[i]).abs();
        assert!(
            diff <= tol,
            "{label}: axis {i} mismatch: got {}, expected {} (diff {diff:e} > {tol:e})",
            actual[i],
            expected[i]
        );
    }
}

fn invoke_two_pass(req: &CoilPreviewRequest) -> Vec<Vec<[f64; 3]>> {
    let mut meta1 = CoilPreviewMetadata {
        values: 999,
        rows: 999,
    };
    let rc1 = unsafe {
        narwhal_pure_core_preview_compute_coil_v1(
            req,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta1,
        )
    };
    if rc1 == 0 {
        assert_eq!(meta1.rows, 0);
        assert_eq!(meta1.values, 0);
        return Vec::new();
    }
    assert_eq!(rc1, ERR_SIZE, "pass-1 query should return ERR_SIZE");
    assert!(meta1.rows > 0 && meta1.rows <= 2);
    assert!(meta1.values > 0 && meta1.values.is_multiple_of(3));

    let mut positions = vec![f64::NAN; meta1.values];
    let mut offsets = vec![usize::MAX; meta1.rows + 1];
    let mut meta2 = CoilPreviewMetadata::default();
    let rc2 = unsafe {
        narwhal_pure_core_preview_compute_coil_v1(
            req,
            positions.as_mut_ptr(),
            positions.len(),
            offsets.as_mut_ptr(),
            offsets.len(),
            &mut meta2,
        )
    };
    assert_eq!(rc2, 0);
    assert_eq!(meta2, meta1);
    assert_eq!(offsets[0], 0);
    assert_eq!(offsets[meta2.rows] * 3, meta2.values);
    for w in offsets.windows(2) {
        assert!(w[0] <= w[1], "row offsets must be monotonic");
    }

    let mut rows = Vec::with_capacity(meta2.rows);
    for r in 0..meta2.rows {
        let start = offsets[r] * 3;
        let end = offsets[r + 1] * 3;
        let pts: Vec<[f64; 3]> = positions[start..end]
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        rows.push(pts);
    }
    rows
}

#[test]
fn independent_literal_controls_below_old_threshold() {
    // DERIVED control 1: axis (0,0,0)->(0,0,4), x=(1,0,0), radius=2, turns=1, nonflat.
    let req = base_request();
    let rows = invoke_two_pass(&req);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], vec![[0.0, 0.0, 0.0], [0.0, 0.0, 4.0]]);
    assert_eq!(rows[1].len(), 25, "1 turn yields 24 segments / 25 points");
    assert_point_close(rows[1][0], [2.0, 0.0, 0.0], 1e-12, "index 0");
    assert_point_close(rows[1][6], [0.0, 2.0, 1.0], 1e-12, "index 6");
    assert_point_close(rows[1][12], [-2.0, 0.0, 2.0], 1e-12, "index 12");
    assert_point_close(rows[1][24], [2.0, 0.0, 4.0], 1e-12, "index 24");

    // DERIVED control 2: ReverseTwist flips index 6 to (0,-2,1).
    let mut rev_req = base_request();
    rev_req.flags = FLAG_REVERSE_TWIST;
    let rev_rows = invoke_two_pass(&rev_req);
    assert_eq!(rev_rows.len(), 2);
    assert_eq!(rev_rows[1].len(), 25);
    assert_point_close(rev_rows[1][6], [0.0, -2.0, 1.0], 1e-12, "reverse index 6");

    // DERIVED control 3: Flat spiral r0=2, r1=4, turns=1 -> index 12=(-3,0,0), index 24=(4,0,0).
    let mut flat_spiral = base_request();
    flat_spiral.flags = FLAG_SPIRAL | FLAG_FLAT | FLAG_HAS_ARG2_SCALAR | FLAG_HAS_ARG3_SCALAR;
    flat_spiral.arg2_scalar = 2.0;
    flat_spiral.arg3_scalar = 4.0;
    let flat_rows = invoke_two_pass(&flat_spiral);
    assert_eq!(flat_rows.len(), 2);
    assert_eq!(flat_rows[1].len(), 25);
    assert_point_close(
        flat_rows[1][12],
        [-3.0, 0.0, 0.0],
        1e-12,
        "flat spiral index 12",
    );
    assert_point_close(
        flat_rows[1][24],
        [4.0, 0.0, 0.0],
        1e-12,
        "flat spiral index 24",
    );
    for pt in &flat_rows[1] {
        assert_eq!(pt[2], 0.0, "flat spiral has exact zero axial rise");
    }

    // DERIVED control 4: Pitch=2 on length=4 gives turns=2 -> 49 points (48 segments).
    let mut pitch_req = base_request();
    pitch_req.coil_mode = COIL_MODE_PITCH;
    pitch_req.pitch_opt = 2.0;
    pitch_req.turns_opt = 10.0;
    let pitch_rows = invoke_two_pass(&pitch_req);
    assert_eq!(pitch_rows.len(), 2);
    assert_eq!(
        pitch_rows[1].len(),
        49,
        "pitch 2 on length 4 yields 2 turns"
    );
    assert_point_close(pitch_rows[1][12], [-2.0, 0.0, 1.0], 1e-12, "pitch idx 12");
    assert_point_close(pitch_rows[1][48], [2.0, 0.0, 4.0], 1e-12, "pitch idx 48");
}

#[test]
fn stages_modes_locked_diameter_and_frame_fallback() {
    // Live cursor axis stage: non-degenerate vs coincident.
    let mut live = base_request();
    live.axis_kind = AXIS_KIND_LIVE_CURSOR;
    live.cursor = [0.0, 0.0, 5.0];
    assert_eq!(
        invoke_two_pass(&live),
        vec![vec![[0.0, 0.0, 0.0], [0.0, 0.0, 5.0]]]
    );
    live.cursor = [0.0, 0.0, 0.0];
    assert!(invoke_two_pass(&live).is_empty());

    // Vertical axis on Right CPlane (zaxis = (1,0,0)).
    let mut vert = base_request();
    vert.axis_kind = AXIS_KIND_VERTICAL;
    vert.plane_xaxis = [0.0, 1.0, 0.0];
    vert.plane_yaxis = [0.0, 0.0, 1.0];
    vert.plane_zaxis = [1.0, 0.0, 0.0];
    vert.vertical_length = 5.0;
    vert.cursor = [0.0, 2.0, 0.0];
    let vert_rows = invoke_two_pass(&vert);
    assert_eq!(vert_rows.len(), 2);
    assert_eq!(vert_rows[0], vec![[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]]);
    assert_point_close(vert_rows[1][0], [0.0, 2.0, 0.0], 1e-12, "vertical start");
    assert_point_close(vert_rows[1][24], [5.0, 2.0, 0.0], 1e-12, "vertical end");

    // Radial fallback to plane_yaxis when plane_xaxis is parallel to axis.
    let mut y_fallback = base_request();
    y_fallback.axis_end = [4.0, 0.0, 0.0];
    y_fallback.cursor = [0.0, 3.0, 0.0];
    let y_rows = invoke_two_pass(&y_fallback);
    assert_eq!(y_rows.len(), 2);
    assert_point_close(y_rows[1][0], [0.0, 3.0, 0.0], 1e-12, "yaxis fallback");

    // Both plane_xaxis and plane_yaxis parallel to axis -> axis only.
    let mut degenerate_frame = base_request();
    degenerate_frame.plane_xaxis = [0.0, 0.0, 1.0];
    degenerate_frame.plane_yaxis = [0.0, 0.0, -1.0];
    assert_eq!(
        invoke_two_pass(&degenerate_frame),
        vec![vec![[0.0, 0.0, 0.0], [0.0, 0.0, 4.0]]]
    );

    // Locked radius + Diameter mode: locked 6.0 / 2.0 = radius 3.0 regardless of cursor.
    let mut locked_diam = base_request();
    locked_diam.size_mode = SIZE_MODE_DIAMETER;
    locked_diam.flags = FLAG_HAS_LOCKED_RADIUS;
    locked_diam.locked_radius = 6.0;
    locked_diam.cursor = [99.0, 0.0, 0.0];
    let ld_rows = invoke_two_pass(&locked_diam);
    assert_eq!(ld_rows.len(), 2);
    assert_point_close(ld_rows[1][0], [3.0, 0.0, 0.0], 1e-12, "locked diameter");

    // Spiral with arg2 set and live cursor for radius1 (measured from axis end).
    let mut spiral_live = base_request();
    spiral_live.flags = FLAG_SPIRAL | FLAG_HAS_ARG2_SCALAR;
    spiral_live.arg2_scalar = 1.0;
    spiral_live.cursor = [3.0, 0.0, 4.0]; // distance 3 from end=(0,0,4)
    let sl_rows = invoke_two_pass(&spiral_live);
    assert_eq!(sl_rows.len(), 2);
    assert_point_close(sl_rows[1][0], [1.0, 0.0, 0.0], 1e-12, "spiral live r0");
    assert_point_close(sl_rows[1][24], [3.0, 0.0, 4.0], 1e-12, "spiral live r1");

    // Non-positive radius or turns -> axis-only row.
    let mut zero_rad = base_request();
    zero_rad.cursor = [0.0, 0.0, 0.0];
    assert_eq!(
        invoke_two_pass(&zero_rad),
        vec![vec![[0.0, 0.0, 0.0], [0.0, 0.0, 4.0]]]
    );
    let mut zero_turns = base_request();
    zero_turns.turns_opt = 0.0;
    assert_eq!(
        invoke_two_pass(&zero_turns),
        vec![vec![[0.0, 0.0, 0.0], [0.0, 0.0, 4.0]]]
    );

    // Flat + Pitch uses turns_opt, not pitch_opt.
    let mut flat_pitch = base_request();
    flat_pitch.coil_mode = COIL_MODE_PITCH;
    flat_pitch.flags = FLAG_FLAT;
    flat_pitch.pitch_opt = 0.1;
    flat_pitch.turns_opt = 1.0;
    assert_eq!(invoke_two_pass(&flat_pitch)[1].len(), 25);

    // Segment clamping: tiny turns -> 17 points; huge turns -> 2049 points.
    let mut tiny = base_request();
    tiny.turns_opt = 0.1;
    assert_eq!(invoke_two_pass(&tiny)[1].len(), 17);
    let mut huge = base_request();
    huge.turns_opt = 500.0;
    assert_eq!(invoke_two_pass(&huge)[1].len(), 2049);
}

#[test]
fn matches_existing_coil_preview_export_exactly() {
    for &(turns, expected_pts) in &[(0.5, 17), (1.0, 25), (2.0, 49), (10.0, 241), (100.0, 2049)] {
        let mut req = base_request();
        req.turns_opt = turns;
        let rows = compute_coil_preview(&req).expect("valid coil preview");
        assert_eq!(rows[1].len(), expected_pts);

        let mut buf = vec![0.0_f64; expected_pts * 3];
        let mut used = 0u64;
        let rc = unsafe {
            narwhal_pure_core_coil_preview(
                req.start.as_ptr(),
                req.axis_end.as_ptr(),
                req.plane_xaxis.as_ptr(),
                2.0,
                2.0,
                turns,
                0,
                0,
                expected_pts,
                buf.as_mut_ptr(),
                buf.len(),
                &mut used,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(used as usize, expected_pts * 3);
        let direct: Vec<[f64; 3]> = buf.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
        assert_eq!(rows[1], direct, "turns={turns} must reuse coil_preview");
    }
}

#[test]
fn abi_transactional_pointers_alignment_overlap_and_refusals() {
    let req = base_request();
    let sentinel_meta = CoilPreviewMetadata {
        values: 777,
        rows: 888,
    };
    let mut pos = [42.0_f64; 128];
    let mut off = [99usize; 8];

    // Null metadata / null request -> ERR_POINTER, zero writes.
    unsafe {
        assert_eq!(
            narwhal_pure_core_preview_compute_coil_v1(
                &req,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                std::ptr::null_mut(),
            ),
            ERR_POINTER
        );
        assert_eq!(pos, [42.0; 128]);
        assert_eq!(off, [99; 8]);

        let mut meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_compute_coil_v1(
                std::ptr::null(),
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            ERR_POINTER
        );
        assert_eq!(meta, sentinel_meta);
        assert_eq!(pos, [42.0; 128]);
        assert_eq!(off, [99; 8]);

        // Null buffer with non-zero capacity -> ERR_POINTER.
        assert_eq!(
            narwhal_pure_core_preview_compute_coil_v1(
                &req,
                std::ptr::null_mut(),
                10,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            ERR_POINTER
        );
        assert_eq!(meta, sentinel_meta);
        assert_eq!(
            narwhal_pure_core_preview_compute_coil_v1(
                &req,
                pos.as_mut_ptr(),
                pos.len(),
                std::ptr::null_mut(),
                3,
                &mut meta,
            ),
            ERR_POINTER
        );
        assert_eq!(meta, sentinel_meta);

        // Misaligned positions pointer -> ERR_POINTER.
        let unaligned_pos = (pos.as_mut_ptr() as *mut u8).add(1) as *mut f64;
        assert_eq!(
            narwhal_pure_core_preview_compute_coil_v1(
                &req,
                unaligned_pos,
                1,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            ERR_POINTER
        );
        assert_eq!(meta, sentinel_meta);

        // Overlapping positions and row_offsets -> ERR_POINTER.
        let aliased_off = pos.as_mut_ptr() as *mut usize;
        assert_eq!(
            narwhal_pure_core_preview_compute_coil_v1(
                &req,
                pos.as_mut_ptr(),
                16,
                aliased_off,
                3,
                &mut meta,
            ),
            ERR_POINTER
        );
        assert_eq!(meta, sentinel_meta);

        // Undersized positions_capacity only -> ERR_SIZE, metadata populated, buffers untouched.
        assert_eq!(
            narwhal_pure_core_preview_compute_coil_v1(
                &req,
                pos.as_mut_ptr(),
                80, // needs 3 * (2 + 25) = 81
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            ERR_SIZE
        );
        assert_eq!(
            meta,
            CoilPreviewMetadata {
                values: 81,
                rows: 2
            }
        );
        assert_eq!(pos, [42.0; 128]);
        assert_eq!(off, [99; 8]);

        // Undersized row_offsets_capacity only -> ERR_SIZE, metadata populated, buffers untouched.
        meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_compute_coil_v1(
                &req,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                2, // needs rows + 1 = 3
                &mut meta,
            ),
            ERR_SIZE
        );
        assert_eq!(
            meta,
            CoilPreviewMetadata {
                values: 81,
                rows: 2
            }
        );
        assert_eq!(pos, [42.0; 128]);
        assert_eq!(off, [99; 8]);

        // Unknown enum / flag variants and non-finite inputs -> ERR_INPUT, zero writes.
        let mut bad_cases = Vec::new();
        let mut r = base_request();
        r.axis_kind = 3;
        bad_cases.push(r);
        let mut r = base_request();
        r.coil_mode = 2;
        bad_cases.push(r);
        let mut r = base_request();
        r.size_mode = 2;
        bad_cases.push(r);
        let mut r = base_request();
        r.flags = 1 << 6;
        bad_cases.push(r);
        let mut r = base_request();
        r.start[0] = f64::NAN;
        bad_cases.push(r);
        let mut r = base_request();
        r.turns_opt = f64::INFINITY;
        bad_cases.push(r);
        let mut r = base_request();
        r.start = [-1e308, 0.0, 0.0];
        r.axis_end = [1e308, 0.0, 0.0];
        bad_cases.push(r);

        for bad in &bad_cases {
            meta = sentinel_meta;
            assert_eq!(
                narwhal_pure_core_preview_compute_coil_v1(
                    bad,
                    pos.as_mut_ptr(),
                    pos.len(),
                    off.as_mut_ptr(),
                    off.len(),
                    &mut meta,
                ),
                ERR_INPUT
            );
            assert_eq!(meta, sentinel_meta);
            assert_eq!(pos, [42.0; 128]);
            assert_eq!(off, [99; 8]);
        }
    }
}

#[test]
fn abi_uninitialized_maybeuninit_outputs_and_sentinel_controls() {
    let req = base_request();
    let expected = invoke_two_pass(&req);
    assert_eq!(expected.len(), 2);

    // Pass 1 into completely uninitialized MaybeUninit<CoilPreviewMetadata>.
    let mut meta1_uninit = MaybeUninit::<CoilPreviewMetadata>::uninit();
    let rc1 = unsafe {
        narwhal_pure_core_preview_compute_coil_v1(
            &req,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            meta1_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(rc1, ERR_SIZE);
    let meta1 = unsafe { meta1_uninit.assume_init() };
    assert_eq!(
        meta1,
        CoilPreviewMetadata {
            values: 81,
            rows: 2
        }
    );

    // Pass 2 into completely uninitialized MaybeUninit<f64> / MaybeUninit<usize> / MaybeUninit<Metadata>
    // with trailing sentinel guards outside the written span.
    const TAIL_F64_SENTINEL: f64 = -98765.4321;
    const TAIL_USIZE_SENTINEL: usize = 0x5A5A_5A5A;
    let mut pos_uninit = vec![MaybeUninit::<f64>::uninit(); meta1.values + 2];
    pos_uninit[meta1.values] = MaybeUninit::new(TAIL_F64_SENTINEL);
    pos_uninit[meta1.values + 1] = MaybeUninit::new(TAIL_F64_SENTINEL);
    let mut off_uninit = vec![MaybeUninit::<usize>::uninit(); meta1.rows + 3];
    off_uninit[meta1.rows + 1] = MaybeUninit::new(TAIL_USIZE_SENTINEL);
    off_uninit[meta1.rows + 2] = MaybeUninit::new(TAIL_USIZE_SENTINEL);
    let mut meta2_uninit = MaybeUninit::<CoilPreviewMetadata>::uninit();

    let rc2 = unsafe {
        narwhal_pure_core_preview_compute_coil_v1(
            &req,
            pos_uninit.as_mut_ptr().cast::<f64>(),
            pos_uninit.len(),
            off_uninit.as_mut_ptr().cast::<usize>(),
            off_uninit.len(),
            meta2_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(rc2, 0);
    let meta2 = unsafe { meta2_uninit.assume_init() };
    assert_eq!(meta2, meta1);
    assert_eq!(
        unsafe { pos_uninit[meta1.values].assume_init() }.to_bits(),
        TAIL_F64_SENTINEL.to_bits()
    );
    assert_eq!(
        unsafe { pos_uninit[meta1.values + 1].assume_init() }.to_bits(),
        TAIL_F64_SENTINEL.to_bits()
    );
    assert_eq!(
        unsafe { off_uninit[meta1.rows + 1].assume_init() },
        TAIL_USIZE_SENTINEL
    );
    assert_eq!(
        unsafe { off_uninit[meta1.rows + 2].assume_init() },
        TAIL_USIZE_SENTINEL
    );

    let offsets: Vec<usize> = off_uninit[..meta2.rows + 1]
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_eq!(offsets, vec![0, 2, 27]);
    let positions: Vec<f64> = pos_uninit[..meta2.values]
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    let actual: Vec<Vec<[f64; 3]>> = offsets
        .windows(2)
        .map(|w| {
            positions[w[0] * 3..w[1] * 3]
                .chunks_exact(3)
                .map(|c| [c[0], c[1], c[2]])
                .collect()
        })
        .collect();
    assert_eq!(actual, expected);

    // Zero-row stage into MaybeUninit metadata + sentinel buffers -> zero writes to buffers.
    let mut empty_req = base_request();
    empty_req.axis_kind = AXIS_KIND_LIVE_CURSOR;
    empty_req.cursor = empty_req.start;
    let mut empty_meta = MaybeUninit::<CoilPreviewMetadata>::uninit();
    let mut guard_pos = [TAIL_F64_SENTINEL; 4];
    let mut guard_off = [TAIL_USIZE_SENTINEL; 2];
    let rc_empty = unsafe {
        narwhal_pure_core_preview_compute_coil_v1(
            &empty_req,
            guard_pos.as_mut_ptr(),
            guard_pos.len(),
            guard_off.as_mut_ptr(),
            guard_off.len(),
            empty_meta.as_mut_ptr(),
        )
    };
    assert_eq!(rc_empty, 0);
    assert_eq!(
        unsafe { empty_meta.assume_init() },
        CoilPreviewMetadata { values: 0, rows: 0 }
    );
    assert_eq!(guard_pos, [TAIL_F64_SENTINEL; 4]);
    assert_eq!(guard_off, [TAIL_USIZE_SENTINEL; 2]);

    // Short-buffer sentinel controls with uninitialized metadata -> ERR_SIZE, buffers untouched.
    let mut short_meta = MaybeUninit::<CoilPreviewMetadata>::uninit();
    let mut short_pos = vec![TAIL_F64_SENTINEL; meta1.values];
    let mut short_off = vec![TAIL_USIZE_SENTINEL; meta1.rows + 1];
    let rc_short_pos = unsafe {
        narwhal_pure_core_preview_compute_coil_v1(
            &req,
            short_pos.as_mut_ptr(),
            meta1.values - 1,
            short_off.as_mut_ptr(),
            short_off.len(),
            short_meta.as_mut_ptr(),
        )
    };
    assert_eq!(rc_short_pos, ERR_SIZE);
    assert_eq!(unsafe { short_meta.assume_init() }, meta1);
    assert!(short_pos
        .iter()
        .all(|v| v.to_bits() == TAIL_F64_SENTINEL.to_bits()));
    assert!(short_off.iter().all(|v| *v == TAIL_USIZE_SENTINEL));

    // Error sentinel controls (ERR_INPUT and ERR_POINTER) -> zero writes to metadata or buffers.
    let sentinel_meta = CoilPreviewMetadata {
        values: 0xDEAD,
        rows: 0xBEEF,
    };
    let mut err_meta = sentinel_meta;
    let mut bad_req = base_request();
    bad_req.turns_opt = f64::NAN;
    let rc_input = unsafe {
        narwhal_pure_core_preview_compute_coil_v1(
            &bad_req,
            short_pos.as_mut_ptr(),
            short_pos.len(),
            short_off.as_mut_ptr(),
            short_off.len(),
            &mut err_meta,
        )
    };
    assert_eq!(rc_input, ERR_INPUT);
    assert_eq!(err_meta, sentinel_meta);
    assert!(short_pos
        .iter()
        .all(|v| v.to_bits() == TAIL_F64_SENTINEL.to_bits()));
    assert!(short_off.iter().all(|v| *v == TAIL_USIZE_SENTINEL));
}
