//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, refusal cases, and transactional C ABI tests
//! for `preview_compute_pyramid`.

use std::mem::MaybeUninit;

use narwhal_pure_core::preview_compute_pyramid::{
    compute_pyramid_preview, narwhal_pure_core_preview_pyramid_v1, PyramidPreviewMetadata,
    PYRAMID_DATA_LEN, PYRAMID_FLAG_HAS_CORNER, PYRAMID_FLAG_HAS_LOCKED_RADIUS,
    PYRAMID_FLAG_INSCRIBED, PYRAMID_STAGE_APEX, PYRAMID_STAGE_BASE, PYRAMID_STAGE_BASE_ONLY,
    STATUS_CAPACITY, STATUS_INVALID_INPUT, STATUS_OK, STATUS_POINTER_OR_LAYOUT,
};

const WORLD_TOP_X: [f64; 3] = [1.0, 0.0, 0.0];
const WORLD_TOP_Y: [f64; 3] = [0.0, 1.0, 0.0];
const WORLD_TOP_Z: [f64; 3] = [0.0, 0.0, 1.0];

const WORLD_FRONT_X: [f64; 3] = [1.0, 0.0, 0.0];
const WORLD_FRONT_Y: [f64; 3] = [0.0, 0.0, 1.0];
const WORLD_FRONT_Z: [f64; 3] = [0.0, -1.0, 0.0];

fn pack(
    center: [f64; 3],
    xaxis: [f64; 3],
    yaxis: [f64; 3],
    zaxis: [f64; 3],
    cursor: [f64; 3],
    corner: [f64; 3],
    radius: f64,
) -> [f64; PYRAMID_DATA_LEN] {
    [
        center[0], center[1], center[2], xaxis[0], xaxis[1], xaxis[2], yaxis[0], yaxis[1],
        yaxis[2], zaxis[0], zaxis[1], zaxis[2], cursor[0], cursor[1], cursor[2], corner[0],
        corner[1], corner[2], radius,
    ]
}

