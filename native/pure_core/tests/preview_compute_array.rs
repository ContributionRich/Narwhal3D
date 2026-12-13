//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, ceiling, refusal, and C ABI transactionality tests
//! for `preview_compute_array`.

use std::mem::MaybeUninit;

use narwhal_pure_core::preview_compute_array::{
    build_array_preview_packet, narwhal_pure_core_preview_array_v1, ArrayPreviewMetadata,
    ARRAY_PREVIEW_COPIES, STAGE_ACCEPT, STAGE_NONE, STATUS_CAPACITY, STATUS_INVALID_INPUT,
    STATUS_OK, STATUS_PTR_LAYOUT,
};

#[test]
fn literal_single_wire_two_offsets_exact() {
    // DERIVED: source wire [(1,2,3),(4,5,6)], offsets [(0,0,0),(10,-2,1)]
    // produce two rows [(1,2,3),(4,5,6)] and [(11,0,4),(14,3,7)].
    let wire_values = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
    let wire_offsets = [0usize, 2];
    let offsets = [0.0, 0.0, 0.0, 10.0, -2.0, 1.0];

    let pkt = build_array_preview_packet(STAGE_ACCEPT, &wire_values, &wire_offsets, &offsets)
        .expect("valid literal control");
    assert_eq!(pkt.row_count(), 2);
    assert_eq!(pkt.row_offsets, vec![0, 2, 4]);
    let rows = pkt.to_rows().expect("valid packet decode");
    assert_eq!(
        rows,
        vec![
            vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]],
            vec![[11.0, 0.0, 4.0], [14.0, 3.0, 7.0]],
        ]
    );
}

#[test]
fn two_wires_offset_major_wire_minor_ordering() {
    let wire_values = [
        // Wire 0 (2 pts)
        1.0, 2.0, 3.0, 4.0, 5.0, 6.0, // Wire 1 (3 pts)
        100.0, 200.0, 300.0, 101.0, 202.0, 303.0, 102.0, 204.0, 306.0,
    ];
    let wire_offsets = [0usize, 2, 5];
    let offsets = [0.0, 0.0, 0.0, 10.0, -2.0, 1.0, -5.0, 4.0, 2.0];

    let pkt = build_array_preview_packet(STAGE_ACCEPT, &wire_values, &wire_offsets, &offsets)
        .expect("two wires three offsets");
    assert_eq!(pkt.row_count(), 6);
    assert_eq!(pkt.row_offsets, vec![0, 2, 5, 7, 10, 12, 15]);

    let rows = pkt.to_rows().expect("decode");
    assert_eq!(
        rows,
        vec![
            // offset 0: wire 0, wire 1
            vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]],
            vec![
                [100.0, 200.0, 300.0],
                [101.0, 202.0, 303.0],
                [102.0, 204.0, 306.0]
            ],
            // offset 1: wire 0, wire 1
            vec![[11.0, 0.0, 4.0], [14.0, 3.0, 7.0]],
            vec![
                [110.0, 198.0, 301.0],
                [111.0, 200.0, 304.0],
                [112.0, 202.0, 307.0]
            ],
            // offset 2: wire 0, wire 1
            vec![[-4.0, 6.0, 5.0], [-1.0, 9.0, 8.0]],
            vec![
                [95.0, 204.0, 302.0],
                [96.0, 206.0, 305.0],
                [97.0, 208.0, 308.0]
            ],
        ]
    );
}

