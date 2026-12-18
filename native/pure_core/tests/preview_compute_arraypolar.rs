//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal-control, stage-admission, refusal, and C ABI transactional
//! tests for `preview_compute_arraypolar`.
use narwhal_pure_core::detmath::DetMath;

use std::mem::MaybeUninit;

use narwhal_pure_core::preview_compute_arraypolar::{
    compute_arraypolar_preview, narwhal_pure_core_preview_arraypolar_v1, PacketMetadata,
    ARG_KIND_OTHER, ARG_KIND_POINT, FRAME_DATA_LEN, MAX_ARGS, MAX_POSITIONS_CAPACITY,
    MAX_ROW_OFFSETS_CAPACITY, MAX_SEGMENTS, STATUS_ERR_CAPACITY, STATUS_ERR_INPUT,
    STATUS_ERR_POINTER, STATUS_OK,
};

fn assert_point_close(actual: [f64; 3], expected: [f64; 3], tol: f64, label: &str) {
    for i in 0..3 {
        let diff = (actual[i] - expected[i]).abs();
        assert!(
            diff <= tol,
            "{label}: coord {i} mismatch: actual={} expected={} diff={diff} tol={tol}",
            actual[i],
            expected[i]
        );
    }
}

#[test]
fn literal_control_off_plane_cursor_xy_yields_radius_5_circle_and_exact_guide() {
    // Independent literal control (#742):
    // args = [selection_names, (1, 2, 3), 6], cursor = (1, 5, 7), XY plane.
    // Off-plane delta = (0, 3, 4) -> 3D radius = 5 (NOT in-plane 3).
    // Circle first point = (6, 2, 3), guide = [(1, 2, 3), (1, 5, 7)], lengths = (65, 2).
    let arg_kinds = [ARG_KIND_OTHER, ARG_KIND_POINT, ARG_KIND_OTHER];
    let center = [1.0, 2.0, 3.0];
    let cursor = [1.0, 5.0, 7.0];
    let xaxis = [1.0, 0.0, 0.0];
    let yaxis = [0.0, 1.0, 0.0];

    let rows = compute_arraypolar_preview(&arg_kinds, center, cursor, xaxis, yaxis, 64).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].len(), 65);
    assert_eq!(rows[1].len(), 2);

    // Exact integer first point and exact guide endpoints.
    assert_eq!(rows[0][0], [6.0, 2.0, 3.0]);
    assert_eq!(rows[1], vec![[1.0, 2.0, 3.0], [1.0, 5.0, 7.0]]);

    // Trig cardinal points within <= 1e-12.
    assert_point_close(rows[0][16], [1.0, 7.0, 3.0], 1e-12, "90 deg");
    assert_point_close(rows[0][32], [-4.0, 2.0, 3.0], 1e-12, "180 deg");
    assert_point_close(rows[0][48], [1.0, -3.0, 3.0], 1e-12, "270 deg");
    assert_point_close(rows[0][64], [6.0, 2.0, 3.0], 1e-12, "360 deg");

    // Every circle sample lies on z = 3 at distance 5 from (1, 2, 3).
    for (idx, pt) in rows[0].iter().enumerate() {
        assert!((pt[2] - 3.0).abs() <= 1e-12, "sample {idx} z={}", pt[2]);
        let r = ((pt[0] - 1.0).dpowi(2) + (pt[1] - 2.0).dpowi(2) + (pt[2] - 3.0).dpowi(2)).sqrt();
        assert!((r - 5.0).abs() <= 1e-12, "sample {idx} radius={r}");
    }
}

