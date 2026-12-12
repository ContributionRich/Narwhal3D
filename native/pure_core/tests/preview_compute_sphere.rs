//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal-control, refusal, and C ABI transactional tests for
//! native Sphere latitude/meridian command preview (`preview_compute_sphere`).

use narwhal_pure_core::preview_compute_sphere::{
    compute_sphere_preview, narwhal_pure_core_preview_sphere_v1, SpherePreviewMetadata,
    SPHERE_PREVIEW_MAX_ROW_OFFSETS, SPHERE_PREVIEW_MAX_SEGMENTS, SPHERE_PREVIEW_MAX_VALUES,
    SPHERE_RADIUS_EXPLICIT, SPHERE_RADIUS_LIVE_CURSOR,
};

const EPS: f64 = 1e-12;

fn assert_point_close(actual: [f64; 3], expected: [f64; 3], label: &str) {
    for i in 0..3 {
        assert!(
            (actual[i] - expected[i]).abs() <= EPS,
            "{label}: axis {i} mismatch: got {:?}, expected {:?}",
            actual,
            expected
        );
    }
}

fn xy_data(center: [f64; 3], cursor: [f64; 3], explicit_radius: f64) -> [f64; 16] {
    [
        center[0],
        center[1],
        center[2],
        cursor[0],
        cursor[1],
        cursor[2],
        1.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        0.0,
        0.0,
        1.0,
        explicit_radius,
    ]
}

#[test]
fn independent_literal_controls_explicit_and_live_cursor() {
    let s2 = 2.0_f64.sqrt();
    let center = [1.0, 2.0, 3.0];

    let explicit_rows = compute_sphere_preview(
        &xy_data(center, [0.0, 0.0, 0.0], 2.0),
        64,
        SPHERE_RADIUS_EXPLICIT,
    )
    .expect("explicit radius=2 must succeed");

    let live_rows = compute_sphere_preview(
        &xy_data(center, [1.0, 2.0, 5.0], 0.0),
        64,
        SPHERE_RADIUS_LIVE_CURSOR,
    )
    .expect("live cursor=(1,2,5) gives radius=2 and must succeed");

    assert_eq!(
        explicit_rows, live_rows,
        "live cursor=(1,2,5) must match explicit radius=2"
    );

    let rows = explicit_rows;
    assert_eq!(rows.len(), 7, "Sphere preview must emit 7 wire rows");
    for (idx, row) in rows.iter().enumerate() {
        assert_eq!(
            row.len(),
            65,
            "row {idx} must have 65 samples for 64 segments"
        );
    }

    // Row 0: equator starts at (3, 2, 3) and closes back to (3, 2, 3).
    assert_eq!(rows[0][0], [3.0, 2.0, 3.0], "equator exact first point");
    assert_point_close(rows[0][64], [3.0, 2.0, 3.0], "equator closure");
    assert_point_close(rows[0][16], [1.0, 4.0, 3.0], "equator quarterpoint");

    // Rows 1 and 2: +/-45 degree latitude rings, centers (1, 2, 3 +/- sqrt(2)), radius sqrt(2).
    assert_point_close(
        rows[1][0],
        [1.0 + s2, 2.0, 3.0 + s2],
        "north latitude first",
    );
    assert_point_close(
        rows[1][16],
        [1.0, 2.0 + s2, 3.0 + s2],
        "north latitude quarterpoint",
    );
    assert_point_close(
        rows[1][32],
        [1.0 - s2, 2.0, 3.0 + s2],
        "north latitude antipode",
    );

    assert_point_close(
        rows[2][0],
        [1.0 + s2, 2.0, 3.0 - s2],
        "south latitude first",
    );
    assert_point_close(
        rows[2][16],
        [1.0, 2.0 + s2, 3.0 - s2],
        "south latitude quarterpoint",
    );
    assert_point_close(
        rows[2][32],
        [1.0 - s2, 2.0, 3.0 - s2],
        "south latitude antipode",
    );

    // Rows 3..7: four meridian great circles at k*pi/4 (k = 0..4).
    let expected_meridian_starts = [
        [3.0, 2.0, 3.0],
        [1.0 + s2, 2.0 + s2, 3.0],
        [1.0, 4.0, 3.0],
        [1.0 - s2, 2.0 + s2, 3.0],
    ];
    for (k, expected_start) in expected_meridian_starts.iter().enumerate() {
        let row = &rows[3 + k];
        assert_point_close(
            row[0],
            *expected_start,
            &format!("meridian {k} first point"),
        );
        assert_point_close(
            row[16],
            [1.0, 2.0, 5.0],
            &format!("meridian {k} north pole quarterpoint"),
        );
        assert_point_close(
            row[48],
            [1.0, 2.0, 1.0],
            &format!("meridian {k} south pole 3/4 point"),
        );
        assert_point_close(row[64], *expected_start, &format!("meridian {k} closure"));
    }

    // Every sample across all 7 rows lies on the sphere of radius 2 centered at (1, 2, 3).
    for (r_idx, row) in rows.iter().enumerate() {
        for (p_idx, p) in row.iter().enumerate() {
            let dx = p[0] - center[0];
            let dy = p[1] - center[1];
            let dz = p[2] - center[2];
            let dist = (dx * dx + dy * dy + dz * dz).sqrt();
            assert!(
                (dist - 2.0).abs() <= EPS,
                "row {r_idx} pt {p_idx} radius mismatch: {dist}"
            );
        }
    }
}