fn near(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
    (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol && (a[2] - b[2]).abs() <= tol
}

#[test]
fn literal_control_world_xy_square_pyramid_with_negative_apex() {
    let data = pack(
        [0.0, 0.0, 0.0],
        WORLD_TOP_X,
        WORLD_TOP_Y,
        WORLD_TOP_Z,
        [7.0, 8.0, -3.0],
        [2.0, 0.0, 0.0],
        2.0,
    );
    let rows = compute_pyramid_preview(
        PYRAMID_STAGE_APEX,
        4,
        PYRAMID_FLAG_INSCRIBED | PYRAMID_FLAG_HAS_CORNER,
        &data,
    )
    .expect("literal control should succeed");

    // 1 closed base + 4 spokes
    assert_eq!(rows.len(), 5);
    let base = &rows[0];
    assert_eq!(base.len(), 5);

    let expected_cardinals = [
        [2.0, 0.0, 0.0],
        [0.0, 2.0, 0.0],
        [-2.0, 0.0, 0.0],
        [0.0, -2.0, 0.0],
        [2.0, 0.0, 0.0],
    ];
    for (got, want) in base.iter().zip(expected_cardinals.iter()) {
        assert!(
            near(*got, *want, 1e-12),
            "base vertex mismatch: got {got:?}, want {want:?}"
        );
    }

    // Exact apex on CPlane normal at z = -3, NOT the cursor (7, 8, -3) and NOT unsigned distance.
    let expected_apex = [0.0, 0.0, -3.0];
    for (i, spoke) in rows[1..].iter().enumerate() {
        assert_eq!(spoke.len(), 2);
        assert_eq!(spoke[0], base[i]);
        assert_eq!(
            spoke[1], expected_apex,
            "spoke {i} apex must be exact (0, 0, -3)"
        );
    }
}

#[test]
fn literal_control_radius_lock_rotates_first_base_point() {
    let data = pack(
        [0.0, 0.0, 0.0],
        WORLD_TOP_X,
        WORLD_TOP_Y,
        WORLD_TOP_Z,
        [0.0, 10.0, 0.0],
        [0.0, 0.0, 0.0],
        2.0,
    );
    let rows = compute_pyramid_preview(
        PYRAMID_STAGE_BASE,
        4,
        PYRAMID_FLAG_INSCRIBED | PYRAMID_FLAG_HAS_LOCKED_RADIUS,
        &data,
    )
    .expect("locked radius base should succeed");

    assert_eq!(rows.len(), 1);
    let base = &rows[0];
    assert_eq!(base.len(), 5);
    assert!(
        near(base[0], [0.0, 2.0, 0.0], 1e-12),
        "first base point must rotate to (0, 2, 0), got {:?}",
        base[0]
    );
    assert!(near(base[1], [-2.0, 0.0, 0.0], 1e-12));
    assert!(near(base[2], [0.0, -2.0, 0.0], 1e-12));
    assert!(near(base[3], [2.0, 0.0, 0.0], 1e-12));
    assert!(near(base[4], [0.0, 2.0, 0.0], 1e-12));
}

#[test]
fn free_cursor_circumscribed_and_front_cplane() {
    // Circumscribed square: side midpoint follows cursor (0, 2, 0).
    let circ_data = pack(
        [0.0, 0.0, 0.0],
        WORLD_TOP_X,
        WORLD_TOP_Y,
        WORLD_TOP_Z,
        [0.0, 2.0, 0.0],
        [0.0, 0.0, 0.0],
        0.0,
    );
    let circ_rows = compute_pyramid_preview(PYRAMID_STAGE_BASE, 4, 0, &circ_data)
        .expect("circumscribed base should succeed");
    assert_eq!(circ_rows.len(), 1);
    let corners = &circ_rows[0][..4];
    let has_midpoint = (0..4).any(|i| {
        let a = corners[i];
        let b = corners[(i + 1) % 4];
        let mid = [
            (a[0] + b[0]) * 0.5,
            (a[1] + b[1]) * 0.5,
            (a[2] + b[2]) * 0.5,
        ];
        near(mid, [0.0, 2.0, 0.0], 1e-12)
    });
    assert!(has_midpoint, "circumscribed side midpoint must hit (0,2,0)");

    // Front CPlane: base in XZ (y == 0), apex along -Y.
    let front_data = pack(
        [0.0, 0.0, 0.0],
        WORLD_FRONT_X,
        WORLD_FRONT_Y,
        WORLD_FRONT_Z,
        [0.0, -5.0, 0.0],
        [0.0, 0.0, 0.0],
        2.0,
    );
    let front_rows =
        compute_pyramid_preview(PYRAMID_STAGE_APEX, 5, PYRAMID_FLAG_INSCRIBED, &front_data)
            .expect("front cplane pyramid should succeed");
    assert_eq!(front_rows.len(), 6);
    assert!(front_rows[0].iter().all(|p| p[1].abs() <= 1e-12));
    assert!(front_rows[1..]
        .iter()
        .all(|spoke| near(spoke[1], [0.0, -5.0, 0.0], 1e-12)));
}

#[test]
fn empty_stages_zero_height_and_base_only_stage() {
    // Stage 1 cursor on center without locked radius => ordinary empty preview.
    let zero_cursor = pack(
        [1.0, 2.0, 3.0],
        WORLD_TOP_X,
        WORLD_TOP_Y,
        WORLD_TOP_Z,
        [1.0, 2.0, 3.0],
        [0.0, 0.0, 0.0],
        0.0,
    );
    assert_eq!(
        compute_pyramid_preview(PYRAMID_STAGE_BASE, 5, PYRAMID_FLAG_INSCRIBED, &zero_cursor),
        Ok(Vec::new())
    );

    // Stage 2 with |height| <= 1e-12 => base only (1 row).
    let flat_apex = pack(
        [0.0, 0.0, 0.0],
        WORLD_TOP_X,
        WORLD_TOP_Y,
        WORLD_TOP_Z,
        [4.0, 5.0, 5e-13],
        [2.0, 0.0, 0.0],
        2.0,
    );
    let flat_rows = compute_pyramid_preview(
        PYRAMID_STAGE_APEX,
        4,
        PYRAMID_FLAG_INSCRIBED | PYRAMID_FLAG_HAS_CORNER,
        &flat_apex,
    )
    .expect("flat apex should return base only");
    assert_eq!(flat_rows.len(), 1);
    assert_eq!(flat_rows[0].len(), 5);

    // Stage 3 (base only) ignores cursor height.
    let base_only = pack(
        [0.0, 0.0, 0.0],
        WORLD_TOP_X,
        WORLD_TOP_Y,
        WORLD_TOP_Z,
        [0.0, 0.0, 10.0],
        [2.0, 0.0, 0.0],
        2.0,
    );
    let base_only_rows = compute_pyramid_preview(
        PYRAMID_STAGE_BASE_ONLY,
        4,
        PYRAMID_FLAG_INSCRIBED | PYRAMID_FLAG_HAS_CORNER,
        &base_only,
    )
    .expect("stage 3 should return base only");
    assert_eq!(base_only_rows.len(), 1);

    // Stage 2 with settled radius <= 0 => ordinary empty preview.
    let zero_rad = pack(
        [0.0, 0.0, 0.0],
        WORLD_TOP_X,
        WORLD_TOP_Y,
        WORLD_TOP_Z,
        [0.0, 0.0, 5.0],
        [0.0, 0.0, 0.0],
        0.0,
    );
    assert_eq!(
        compute_pyramid_preview(PYRAMID_STAGE_APEX, 5, PYRAMID_FLAG_INSCRIBED, &zero_rad),
        Ok(Vec::new())
    );
}

#[test]
fn sides_bounds_unknown_variants_and_nonfinite_refusals() {
    let valid = pack(
        [0.0, 0.0, 0.0],
        WORLD_TOP_X,
        WORLD_TOP_Y,
        WORLD_TOP_Z,
        [0.0, 0.0, 4.0],
        [2.0, 0.0, 0.0],
        2.0,
    );

    // Sides refusals: 0, 1, 2, >10000, usize::MAX.
    for bad_sides in [0usize, 1, 2, 10_001, usize::MAX] {
        assert_eq!(
            compute_pyramid_preview(
                PYRAMID_STAGE_APEX,
                bad_sides,
                PYRAMID_FLAG_INSCRIBED,
                &valid
            ),
            Err(STATUS_INVALID_INPUT),
            "sides={bad_sides} must be refused"
        );
    }

    // Boundary valid sides: 3 and 10_000.
    let tri = compute_pyramid_preview(PYRAMID_STAGE_APEX, 3, PYRAMID_FLAG_INSCRIBED, &valid)
        .expect("3 sides must succeed");
    assert_eq!(tri.len(), 4);
    assert_eq!(tri[0].len(), 4);

    let max_rows =
        compute_pyramid_preview(PYRAMID_STAGE_APEX, 10_000, PYRAMID_FLAG_INSCRIBED, &valid)
            .expect("10_000 sides must succeed");
    assert_eq!(max_rows.len(), 10_001);
    assert_eq!(max_rows[0].len(), 10_001);

    // Unknown stages and unknown flags.
    for bad_stage in [0u32, 4, u32::MAX] {
        assert_eq!(
            compute_pyramid_preview(bad_stage, 4, PYRAMID_FLAG_INSCRIBED, &valid),
            Err(STATUS_INVALID_INPUT)
        );
    }
    assert_eq!(
        compute_pyramid_preview(PYRAMID_STAGE_APEX, 4, 1 << 7, &valid),
        Err(STATUS_INVALID_INPUT)
    );

    // Wrong data length.
    assert_eq!(
        compute_pyramid_preview(PYRAMID_STAGE_APEX, 4, PYRAMID_FLAG_INSCRIBED, &valid[..18]),
        Err(STATUS_INVALID_INPUT)
    );

    // Locked radius <= 0 in stage 1 is refused.
    let bad_lock = pack(
        [0.0, 0.0, 0.0],
        WORLD_TOP_X,
        WORLD_TOP_Y,
        WORLD_TOP_Z,
        [0.0, 5.0, 0.0],
        [0.0, 0.0, 0.0],
        0.0,
    );
    assert_eq!(
        compute_pyramid_preview(
            PYRAMID_STAGE_BASE,
            4,
            PYRAMID_FLAG_INSCRIBED | PYRAMID_FLAG_HAS_LOCKED_RADIUS,
            &bad_lock
        ),
        Err(STATUS_INVALID_INPUT)
    );

    // Non-finite input in every slot is refused.
    for idx in 0..PYRAMID_DATA_LEN {
        let mut nan_data = valid;
        nan_data[idx] = f64::NAN;
        assert_eq!(
            compute_pyramid_preview(PYRAMID_STAGE_APEX, 4, PYRAMID_FLAG_INSCRIBED, &nan_data),
            Err(STATUS_INVALID_INPUT),
            "NaN at slot {idx} must be refused"
        );
    }

    // Overflowing computed coordinates refused.
    let huge = pack(
        [0.0, 0.0, 0.0],
        [1e308, 0.0, 0.0],
        WORLD_TOP_Y,
        WORLD_TOP_Z,
        [0.0, 0.0, 4.0],
        [0.0, 0.0, 0.0],
        1e308,
    );
    assert_eq!(
        compute_pyramid_preview(PYRAMID_STAGE_APEX, 4, PYRAMID_FLAG_INSCRIBED, &huge),
        Err(STATUS_INVALID_INPUT)
    );
}

#[test]
fn c_abi_two_pass_transactional_and_aliasing_contract() {
    let data = pack(
        [0.0, 0.0, 0.0],
        WORLD_TOP_X,
        WORLD_TOP_Y,
        WORLD_TOP_Z,
        [7.0, 8.0, -3.0],
        [2.0, 0.0, 0.0],
        2.0,
    );
    let flags = PYRAMID_FLAG_INSCRIBED | PYRAMID_FLAG_HAS_CORNER;

    // 4-sided pyramid with apex: 5 base pts + 4*2 spoke pts = 13 pts = 39 f64 values; 5 rows => 6 offsets.
    let mut positions = [777.0_f64; 39];
    let mut offsets = [999_usize; 6];
    let sentinel_meta = PyramidPreviewMetadata {
        values: 11,
        rows: 13,
        offsets_len: 17,
    };
    let mut meta = sentinel_meta;

    unsafe {
        // 1. Pure size query with null output pointers and 0 capacities.
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_APEX,
            4,
            flags,
            data.as_ptr(),
            data.len(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        );
        assert_eq!(rc, STATUS_CAPACITY);
        assert_eq!(
            meta,
            PyramidPreviewMetadata {
                values: 39,
                rows: 5,
                offsets_len: 6,
            }
        );

        // 2. Undersized positions buffer leaves both output buffers untouched.
        meta = sentinel_meta;
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_APEX,
            4,
            flags,
            data.as_ptr(),
            data.len(),
            positions.as_mut_ptr(),
            38,
            offsets.as_mut_ptr(),
            6,
            &mut meta,
        );
        assert_eq!(rc, STATUS_CAPACITY);
        assert_eq!(positions, [777.0_f64; 39]);
        assert_eq!(offsets, [999_usize; 6]);
        assert_eq!(meta.values, 39);

        // 3. Undersized offsets buffer leaves both output buffers untouched.
        meta = sentinel_meta;
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_APEX,
            4,
            flags,
            data.as_ptr(),
            data.len(),
            positions.as_mut_ptr(),
            39,
            offsets.as_mut_ptr(),
            5,
            &mut meta,
        );
        assert_eq!(rc, STATUS_CAPACITY);
        assert_eq!(positions, [777.0_f64; 39]);
        assert_eq!(offsets, [999_usize; 6]);
        assert_eq!(meta.offsets_len, 6);

        // 4. Invalid input (-2) leaves outputs AND metadata untouched.
        meta = sentinel_meta;
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_APEX,
            2,
            flags,
            data.as_ptr(),
            data.len(),
            positions.as_mut_ptr(),
            39,
            offsets.as_mut_ptr(),
            6,
            &mut meta,
        );
        assert_eq!(rc, STATUS_INVALID_INPUT);
        assert_eq!(positions, [777.0_f64; 39]);
        assert_eq!(offsets, [999_usize; 6]);
        assert_eq!(meta, sentinel_meta);

        // 5. Pointer / aliasing / alignment errors (-1) leave outputs and metadata untouched.
        assert_eq!(
            narwhal_pure_core_preview_pyramid_v1(
                PYRAMID_STAGE_APEX,
                4,
                flags,
                data.as_ptr(),
                data.len(),
                positions.as_mut_ptr(),
                39,
                offsets.as_mut_ptr(),
                6,
                std::ptr::null_mut(),
            ),
            STATUS_POINTER_OR_LAYOUT
        );
        assert_eq!(
            narwhal_pure_core_preview_pyramid_v1(
                PYRAMID_STAGE_APEX,
                4,
                flags,
                std::ptr::null(),
                data.len(),
                positions.as_mut_ptr(),
                39,
                offsets.as_mut_ptr(),
                6,
                &mut meta,
            ),
            STATUS_POINTER_OR_LAYOUT
        );
        assert_eq!(
            narwhal_pure_core_preview_pyramid_v1(
                PYRAMID_STAGE_APEX,
                4,
                flags,
                data.as_ptr(),
                data.len(),
                std::ptr::null_mut(),
                39,
                offsets.as_mut_ptr(),
                6,
                &mut meta,
            ),
            STATUS_POINTER_OR_LAYOUT
        );
        assert_eq!(
            narwhal_pure_core_preview_pyramid_v1(
                PYRAMID_STAGE_APEX,
                4,
                flags,
                data.as_ptr(),
                data.len(),
                data.as_ptr() as *mut f64,
                19,
                offsets.as_mut_ptr(),
                6,
                &mut meta,
            ),
            STATUS_POINTER_OR_LAYOUT
        );
        assert_eq!(
            narwhal_pure_core_preview_pyramid_v1(
                PYRAMID_STAGE_APEX,
                4,
                flags,
                data.as_ptr(),
                data.len(),
                positions.as_mut_ptr(),
                39,
                positions.as_mut_ptr() as *mut usize,
                6,
                &mut meta,
            ),
            STATUS_POINTER_OR_LAYOUT
        );
        let mut raw_buf = [0_u64; 4];
        let misaligned_meta =
            (raw_buf.as_mut_ptr() as *mut u8).add(1) as *mut PyramidPreviewMetadata;
        assert_eq!(
            narwhal_pure_core_preview_pyramid_v1(
                PYRAMID_STAGE_APEX,
                4,
                flags,
                data.as_ptr(),
                data.len(),
                positions.as_mut_ptr(),
                39,
                offsets.as_mut_ptr(),
                6,
                misaligned_meta,
            ),
            STATUS_POINTER_OR_LAYOUT
        );
        assert_eq!(positions, [777.0_f64; 39]);
        assert_eq!(offsets, [999_usize; 6]);
        assert_eq!(meta, sentinel_meta);

        // 6. Full write pass succeeds and matches compute_pyramid_preview exactly.
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_APEX,
            4,
            flags,
            data.as_ptr(),
            data.len(),
            positions.as_mut_ptr(),
            39,
            offsets.as_mut_ptr(),
            6,
            &mut meta,
        );
        assert_eq!(rc, STATUS_OK);
        assert_eq!(offsets, [0, 5, 7, 9, 11, 13]);
        // Check last spoke endpoint (apex) is (0, 0, -3).
        assert_eq!(&positions[36..39], &[0.0, 0.0, -3.0]);

        // 7. Empty preview stage succeeds with null output pointers and 0 capacities.
        let zero_cursor = pack(
            [0.0, 0.0, 0.0],
            WORLD_TOP_X,
            WORLD_TOP_Y,
            WORLD_TOP_Z,
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            0.0,
        );
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_BASE,
            4,
            PYRAMID_FLAG_INSCRIBED,
            zero_cursor.as_ptr(),
            zero_cursor.len(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        );
        assert_eq!(rc, STATUS_OK);
        assert_eq!(
            meta,
            PyramidPreviewMetadata {
                values: 0,
                rows: 0,
                offsets_len: 0,
            }
        );
    }
}

