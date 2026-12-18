//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, duplicate-cursor handling, refusal, aliasing,
//! and transactional C ABI tests for `preview_compute_interpcrv` (`InterpCrv`
//! command-shape preview packet).

use std::mem::MaybeUninit;
use std::ptr;

use narwhal_pure_core::preview_compute_interpcrv::{
    interpcrv_preview_packet, narwhal_pure_core_preview_interpcrv_v1, InterpCrvPreviewMetadata,
    InterpCrvPreviewPacket, DEFAULT_INTERPCRV_DEGREE, DEFAULT_INTERPCRV_STYLE, ERR_INPUT, ERR_NULL,
    ERR_OK, ERR_SIZE, INTERPCRV_SAMPLES_PER_SPAN, MAX_OUTPUT_OFFSETS, MAX_OUTPUT_VALUES, MAX_PICKS,
};

fn cubic_bezier(c: [[f64; 3]; 4], t: f64) -> [f64; 3] {
    let u = 1.0 - t;
    let b0 = u * u * u;
    let b1 = 3.0 * u * u * t;
    let b2 = 3.0 * u * t * t;
    let b3 = t * t * t;
    [
        b0 * c[0][0] + b1 * c[1][0] + b2 * c[2][0] + b3 * c[3][0],
        b0 * c[0][1] + b1 * c[1][1] + b2 * c[2][1] + b3 * c[3][1],
        b0 * c[0][2] + b1 * c[1][2] + b2 * c[2][2] + b3 * c[3][2],
    ]
}

fn quadratic_bezier(c: [[f64; 3]; 3], t: f64) -> [f64; 3] {
    let u = 1.0 - t;
    let b0 = u * u;
    let b1 = 2.0 * u * t;
    let b2 = t * t;
    [
        b0 * c[0][0] + b1 * c[1][0] + b2 * c[2][0],
        b0 * c[0][1] + b1 * c[1][1] + b2 * c[2][1],
        b0 * c[0][2] + b1 * c[1][2] + b2 * c[2][2],
    ]
}