#[test]
fn non_xy_cplane_orients_latitudes_and_meridians() {
    // Front CPlane: X=(1,0,0), Y=(0,0,1), Z=(0,-1,0)
    let data = [
        0.0, 0.0, 0.0, // center
        0.0, 0.0, 0.0, // cursor
        1.0, 0.0, 0.0, // xaxis
        0.0, 0.0, 1.0, // yaxis
        0.0, -1.0, 0.0, // zaxis
        3.0, // explicit radius
    ];
    let rows = compute_sphere_preview(&data, 64, SPHERE_RADIUS_EXPLICIT)
        .expect("Front CPlane sphere must succeed");
    assert_eq!(rows.len(), 7);
    assert_point_close(rows[0][0], [3.0, 0.0, 0.0], "Front equator start");
    assert_point_close(rows[0][16], [0.0, 0.0, 3.0], "Front equator quarterpoint");
    // Meridians pass through the plane Z-axis poles (0, -3, 0) and (0, +3, 0).
    for k in 0..4 {
        assert_point_close(rows[3 + k][16], [0.0, -3.0, 0.0], "Front meridian pole");
    }
}

#[test]
fn empty_no_preview_stages_are_not_errors() {
    // Coincident cursor gives radius 0 -> ordinary empty stage.
    let zero_live = compute_sphere_preview(
        &xy_data([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], 5.0),
        64,
        SPHERE_RADIUS_LIVE_CURSOR,
    )
    .expect("zero live radius is ordinary no-preview stage");
    assert!(zero_live.is_empty());

    // Zero or negative explicit radius -> ordinary empty stage.
    for r in [0.0, -0.0, -2.5] {
        let rows = compute_sphere_preview(
            &xy_data([1.0, 2.0, 3.0], [4.0, 5.0, 6.0], r),
            64,
            SPHERE_RADIUS_EXPLICIT,
        )
        .expect("non-positive explicit radius is ordinary no-preview stage");
        assert!(rows.is_empty());
    }
}

#[test]
fn malformed_nonfinite_and_unsupported_inputs_are_refused() {
    let valid = xy_data([1.0, 2.0, 3.0], [1.0, 2.0, 5.0], 2.0);

    // Wrong slice length
    assert_eq!(
        compute_sphere_preview(&valid[..15], 64, SPHERE_RADIUS_EXPLICIT),
        Err(-2)
    );
    assert_eq!(
        compute_sphere_preview(&[], 64, SPHERE_RADIUS_EXPLICIT),
        Err(-2)
    );

    // Unknown radius_mode
    assert_eq!(compute_sphere_preview(&valid, 64, 2), Err(-2));
    assert_eq!(compute_sphere_preview(&valid, 64, u32::MAX), Err(-2));

    // Segment bounds
    assert_eq!(
        compute_sphere_preview(&valid, 0, SPHERE_RADIUS_EXPLICIT),
        Err(-2)
    );
    assert_eq!(
        compute_sphere_preview(
            &valid,
            SPHERE_PREVIEW_MAX_SEGMENTS + 1,
            SPHERE_RADIUS_EXPLICIT
        ),
        Err(-2)
    );

    // Nonfinite inputs (every slot)
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for slot in 0..16 {
            let mut d = valid;
            d[slot] = bad;
            assert_eq!(
                compute_sphere_preview(&d, 64, SPHERE_RADIUS_EXPLICIT),
                Err(-2),
                "slot {slot} with {bad} must fail"
            );
        }
    }

    // Overflowing cursor distance
    let huge = xy_data([0.0, 0.0, 0.0], [1e200, 1e200, 1e200], 0.0);
    assert_eq!(
        compute_sphere_preview(&huge, 64, SPHERE_RADIUS_LIVE_CURSOR),
        Err(-2)
    );
}