#[test]
fn non_xy_cplane_respects_frame_axes_and_3d_radius() {
    // Front plane: xaxis = (1, 0, 0), yaxis = (0, 0, 1).
    // center = (0, 0, 0), cursor = (0, 4, 3) -> 3D radius = 5.
    let arg_kinds = [ARG_KIND_OTHER, ARG_KIND_POINT, ARG_KIND_OTHER];
    let rows = compute_arraypolar_preview(
        &arg_kinds,
        [0.0, 0.0, 0.0],
        [0.0, 4.0, 3.0],
        [1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        4,
    )
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].len(), 5);
    assert_eq!(rows[1], vec![[0.0, 0.0, 0.0], [0.0, 4.0, 3.0]]);
    assert_eq!(rows[0][0], [5.0, 0.0, 0.0]);
    assert_point_close(rows[0][1], [0.0, 0.0, 5.0], 1e-12, "front 90 deg");
    assert_point_close(rows[0][2], [-5.0, 0.0, 0.0], 1e-12, "front 180 deg");
    assert_point_close(rows[0][3], [0.0, 0.0, -5.0], 1e-12, "front 270 deg");
    assert_point_close(rows[0][4], [5.0, 0.0, 0.0], 1e-12, "front 360 deg");
}

#[test]
fn ordinary_no_preview_stages_return_empty_not_error() {
    let center = [1.0, 2.0, 3.0];
    let cursor = [1.0, 5.0, 7.0];
    let xaxis = [1.0, 0.0, 0.0];
    let yaxis = [0.0, 1.0, 0.0];

    // Wrong arg counts: 0, 1, 2, 4.
    for kinds in [
        &[][..],
        &[ARG_KIND_OTHER][..],
        &[ARG_KIND_OTHER, ARG_KIND_POINT][..],
        &[
            ARG_KIND_OTHER,
            ARG_KIND_POINT,
            ARG_KIND_OTHER,
            ARG_KIND_OTHER,
        ][..],
    ] {
        let rows = compute_arraypolar_preview(kinds, center, cursor, xaxis, yaxis, 64).unwrap();
        assert!(
            rows.is_empty(),
            "expected empty preview for kinds={kinds:?}"
        );
    }

    // 3 args, but args[1] is not a point.
    let non_point_center = [ARG_KIND_OTHER, ARG_KIND_OTHER, ARG_KIND_OTHER];
    let rows =
        compute_arraypolar_preview(&non_point_center, center, cursor, xaxis, yaxis, 64).unwrap();
    assert!(rows.is_empty());

    // 3 args with point center, but cursor == center (zero radius).
    let valid_kinds = [ARG_KIND_OTHER, ARG_KIND_POINT, ARG_KIND_OTHER];
    let rows = compute_arraypolar_preview(&valid_kinds, center, center, xaxis, yaxis, 64).unwrap();
    assert!(rows.is_empty());
}

