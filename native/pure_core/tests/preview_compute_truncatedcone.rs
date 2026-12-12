//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, refusal cases, and C ABI transactional tests
//! for `preview_compute_truncatedcone` (display-only frustum wire preview).

use narwhal_pure_core::{
    preview_compute_truncatedcone::{
        self as tcone, TruncatedConePreviewMetaV1, INPUT_LEN, MAX_OFFSETS_CAPACITY,
        MAX_POSITIONS_CAPACITY, MAX_SEGMENTS,
    },
    preview_primitives,
};

const WORLD_X: [f64; 3] = [1.0, 0.0, 0.0];
const WORLD_Y: [f64; 3] = [0.0, 1.0, 0.0];
const WORLD_Z: [f64; 3] = [0.0, 0.0, 1.0];

fn pack(
    center: [f64; 3],
    cursor: [f64; 3],
    xaxis: [f64; 3],
    yaxis: [f64; 3],
    zaxis: [f64; 3],
    base_radius: f64,
    height: f64,
) -> [f64; INPUT_LEN] {
    [
        center[0],
        center[1],
        center[2],
        cursor[0],
        cursor[1],
        cursor[2],
        xaxis[0],
        xaxis[1],
        xaxis[2],
        yaxis[0],
        yaxis[1],
        yaxis[2],
        zaxis[0],
        zaxis[1],
        zaxis[2],
        base_radius,
        height,
    ]
}

fn assert_point_close(actual: [f64; 3], expected: [f64; 3], tol: f64, label: &str) {
    for k in 0..3 {
        assert!(
            (actual[k] - expected[k]).abs() <= tol,
            "{label}: axis {k} actual={} expected={} diff={}",
            actual[k],
            expected[k],
            (actual[k] - expected[k]).abs()
        );
    }
}

#[test]
fn literal_control_stage3_signed_frustum_world_xy() {
    // DERIVED control from #739:
    // args=[(0,0,0), 3, -4], cursor=(1,0,-4), world XY ->
    // top center=(0,0,-4), top radius=1, six rows (base/top/four spokes),
    // first spoke [(3,0,0), (1,0,-4)].
    let data = pack(
        [0.0, 0.0, 0.0],
        [1.0, 0.0, -4.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        -4.0,
    );
    let rows = tcone::compute(3, &data, 64).expect("valid stage 3 frustum");
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[0].len(), 65);
    assert_eq!(rows[1].len(), 65);
    for spoke in &rows[2..] {
        assert_eq!(spoke.len(), 2);
    }

    // Exact integer endpoints at angle 0 (cos(0)=1, sin(0)=0).
    assert_eq!(rows[0][0], [3.0, 0.0, 0.0]);
    assert_eq!(rows[1][0], [1.0, 0.0, -4.0]);
    assert_eq!(rows[2], vec![[3.0, 0.0, 0.0], [1.0, 0.0, -4.0]]);

    // Cardinal trig endpoints within <= 1e-12.
    assert_point_close(rows[3][0], [0.0, 3.0, 0.0], 1e-12, "spoke 1 base");
    assert_point_close(rows[3][1], [0.0, 1.0, -4.0], 1e-12, "spoke 1 top");
    assert_point_close(rows[4][0], [-3.0, 0.0, 0.0], 1e-12, "spoke 2 base");
    assert_point_close(rows[4][1], [-1.0, 0.0, -4.0], 1e-12, "spoke 2 top");
    assert_point_close(rows[5][0], [0.0, -3.0, 0.0], 1e-12, "spoke 3 base");
    assert_point_close(rows[5][1], [0.0, -1.0, -4.0], 1e-12, "spoke 3 top");

    // Rings must match preview_primitives::sample circle op bit-for-bit.
    let base_expected = preview_primitives::sample(
        1,
        &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 3.0],
        64,
        0,
    )
    .unwrap()
    .pop()
    .unwrap();
    let top_expected = preview_primitives::sample(
        1,
        &[0.0, 0.0, -4.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0],
        64,
        0,
    )
    .unwrap()
    .pop()
    .unwrap();
    assert_eq!(rows[0], base_expected);
    assert_eq!(rows[1], top_expected);
}

