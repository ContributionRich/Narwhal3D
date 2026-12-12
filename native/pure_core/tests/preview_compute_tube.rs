//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, signed-height, empty-stage, refusal, and
//! transactional C ABI tests for `preview_compute_tube`.

use narwhal_pure_core::preview_compute_tube::{
    narwhal_pure_core_preview_tube_v1, tube_preview, TubePreviewMetadata, MAX_TUBE_OFFSETS,
    MAX_TUBE_SEGMENTS, MAX_TUBE_VALUES,
};

const WORLD_X: [f64; 3] = [1.0, 0.0, 0.0];
const WORLD_Y: [f64; 3] = [0.0, 1.0, 0.0];
const WORLD_Z: [f64; 3] = [0.0, 0.0, 1.0];

fn pack(
    center: [f64; 3],
    u: [f64; 3],
    v: [f64; 3],
    z: [f64; 3],
    cursor: [f64; 3],
    r1: f64,
    r2: f64,
) -> [f64; 17] {
    [
        center[0], center[1], center[2], u[0], u[1], u[2], v[0], v[1], v[2], z[0], z[1], z[2],
        cursor[0], cursor[1], cursor[2], r1, r2,
    ]
}

fn assert_point_close(actual: [f64; 3], expected: [f64; 3], tol: f64, label: &str) {
    for k in 0..3 {
        let diff = (actual[k] - expected[k]).abs();
        assert!(
            diff <= tol,
            "{label}: axis {k} actual={} expected={} diff={diff} > {tol}",
            actual[k],
            expected[k]
        );
    }
}

#[test]
fn literal_control_world_xy_signed_negative_height_12_rows() {
    // Issue #738 independent literal control:
    // world XY args=[(0,0,0), 3, 1], cursor=(8,7,-2) ->
    // outer/inner base rows, outer/inner top rows at z=-2, then 8 cardinal connectors (12 rows).
    let d = pack(
        [0.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        [8.0, 7.0, -2.0],
        3.0,
        1.0,
    );
    let rows = tube_preview(&d, 64, 3).expect("stage 3 valid tube");
    assert_eq!(rows.len(), 12);

    // Ring lengths: 65 points (0..=64) each for base/top outer/inner.
    for row in &rows[..4] {
        assert_eq!(row.len(), 65);
    }
    // Connector lengths: 2 points each.
    for row in &rows[4..] {
        assert_eq!(row.len(), 2);
    }

    // Exact cardinal endpoints on base rings (z = 0) and top rings (z = -2).
    assert_eq!(rows[0][0], [3.0, 0.0, 0.0]);
    assert_eq!(rows[1][0], [1.0, 0.0, 0.0]);
    assert_eq!(rows[2][0], [3.0, 0.0, -2.0]);
    assert_eq!(rows[3][0], [1.0, 0.0, -2.0]);

    // Check all base ring points lie on z=0 with exact radii, and top rings on z=-2.
    for (idx, radius, z_val) in [
        (0usize, 3.0_f64, 0.0_f64),
        (1, 1.0, 0.0),
        (2, 3.0, -2.0),
        (3, 1.0, -2.0),
    ] {
        for p in &rows[idx] {
            assert_eq!(p[2], z_val);
            let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
            assert!(
                (r - radius).abs() <= 1e-12,
                "row {idx} radius {r} != {radius}"
            );
        }
    }

    // Exact first outer connector and first inner connector.
    assert_eq!(rows[4], vec![[3.0, 0.0, 0.0], [3.0, 0.0, -2.0]]);
    assert_eq!(rows[8], vec![[1.0, 0.0, 0.0], [1.0, 0.0, -2.0]]);

    // Remaining outer connectors (90, 180, 270 deg).
    assert_point_close(rows[5][0], [0.0, 3.0, 0.0], 1e-12, "outer +Y base");
    assert_point_close(rows[5][1], [0.0, 3.0, -2.0], 1e-12, "outer +Y top");
    assert_point_close(rows[6][0], [-3.0, 0.0, 0.0], 1e-12, "outer -X base");
    assert_point_close(rows[6][1], [-3.0, 0.0, -2.0], 1e-12, "outer -X top");
    assert_point_close(rows[7][0], [0.0, -3.0, 0.0], 1e-12, "outer -Y base");
    assert_point_close(rows[7][1], [0.0, -3.0, -2.0], 1e-12, "outer -Y top");

    // Remaining inner connectors (90, 180, 270 deg) must stay on radius 1 at both endpoints.
    assert_point_close(rows[9][0], [0.0, 1.0, 0.0], 1e-12, "inner +Y base");
    assert_point_close(rows[9][1], [0.0, 1.0, -2.0], 1e-12, "inner +Y top");
    assert_point_close(rows[10][0], [-1.0, 0.0, 0.0], 1e-12, "inner -X base");
    assert_point_close(rows[10][1], [-1.0, 0.0, -2.0], 1e-12, "inner -X top");
    assert_point_close(rows[11][0], [0.0, -1.0, 0.0], 1e-12, "inner -Y base");
    assert_point_close(rows[11][1], [0.0, -1.0, -2.0], 1e-12, "inner -Y top");
}

#[test]
fn literal_control_stage2_two_base_rings_only() {
    // Issue #738 independent literal control:
    // At args length 2, args=[(0,0,0), 3], cursor=(1,0,0), only the two base rings exist.
    let d = pack(
        [0.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        [1.0, 0.0, 0.0],
        3.0,
        0.0,
    );
    let rows = tube_preview(&d, 64, 2).expect("stage 2 valid tube");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].len(), 65);
    assert_eq!(rows[1].len(), 65);
    assert_eq!(rows[0][0], [3.0, 0.0, 0.0]);
    assert_eq!(rows[1][0], [1.0, 0.0, 0.0]);
}