#[test]
fn c_abi_accepts_uninitialized_maybe_uninit_outputs_and_preserves_sentinels() {
    let data = pack(
        [0.0, 0.0, 0.0],
        WORLD_TOP_X,
        WORLD_TOP_Y,
        WORLD_TOP_Z,
        [7.0, 8.0, -3.0],
        [2.0, 0.0, 0.0],
        2.0,
    );
    let flags = PYRAMID_FLAG_INSCRIBED | PYRAMID_FLAG_HAS_CORNER;
    let expected_rows = compute_pyramid_preview(PYRAMID_STAGE_APEX, 4, flags, &data)
        .expect("reference compute should succeed");
    let expected_flat: Vec<f64> = expected_rows.iter().flatten().flatten().copied().collect();
    assert_eq!(expected_flat.len(), 39);

    unsafe {
        // 1. Pass-1 capacity query into uninitialized MaybeUninit<PyramidPreviewMetadata>.
        let mut uninit_meta_q = MaybeUninit::<PyramidPreviewMetadata>::uninit();
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_APEX,
            4,
            flags,
            data.as_ptr(),
            data.len(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            uninit_meta_q.as_mut_ptr(),
        );
        assert_eq!(rc, STATUS_CAPACITY);
        assert_eq!(
            uninit_meta_q.assume_init(),
            PyramidPreviewMetadata {
                values: 39,
                rows: 5,
                offsets_len: 6,
            }
        );

        // 2. Pass-2 OK into genuinely uninitialized MaybeUninit buffers (exact size).
        let mut uninit_pos = [MaybeUninit::<f64>::uninit(); 39];
        let mut uninit_offs = [MaybeUninit::<usize>::uninit(); 6];
        let mut uninit_meta = MaybeUninit::<PyramidPreviewMetadata>::uninit();
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_APEX,
            4,
            flags,
            data.as_ptr(),
            data.len(),
            uninit_pos.as_mut_ptr().cast::<f64>(),
            uninit_pos.len(),
            uninit_offs.as_mut_ptr().cast::<usize>(),
            uninit_offs.len(),
            uninit_meta.as_mut_ptr(),
        );
        assert_eq!(rc, STATUS_OK);
        assert_eq!(
            uninit_meta.assume_init(),
            PyramidPreviewMetadata {
                values: 39,
                rows: 5,
                offsets_len: 6,
            }
        );
        for (i, slot) in uninit_pos.iter().enumerate() {
            assert_eq!(slot.assume_init(), expected_flat[i]);
        }
        let expected_offs = [0usize, 5, 7, 9, 11, 13];
        for (i, slot) in uninit_offs.iter().enumerate() {
            assert_eq!(slot.assume_init(), expected_offs[i]);
        }

        // 3. Oversized capacity writes only `meta.values` / `meta.offsets_len`, leaving trailing
        // sentinel slots untouched.
        const POS_SENTINEL_BITS: u64 = 0x7FF8_0000_0000_1234;
        const OFF_SENTINEL: usize = 0xDEAD_BEEF;
        let mut padded_pos = [MaybeUninit::<f64>::uninit(); 45];
        for slot in &mut padded_pos[39..] {
            slot.write(f64::from_bits(POS_SENTINEL_BITS));
        }
        let mut padded_offs = [MaybeUninit::<usize>::uninit(); 8];
        for slot in &mut padded_offs[6..] {
            slot.write(OFF_SENTINEL);
        }
        let mut padded_meta = MaybeUninit::<PyramidPreviewMetadata>::uninit();
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_APEX,
            4,
            flags,
            data.as_ptr(),
            data.len(),
            padded_pos.as_mut_ptr().cast::<f64>(),
            padded_pos.len(),
            padded_offs.as_mut_ptr().cast::<usize>(),
            padded_offs.len(),
            padded_meta.as_mut_ptr(),
        );
        assert_eq!(rc, STATUS_OK);
        assert_eq!(padded_meta.assume_init().values, 39);
        for (i, slot) in padded_pos[..39].iter().enumerate() {
            assert_eq!(slot.assume_init(), expected_flat[i]);
        }
        for slot in &padded_pos[39..] {
            assert_eq!(slot.assume_init().to_bits(), POS_SENTINEL_BITS);
        }
        for (i, slot) in padded_offs[..6].iter().enumerate() {
            assert_eq!(slot.assume_init(), expected_offs[i]);
        }
        for slot in &padded_offs[6..] {
            assert_eq!(slot.assume_init(), OFF_SENTINEL);
        }

        // 4. Short-buffer sentinel controls (STATUS_CAPACITY writes metadata, leaves outputs untouched).
        let mut sent_pos = [f64::from_bits(POS_SENTINEL_BITS); 39];
        let mut sent_offs = [OFF_SENTINEL; 6];
        let mut short_meta = MaybeUninit::<PyramidPreviewMetadata>::uninit();
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_APEX,
            4,
            flags,
            data.as_ptr(),
            data.len(),
            sent_pos.as_mut_ptr(),
            38,
            sent_offs.as_mut_ptr(),
            6,
            short_meta.as_mut_ptr(),
        );
        assert_eq!(rc, STATUS_CAPACITY);
        assert_eq!(
            short_meta.assume_init(),
            PyramidPreviewMetadata {
                values: 39,
                rows: 5,
                offsets_len: 6,
            }
        );
        assert!(sent_pos.iter().all(|v| v.to_bits() == POS_SENTINEL_BITS));
        assert!(sent_offs.iter().all(|&v| v == OFF_SENTINEL));

        let mut short_meta2 = MaybeUninit::<PyramidPreviewMetadata>::uninit();
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_APEX,
            4,
            flags,
            data.as_ptr(),
            data.len(),
            sent_pos.as_mut_ptr(),
            39,
            sent_offs.as_mut_ptr(),
            5,
            short_meta2.as_mut_ptr(),
        );
        assert_eq!(rc, STATUS_CAPACITY);
        assert_eq!(short_meta2.assume_init().offsets_len, 6);
        assert!(sent_pos.iter().all(|v| v.to_bits() == POS_SENTINEL_BITS));
        assert!(sent_offs.iter().all(|&v| v == OFF_SENTINEL));

        // 5. Error sentinel controls (STATUS_INVALID_INPUT and partial byte-range overlap
        // STATUS_POINTER_OR_LAYOUT leave outputs and metadata sentinels completely untouched).
        let sentinel_meta = PyramidPreviewMetadata {
            values: 11,
            rows: 13,
            offsets_len: 17,
        };
        let mut err_meta = sentinel_meta;
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_APEX,
            2,
            flags,
            data.as_ptr(),
            data.len(),
            sent_pos.as_mut_ptr(),
            39,
            sent_offs.as_mut_ptr(),
            6,
            &mut err_meta,
        );
        assert_eq!(rc, STATUS_INVALID_INPUT);
        assert_eq!(err_meta, sentinel_meta);
        assert!(sent_pos.iter().all(|v| v.to_bits() == POS_SENTINEL_BITS));
        assert!(sent_offs.iter().all(|&v| v == OFF_SENTINEL));

        // Partial interior overlap: `row_offsets` points 8 bytes inside `sent_pos`.
        let overlap_offs = (sent_pos.as_mut_ptr() as *mut u8).add(8) as *mut usize;
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_APEX,
            4,
            flags,
            data.as_ptr(),
            data.len(),
            sent_pos.as_mut_ptr(),
            39,
            overlap_offs,
            1,
            &mut err_meta,
        );
        assert_eq!(rc, STATUS_POINTER_OR_LAYOUT);
        assert_eq!(err_meta, sentinel_meta);
        assert!(sent_pos.iter().all(|v| v.to_bits() == POS_SENTINEL_BITS));
        assert!(sent_offs.iter().all(|&v| v == OFF_SENTINEL));

        // 6. Empty preview stage (rows == 0) writes zero metadata into MaybeUninit and leaves
        // provided output buffers untouched.
        let zero_cursor = pack(
            [0.0, 0.0, 0.0],
            WORLD_TOP_X,
            WORLD_TOP_Y,
            WORLD_TOP_Z,
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            0.0,
        );
        let mut empty_meta = MaybeUninit::<PyramidPreviewMetadata>::uninit();
        let rc = narwhal_pure_core_preview_pyramid_v1(
            PYRAMID_STAGE_BASE,
            4,
            PYRAMID_FLAG_INSCRIBED,
            zero_cursor.as_ptr(),
            zero_cursor.len(),
            sent_pos.as_mut_ptr(),
            39,
            sent_offs.as_mut_ptr(),
            6,
            empty_meta.as_mut_ptr(),
        );
        assert_eq!(rc, STATUS_OK);
        assert_eq!(
            empty_meta.assume_init(),
            PyramidPreviewMetadata {
                values: 0,
                rows: 0,
                offsets_len: 0,
            }
        );
        assert!(sent_pos.iter().all(|v| v.to_bits() == POS_SENTINEL_BITS));
        assert!(sent_offs.iter().all(|&v| v == OFF_SENTINEL));
    }
}