#[test]
fn four_point_equal_chord_derived_literal_control() {
    // Independent derived literal control:
    // Through points [(0,0,0), (1,1,0), (2,0,0), (3,1,0)] all have equal chord length sqrt(2),
    // so chord parameters are [0, 1/3, 2/3, 1] and the degree-3 clamped knot vector is
    // [0, 0, 0, 0, 1, 1, 1, 1] (a single cubic Bezier span).
    // Solving the Bernstein interpolation conditions at t = 0, 1/3, 2/3, 1 by hand gives:
    //   C0 = (0, 0, 0), C1 = (1, 10/3, 0), C2 = (2, -7/3, 0), C3 = (3, 1, 0).
    let picks = [[0.0, 0.0, 0.0], [1.0, 1.0, 0.0], [2.0, 0.0, 0.0]];
    let cursor = [3.0, 1.0, 0.0];

    let packet: InterpCrvPreviewPacket = interpcrv_preview_packet(
        &picks,
        cursor,
        DEFAULT_INTERPCRV_DEGREE,
        DEFAULT_INTERPCRV_STYLE,
        INTERPCRV_SAMPLES_PER_SPAN,
    )
    .expect("valid four-point equal-chord InterpCrv preview");

    assert!(!packet.is_empty());
    assert_eq!(packet.row_count(), 1);
    assert_eq!(packet.row_offsets, vec![0, 73]);
    assert_eq!(packet.positions.len(), 73 * 3);

    let rows = packet.rows();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.len(), 73);

    // Exact through-point assertions at start (0), index 24 (t=1/3), index 48 (t=2/3), and end (72).
    let expected_through = [
        (0, [0.0, 0.0, 0.0]),
        (24, [1.0, 1.0, 0.0]),
        (48, [2.0, 0.0, 0.0]),
        (72, [3.0, 1.0, 0.0]),
    ];
    for (idx, target) in expected_through {
        for axis in 0..3 {
            assert!(
                (row[idx][axis] - target[axis]).abs() <= 1e-12,
                "through-point index {idx} axis {axis}: got {} expected {}",
                row[idx][axis],
                target[axis]
            );
        }
    }

    // Closed-form cubic Bezier check across all 73 samples within 1e-12.
    let closed_form_cvs = [
        [0.0, 0.0, 0.0],
        [1.0, 10.0 / 3.0, 0.0],
        [2.0, -7.0 / 3.0, 0.0],
        [3.0, 1.0, 0.0],
    ];
    for (i, sample) in row.iter().enumerate() {
        let expected = cubic_bezier(closed_form_cvs, i as f64 / 72.0);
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
fn one_pick_guide_and_empty_stage() {
    // 0 picks: ordinary no-preview stage.
    let empty = interpcrv_preview_packet(
        &[],
        [3.0, 1.0, 0.0],
        DEFAULT_INTERPCRV_DEGREE,
        DEFAULT_INTERPCRV_STYLE,
        INTERPCRV_SAMPLES_PER_SPAN,
    )
    .expect("zero picks is an ordinary no-preview stage");
    assert!(empty.is_empty());
    assert_eq!(empty.row_count(), 0);
    assert!(empty.positions.is_empty());
    assert!(empty.row_offsets.is_empty());
    assert!(empty.rows().is_empty());

    // 1 pick: straight rubber-band guide [P0, cursor].
    let guide = interpcrv_preview_packet(
        &[[1.5, -2.0, 0.5]],
        [4.5, 3.0, -1.0],
        DEFAULT_INTERPCRV_DEGREE,
        DEFAULT_INTERPCRV_STYLE,
        INTERPCRV_SAMPLES_PER_SPAN,
    )
    .expect("one-pick guide");
    assert_eq!(guide.row_count(), 1);
    assert_eq!(guide.row_offsets, vec![0, 2]);
    assert_eq!(guide.rows(), vec![vec![[1.5, -2.0, 0.5], [4.5, 3.0, -1.0]]]);

    // 1 pick with coincident cursor still emits the 2-point guide [P0, cursor].
    let same = interpcrv_preview_packet(
        &[[1.5, -2.0, 0.5]],
        [1.5, -2.0, 0.5],
        DEFAULT_INTERPCRV_DEGREE,
        DEFAULT_INTERPCRV_STYLE,
        INTERPCRV_SAMPLES_PER_SPAN,
    )
    .expect("one-pick coincident cursor guide");
    assert_eq!(same.rows(), vec![vec![[1.5, -2.0, 0.5], [1.5, -2.0, 0.5]]]);
}

#[test]
fn duplicate_final_cursor_drops_cursor_and_interpolates_placed_picks() {
    // Three distinct picks + cursor within 1e-9 of the last pick:
    // drops duplicate cursor -> interpolates 3 points [(0,0,0), (1,1,0), (2,0,0)]
    // at clamped degree 2 with 24 * (3 - 1) = 48 intervals (49 points).
    // Hand-derived quadratic Bezier CVs: [(0,0,0), (1,2,0), (2,0,0)].
    let picks = [[0.0, 0.0, 0.0], [1.0, 1.0, 0.0], [2.0, 0.0, 0.0]];
    let duplicate_cursor = [2.0 + 1e-10, 0.0, 0.0];

    let packet = interpcrv_preview_packet(
        &picks,
        duplicate_cursor,
        DEFAULT_INTERPCRV_DEGREE,
        DEFAULT_INTERPCRV_STYLE,
        INTERPCRV_SAMPLES_PER_SPAN,
    )
    .expect("duplicate final cursor drops cursor and interpolates placed picks");

    assert_eq!(packet.row_count(), 1);
    assert_eq!(packet.row_offsets, vec![0, 49]);
    let rows = packet.rows();
    let row = &rows[0];
    assert_eq!(row.len(), 49);

    let quad_cvs = [[0.0, 0.0, 0.0], [1.0, 2.0, 0.0], [2.0, 0.0, 0.0]];
    for (i, sample) in row.iter().enumerate() {
        let expected = quadratic_bezier(quad_cvs, i as f64 / 48.0);
        for axis in 0..3 {
            assert!(
                (sample[axis] - expected[axis]).abs() <= 1e-12,
                "quad sample {i} axis {axis}: got {} expected {}",
                sample[axis],
                expected[axis]
            );
        }
    }

    // Two distinct picks + duplicate final cursor -> degree 1 line sampled over 24 intervals.
    let two_picks = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
    let line_packet = interpcrv_preview_packet(
        &two_picks,
        [2.0, 0.0, 0.0],
        DEFAULT_INTERPCRV_DEGREE,
        DEFAULT_INTERPCRV_STYLE,
        INTERPCRV_SAMPLES_PER_SPAN,
    )
    .expect("two picks + duplicate final cursor");
    assert_eq!(line_packet.row_offsets, vec![0, 25]);
    let lrow = &line_packet.rows()[0];
    assert_eq!(lrow[0], [0.0, 0.0, 0.0]);
    assert_eq!(lrow[12], [1.0, 0.0, 0.0]);
    assert_eq!(lrow[24], [2.0, 0.0, 0.0]);
}

#[test]
fn front_plane_world_coordinates_are_preserved_without_flattening() {
    // Picks lying in an XZ plane at y = 5.0 must stay at y = 5.0.
    let picks = [[0.0, 5.0, 0.0], [1.0, 5.0, 1.0], [2.0, 5.0, 0.0]];
    let cursor = [3.0, 5.0, 1.0];
    let packet =
        interpcrv_preview_packet(&picks, cursor, 3, 1, 24).expect("front-plane world picks");
    let row = &packet.rows()[0];
    assert_eq!(row.len(), 73);
    for pt in row {
        assert!((pt[1] - 5.0).abs() <= 1e-12);
    }
    assert!((row[24][2] - 1.0).abs() <= 1e-12);
    assert!((row[48][2] - 0.0).abs() <= 1e-12);
    assert!((row[72][2] - 1.0).abs() <= 1e-12);
}

#[test]
fn knot_styles_and_degree_one_preserve_exact_parameters() {
    // Unequal chord lengths [1, 4, 1] => total 6:
    // - Uniform (style=0): params [0, 1/3, 2/3, 1] => indices 24 and 48 out of 72
    // - Chord   (style=1): params [0, 1/6, 5/6, 1] => indices 12 and 60 out of 72
    // - SqrtChrd(style=2): sqrt lengths [1, 2, 1], total 4 => params [0, 1/4, 3/4, 1] => indices 18 and 54
    let picks = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [5.0, 0.0, 0.0]];
    let cursor = [6.0, 0.0, 0.0];

    for (style, idx1, idx2) in [(0_u8, 24_usize, 48_usize), (1, 12, 60), (2, 18, 54)] {
        let packet =
            interpcrv_preview_packet(&picks, cursor, 3, style, 24).expect("valid knot style");
        let row = &packet.rows()[0];
        assert_eq!(row.len(), 73);
        assert!((row[idx1][0] - 1.0).abs() <= 1e-12);
        assert!((row[idx2][0] - 5.0).abs() <= 1e-12);
    }

    // Degree 1 interpolates as piecewise linear segments along chord parameters.
    let deg1 = interpcrv_preview_packet(&picks, cursor, 1, 1, 24).expect("degree 1");
    let drow = &deg1.rows()[0];
    assert_eq!(drow.len(), 73);
    assert!((drow[12][0] - 1.0).abs() <= 1e-12);
    assert!((drow[60][0] - 5.0).abs() <= 1e-12);
}