#[test]
fn stage1_and_non_world_cplane_and_empty_stages() {
    // Stage 1: live outer ring sized from cursor distance.
    let d1 = pack(
        [1.0, 2.0, 3.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        [4.0, 6.0, 3.0],
        0.0,
        0.0,
    );
    let rows1 = tube_preview(&d1, 64, 1).expect("stage 1");
    assert_eq!(rows1.len(), 1);
    assert_eq!(rows1[0][0], [6.0, 2.0, 3.0]); // radius = hypot(3, 4) = 5

    // Stage 1 ordinary empty: cursor == center -> r1 = 0 -> empty preview (not error).
    let d_zero = pack(
        [1.0, 2.0, 3.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        [1.0, 2.0, 3.0],
        0.0,
        0.0,
    );
    assert_eq!(tube_preview(&d_zero, 64, 1), Ok(vec![]));

    // Stage 2 ordinary empty: r1 <= 0 -> empty preview.
    let d_r1_zero = pack(
        [0.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        [2.0, 0.0, 0.0],
        0.0,
        0.0,
    );
    assert_eq!(tube_preview(&d_r1_zero, 64, 2), Ok(vec![]));

    // Stage 2 with cursor at center (r2 == 0): only outer ring returned.
    let d_r2_zero = pack(
        [0.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        [0.0, 0.0, 0.0],
        3.0,
        0.0,
    );
    let rows_r2_zero = tube_preview(&d_r2_zero, 64, 2).expect("stage 2 r2=0");
    assert_eq!(rows_r2_zero.len(), 1);
    assert_eq!(rows_r2_zero[0][0], [3.0, 0.0, 0.0]);

    // Stage 3 with |height| <= 1e-12: only base rings returned.
    let d_flat = pack(
        [0.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        [5.0, 5.0, 1e-13],
        3.0,
        1.0,
    );
    let rows_flat = tube_preview(&d_flat, 64, 3).expect("stage 3 flat");
    assert_eq!(rows_flat.len(), 2);

    // Stage 3 with r2 <= 0 and positive height: outer base, outer top, 4 outer connectors (6 rows).
    let d_solid_wall = pack(
        [0.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        [0.0, 0.0, 4.0],
        3.0,
        0.0,
    );
    let rows_solid = tube_preview(&d_solid_wall, 64, 3).expect("stage 3 r2=0");
    assert_eq!(rows_solid.len(), 6);
    assert_eq!(rows_solid[2], vec![[3.0, 0.0, 0.0], [3.0, 0.0, 4.0]]);

    // Front CPlane (X = +X, Y = +Z, Z = -Y): height measured along -Y.
    let front_u = [1.0, 0.0, 0.0];
    let front_v = [0.0, 0.0, 1.0];
    let front_z = [0.0, -1.0, 0.0];
    let d_front = pack(
        [0.0, 0.0, 0.0],
        front_u,
        front_v,
        front_z,
        [0.0, -5.0, 0.0],
        3.0,
        1.0,
    );
    let rows_front = tube_preview(&d_front, 64, 3).expect("front cplane");
    assert_eq!(rows_front.len(), 12);
    // cursor=(0,-5,0) dot front_z=(0,-1,0) => height = +5 => top = (0,-5,0).
    assert_eq!(rows_front[4], vec![[3.0, 0.0, 0.0], [3.0, -5.0, 0.0]]);
    assert_eq!(rows_front[8], vec![[1.0, 0.0, 0.0], [1.0, -5.0, 0.0]]);
}

#[test]
fn refusal_malformed_unknown_stage_nonfinite_and_overflow() {
    let d = pack(
        [0.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        [8.0, 7.0, -2.0],
        3.0,
        1.0,
    );

    // Wrong input length.
    assert_eq!(tube_preview(&d[..16], 64, 3), Err(-2));
    assert_eq!(tube_preview(&[], 64, 1), Err(-2));

    // Unknown stages refused explicitly.
    assert_eq!(tube_preview(&d, 64, 0), Err(-2));
    assert_eq!(tube_preview(&d, 64, 4), Err(-2));
    assert_eq!(tube_preview(&d, 64, u32::MAX), Err(-2));

    // Out-of-bounds segment counts.
    for bad_n in [0, MAX_TUBE_SEGMENTS + 1, usize::MAX] {
        assert_eq!(tube_preview(&d, bad_n, 3), Err(-2));
    }

    // Nonfinite input coordinate.
    for idx in 0..17 {
        let mut bad = d;
        bad[idx] = f64::NAN;
        assert_eq!(tube_preview(&bad, 64, 3), Err(-2));
        bad[idx] = f64::INFINITY;
        assert_eq!(tube_preview(&bad, 64, 3), Err(-2));
    }

    // Overflowing computed coordinates.
    let huge = pack(
        [0.0, 0.0, 0.0],
        [f64::MAX, 0.0, 0.0],
        WORLD_Y,
        WORLD_Z,
        [0.0, 0.0, 1.0],
        f64::MAX,
        1.0,
    );
    assert_eq!(tube_preview(&huge, 64, 3), Err(-2));
}

#[test]
fn abi_size_query_transactional_capacity_and_pointer_safety() {
    unsafe {
        let d = pack(
            [0.0, 0.0, 0.0],
            WORLD_X,
            WORLD_Y,
            WORLD_Z,
            [8.0, 7.0, -2.0],
            3.0,
            1.0,
        );
        // Expected sizes for segments = 8:
        // 4 rings * 9 pts + 8 connectors * 2 pts = 52 pts -> 156 f64s, 12 rows, 13 offsets.
        let sentinel_meta = TubePreviewMetadata {
            values: 99,
            rows: 77,
            offsets: 55,
        };
        let mut meta = sentinel_meta;

        // 1. Two-pass size query with null output buffers and zero capacities -> -3, publishes meta.
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                d.as_ptr(),
                d.len(),
                8,
                3,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut meta,
            ),
            -3
        );
        assert_eq!(
            meta,
            TubePreviewMetadata {
                values: 156,
                rows: 12,
                offsets: 13,
            }
        );

        // 2. Undersized positions buffer (off by 1) -> -3, zero writes to positions or row_offsets.
        let mut pos = [123.0_f64; 156];
        let mut off = [888_usize; 13];
        meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                d.as_ptr(),
                d.len(),
                8,
                3,
                pos.as_mut_ptr(),
                155,
                off.as_mut_ptr(),
                13,
                &mut meta,
            ),
            -3
        );
        assert_eq!(pos, [123.0; 156]);
        assert_eq!(off, [888; 13]);
        assert_eq!(meta.values, 156);

        // 3. Undersized row_offsets buffer (off by 1) -> -3, zero writes to positions or row_offsets.
        meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                d.as_ptr(),
                d.len(),
                8,
                3,
                pos.as_mut_ptr(),
                156,
                off.as_mut_ptr(),
                12,
                &mut meta,
            ),
            -3
        );
        assert_eq!(pos, [123.0; 156]);
        assert_eq!(off, [888; 13]);
        assert_eq!(meta.offsets, 13);

        // 4. Non-finite input -> -2, zero writes to positions, row_offsets, or metadata.
        let mut bad = d;
        bad[15] = f64::NAN;
        meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                bad.as_ptr(),
                bad.len(),
                8,
                3,
                pos.as_mut_ptr(),
                156,
                off.as_mut_ptr(),
                13,
                &mut meta,
            ),
            -2
        );
        assert_eq!(pos, [123.0; 156]);
        assert_eq!(off, [888; 13]);
        assert_eq!(meta, sentinel_meta);

        // 5. Pointer/null/aliasing/misalignment/capacity-bound refusals -> -1 or -2, zero writes.
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                d.as_ptr(),
                d.len(),
                8,
                3,
                pos.as_mut_ptr(),
                156,
                off.as_mut_ptr(),
                13,
                std::ptr::null_mut(),
            ),
            -1
        );
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                std::ptr::null(),
                d.len(),
                8,
                3,
                pos.as_mut_ptr(),
                156,
                off.as_mut_ptr(),
                13,
                &mut meta,
            ),
            -1
        );
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                d.as_ptr(),
                d.len(),
                8,
                3,
                std::ptr::null_mut(),
                156,
                off.as_mut_ptr(),
                13,
                &mut meta,
            ),
            -1
        );
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                d.as_ptr(),
                d.len(),
                8,
                3,
                pos.as_mut_ptr(),
                156,
                std::ptr::null_mut(),
                13,
                &mut meta,
            ),
            -1
        );
        // Aliasing: positions overlaps data.
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                d.as_ptr(),
                d.len(),
                8,
                3,
                d.as_ptr() as *mut f64,
                17,
                off.as_mut_ptr(),
                13,
                &mut meta,
            ),
            -1
        );
        // Aliasing: row_offsets overlaps positions.
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                d.as_ptr(),
                d.len(),
                8,
                3,
                pos.as_mut_ptr(),
                156,
                pos.as_mut_ptr() as *mut usize,
                13,
                &mut meta,
            ),
            -1
        );
        // Misaligned metadata pointer.
        let mut raw_meta = [0_u64; 8];
        let misaligned_meta = (raw_meta.as_mut_ptr() as *mut u8).add(1) as *mut TubePreviewMetadata;
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                d.as_ptr(),
                d.len(),
                8,
                3,
                pos.as_mut_ptr(),
                156,
                off.as_mut_ptr(),
                13,
                misaligned_meta,
            ),
            -1
        );
        // Excessive capacity bounds -> -2.
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                d.as_ptr(),
                d.len(),
                8,
                3,
                pos.as_mut_ptr(),
                MAX_TUBE_VALUES + 1,
                off.as_mut_ptr(),
                13,
                &mut meta,
            ),
            -2
        );
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                d.as_ptr(),
                d.len(),
                8,
                3,
                pos.as_mut_ptr(),
                156,
                off.as_mut_ptr(),
                MAX_TUBE_OFFSETS + 1,
                &mut meta,
            ),
            -2
        );
        assert_eq!(pos, [123.0; 156]);
        assert_eq!(off, [888; 13]);
        assert_eq!(meta, sentinel_meta);

        // 6. Exact-sized success pass -> 0, offsets monotonic, values match.
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                d.as_ptr(),
                d.len(),
                8,
                3,
                pos.as_mut_ptr(),
                156,
                off.as_mut_ptr(),
                13,
                &mut meta,
            ),
            0
        );
        assert_eq!(
            meta,
            TubePreviewMetadata {
                values: 156,
                rows: 12,
                offsets: 13,
            }
        );
        assert_eq!(off, [0, 9, 18, 27, 36, 38, 40, 42, 44, 46, 48, 50, 52]);
        // First outer connector (row 4, point offset 36): [(3,0,0), (3,0,-2)].
        assert_eq!(&pos[36 * 3..38 * 3], &[3.0, 0.0, 0.0, 3.0, 0.0, -2.0]);
        // First inner connector (row 8, point offset 44): [(1,0,0), (1,0,-2)].
        assert_eq!(&pos[44 * 3..46 * 3], &[1.0, 0.0, 0.0, 1.0, 0.0, -2.0]);

        // 7. Ordinary empty stage succeeds with 0 and zero capacities.
        let d_empty = pack(
            [0.0, 0.0, 0.0],
            WORLD_X,
            WORLD_Y,
            WORLD_Z,
            [0.0, 0.0, 0.0],
            0.0,
            0.0,
        );
        assert_eq!(
            narwhal_pure_core_preview_tube_v1(
                d_empty.as_ptr(),
                d_empty.len(),
                8,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut meta,
            ),
            0
        );
        assert_eq!(meta, TubePreviewMetadata::default());
    }
}