#[test]
fn malformed_unknown_variant_nonfinite_and_excessive_inputs_are_refused() {
    let valid_kinds = [ARG_KIND_OTHER, ARG_KIND_POINT, ARG_KIND_OTHER];
    let center = [1.0, 2.0, 3.0];
    let cursor = [1.0, 5.0, 7.0];
    let xaxis = [1.0, 0.0, 0.0];
    let yaxis = [0.0, 1.0, 0.0];

    // Unknown argument kind tag.
    assert_eq!(
        compute_arraypolar_preview(
            &[ARG_KIND_OTHER, 2, ARG_KIND_OTHER],
            center,
            cursor,
            xaxis,
            yaxis,
            64
        ),
        Err(STATUS_ERR_INPUT)
    );
    assert_eq!(
        compute_arraypolar_preview(&[255], center, cursor, xaxis, yaxis, 64),
        Err(STATUS_ERR_INPUT)
    );

    // Excessive argument count.
    let too_many_args = vec![ARG_KIND_OTHER; MAX_ARGS + 1];
    assert_eq!(
        compute_arraypolar_preview(&too_many_args, center, cursor, xaxis, yaxis, 64),
        Err(STATUS_ERR_INPUT)
    );

    // Invalid segment counts.
    assert_eq!(
        compute_arraypolar_preview(&valid_kinds, center, cursor, xaxis, yaxis, 0),
        Err(STATUS_ERR_INPUT)
    );
    assert_eq!(
        compute_arraypolar_preview(&valid_kinds, center, cursor, xaxis, yaxis, MAX_SEGMENTS + 1),
        Err(STATUS_ERR_INPUT)
    );

    // Non-finite inputs.
    assert_eq!(
        compute_arraypolar_preview(&valid_kinds, [f64::NAN, 2.0, 3.0], cursor, xaxis, yaxis, 64),
        Err(STATUS_ERR_INPUT)
    );
    assert_eq!(
        compute_arraypolar_preview(
            &valid_kinds,
            center,
            [1.0, f64::INFINITY, 7.0],
            xaxis,
            yaxis,
            64
        ),
        Err(STATUS_ERR_INPUT)
    );
    assert_eq!(
        compute_arraypolar_preview(
            &valid_kinds,
            center,
            cursor,
            [f64::NEG_INFINITY, 0.0, 0.0],
            yaxis,
            64
        ),
        Err(STATUS_ERR_INPUT)
    );
    assert_eq!(
        compute_arraypolar_preview(
            &valid_kinds,
            center,
            cursor,
            xaxis,
            [0.0, f64::NAN, 0.0],
            64
        ),
        Err(STATUS_ERR_INPUT)
    );

    // Non-finite overflowed 3D radius.
    assert_eq!(
        compute_arraypolar_preview(
            &valid_kinds,
            [0.0, 0.0, 0.0],
            [1e200, 0.0, 0.0],
            xaxis,
            yaxis,
            64
        ),
        Err(STATUS_ERR_INPUT)
    );
}

#[test]
fn c_abi_two_pass_size_query_write_and_transactional_contract() {
    let kinds = [ARG_KIND_OTHER, ARG_KIND_POINT, ARG_KIND_OTHER];
    let frame = [
        1.0, 2.0, 3.0, // center
        1.0, 5.0, 7.0, // cursor
        1.0, 0.0, 0.0, // xaxis
        0.0, 1.0, 0.0, // yaxis
    ];
    let sentinel_meta = PacketMetadata {
        values: 999,
        rows: 77,
    };

    unsafe {
        // Pass 1: size query with null output pointers and 0 capacities.
        let mut meta = sentinel_meta;
        let status = narwhal_pure_core_preview_arraypolar_v1(
            kinds.as_ptr(),
            kinds.len(),
            frame.as_ptr(),
            frame.len(),
            64,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        );
        assert_eq!(status, STATUS_ERR_CAPACITY);
        assert_eq!(
            meta,
            PacketMetadata {
                values: 201,
                rows: 2
            }
        );

        // Undersized positions buffer (200 < 201): returns -3, updates meta, leaves buffers untouched.
        let mut pos_small = vec![42.0_f64; 200];
        let mut off_ok = [88usize; 3];
        meta = sentinel_meta;
        let status = narwhal_pure_core_preview_arraypolar_v1(
            kinds.as_ptr(),
            kinds.len(),
            frame.as_ptr(),
            frame.len(),
            64,
            pos_small.as_mut_ptr(),
            pos_small.len(),
            off_ok.as_mut_ptr(),
            off_ok.len(),
            &mut meta,
        );
        assert_eq!(status, STATUS_ERR_CAPACITY);
        assert_eq!(
            meta,
            PacketMetadata {
                values: 201,
                rows: 2
            }
        );
        assert!(pos_small.iter().all(|&v| v == 42.0));
        assert_eq!(off_ok, [88, 88, 88]);

        // Undersized row_offsets buffer (2 < 3): returns -3, updates meta, leaves buffers untouched.
        let mut pos_ok = vec![42.0_f64; 201];
        let mut off_small = [88usize; 2];
        meta = sentinel_meta;
        let status = narwhal_pure_core_preview_arraypolar_v1(
            kinds.as_ptr(),
            kinds.len(),
            frame.as_ptr(),
            frame.len(),
            64,
            pos_ok.as_mut_ptr(),
            pos_ok.len(),
            off_small.as_mut_ptr(),
            off_small.len(),
            &mut meta,
        );
        assert_eq!(status, STATUS_ERR_CAPACITY);
        assert_eq!(
            meta,
            PacketMetadata {
                values: 201,
                rows: 2
            }
        );
        assert!(pos_ok.iter().all(|&v| v == 42.0));
        assert_eq!(off_small, [88, 88]);

        // Pass 2: exact capacity write succeeds.
        meta = sentinel_meta;
        let status = narwhal_pure_core_preview_arraypolar_v1(
            kinds.as_ptr(),
            kinds.len(),
            frame.as_ptr(),
            frame.len(),
            64,
            pos_ok.as_mut_ptr(),
            pos_ok.len(),
            off_ok.as_mut_ptr(),
            off_ok.len(),
            &mut meta,
        );
        assert_eq!(status, STATUS_OK);
        assert_eq!(
            meta,
            PacketMetadata {
                values: 201,
                rows: 2
            }
        );
        assert_eq!(off_ok, [0, 65, 67]);
        // Circle first point: (6, 2, 3)
        assert_eq!(&pos_ok[0..3], &[6.0, 2.0, 3.0]);
        // Guide row: [(1, 2, 3), (1, 5, 7)]
        assert_eq!(&pos_ok[195..201], &[1.0, 2.0, 3.0, 1.0, 5.0, 7.0]);

        // Ordinary no-preview stage via C ABI pass 1 returns STATUS_OK with (0, 0).
        let wrong_count = [ARG_KIND_OTHER, ARG_KIND_POINT];
        meta = sentinel_meta;
        let status = narwhal_pure_core_preview_arraypolar_v1(
            wrong_count.as_ptr(),
            wrong_count.len(),
            frame.as_ptr(),
            frame.len(),
            64,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        );
        assert_eq!(status, STATUS_OK);
        assert_eq!(meta, PacketMetadata { values: 0, rows: 0 });
    }
}

