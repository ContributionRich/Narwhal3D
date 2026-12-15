//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, refusal, aliasing, and transactional C ABI tests
//! for `preview_compute_curve` (Curve command-shape preview packet).

use std::mem::MaybeUninit;
use std::ptr;

use narwhal_pure_core::preview_compute_curve::{
    curve_preview_packet, narwhal_pure_core_preview_curve_packet_v1, CurvePreviewMetadata,
    CURVE_PREVIEW_PER_SPAN, DEFAULT_CURVE_DEGREE, ERR_INPUT, ERR_NULL, ERR_OK, ERR_SIZE,
};

fn cubic_bezier(p: [[f64; 3]; 4], t: f64) -> [f64; 3] {
    let u = 1.0 - t;
    let b0 = u * u * u;
    let b1 = 3.0 * u * u * t;
    let b2 = 3.0 * u * t * t;
    let b3 = t * t * t;
    [
        b0 * p[0][0] + b1 * p[1][0] + b2 * p[2][0] + b3 * p[3][0],
        b0 * p[0][1] + b1 * p[1][1] + b2 * p[2][1] + b3 * p[3][1],
        b0 * p[0][2] + b1 * p[1][2] + b2 * p[2][2] + b3 * p[3][2],
    ]
}

#[test]
fn cubic_literal_control_endpoints_and_midpoint() {
    // Independent derived literal control:
    // degree 3, unit weights, controls [(0,0,0),(0,2,0),(2,2,0),(2,0,0)]
    // with the last control supplied as cursor; clamped full knots [0,0,0,0,1,1,1,1].
    let picks = [[0.0, 0.0, 0.0], [0.0, 2.0, 0.0], [2.0, 2.0, 0.0]];
    let cursor = [2.0, 0.0, 0.0];

    let packet = curve_preview_packet(&picks, cursor, DEFAULT_CURVE_DEGREE, CURVE_PREVIEW_PER_SPAN)
        .expect("valid cubic curve preview packet");

    assert!(!packet.is_empty());
    assert_eq!(packet.row_count(), 1);
    assert_eq!(packet.row_offsets, vec![0, 13]);
    assert_eq!(packet.positions.len(), 39);

    let rows = packet.rows();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.len(), 13);

    // Exact endpoints and midpoint sample 6 = (1, 1.5, 0).
    assert_eq!(row[0], [0.0, 0.0, 0.0]);
    assert_eq!(row[12], [2.0, 0.0, 0.0]);
    assert_eq!(row[6], [1.0, 1.5, 0.0]);

    // Verify every sample against closed-form cubic Bezier within 1e-12.
    let controls = [picks[0], picks[1], picks[2], cursor];
    for (i, sample) in row.iter().enumerate() {
        let expected = cubic_bezier(controls, i as f64 / 12.0);
        for axis in 0..3 {
            assert!(
                (sample[axis] - expected[axis]).abs() <= 1e-12,
                "sample {i} axis {axis}: got {} expected {}",
                sample[axis],
                expected[axis]
            );
        }
    }
}

#[test]
fn empty_picks_yield_no_packet() {
    let packet = curve_preview_packet(
        &[],
        [2.0, 0.0, 0.0],
        DEFAULT_CURVE_DEGREE,
        CURVE_PREVIEW_PER_SPAN,
    )
    .expect("empty picks is an ordinary no-preview stage");
    assert!(packet.is_empty());
    assert_eq!(packet.row_count(), 0);
    assert!(packet.positions.is_empty());
    assert!(packet.row_offsets.is_empty());
    assert!(packet.rows().is_empty());

    // C ABI succeeds immediately with null output pointers and zeroed metadata.
    let cursor = [2.0, 0.0, 0.0];
    let mut meta = CurvePreviewMetadata {
        position_values: 77,
        row_count: 77,
        row_offsets_len: 77,
    };
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            ptr::null(),
            0,
            cursor.as_ptr(),
            DEFAULT_CURVE_DEGREE,
            CURVE_PREVIEW_PER_SPAN,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_OK);
    assert_eq!(
        meta,
        CurvePreviewMetadata {
            position_values: 0,
            row_count: 0,
            row_offsets_len: 0,
        }
    );
}