#[test]
fn literal_control_stage2_apex_wire_signed_height() {
    // Only center, base radius 3, and cursor at z=-4 -> apex wire at (0,0,-4).
    let data = pack(
        [0.0, 0.0, 0.0],
        [5.0, -2.0, -4.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        0.0,
    );
    let rows = tcone::compute(2, &data, 64).expect("valid stage 2 cone wire");
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].len(), 65);
    for spoke in &rows[1..] {
        assert_eq!(spoke.len(), 2);
        assert_eq!(spoke[1], [0.0, 0.0, -4.0]);
    }
    assert_eq!(rows[1], vec![[3.0, 0.0, 0.0], [0.0, 0.0, -4.0]]);
}

#[test]
fn literal_control_zero_top_radius_uses_apex_spokes_without_nans() {
    // Cursor directly on top_center -> r2 == 0 -> apex spokes, not NaNs.
    let data = pack(
        [0.0, 0.0, 0.0],
        [0.0, 0.0, -4.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        -4.0,
    );
    let rows = tcone::compute(3, &data, 64).expect("zero top radius falls back to apex");
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].len(), 65);
    for row in &rows {
        for p in row {
            assert!(
                p.iter().all(|v| v.is_finite()),
                "unexpected nonfinite point"
            );
        }
    }
    for spoke in &rows[1..] {
        assert_eq!(spoke.len(), 2);
        assert_eq!(spoke[1], [0.0, 0.0, -4.0]);
    }
}

#[test]
fn stage1_and_degenerate_empty_stages() {
    // Stage 1: live base circle sized by cursor distance.
    let data = pack(
        [1.0, 2.0, 3.0],
        [4.0, 6.0, 3.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        0.0,
        0.0,
    );
    let rows = tcone::compute(1, &data, 32).expect("stage 1 live circle");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].len(), 33);
    assert_eq!(rows[0][0], [6.0, 2.0, 3.0]);

    // Stage 1 cursor on center -> empty preview (0 rows), not an error.
    let zero_r = pack(
        [1.0, 2.0, 3.0],
        [1.0, 2.0, 3.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        0.0,
        0.0,
    );
    assert_eq!(
        tcone::compute(1, &zero_r, 64).unwrap(),
        Vec::<Vec<[f64; 3]>>::new()
    );

    // Stage 2 with non-positive base radius -> empty preview.
    let neg_r = pack(
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 4.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        -2.0,
        0.0,
    );
    assert_eq!(
        tcone::compute(2, &neg_r, 64).unwrap(),
        Vec::<Vec<[f64; 3]>>::new()
    );

    // Stage 2 with height within 1e-12 -> base circle only.
    let flat_h = pack(
        [0.0, 0.0, 0.0],
        [2.0, 0.0, 1e-13],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        0.0,
    );
    let rows = tcone::compute(2, &flat_h, 64).unwrap();
    assert_eq!(rows.len(), 1);

    // Stage 3 with zero height -> base circle only.
    let flat_h3 = pack(
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        0.0,
    );
    let rows = tcone::compute(3, &flat_h3, 64).unwrap();
    assert_eq!(rows.len(), 1);
}

#[test]
fn non_xy_front_cplane_stage3_orientation() {
    // Front CPlane: xaxis=(1,0,0), yaxis=(0,0,1), zaxis=(0,-1,0).
    let front_x = [1.0, 0.0, 0.0];
    let front_y = [0.0, 0.0, 1.0];
    let front_z = [0.0, -1.0, 0.0];
    let data = pack(
        [10.0, 20.0, 30.0],
        [11.5, 16.0, 30.0],
        front_x,
        front_y,
        front_z,
        3.0,
        4.0,
    );
    // top_center = (10, 20, 30) + (0, -1, 0) * 4 = (10, 16, 30)
    // r2 = |(11.5, 16, 30) - (10, 16, 30)| = 1.5
    let rows = tcone::compute(3, &data, 64).unwrap();
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[0][0], [13.0, 20.0, 30.0]);
    assert_eq!(rows[1][0], [11.5, 16.0, 30.0]);
    assert_eq!(rows[2], vec![[13.0, 20.0, 30.0], [11.5, 16.0, 30.0]]);
}