#[test]
fn c_abi_rejects_null_misaligned_overflow_aliasing_and_bad_len_transactionally() {
    let kinds = [ARG_KIND_OTHER, ARG_KIND_POINT, ARG_KIND_OTHER];
    let frame = [1.0, 2.0, 3.0, 1.0, 5.0, 7.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let sentinel_meta = PacketMetadata {
        values: 17,
        rows: 19,
    };

    unsafe {
        let mut pos = vec![99.0_f64; 201];
        let mut off = [55usize; 3];
        let mut meta = sentinel_meta;

        // Null metadata pointer.
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                frame.as_ptr(),
                frame.len(),
                64,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                std::ptr::null_mut(),
            ),
            STATUS_ERR_POINTER
        );

        // Null arg_kinds with non-zero arg_count.
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                std::ptr::null(),
                3,
                frame.as_ptr(),
                frame.len(),
                64,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            STATUS_ERR_POINTER
        );
        assert_eq!(meta, sentinel_meta);

        // Null frame_data with non-zero frame_len.
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                std::ptr::null(),
                FRAME_DATA_LEN,
                64,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            STATUS_ERR_POINTER
        );
        assert_eq!(meta, sentinel_meta);

        // Null positions with non-zero capacity.
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                frame.as_ptr(),
                frame.len(),
                64,
                std::ptr::null_mut(),
                201,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            STATUS_ERR_POINTER
        );
        assert_eq!(meta, sentinel_meta);

        // Null row_offsets with non-zero capacity.
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                frame.as_ptr(),
                frame.len(),
                64,
                pos.as_mut_ptr(),
                pos.len(),
                std::ptr::null_mut(),
                3,
                &mut meta,
            ),
            STATUS_ERR_POINTER
        );
        assert_eq!(meta, sentinel_meta);

        // Misaligned positions pointer.
        let unaligned_pos = (pos.as_mut_ptr() as usize + 1) as *mut f64;
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                frame.as_ptr(),
                frame.len(),
                64,
                unaligned_pos,
                1,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            STATUS_ERR_POINTER
        );
        assert_eq!(meta, sentinel_meta);

        // Aliasing: positions overlaps frame_data.
        let mut shared = frame;
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                shared.as_ptr(),
                shared.len(),
                64,
                shared.as_mut_ptr(),
                shared.len(),
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            STATUS_ERR_POINTER
        );
        assert_eq!(meta, sentinel_meta);

        // Aliasing: row_offsets overlaps metadata.
        let meta_as_off = (&mut meta as *mut PacketMetadata).cast::<usize>();
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                frame.as_ptr(),
                frame.len(),
                64,
                pos.as_mut_ptr(),
                pos.len(),
                meta_as_off,
                1,
                &mut meta,
            ),
            STATUS_ERR_POINTER
        );
        assert_eq!(meta, sentinel_meta);

        // Wrong frame_len.
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                frame.as_ptr(),
                FRAME_DATA_LEN - 1,
                64,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            STATUS_ERR_INPUT
        );
        assert_eq!(meta, sentinel_meta);

        // Excessive capacities.
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                frame.as_ptr(),
                frame.len(),
                64,
                pos.as_mut_ptr(),
                MAX_POSITIONS_CAPACITY + 1,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            STATUS_ERR_INPUT
        );
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                frame.as_ptr(),
                frame.len(),
                64,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                MAX_ROW_OFFSETS_CAPACITY + 1,
                &mut meta,
            ),
            STATUS_ERR_INPUT
        );

        // Non-finite input leaves outputs and metadata untouched.
        let mut bad_frame = frame;
        bad_frame[4] = f64::NAN;
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                bad_frame.as_ptr(),
                bad_frame.len(),
                64,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            STATUS_ERR_INPUT
        );
        assert_eq!(meta, sentinel_meta);
        assert!(pos.iter().all(|&v| v == 99.0));
        assert_eq!(off, [55, 55, 55]);
    }
}