#[test]
fn front_frame_world_cvs_are_not_reprojected() {
    // World CVs lying in an XZ Front plane at constant y = 5.0 must stay at y = 5.0.
    let picks = [[0.0, 5.0, 0.0], [0.0, 5.0, 2.0], [2.0, 5.0, 2.0]];
    let cursor = [2.0, 5.0, 0.0];
    let packet = curve_preview_packet(&picks, cursor, 3, 12).expect("front-plane world CVs");
    let rows = packet.rows();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.len(), 13);
    assert_eq!(row[0], [0.0, 5.0, 0.0]);
    assert_eq!(row[6], [1.0, 5.0, 1.5]);
    assert_eq!(row[12], [2.0, 5.0, 0.0]);
    for pt in row {
        assert!((pt[1] - 5.0).abs() <= 1e-12);
    }
}

#[test]
fn degree_clamping_and_polygon_and_multispan_modes() {
    // 1 pick + cursor => degree clamps to 1 => straight rubber band.
    let line = curve_preview_packet(&[[0.0, 0.0, 0.0]], [4.0, 5.0, 6.0], 3, 12)
        .expect("single pick + cursor");
    assert_eq!(line.rows(), vec![vec![[0.0, 0.0, 0.0], [4.0, 5.0, 6.0]]]);

    // 2 picks + cursor => quadratic (1 span, 13 samples, midpoint = (P0 + 2 P1 + P2)/4).
    let quad = curve_preview_packet(&[[0.0, 0.0, 0.0], [2.0, 4.0, 0.0]], [4.0, 0.0, 0.0], 3, 12)
        .expect("quadratic curve");
    let qrow = &quad.rows()[0];
    assert_eq!(qrow.len(), 13);
    assert_eq!(qrow[0], [0.0, 0.0, 0.0]);
    assert_eq!(qrow[6], [2.0, 2.0, 0.0]);
    assert_eq!(qrow[12], [4.0, 0.0, 0.0]);

    // Negative or degree 1 => control polygon.
    let picks = [[0.0, 0.0, 0.0], [0.0, 2.0, 0.0], [2.0, 2.0, 0.0]];
    let cursor = [2.0, 0.0, 0.0];
    let poly_neg = curve_preview_packet(&picks, cursor, -10, 12).expect("negative degree");
    assert_eq!(
        poly_neg.rows(),
        vec![vec![picks[0], picks[1], picks[2], cursor]]
    );
    let poly_one = curve_preview_packet(&picks, cursor, 1, 12).expect("degree 1");
    assert_eq!(poly_one.rows(), poly_neg.rows());

    // 5 picks + cursor = 6 controls => degree 3, 3 spans => 37 samples.
    let five: Vec<[f64; 3]> = (0..5).map(|i| [i as f64, (i % 2) as f64, 0.0]).collect();
    let multi = curve_preview_packet(&five, [5.0, 1.0, 0.0], 3, 12).expect("multispan cubic");
    assert_eq!(multi.row_offsets, vec![0, 37]);
    assert_eq!(multi.positions.len(), 37 * 3);
}

#[test]
fn malformed_nonfinite_and_excessive_inputs_are_refused() {
    // Nonfinite cursor refused even when picks are empty.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            curve_preview_packet(&[], [bad, 0.0, 0.0], 3, 12),
            Err(ERR_INPUT)
        );
        assert_eq!(
            curve_preview_packet(&[[bad, 0.0, 0.0]], [1.0, 0.0, 0.0], 3, 12),
            Err(ERR_INPUT)
        );
    }

    // per_span > 1024 refused.
    assert_eq!(
        curve_preview_packet(&[[0.0, 0.0, 0.0]], [1.0, 0.0, 0.0], 3, 1025),
        Err(ERR_INPUT)
    );

    // Work bound exceeded: 1000 points, degree 999, per_span 1024.
    let many = vec![[0.0, 0.0, 0.0]; 999];
    assert_eq!(
        curve_preview_packet(&many, [1.0, 0.0, 0.0], 999, 1024),
        Err(ERR_INPUT)
    );
}