#[test]
fn malformed_nonfinite_and_resource_refusals() {
    let valid = pack(
        [0.0, 0.0, 0.0],
        [1.0, 0.0, -4.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        -4.0,
    );

    // Unknown stages refused explicitly.
    for stage in [0, 4, 99, u32::MAX] {
        assert_eq!(tcone::compute(stage, &valid, 64), Err(-2));
    }

    // Wrong input length refused.
    assert_eq!(tcone::compute(3, &valid[..16], 64), Err(-2));
    assert_eq!(tcone::compute(3, &[], 64), Err(-2));

    // Invalid segment counts refused.
    for segs in [0, MAX_SEGMENTS + 1, usize::MAX] {
        assert_eq!(tcone::compute(3, &valid, segs), Err(-2));
    }

    // Nonfinite value in any slot refused.
    for idx in 0..INPUT_LEN {
        let mut bad = valid;
        bad[idx] = f64::NAN;
        assert_eq!(tcone::compute(3, &bad, 64), Err(-2), "NaN at slot {idx}");
        bad[idx] = f64::INFINITY;
        assert_eq!(tcone::compute(3, &bad, 64), Err(-2), "Inf at slot {idx}");
        bad[idx] = f64::NEG_INFINITY;
        assert_eq!(tcone::compute(3, &bad, 64), Err(-2), "-Inf at slot {idx}");
    }

    // Overflowing computed coordinates refused.
    let overflow_r1 = pack(
        [0.0, 0.0, 0.0],
        [f64::MAX, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        0.0,
        0.0,
    );
    assert_eq!(tcone::compute(1, &overflow_r1, 64), Err(-2));

    let overflow_top = pack(
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        [0.0, 0.0, f64::MAX],
        3.0,
        2.0,
    );
    assert_eq!(tcone::compute(3, &overflow_top, 64), Err(-2));
}

#[test]
fn c_abi_two_pass_size_query_and_transactional_guarantees() {
    let data = pack(
        [0.0, 0.0, 0.0],
        [1.0, 0.0, -4.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        -4.0,
    );
    let expected_rows = tcone::compute(3, &data, 64).unwrap();
    // 65 + 65 + 2*4 = 138 points -> 414 f64 values, 6 rows, 7 offsets.
    let want_meta = TruncatedConePreviewMetaV1 {
        values: 414,
        rows: 6,
        offsets_len: 7,
    };
    let sentinel_meta = TruncatedConePreviewMetaV1 {
        values: 999,
        rows: 888,
        offsets_len: 777,
    };

    unsafe {
        // 1. Size query with null output buffers and zero capacities returns -3 and publishes meta.
        let mut meta = sentinel_meta;
        let status = tcone::narwhal_pure_core_preview_truncatedcone_v1(
            3,
            data.as_ptr(),
            data.len(),
            64,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        );
        assert_eq!(status, -3);
        assert_eq!(meta, want_meta);

        // 2. Undersized positions buffer leaves both outputs untouched and publishes meta.
        let mut pos_buf = vec![123.5_f64; want_meta.values];
        let mut off_buf = vec![42_usize; want_meta.offsets_len];
        meta = sentinel_meta;
        let status = tcone::narwhal_pure_core_preview_truncatedcone_v1(
            3,
            data.as_ptr(),
            data.len(),
            64,
            pos_buf.as_mut_ptr(),
            want_meta.values - 1,
            off_buf.as_mut_ptr(),
            want_meta.offsets_len,
            &mut meta,
        );
        assert_eq!(status, -3);
        assert_eq!(meta, want_meta);
        assert!(pos_buf.iter().all(|&v| v == 123.5));
        assert!(off_buf.iter().all(|&v| v == 42));

        // 3. Undersized offsets buffer leaves both outputs untouched and publishes meta.
        meta = sentinel_meta;
        let status = tcone::narwhal_pure_core_preview_truncatedcone_v1(
            3,
            data.as_ptr(),
            data.len(),
            64,
            pos_buf.as_mut_ptr(),
            want_meta.values,
            off_buf.as_mut_ptr(),
            want_meta.offsets_len - 1,
            &mut meta,
        );
        assert_eq!(status, -3);
        assert_eq!(meta, want_meta);
        assert!(pos_buf.iter().all(|&v| v == 123.5));
        assert!(off_buf.iter().all(|&v| v == 42));

        // 4. Invalid input (-2) leaves outputs AND metadata untouched.
        let mut bad = data;
        bad[15] = f64::NAN;
        meta = sentinel_meta;
        let status = tcone::narwhal_pure_core_preview_truncatedcone_v1(
            3,
            bad.as_ptr(),
            bad.len(),
            64,
            pos_buf.as_mut_ptr(),
            want_meta.values,
            off_buf.as_mut_ptr(),
            want_meta.offsets_len,
            &mut meta,
        );
        assert_eq!(status, -2);
        assert_eq!(meta, sentinel_meta);
        assert!(pos_buf.iter().all(|&v| v == 123.5));
        assert!(off_buf.iter().all(|&v| v == 42));

        // 5. Resource excess capacity (-2) leaves outputs and metadata untouched.
        let status = tcone::narwhal_pure_core_preview_truncatedcone_v1(
            3,
            data.as_ptr(),
            data.len(),
            64,
            pos_buf.as_mut_ptr(),
            MAX_POSITIONS_CAPACITY + 1,
            off_buf.as_mut_ptr(),
            want_meta.offsets_len,
            &mut meta,
        );
        assert_eq!(status, -2);
        assert_eq!(meta, sentinel_meta);

        let status = tcone::narwhal_pure_core_preview_truncatedcone_v1(
            3,
            data.as_ptr(),
            data.len(),
            64,
            pos_buf.as_mut_ptr(),
            want_meta.values,
            off_buf.as_mut_ptr(),
            MAX_OFFSETS_CAPACITY + 1,
            &mut meta,
        );
        assert_eq!(status, -2);
        assert_eq!(meta, sentinel_meta);

        // 6. Full success write matches compute() bit-for-bit.
        let status = tcone::narwhal_pure_core_preview_truncatedcone_v1(
            3,
            data.as_ptr(),
            data.len(),
            64,
            pos_buf.as_mut_ptr(),
            pos_buf.len(),
            off_buf.as_mut_ptr(),
            off_buf.len(),
            &mut meta,
        );
        assert_eq!(status, 0);
        assert_eq!(meta, want_meta);
        assert_eq!(off_buf, vec![0, 65, 130, 132, 134, 136, 138]);
        let mut decoded = Vec::new();
        for i in 0..meta.rows {
            let mut row = Vec::new();
            for p_idx in off_buf[i]..off_buf[i + 1] {
                row.push([
                    pos_buf[p_idx * 3],
                    pos_buf[p_idx * 3 + 1],
                    pos_buf[p_idx * 3 + 2],
                ]);
            }
            decoded.push(row);
        }
        assert_eq!(decoded, expected_rows);

        // 7. Empty stage result succeeds with null outputs and 0 capacities.
        let empty = pack(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            WORLD_X,
            WORLD_Y,
            WORLD_Z,
            0.0,
            0.0,
        );
        meta = sentinel_meta;
        let status = tcone::narwhal_pure_core_preview_truncatedcone_v1(
            1,
            empty.as_ptr(),
            empty.len(),
            64,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        );
        assert_eq!(status, 0);
        assert_eq!(
            meta,
            TruncatedConePreviewMetaV1 {
                values: 0,
                rows: 0,
                offsets_len: 0,
            }
        );
    }
}

#[test]
fn c_abi_pointer_alignment_and_aliasing_refusals() {
    let data = pack(
        [0.0, 0.0, 0.0],
        [1.0, 0.0, -4.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        -4.0,
    );
    let mut pos = vec![77.0_f64; 512];
    let mut off = vec![55_usize; 16];
    let sentinel = TruncatedConePreviewMetaV1 {
        values: 11,
        rows: 22,
        offsets_len: 33,
    };
    let mut meta = sentinel;

    unsafe {
        // Null pointers.
        assert_eq!(
            tcone::narwhal_pure_core_preview_truncatedcone_v1(
                3,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                std::ptr::null_mut(),
            ),
            -1
        );
        assert_eq!(
            tcone::narwhal_pure_core_preview_truncatedcone_v1(
                3,
                std::ptr::null(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            -1
        );
        assert_eq!(
            tcone::narwhal_pure_core_preview_truncatedcone_v1(
                3,
                data.as_ptr(),
                data.len(),
                64,
                std::ptr::null_mut(),
                10,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            -1
        );
        assert_eq!(
            tcone::narwhal_pure_core_preview_truncatedcone_v1(
                3,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                pos.len(),
                std::ptr::null_mut(),
                7,
                &mut meta,
            ),
            -1
        );

        // Misaligned pointers.
        let mut raw_bytes = [0_u8; 64];
        let misaligned_meta = raw_bytes.as_mut_ptr().add(1) as *mut TruncatedConePreviewMetaV1;
        assert_eq!(
            tcone::narwhal_pure_core_preview_truncatedcone_v1(
                3,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                misaligned_meta,
            ),
            -1
        );
        let misaligned_pos = raw_bytes.as_mut_ptr().add(1) as *mut f64;
        assert_eq!(
            tcone::narwhal_pure_core_preview_truncatedcone_v1(
                3,
                data.as_ptr(),
                data.len(),
                64,
                misaligned_pos,
                4,
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            -1
        );

        // Aliasing: positions overlaps data.
        assert_eq!(
            tcone::narwhal_pure_core_preview_truncatedcone_v1(
                3,
                data.as_ptr(),
                data.len(),
                64,
                data.as_ptr() as *mut f64,
                data.len(),
                off.as_mut_ptr(),
                off.len(),
                &mut meta,
            ),
            -1
        );
        // Aliasing: row_offsets overlaps positions.
        assert_eq!(
            tcone::narwhal_pure_core_preview_truncatedcone_v1(
                3,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                pos.len(),
                pos.as_mut_ptr() as *mut usize,
                8,
                &mut meta,
            ),
            -1
        );
        // Aliasing: metadata overlaps positions.
        assert_eq!(
            tcone::narwhal_pure_core_preview_truncatedcone_v1(
                3,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                pos.as_mut_ptr() as *mut TruncatedConePreviewMetaV1,
            ),
            -1
        );
        // Aliasing: metadata overlaps data.
        assert_eq!(
            tcone::narwhal_pure_core_preview_truncatedcone_v1(
                3,
                data.as_ptr(),
                data.len(),
                64,
                pos.as_mut_ptr(),
                pos.len(),
                off.as_mut_ptr(),
                off.len(),
                data.as_ptr() as *mut TruncatedConePreviewMetaV1,
            ),
            -1
        );
        assert_eq!(meta, sentinel);
        assert!(pos.iter().all(|&v| v == 77.0));
        assert!(off.iter().all(|&v| v == 55));
    }
}

#[test]
fn c_abi_uninitialized_maybeuninit_outputs_and_sentinel_controls() {
    use std::mem::MaybeUninit;

    let data = pack(
        [0.0, 0.0, 0.0],
        [1.0, 0.0, -4.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        -4.0,
    );
    let expected_rows = tcone::compute(3, &data, 64).unwrap();
    let want_meta = TruncatedConePreviewMetaV1 {
        values: 414,
        rows: 6,
        offsets_len: 7,
    };

    unsafe {
        // 1. Uninitialized MaybeUninit metadata on size query (-3).
        let mut uninit_meta = MaybeUninit::<TruncatedConePreviewMetaV1>::uninit();
        let status = tcone::narwhal_pure_core_preview_truncatedcone_v1(
            3,
            data.as_ptr(),
            data.len(),
            64,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            uninit_meta.as_mut_ptr(),
        );
        assert_eq!(status, -3);
        assert_eq!(uninit_meta.assume_init(), want_meta);

        // 2. Uninitialized MaybeUninit positions, row_offsets, and metadata on success (0).
        let mut uninit_pos = [MaybeUninit::<f64>::uninit(); 512];
        let mut uninit_off = [MaybeUninit::<usize>::uninit(); 16];
        let mut uninit_meta2 = MaybeUninit::<TruncatedConePreviewMetaV1>::uninit();
        let status = tcone::narwhal_pure_core_preview_truncatedcone_v1(
            3,
            data.as_ptr(),
            data.len(),
            64,
            uninit_pos.as_mut_ptr().cast::<f64>(),
            uninit_pos.len(),
            uninit_off.as_mut_ptr().cast::<usize>(),
            uninit_off.len(),
            uninit_meta2.as_mut_ptr(),
        );
        assert_eq!(status, 0);
        let got_meta = uninit_meta2.assume_init();
        assert_eq!(got_meta, want_meta);

        let pos_vals: Vec<f64> = uninit_pos[..got_meta.values]
            .iter()
            .map(|slot| slot.assume_init())
            .collect();
        let off_vals: Vec<usize> = uninit_off[..got_meta.offsets_len]
            .iter()
            .map(|slot| slot.assume_init())
            .collect();
        assert_eq!(off_vals, vec![0, 65, 130, 132, 134, 136, 138]);
        let mut decoded = Vec::new();
        for i in 0..got_meta.rows {
            let mut row = Vec::new();
            for p_idx in off_vals[i]..off_vals[i + 1] {
                row.push([
                    pos_vals[p_idx * 3],
                    pos_vals[p_idx * 3 + 1],
                    pos_vals[p_idx * 3 + 2],
                ]);
            }
            decoded.push(row);
        }
        assert_eq!(decoded, expected_rows);

        // 3. Short-buffer (-3) and error (-2 / -1) sentinel preservation controls.
        let mut pos_sentinel = vec![-987.25_f64; want_meta.values];
        let mut off_sentinel = vec![123_456_usize; want_meta.offsets_len];
        let meta_sentinel = TruncatedConePreviewMetaV1 {
            values: 31,
            rows: 32,
            offsets_len: 33,
        };
        let mut meta = meta_sentinel;

        // Short positions buffer: -3 publishes required meta and leaves buffers untouched.
        let status = tcone::narwhal_pure_core_preview_truncatedcone_v1(
            3,
            data.as_ptr(),
            data.len(),
            64,
            pos_sentinel.as_mut_ptr(),
            want_meta.values - 1,
            off_sentinel.as_mut_ptr(),
            want_meta.offsets_len,
            &mut meta,
        );
        assert_eq!(status, -3);
        assert_eq!(meta, want_meta);
        assert!(pos_sentinel.iter().all(|&v| v == -987.25));
        assert!(off_sentinel.iter().all(|&v| v == 123_456));

        // Domain error (-2): leaves outputs and metadata at sentinels.
        meta = meta_sentinel;
        let status = tcone::narwhal_pure_core_preview_truncatedcone_v1(
            99,
            data.as_ptr(),
            data.len(),
            64,
            pos_sentinel.as_mut_ptr(),
            pos_sentinel.len(),
            off_sentinel.as_mut_ptr(),
            off_sentinel.len(),
            &mut meta,
        );
        assert_eq!(status, -2);
        assert_eq!(meta, meta_sentinel);
        assert!(pos_sentinel.iter().all(|&v| v == -987.25));
        assert!(off_sentinel.iter().all(|&v| v == 123_456));

        // Pointer/overlap error (-1): leaves outputs and metadata at sentinels.
        meta = meta_sentinel;
        let status = tcone::narwhal_pure_core_preview_truncatedcone_v1(
            3,
            data.as_ptr(),
            data.len(),
            64,
            pos_sentinel.as_mut_ptr(),
            pos_sentinel.len(),
            pos_sentinel.as_mut_ptr().cast::<usize>(),
            8,
            &mut meta,
        );
        assert_eq!(status, -1);
        assert_eq!(meta, meta_sentinel);
        assert!(pos_sentinel.iter().all(|&v| v == -987.25));
        assert!(off_sentinel.iter().all(|&v| v == 123_456));
    }
}