#[test]
fn c_abi_writes_uninitialized_maybeuninit_outputs_and_preserves_short_error_sentinels() {
    let kinds = [ARG_KIND_OTHER, ARG_KIND_POINT, ARG_KIND_OTHER];
    let frame = [
        1.0, 2.0, 3.0, // center
        1.0, 5.0, 7.0, // cursor
        1.0, 0.0, 0.0, // xaxis
        0.0, 1.0, 0.0, // yaxis
    ];

    unsafe {
        // 1. Pass 1 size query into uninitialized MaybeUninit<PacketMetadata>.
        let mut uninit_meta = MaybeUninit::<PacketMetadata>::uninit();
        let status = narwhal_pure_core_preview_arraypolar_v1(
            kinds.as_ptr(),
            kinds.len(),
            frame.as_ptr(),
            frame.len(),
            64,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            uninit_meta.as_mut_ptr(),
        );
        assert_eq!(status, STATUS_ERR_CAPACITY);
        let meta1 = uninit_meta.assume_init();
        assert_eq!(
            meta1,
            PacketMetadata {
                values: 201,
                rows: 2
            }
        );

        // 2. Pass 2 write into uninitialized MaybeUninit storage for positions, row_offsets, and metadata.
        let mut uninit_pos: Vec<MaybeUninit<f64>> = vec![MaybeUninit::uninit(); meta1.values];
        let mut uninit_off = [MaybeUninit::<usize>::uninit(); 3];
        let mut uninit_meta2 = MaybeUninit::<PacketMetadata>::uninit();
        let status = narwhal_pure_core_preview_arraypolar_v1(
            kinds.as_ptr(),
            kinds.len(),
            frame.as_ptr(),
            frame.len(),
            64,
            uninit_pos.as_mut_ptr().cast::<f64>(),
            uninit_pos.len(),
            uninit_off.as_mut_ptr().cast::<usize>(),
            uninit_off.len(),
            uninit_meta2.as_mut_ptr(),
        );
        assert_eq!(status, STATUS_OK);
        let meta2 = uninit_meta2.assume_init();
        assert_eq!(meta2, meta1);
        let init_off = [
            uninit_off[0].assume_init(),
            uninit_off[1].assume_init(),
            uninit_off[2].assume_init(),
        ];
        assert_eq!(init_off, [0, 65, 67]);
        let init_pos: Vec<f64> = uninit_pos
            .into_iter()
            .map(|slot| slot.assume_init())
            .collect();
        assert!(init_pos.iter().all(|v| v.is_finite()));
        assert_eq!(&init_pos[0..3], &[6.0, 2.0, 3.0]);
        assert_eq!(&init_pos[195..201], &[1.0, 2.0, 3.0, 1.0, 5.0, 7.0]);

        // 3. Ordinary no-preview stage writes {0, 0} into uninitialized PacketMetadata.
        let wrong_count = [ARG_KIND_OTHER, ARG_KIND_POINT];
        let mut uninit_empty_meta = MaybeUninit::<PacketMetadata>::uninit();
        let status = narwhal_pure_core_preview_arraypolar_v1(
            wrong_count.as_ptr(),
            wrong_count.len(),
            frame.as_ptr(),
            frame.len(),
            64,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            uninit_empty_meta.as_mut_ptr(),
        );
        assert_eq!(status, STATUS_OK);
        assert_eq!(
            uninit_empty_meta.assume_init(),
            PacketMetadata { values: 0, rows: 0 }
        );

        // 4. Short-buffer and error sentinel controls: no writes to pos/off on -3, no writes at all on -2/-1.
        let mut sentinel_pos = vec![42.0_f64; 201];
        let mut sentinel_off = [88usize; 3];
        let sentinel_meta = PacketMetadata {
            values: 17,
            rows: 19,
        };

        let mut meta_short = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                frame.as_ptr(),
                frame.len(),
                64,
                sentinel_pos.as_mut_ptr(),
                200,
                sentinel_off.as_mut_ptr(),
                sentinel_off.len(),
                &mut meta_short,
            ),
            STATUS_ERR_CAPACITY
        );
        assert_eq!(meta_short, meta1);
        assert!(sentinel_pos.iter().all(|&v| v == 42.0));
        assert_eq!(sentinel_off, [88, 88, 88]);

        let mut meta_err_input = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                frame.as_ptr(),
                frame.len(),
                0,
                sentinel_pos.as_mut_ptr(),
                sentinel_pos.len(),
                sentinel_off.as_mut_ptr(),
                sentinel_off.len(),
                &mut meta_err_input,
            ),
            STATUS_ERR_INPUT
        );
        assert_eq!(meta_err_input, sentinel_meta);
        assert!(sentinel_pos.iter().all(|&v| v == 42.0));
        assert_eq!(sentinel_off, [88, 88, 88]);

        let mut meta_err_ptr = sentinel_meta;
        let mut overlap_frame = frame;
        assert_eq!(
            narwhal_pure_core_preview_arraypolar_v1(
                kinds.as_ptr(),
                kinds.len(),
                overlap_frame.as_ptr(),
                overlap_frame.len(),
                64,
                overlap_frame.as_mut_ptr(),
                overlap_frame.len(),
                sentinel_off.as_mut_ptr(),
                sentinel_off.len(),
                &mut meta_err_ptr,
            ),
            STATUS_ERR_POINTER
        );
        assert_eq!(meta_err_ptr, sentinel_meta);
        assert_eq!(sentinel_off, [88, 88, 88]);
    }
}