#[test]
fn c_abi_two_pass_size_query_and_transactional_guarantees() {
    let picks = [0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 2.0, 2.0, 0.0];
    let cursor = [2.0, 0.0, 0.0];

    // Sentinel buffers to verify zero partial writes on failure or ERR_SIZE.
    let mut pos = vec![-999.0_f64; 39];
    let mut off = vec![0xDEAD_usize; 2];
    let sentinel_meta = CurvePreviewMetadata {
        position_values: 888,
        row_count: 777,
        row_offsets_len: 666,
    };

    // 1) ERR_INPUT must not touch outputs or metadata.
    let bad_cursor = [f64::NAN, 0.0, 0.0];
    let mut meta = sentinel_meta;
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            picks.as_ptr(),
            3,
            bad_cursor.as_ptr(),
            3,
            12,
            pos.as_mut_ptr(),
            pos.len(),
            off.as_mut_ptr(),
            off.len(),
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_INPUT);
    assert_eq!(meta, sentinel_meta);
    assert!(pos.iter().all(|&v| v == -999.0));
    assert!(off.iter().all(|&v| v == 0xDEAD));

    // 2) Size query with 0 capacities returns ERR_SIZE, populates metadata, leaves outputs untouched.
    meta = sentinel_meta;
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            12,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_SIZE);
    assert_eq!(
        meta,
        CurvePreviewMetadata {
            position_values: 39,
            row_count: 1,
            row_offsets_len: 2,
        }
    );

    // 3) Undersized row_offsets (cap=1) with sufficient positions (cap=39) returns ERR_SIZE
    //    without writing into either positions or row_offsets.
    meta = sentinel_meta;
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            12,
            pos.as_mut_ptr(),
            pos.len(),
            off.as_mut_ptr(),
            1,
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_SIZE);
    assert_eq!(meta.position_values, 39);
    assert_eq!(meta.row_offsets_len, 2);
    assert!(pos.iter().all(|&v| v == -999.0));
    assert!(off.iter().all(|&v| v == 0xDEAD));

    // 4) Exact capacities succeed and populate the literal control packet.
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            12,
            pos.as_mut_ptr(),
            pos.len(),
            off.as_mut_ptr(),
            off.len(),
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_OK);
    assert_eq!(off, vec![0, 13]);
    assert_eq!(&pos[0..3], &[0.0, 0.0, 0.0]);
    assert_eq!(&pos[18..21], &[1.0, 1.5, 0.0]);
    assert_eq!(&pos[36..39], &[2.0, 0.0, 0.0]);
}

#[test]
fn c_abi_rejects_null_misaligned_and_aliasing_pointers() {
    let mut picks = [0.0_f64; 9];
    let cursor = [2.0, 0.0, 0.0];
    let mut pos = [0.0_f64; 39];
    let mut off = [0_usize; 2];
    let mut meta = CurvePreviewMetadata::default();

    // Null metadata.
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            12,
            pos.as_mut_ptr(),
            pos.len(),
            off.as_mut_ptr(),
            off.len(),
            ptr::null_mut(),
        )
    };
    assert_eq!(rc, ERR_NULL);

    // Null cursor.
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            picks.as_ptr(),
            3,
            ptr::null(),
            3,
            12,
            pos.as_mut_ptr(),
            pos.len(),
            off.as_mut_ptr(),
            off.len(),
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_NULL);

    // Null picks when pick_count > 0.
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            ptr::null(),
            3,
            cursor.as_ptr(),
            3,
            12,
            pos.as_mut_ptr(),
            pos.len(),
            off.as_mut_ptr(),
            off.len(),
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_NULL);

    // Aliasing: positions_out overlaps picks.
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            12,
            picks.as_mut_ptr(),
            picks.len(),
            off.as_mut_ptr(),
            off.len(),
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_NULL);

    // Misaligned cursor pointer.
    let bytes = [0u8; 64];
    let unaligned_cursor = unsafe { bytes.as_ptr().add(1) as *const f64 };
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            picks.as_ptr(),
            3,
            unaligned_cursor,
            3,
            12,
            pos.as_mut_ptr(),
            pos.len(),
            off.as_mut_ptr(),
            off.len(),
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_NULL);
}