#[test]
fn literal_array_preview_copies_400_ceiling() {
    assert_eq!(ARRAY_PREVIEW_COPIES, 400);
    let wire_values = [
        1.0, 2.0, 3.0, 4.0, 5.0, 6.0, // wire 0
        -1.0, 0.0, 2.0, 0.0, 3.0, -4.0, // wire 1
    ];
    let wire_offsets = [0usize, 2, 4];

    // Supply 405 offsets; only the first 400 must be emitted.
    let mut offsets = Vec::with_capacity(405 * 3);
    for i in 0..405usize {
        offsets.push(i as f64 * 10.0);
        offsets.push(-(i as f64));
        offsets.push(i as f64 * 0.5);
    }

    let pkt = build_array_preview_packet(STAGE_ACCEPT, &wire_values, &wire_offsets, &offsets)
        .expect("capped at 400 copies");
    assert_eq!(pkt.row_count(), 400 * 2);
    assert_eq!(pkt.values.len(), 400 * 4 * 3);

    let rows = pkt.to_rows().expect("decode");
    assert_eq!(rows.len(), 800);
    // Offset 0, wire 0 & wire 1
    assert_eq!(rows[0], vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]);
    assert_eq!(rows[1], vec![[-1.0, 0.0, 2.0], [0.0, 3.0, -4.0]]);
    // Offset 399 (last included), wire 0 & wire 1
    assert_eq!(
        rows[798],
        vec![[3991.0, -397.0, 202.5], [3994.0, -394.0, 205.5]]
    );
    assert_eq!(
        rows[799],
        vec![[3989.0, -399.0, 201.5], [3990.0, -396.0, 195.5]]
    );
}

#[test]
fn non_accept_and_empty_inputs_produce_no_rows() {
    let wire_values = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
    let wire_offsets = [0usize, 2];
    let offsets = [0.0, 0.0, 0.0, 10.0, -2.0, 1.0];

    let none_pkt = build_array_preview_packet(STAGE_NONE, &wire_values, &wire_offsets, &offsets)
        .expect("non-accept stage is valid empty");
    assert_eq!(none_pkt.row_count(), 0);
    assert!(none_pkt.values.is_empty());
    assert!(none_pkt.row_offsets.is_empty());

    let no_wires_empty = build_array_preview_packet(STAGE_ACCEPT, &[], &[], &offsets)
        .expect("zero wires with empty offsets");
    assert_eq!(no_wires_empty.row_count(), 0);
    assert!(no_wires_empty.values.is_empty());

    let no_wires_zero = build_array_preview_packet(STAGE_ACCEPT, &[], &[0], &offsets)
        .expect("zero wires with [0] prefix");
    assert_eq!(no_wires_zero.row_count(), 0);
    assert!(no_wires_zero.values.is_empty());

    let no_offsets = build_array_preview_packet(STAGE_ACCEPT, &wire_values, &wire_offsets, &[])
        .expect("zero offsets");
    assert_eq!(no_offsets.row_count(), 0);
    assert!(no_offsets.values.is_empty());
}

#[test]
fn malformed_nonfinite_unknown_stage_and_resource_excess_refused() {
    let wv = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
    let wo = [0usize, 2];
    let off = [10.0, -2.0, 1.0];

    // Unknown stages
    assert_eq!(
        build_array_preview_packet(2, &wv, &wo, &off),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        build_array_preview_packet(u32::MAX, &wv, &wo, &off),
        Err(STATUS_INVALID_INPUT)
    );

    // Non-multiple-of-3 lengths
    assert_eq!(
        build_array_preview_packet(STAGE_ACCEPT, &[1.0, 2.0], &[0, 1], &off),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        build_array_preview_packet(STAGE_ACCEPT, &wv, &wo, &[1.0, 2.0]),
        Err(STATUS_INVALID_INPUT)
    );

    // Bad wire_offsets layouts
    assert_eq!(
        build_array_preview_packet(STAGE_ACCEPT, &wv, &[], &off),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        build_array_preview_packet(STAGE_ACCEPT, &wv, &[1, 2], &off),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        build_array_preview_packet(STAGE_ACCEPT, &wv, &[0, 2, 2], &off),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        build_array_preview_packet(STAGE_ACCEPT, &wv, &[0, 3, 2], &off),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        build_array_preview_packet(STAGE_ACCEPT, &wv, &[0, 1], &off),
        Err(STATUS_INVALID_INPUT)
    );

    // Nonfinite inputs
    assert_eq!(
        build_array_preview_packet(STAGE_ACCEPT, &[f64::NAN, 0.0, 0.0], &[0, 1], &off),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        build_array_preview_packet(STAGE_ACCEPT, &[f64::INFINITY, 0.0, 0.0], &[0, 1], &off),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        build_array_preview_packet(STAGE_ACCEPT, &wv, &wo, &[0.0, f64::NEG_INFINITY, 0.0]),
        Err(STATUS_INVALID_INPUT)
    );

    // Nonfinite computed output (overflow to infinity)
    assert_eq!(
        build_array_preview_packet(
            STAGE_ACCEPT,
            &[1e308, 0.0, 0.0, 0.0, 0.0, 0.0],
            &[0, 2],
            &[1e308, 0.0, 0.0],
        ),
        Err(STATUS_INVALID_INPUT)
    );

    // Output row cap exceeded: 501 wires * 400 copies = 200,400 > MAX_OUTPUT_ROWS (200,000)
    let big_wv = vec![0.0; 501 * 3];
    let big_wo: Vec<usize> = (0..=501).collect();
    let big_off = vec![1.0; 400 * 3];
    assert_eq!(
        build_array_preview_packet(STAGE_ACCEPT, &big_wv, &big_wo, &big_off),
        Err(STATUS_INVALID_INPUT)
    );
}