#[test]
fn malformed_adjacent_duplicates_and_excessive_inputs_are_refused() {
    // Nonfinite cursor refused even when picks are empty.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            interpcrv_preview_packet(&[], [bad, 0.0, 0.0], 3, 1, 24),
            Err(ERR_INPUT)
        );
        assert_eq!(
            interpcrv_preview_packet(&[[bad, 0.0, 0.0]], [1.0, 0.0, 0.0], 3, 1, 24),
            Err(ERR_INPUT)
        );
    }

    // Adjacent duplicates inside `picks` are explicitly refused (never substituted with straight lines).
    assert_eq!(
        interpcrv_preview_packet(
            &[[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
            [3.0, 1.0, 0.0],
            3,
            1,
            24,
        ),
        Err(ERR_INPUT)
    );
    assert_eq!(
        interpcrv_preview_packet(
            &[[0.0, 0.0, 0.0], [0.0, 5e-10, 0.0]],
            [3.0, 1.0, 0.0],
            3,
            1,
            24,
        ),
        Err(ERR_INPUT)
    );

    // Even or non-positive degree refused.
    for bad_degree in [0, -1, -3, 2, 4] {
        assert_eq!(
            interpcrv_preview_packet(
                &[[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
                [2.0, 0.0, 0.0],
                bad_degree,
                1,
                24
            ),
            Err(ERR_INPUT)
        );
    }

    // Unknown knot style refused.
    assert_eq!(
        interpcrv_preview_packet(&[], [1.0, 0.0, 0.0], 3, 3, 24),
        Err(ERR_INPUT)
    );

    // samples_per_span out of 1..=1024 refused.
    assert_eq!(
        interpcrv_preview_packet(&[], [1.0, 0.0, 0.0], 3, 1, 0),
        Err(ERR_INPUT)
    );
    assert_eq!(
        interpcrv_preview_packet(&[], [1.0, 0.0, 0.0], 3, 1, 1025),
        Err(ERR_INPUT)
    );

    // Excessive picks (> MAX_PICKS) refused.
    let too_many = vec![[0.0, 0.0, 0.0]; MAX_PICKS + 1];
    assert_eq!(
        interpcrv_preview_packet(&too_many, [1.0, 0.0, 0.0], 3, 1, 24),
        Err(ERR_INPUT)
    );

    // Excessive sample count (> MAX_SAMPLES = 1_000_000) refused: 1000 picks + cursor = 1001 points,
    // 1000 * 1024 + 1 = 1_024_001 > 1_000_000.
    let many_distinct: Vec<[f64; 3]> = (0..1000).map(|i| [i as f64, 0.0, 0.0]).collect();
    assert_eq!(
        interpcrv_preview_packet(&many_distinct, [1000.0, 0.0, 0.0], 3, 1, 1024),
        Err(ERR_INPUT)
    );
}

#[test]
fn c_abi_rejects_null_misaligned_aliasing_and_excessive_capacities() {
    let mut picks = [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 2.0, 0.0, 0.0];
    let cursor = [3.0, 1.0, 0.0];
    let mut pos = [-999.0_f64; 219];
    let mut off = [0xDEAD_usize; 2];
    let sentinel_meta = InterpCrvPreviewMetadata {
        position_values: 888,
        row_count: 777,
        row_offsets_len: 666,
    };
    let mut meta = sentinel_meta;

    // Null metadata.
    let rc = unsafe {
        narwhal_pure_core_preview_interpcrv_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            1,
            24,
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
        narwhal_pure_core_preview_interpcrv_v1(
            picks.as_ptr(),
            3,
            ptr::null(),
            3,
            1,
            24,
            pos.as_mut_ptr(),
            pos.len(),
            off.as_mut_ptr(),
            off.len(),
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_NULL);
    assert_eq!(meta, sentinel_meta);

    // Null picks when pick_count > 0.
    let rc = unsafe {
        narwhal_pure_core_preview_interpcrv_v1(
            ptr::null(),
            3,
            cursor.as_ptr(),
            3,
            1,
            24,
            pos.as_mut_ptr(),
            pos.len(),
            off.as_mut_ptr(),
            off.len(),
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_NULL);
    assert_eq!(meta, sentinel_meta);

    // Misaligned cursor pointer.
    let bytes = [0u8; 64];
    let unaligned_cursor = unsafe { bytes.as_ptr().add(1).cast::<f64>() };
    let rc = unsafe {
        narwhal_pure_core_preview_interpcrv_v1(
            picks.as_ptr(),
            3,
            unaligned_cursor,
            3,
            1,
            24,
            pos.as_mut_ptr(),
            pos.len(),
            off.as_mut_ptr(),
            off.len(),
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_NULL);
    assert_eq!(meta, sentinel_meta);

    // Input-output aliasing: positions_out overlaps picks.
    let rc = unsafe {
        narwhal_pure_core_preview_interpcrv_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            1,
            24,
            picks.as_mut_ptr(),
            picks.len(),
            off.as_mut_ptr(),
            off.len(),
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_NULL);
    assert_eq!(meta, sentinel_meta);
    assert!(off.iter().all(|&v| v == 0xDEAD));

    // Output-output aliasing: row_offsets_out overlaps positions_out.
    let overlapping_off = pos.as_mut_ptr().cast::<usize>();
    let rc = unsafe {
        narwhal_pure_core_preview_interpcrv_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            1,
            24,
            pos.as_mut_ptr(),
            pos.len(),
            overlapping_off,
            2,
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_NULL);
    assert_eq!(meta, sentinel_meta);
    assert!(pos.iter().all(|&v| v == -999.0));

    // Excessive capacities refused cleanly without writes.
    let rc = unsafe {
        narwhal_pure_core_preview_interpcrv_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            1,
            24,
            pos.as_mut_ptr(),
            MAX_OUTPUT_VALUES + 1,
            off.as_mut_ptr(),
            off.len(),
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_INPUT);
    assert_eq!(meta, sentinel_meta);

    let rc = unsafe {
        narwhal_pure_core_preview_interpcrv_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            1,
            24,
            pos.as_mut_ptr(),
            pos.len(),
            off.as_mut_ptr(),
            MAX_OUTPUT_OFFSETS + 1,
            &mut meta,
        )
    };
    assert_eq!(rc, ERR_INPUT);
    assert_eq!(meta, sentinel_meta);
}

#[test]
fn c_abi_two_pass_size_query_maybeuninit_and_transactional_guarantees() {
    let picks = [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 2.0, 0.0, 0.0];
    let cursor = [3.0, 1.0, 0.0];

    // 1) Size query into uninitialized MaybeUninit metadata with null outputs (cap=0).
    let mut query_meta = MaybeUninit::<InterpCrvPreviewMetadata>::uninit();
    let rc = unsafe {
        narwhal_pure_core_preview_interpcrv_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            1,
            24,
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
        InterpCrvPreviewMetadata {
            position_values: 219,
            row_count: 1,
            row_offsets_len: 2,
        }
    );

    // 2) Short-buffer sentinel controls: undersized positions (cap=218) and undersized
    //    row_offsets (cap=1) must return ERR_SIZE, populate MaybeUninit metadata, and
    //    leave sentinel output buffers untouched.
    let mut pos_sentinel = [-777.0_f64; 219];
    let mut off_sentinel = [0xBEEF_usize; 2];
    let mut short_meta = MaybeUninit::<InterpCrvPreviewMetadata>::uninit();
    let rc = unsafe {
        narwhal_pure_core_preview_interpcrv_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            1,
            24,
            pos_sentinel.as_mut_ptr(),
            218,
            off_sentinel.as_mut_ptr(),
            off_sentinel.len(),
            short_meta.as_mut_ptr(),
        )
    };
    assert_eq!(rc, ERR_SIZE);
    assert_eq!(unsafe { short_meta.assume_init() }, query_meta);
    assert!(pos_sentinel.iter().all(|&v| v == -777.0));
    assert!(off_sentinel.iter().all(|&v| v == 0xBEEF));

    let mut short_meta_off = MaybeUninit::<InterpCrvPreviewMetadata>::uninit();
    let rc = unsafe {
        narwhal_pure_core_preview_interpcrv_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            1,
            24,
            pos_sentinel.as_mut_ptr(),
            pos_sentinel.len(),
            off_sentinel.as_mut_ptr(),
            1,
            short_meta_off.as_mut_ptr(),
        )
    };
    assert_eq!(rc, ERR_SIZE);
    assert_eq!(unsafe { short_meta_off.assume_init() }, query_meta);
    assert!(pos_sentinel.iter().all(|&v| v == -777.0));
    assert!(off_sentinel.iter().all(|&v| v == 0xBEEF));

    // 3) Error sentinel control: ERR_INPUT must not touch sentinel metadata or sentinel buffers.
    let sentinel_meta = InterpCrvPreviewMetadata {
        position_values: 555,
        row_count: 444,
        row_offsets_len: 333,
    };
    let mut err_meta = sentinel_meta;
    let bad_cursor = [f64::NAN, 0.0, 0.0];
    let rc = unsafe {
        narwhal_pure_core_preview_interpcrv_v1(
            picks.as_ptr(),
            3,
            bad_cursor.as_ptr(),
            3,
            1,
            24,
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

    // 4) Successful ERR_OK write directly into uninitialized MaybeUninit storage.
    let mut uninit_pos = [MaybeUninit::<f64>::uninit(); 219];
    let mut uninit_off = [MaybeUninit::<usize>::uninit(); 2];
    let mut uninit_meta = MaybeUninit::<InterpCrvPreviewMetadata>::uninit();
    let rc = unsafe {
        narwhal_pure_core_preview_interpcrv_v1(
            picks.as_ptr(),
            3,
            cursor.as_ptr(),
            3,
            1,
            24,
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
    assert_eq!(off, vec![0, 73]);

    let pos: Vec<f64> = uninit_pos
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    let closed_form_cvs = [
        [0.0, 0.0, 0.0],
        [1.0, 10.0 / 3.0, 0.0],
        [2.0, -7.0 / 3.0, 0.0],
        [3.0, 1.0, 0.0],
    ];
    for (i, chunk) in pos.chunks_exact(3).enumerate() {
        let expected = cubic_bezier(closed_form_cvs, i as f64 / 72.0);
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
    let mut empty_meta = MaybeUninit::<InterpCrvPreviewMetadata>::uninit();
    let rc = unsafe {
        narwhal_pure_core_preview_interpcrv_v1(
            ptr::null(),
            0,
            cursor.as_ptr(),
            3,
            1,
            24,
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
        InterpCrvPreviewMetadata {
            position_values: 0,
            row_count: 0,
            row_offsets_len: 0,
        }
    );
}