#[test]
fn c_abi_supports_uninitialized_maybeuninit_outputs_and_sentinel_controls() {
    let picks = [0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 2.0, 2.0, 0.0];
    let cursor = [2.0, 0.0, 0.0];
    let controls = [
        [0.0, 0.0, 0.0],
        [0.0, 2.0, 0.0],
        [2.0, 2.0, 0.0],
        [2.0, 0.0, 0.0],
    ];

    // 1) Size query into uninitialized MaybeUninit metadata.
    let mut query_meta = MaybeUninit::<CurvePreviewMetadata>::uninit();
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            12,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            query_meta.as_mut_ptr(),
        )
    };
    assert_eq!(rc, ERR_SIZE);
    let query_meta = unsafe { query_meta.assume_init() };
    assert_eq!(
        query_meta,
        CurvePreviewMetadata {
            position_values: 39,
            row_count: 1,
            row_offsets_len: 2,
        }
    );

    // 2) Short-buffer sentinel controls: undersized positions (cap=38) and undersized
    //    row_offsets (cap=1) must return ERR_SIZE, populate MaybeUninit metadata, and
    //    leave sentinel output buffers untouched.
    let mut pos_sentinel = [-777.0_f64; 39];
    let mut off_sentinel = [0xBEEF_usize; 2];
    let mut short_meta = MaybeUninit::<CurvePreviewMetadata>::uninit();
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            12,
            pos_sentinel.as_mut_ptr(),
            38,
            off_sentinel.as_mut_ptr(),
            off_sentinel.len(),
            short_meta.as_mut_ptr(),
        )
    };
    assert_eq!(rc, ERR_SIZE);
    assert_eq!(unsafe { short_meta.assume_init() }, query_meta);
    assert!(pos_sentinel.iter().all(|&v| v == -777.0));
    assert!(off_sentinel.iter().all(|&v| v == 0xBEEF));

    // 3) Error sentinel controls: ERR_INPUT and output-output overlap (ERR_NULL) must
    //    not modify sentinel metadata or sentinel output buffers.
    let sentinel_meta = CurvePreviewMetadata {
        position_values: 555,
        row_count: 444,
        row_offsets_len: 333,
    };
    let mut err_meta = sentinel_meta;
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            1025,
            pos_sentinel.as_mut_ptr(),
            pos_sentinel.len(),
            off_sentinel.as_mut_ptr(),
            off_sentinel.len(),
            &mut err_meta,
        )
    };
    assert_eq!(rc, ERR_INPUT);
    assert_eq!(err_meta, sentinel_meta);
    assert!(pos_sentinel.iter().all(|&v| v == -777.0));
    assert!(off_sentinel.iter().all(|&v| v == 0xBEEF));

    // Output-output overlap: row_offsets_out overlaps positions_out.
    let overlapping_off = pos_sentinel.as_mut_ptr().cast::<usize>();
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            12,
            pos_sentinel.as_mut_ptr(),
            pos_sentinel.len(),
            overlapping_off,
            2,
            &mut err_meta,
        )
    };
    assert_eq!(rc, ERR_NULL);
    assert_eq!(err_meta, sentinel_meta);
    assert!(pos_sentinel.iter().all(|&v| v == -777.0));

    // 4) Successful ERR_OK write directly into uninitialized MaybeUninit storage.
    let mut uninit_pos = [MaybeUninit::<f64>::uninit(); 39];
    let mut uninit_off = [MaybeUninit::<usize>::uninit(); 2];
    let mut uninit_meta = MaybeUninit::<CurvePreviewMetadata>::uninit();
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            12,
            uninit_pos.as_mut_ptr().cast::<f64>(),
            uninit_pos.len(),
            uninit_off.as_mut_ptr().cast::<usize>(),
            uninit_off.len(),
            uninit_meta.as_mut_ptr(),
        )
    };
    assert_eq!(rc, ERR_OK);

    let meta = unsafe { uninit_meta.assume_init() };
    assert_eq!(meta, query_meta);
    let off: Vec<usize> = uninit_off
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_eq!(off, vec![0, 13]);

    let pos: Vec<f64> = uninit_pos
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    for (i, chunk) in pos.chunks_exact(3).enumerate() {
        let expected = cubic_bezier(controls, i as f64 / 12.0);
        for axis in 0..3 {
            assert!(
                (chunk[axis] - expected[axis]).abs() <= 1e-12,
                "MaybeUninit sample {i} axis {axis}: got {} expected {}",
                chunk[axis],
                expected[axis]
            );
        }
    }

    // 5) Empty picks (pick_count == 0) succeeds with MaybeUninit metadata and null buffers.
    let mut empty_meta = MaybeUninit::<CurvePreviewMetadata>::uninit();
    let rc = unsafe {
        narwhal_pure_core_preview_curve_packet_v1(
            ptr::null(),
            0,
            cursor.as_ptr(),
            3,
            12,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            empty_meta.as_mut_ptr(),
        )
    };
    assert_eq!(rc, ERR_OK);
    assert_eq!(
        unsafe { empty_meta.assume_init() },
        CurvePreviewMetadata {
            position_values: 0,
            row_count: 0,
            row_offsets_len: 0,
        }
    );
}