#[test]
fn c_abi_two_pass_transactional_and_pointer_safety() {
    let wv = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
    let wo = [0usize, 2];
    let off = [0.0, 0.0, 0.0, 10.0, -2.0, 1.0];

    let sentinel_meta = ArrayPreviewMetadata {
        values: 999,
        rows: 777,
    };

    unsafe {
        // Pass 1: size query with null output buffers and zero capacities
        let mut meta = sentinel_meta;
        let status = narwhal_pure_core_preview_array_v1(
            STAGE_ACCEPT,
            wv.as_ptr(),
            wv.len(),
            wo.as_ptr(),
            wo.len(),
            off.as_ptr(),
            off.len(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        );
        assert_eq!(status, STATUS_CAPACITY);
        assert_eq!(
            meta,
            ArrayPreviewMetadata {
                values: 12,
                rows: 2,
            }
        );

        // Undersized out_values_cap: transactional (no writes to out buffers)
        let mut out_v = [123.0; 12];
        let mut out_r = [456usize; 3];
        meta = sentinel_meta;
        let status = narwhal_pure_core_preview_array_v1(
            STAGE_ACCEPT,
            wv.as_ptr(),
            wv.len(),
            wo.as_ptr(),
            wo.len(),
            off.as_ptr(),
            off.len(),
            out_v.as_mut_ptr(),
            11,
            out_r.as_mut_ptr(),
            3,
            &mut meta,
        );
        assert_eq!(status, STATUS_CAPACITY);
        assert_eq!(out_v, [123.0; 12]);
        assert_eq!(out_r, [456usize; 3]);
        assert_eq!(
            meta,
            ArrayPreviewMetadata {
                values: 12,
                rows: 2
            }
        );

        // Undersized out_row_offsets_cap: transactional (no writes to out buffers)
        meta = sentinel_meta;
        let status = narwhal_pure_core_preview_array_v1(
            STAGE_ACCEPT,
            wv.as_ptr(),
            wv.len(),
            wo.as_ptr(),
            wo.len(),
            off.as_ptr(),
            off.len(),
            out_v.as_mut_ptr(),
            12,
            out_r.as_mut_ptr(),
            2,
            &mut meta,
        );
        assert_eq!(status, STATUS_CAPACITY);
        assert_eq!(out_v, [123.0; 12]);
        assert_eq!(out_r, [456usize; 3]);
        assert_eq!(
            meta,
            ArrayPreviewMetadata {
                values: 12,
                rows: 2
            }
        );

        // Pass 2: exact capacities succeed
        meta = sentinel_meta;
        let status = narwhal_pure_core_preview_array_v1(
            STAGE_ACCEPT,
            wv.as_ptr(),
            wv.len(),
            wo.as_ptr(),
            wo.len(),
            off.as_ptr(),
            off.len(),
            out_v.as_mut_ptr(),
            12,
            out_r.as_mut_ptr(),
            3,
            &mut meta,
        );
        assert_eq!(status, STATUS_OK);
        assert_eq!(
            meta,
            ArrayPreviewMetadata {
                values: 12,
                rows: 2
            }
        );
        assert_eq!(out_r, [0, 2, 4]);
        assert_eq!(
            out_v,
            [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 11.0, 0.0, 4.0, 14.0, 3.0, 7.0]
        );

        // Nonfinite overflow on last vertex: zero writes to outputs AND metadata
        let overflow_wv = [1.0, 2.0, 3.0, 1e308, 5.0, 6.0];
        let overflow_off = [0.0, 0.0, 0.0, 1e308, 0.0, 0.0];
        out_v.fill(123.0);
        out_r.fill(456);
        meta = sentinel_meta;
        let status = narwhal_pure_core_preview_array_v1(
            STAGE_ACCEPT,
            overflow_wv.as_ptr(),
            overflow_wv.len(),
            wo.as_ptr(),
            wo.len(),
            overflow_off.as_ptr(),
            overflow_off.len(),
            out_v.as_mut_ptr(),
            12,
            out_r.as_mut_ptr(),
            3,
            &mut meta,
        );
        assert_eq!(status, STATUS_INVALID_INPUT);
        assert_eq!(out_v, [123.0; 12]);
        assert_eq!(out_r, [456usize; 3]);
        assert_eq!(meta, sentinel_meta);

        // Non-accept stage succeeds immediately on pass 1 with null outputs
        meta = sentinel_meta;
        let status = narwhal_pure_core_preview_array_v1(
            STAGE_NONE,
            wv.as_ptr(),
            wv.len(),
            wo.as_ptr(),
            wo.len(),
            off.as_ptr(),
            off.len(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        );
        assert_eq!(status, STATUS_OK);
        assert_eq!(meta, ArrayPreviewMetadata { values: 0, rows: 0 });

        // Null metadata -> -1
        let status = narwhal_pure_core_preview_array_v1(
            STAGE_ACCEPT,
            wv.as_ptr(),
            wv.len(),
            wo.as_ptr(),
            wo.len(),
            off.as_ptr(),
            off.len(),
            out_v.as_mut_ptr(),
            12,
            out_r.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
        );
        assert_eq!(status, STATUS_PTR_LAYOUT);

        // Null non-empty input/output -> -1, metadata untouched
        meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_array_v1(
                STAGE_ACCEPT,
                std::ptr::null(),
                wv.len(),
                wo.as_ptr(),
                wo.len(),
                off.as_ptr(),
                off.len(),
                out_v.as_mut_ptr(),
                12,
                out_r.as_mut_ptr(),
                3,
                &mut meta,
            ),
            STATUS_PTR_LAYOUT
        );
        assert_eq!(meta, sentinel_meta);

        assert_eq!(
            narwhal_pure_core_preview_array_v1(
                STAGE_ACCEPT,
                wv.as_ptr(),
                wv.len(),
                wo.as_ptr(),
                wo.len(),
                off.as_ptr(),
                off.len(),
                std::ptr::null_mut(),
                12,
                out_r.as_mut_ptr(),
                3,
                &mut meta,
            ),
            STATUS_PTR_LAYOUT
        );
        assert_eq!(meta, sentinel_meta);

        // Misaligned pointer -> -1
        let misaligned = (out_v.as_mut_ptr() as usize + 1) as *mut f64;
        assert_eq!(
            narwhal_pure_core_preview_array_v1(
                STAGE_ACCEPT,
                wv.as_ptr(),
                wv.len(),
                wo.as_ptr(),
                wo.len(),
                off.as_ptr(),
                off.len(),
                misaligned,
                12,
                out_r.as_mut_ptr(),
                3,
                &mut meta,
            ),
            STATUS_PTR_LAYOUT
        );
        assert_eq!(meta, sentinel_meta);

        // Aliasing: out_values overlapping wire_values -> -1
        let mut shared = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        assert_eq!(
            narwhal_pure_core_preview_array_v1(
                STAGE_ACCEPT,
                shared.as_ptr(),
                6,
                wo.as_ptr(),
                wo.len(),
                off.as_ptr(),
                off.len(),
                shared.as_mut_ptr(),
                12,
                out_r.as_mut_ptr(),
                3,
                &mut meta,
            ),
            STATUS_PTR_LAYOUT
        );
        assert_eq!(meta, sentinel_meta);

        // Aliasing: out_row_offsets overlapping wire_offsets -> -1
        let mut shared_rows = [0usize, 2, 999];
        assert_eq!(
            narwhal_pure_core_preview_array_v1(
                STAGE_ACCEPT,
                wv.as_ptr(),
                wv.len(),
                shared_rows.as_ptr(),
                2,
                off.as_ptr(),
                off.len(),
                out_v.as_mut_ptr(),
                12,
                shared_rows.as_mut_ptr(),
                3,
                &mut meta,
            ),
            STATUS_PTR_LAYOUT
        );
        assert_eq!(meta, sentinel_meta);
        assert_eq!(shared_rows, [0usize, 2, 999]);
    }
}

#[test]
fn c_abi_uninitialized_maybe_uninit_outputs_and_sentinel_controls() {
    let wv = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
    let wo = [0usize, 2];
    let off = [0.0, 0.0, 0.0, 10.0, -2.0, 1.0];

    unsafe {
        // 1. Pass 1 size query with uninitialized MaybeUninit metadata
        let mut meta_uninit = MaybeUninit::<ArrayPreviewMetadata>::uninit();
        let status = narwhal_pure_core_preview_array_v1(
            STAGE_ACCEPT,
            wv.as_ptr(),
            wv.len(),
            wo.as_ptr(),
            wo.len(),
            off.as_ptr(),
            off.len(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            meta_uninit.as_mut_ptr(),
        );
        assert_eq!(status, STATUS_CAPACITY);
        assert_eq!(
            meta_uninit.assume_init(),
            ArrayPreviewMetadata {
                values: 12,
                rows: 2,
            }
        );

        // 2. Pass 2 success into completely uninitialized MaybeUninit output buffers
        //    (with extra trailing sentinel capacity that must remain untouched).
        const VAL_SENTINEL: f64 = -9876.5;
        const ROW_SENTINEL: usize = 0xDEAD_BEEF;
        let mut out_v_uninit = [MaybeUninit::<f64>::uninit(); 16];
        let mut out_r_uninit = [MaybeUninit::<usize>::uninit(); 5];
        for slot in &mut out_v_uninit[12..] {
            slot.write(VAL_SENTINEL);
        }
        for slot in &mut out_r_uninit[3..] {
            slot.write(ROW_SENTINEL);
        }
        let mut meta_ok = MaybeUninit::<ArrayPreviewMetadata>::uninit();
        let status = narwhal_pure_core_preview_array_v1(
            STAGE_ACCEPT,
            wv.as_ptr(),
            wv.len(),
            wo.as_ptr(),
            wo.len(),
            off.as_ptr(),
            off.len(),
            out_v_uninit.as_mut_ptr().cast::<f64>(),
            out_v_uninit.len(),
            out_r_uninit.as_mut_ptr().cast::<usize>(),
            out_r_uninit.len(),
            meta_ok.as_mut_ptr(),
        );
        assert_eq!(status, STATUS_OK);
        assert_eq!(
            meta_ok.assume_init(),
            ArrayPreviewMetadata {
                values: 12,
                rows: 2,
            }
        );
        let got_v: Vec<f64> = out_v_uninit[..12].iter().map(|m| m.assume_init()).collect();
        let got_r: Vec<usize> = out_r_uninit[..3].iter().map(|m| m.assume_init()).collect();
        assert_eq!(
            got_v,
            vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 11.0, 0.0, 4.0, 14.0, 3.0, 7.0]
        );
        assert_eq!(got_r, vec![0, 2, 4]);
        for slot in &out_v_uninit[12..] {
            assert_eq!(slot.assume_init(), VAL_SENTINEL);
        }
        for slot in &out_r_uninit[3..] {
            assert_eq!(slot.assume_init(), ROW_SENTINEL);
        }

        // 3. Short-buffer sentinel control: writes metadata only, leaves output sentinels intact
        let mut short_v = [MaybeUninit::new(VAL_SENTINEL); 12];
        let mut short_r = [MaybeUninit::new(ROW_SENTINEL); 3];
        let mut short_meta = MaybeUninit::<ArrayPreviewMetadata>::uninit();
        let status = narwhal_pure_core_preview_array_v1(
            STAGE_ACCEPT,
            wv.as_ptr(),
            wv.len(),
            wo.as_ptr(),
            wo.len(),
            off.as_ptr(),
            off.len(),
            short_v.as_mut_ptr().cast::<f64>(),
            11,
            short_r.as_mut_ptr().cast::<usize>(),
            3,
            short_meta.as_mut_ptr(),
        );
        assert_eq!(status, STATUS_CAPACITY);
        assert_eq!(
            short_meta.assume_init(),
            ArrayPreviewMetadata {
                values: 12,
                rows: 2,
            }
        );
        assert!(short_v.iter().all(|m| m.assume_init() == VAL_SENTINEL));
        assert!(short_r.iter().all(|m| m.assume_init() == ROW_SENTINEL));

        // 4. Error sentinel controls (STATUS_INVALID_INPUT and STATUS_PTR_LAYOUT):
        //    zero writes to output buffers AND metadata sentinels.
        let meta_sentinel = ArrayPreviewMetadata {
            values: 555,
            rows: 333,
        };
        let mut err_v = [MaybeUninit::new(VAL_SENTINEL); 12];
        let mut err_r = [MaybeUninit::new(ROW_SENTINEL); 3];
        let mut err_meta = MaybeUninit::new(meta_sentinel);
        let status = narwhal_pure_core_preview_array_v1(
            STAGE_ACCEPT,
            [f64::NAN, 0.0, 0.0].as_ptr(),
            3,
            [0usize, 1].as_ptr(),
            2,
            off.as_ptr(),
            off.len(),
            err_v.as_mut_ptr().cast::<f64>(),
            12,
            err_r.as_mut_ptr().cast::<usize>(),
            3,
            err_meta.as_mut_ptr(),
        );
        assert_eq!(status, STATUS_INVALID_INPUT);
        assert_eq!(err_meta.assume_init(), meta_sentinel);
        assert!(err_v.iter().all(|m| m.assume_init() == VAL_SENTINEL));
        assert!(err_r.iter().all(|m| m.assume_init() == ROW_SENTINEL));

        // Layout/overlap error sentinel control
        let misaligned_r = (err_r.as_mut_ptr() as usize + 1) as *mut usize;
        let status = narwhal_pure_core_preview_array_v1(
            STAGE_ACCEPT,
            wv.as_ptr(),
            wv.len(),
            wo.as_ptr(),
            wo.len(),
            off.as_ptr(),
            off.len(),
            err_v.as_mut_ptr().cast::<f64>(),
            12,
            misaligned_r,
            3,
            err_meta.as_mut_ptr(),
        );
        assert_eq!(status, STATUS_PTR_LAYOUT);
        assert_eq!(err_meta.assume_init(), meta_sentinel);
        assert!(err_v.iter().all(|m| m.assume_init() == VAL_SENTINEL));
        assert!(err_r.iter().all(|m| m.assume_init() == ROW_SENTINEL));
    }
}