#[test]
fn abi_two_pass_transactional_and_safety_contract() {
    unsafe {
        let d = xy_data([1.0, 2.0, 3.0], [1.0, 2.0, 5.0], 2.0);
        let sentinel_meta = SpherePreviewMetadata {
            values: 777,
            rows: 888,
            row_offsets_len: 999,
        };
        let mut meta = sentinel_meta;

        // Pass 1: size query with null/zero output buffers -> -3 with exact required sizes.
        let status = narwhal_pure_core_preview_sphere_v1(
            d.as_ptr(),
            d.len(),
            64,
            SPHERE_RADIUS_EXPLICIT,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        );
        assert_eq!(status, -3);
        assert_eq!(
            meta,
            SpherePreviewMetadata {
                values: 7 * 65 * 3,
                rows: 7,
                row_offsets_len: 8,
            }
        );

        // Undersized positions buffer leaves buffers untouched and publishes metadata.
        let mut pos_small = vec![42.0_f64; meta.values];
        let mut off_buf = vec![99usize; meta.row_offsets_len];
        let mut meta_small = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_sphere_v1(
                d.as_ptr(),
                d.len(),
                64,
                SPHERE_RADIUS_EXPLICIT,
                pos_small.as_mut_ptr(),
                meta.values - 1,
                off_buf.as_mut_ptr(),
                off_buf.len(),
                &mut meta_small,
            ),
            -3
        );
        assert!(pos_small.iter().all(|&v| v == 42.0));
        assert!(off_buf.iter().all(|&v| v == 99));
        assert_eq!(meta_small, meta);

        // Undersized row_offsets buffer leaves buffers untouched and publishes metadata.
        let mut meta_off_small = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_sphere_v1(
                d.as_ptr(),
                d.len(),
                64,
                SPHERE_RADIUS_EXPLICIT,
                pos_small.as_mut_ptr(),
                pos_small.len(),
                off_buf.as_mut_ptr(),
                meta.row_offsets_len - 1,
                &mut meta_off_small,
            ),
            -3
        );
        assert!(pos_small.iter().all(|&v| v == 42.0));
        assert!(off_buf.iter().all(|&v| v == 99));
        assert_eq!(meta_off_small, meta);

        // Pass 2: exact capacity succeeds and fills flat positions + monotonic row offsets.
        let mut meta2 = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_sphere_v1(
                d.as_ptr(),
                d.len(),
                64,
                SPHERE_RADIUS_EXPLICIT,
                pos_small.as_mut_ptr(),
                pos_small.len(),
                off_buf.as_mut_ptr(),
                off_buf.len(),
                &mut meta2,
            ),
            0
        );
        assert_eq!(meta2, meta);
        assert_eq!(off_buf, vec![0, 65, 130, 195, 260, 325, 390, 455]);
        // Equator first point (3, 2, 3)
        assert_eq!(&pos_small[0..3], &[3.0, 2.0, 3.0]);
        // Second meridian (row 4, point offset 260) first point (1+sqrt(2), 2+sqrt(2), 3)
        let s2 = 2.0_f64.sqrt();
        let m1_start = off_buf[4] * 3;
        assert_point_close(
            [
                pos_small[m1_start],
                pos_small[m1_start + 1],
                pos_small[m1_start + 2],
            ],
            [1.0 + s2, 2.0 + s2, 3.0],
            "ABI second meridian first point",
        );

        // Empty stage via ABI: rows == 0, values == 0, row_offsets_len == 1, row_offsets == [0].
        let empty_d = xy_data([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], 0.0);
        let mut empty_off = [55usize; 2];
        let mut empty_meta = sentinel_meta;
        assert_eq!(
            narwhal_pure_core_preview_sphere_v1(
                empty_d.as_ptr(),
                empty_d.len(),
                64,
                SPHERE_RADIUS_LIVE_CURSOR,
                std::ptr::null_mut(),
                0,
                empty_off.as_mut_ptr(),
                1,
                &mut empty_meta,
            ),
            0
        );
        assert_eq!(
            empty_meta,
            SpherePreviewMetadata {
                values: 0,
                rows: 0,
                row_offsets_len: 1,
            }
        );
        assert_eq!(empty_off, [0, 55]);

        // Pointer, alignment, aliasing, and capacity-bound errors leave metadata/buffers untouched.
        let mut pos_guard = vec![11.0_f64; 16];
        let mut off_guard = vec![22usize; 8];
        let mut meta_guard = sentinel_meta;

        // Null metadata
        assert_eq!(
            narwhal_pure_core_preview_sphere_v1(
                d.as_ptr(),
                d.len(),
                64,
                SPHERE_RADIUS_EXPLICIT,
                pos_guard.as_mut_ptr(),
                pos_guard.len(),
                off_guard.as_mut_ptr(),
                off_guard.len(),
                std::ptr::null_mut(),
            ),
            -1
        );

        // Null data
        assert_eq!(
            narwhal_pure_core_preview_sphere_v1(
                std::ptr::null(),
                16,
                64,
                SPHERE_RADIUS_EXPLICIT,
                pos_guard.as_mut_ptr(),
                pos_guard.len(),
                off_guard.as_mut_ptr(),
                off_guard.len(),
                &mut meta_guard,
            ),
            -1
        );
        assert_eq!(meta_guard, sentinel_meta);

        // Null positions with non-zero cap
        assert_eq!(
            narwhal_pure_core_preview_sphere_v1(
                d.as_ptr(),
                d.len(),
                64,
                SPHERE_RADIUS_EXPLICIT,
                std::ptr::null_mut(),
                1,
                off_guard.as_mut_ptr(),
                off_guard.len(),
                &mut meta_guard,
            ),
            -1
        );
        assert_eq!(meta_guard, sentinel_meta);

        // Null row_offsets with non-zero cap
        assert_eq!(
            narwhal_pure_core_preview_sphere_v1(
                d.as_ptr(),
                d.len(),
                64,
                SPHERE_RADIUS_EXPLICIT,
                pos_guard.as_mut_ptr(),
                pos_guard.len(),
                std::ptr::null_mut(),
                1,
                &mut meta_guard,
            ),
            -1
        );
        assert_eq!(meta_guard, sentinel_meta);

        // Misaligned positions pointer
        let unaligned_pos = (pos_guard.as_mut_ptr() as *mut u8).add(1) as *mut f64;
        assert_eq!(
            narwhal_pure_core_preview_sphere_v1(
                d.as_ptr(),
                d.len(),
                64,
                SPHERE_RADIUS_EXPLICIT,
                unaligned_pos,
                1,
                off_guard.as_mut_ptr(),
                off_guard.len(),
                &mut meta_guard,
            ),
            -1
        );
        assert_eq!(meta_guard, sentinel_meta);

        // Aliasing: positions overlaps data
        let mut aliased = d;
        assert_eq!(
            narwhal_pure_core_preview_sphere_v1(
                aliased.as_ptr(),
                aliased.len(),
                64,
                SPHERE_RADIUS_EXPLICIT,
                aliased.as_mut_ptr(),
                16,
                off_guard.as_mut_ptr(),
                off_guard.len(),
                &mut meta_guard,
            ),
            -1
        );
        assert_eq!(meta_guard, sentinel_meta);

        // Aliasing: positions overlaps row_offsets
        assert_eq!(
            narwhal_pure_core_preview_sphere_v1(
                d.as_ptr(),
                d.len(),
                64,
                SPHERE_RADIUS_EXPLICIT,
                pos_guard.as_mut_ptr(),
                8,
                pos_guard.as_mut_ptr() as *mut usize,
                8,
                &mut meta_guard,
            ),
            -1
        );
        assert_eq!(meta_guard, sentinel_meta);

        // Excessive capacity bounds -> -2
        assert_eq!(
            narwhal_pure_core_preview_sphere_v1(
                d.as_ptr(),
                d.len(),
                64,
                SPHERE_RADIUS_EXPLICIT,
                pos_guard.as_mut_ptr(),
                SPHERE_PREVIEW_MAX_VALUES + 1,
                off_guard.as_mut_ptr(),
                off_guard.len(),
                &mut meta_guard,
            ),
            -2
        );
        assert_eq!(
            narwhal_pure_core_preview_sphere_v1(
                d.as_ptr(),
                d.len(),
                64,
                SPHERE_RADIUS_EXPLICIT,
                pos_guard.as_mut_ptr(),
                pos_guard.len(),
                off_guard.as_mut_ptr(),
                SPHERE_PREVIEW_MAX_ROW_OFFSETS + 1,
                &mut meta_guard,
            ),
            -2
        );
        assert_eq!(meta_guard, sentinel_meta);
        assert!(pos_guard.iter().all(|&v| v == 11.0));
        assert!(off_guard.iter().all(|&v| v == 22));
    }
}
