//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, refusal/error cases, and transactional C ABI
//! tests for `preview_compute_extrudesrf`.

use std::mem::MaybeUninit;

use narwhal_pure_core::preview_compute_extrudesrf::{
    compute_extrudesrf_packet, compute_extrudesrf_preview, narwhal_pure_core_preview_extrudesrf_v1,
    ExtrudeSrfPacketMetadata, Point, FLAG_BOTH_SIDES, MAX_INPUT_CORNERS, MAX_INPUT_EDGES,
    MAX_OUTPUT_ROWS, MAX_OUTPUT_VALUES,
};

fn planar_square_fixture() -> (Vec<Vec<Point>>, Vec<Point>) {
    let corners = vec![
        [0.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [2.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
    ];
    let edges = vec![
        vec![corners[0], corners[1]],
        vec![corners[1], corners[2]],
        vec![corners[2], corners[3]],
        vec![corners[3], corners[0]],
    ];
    (edges, corners)
}

fn flatten_edges(edges: &[Vec<Point>]) -> (Vec<f64>, Vec<usize>) {
    if edges.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut coords = Vec::new();
    let mut offsets = vec![0usize];
    let mut total = 0usize;
    for edge in edges {
        total += edge.len();
        offsets.push(total);
        for p in edge {
            coords.extend_from_slice(p);
        }
    }
    (coords, offsets)
}

fn flatten_points(points: &[Point]) -> Vec<f64> {
    let mut coords = Vec::with_capacity(points.len() * 3);
    for p in points {
        coords.extend_from_slice(p);
    }
    coords
}

#[test]
fn literal_control_planar_square_both_sides_negative_cursor() {
    let (edges, corners) = planar_square_fixture();
    let rows = compute_extrudesrf_preview(
        &edges,
        &corners,
        [0.0, 0.0, 1.0],
        [0.0, 0.0, 0.0],
        [9.0, 8.0, -3.0],
        true,
    )
    .expect("literal BothSides fixture must succeed");

    // 4 lower edges at z=+3, 4 upper edges at z=-3, 4 connectors from +3 to -3.
    assert_eq!(rows.len(), 12, "expected exactly 12 rows (no middle edges)");

    let expected_lower = vec![
        vec![[0.0, 0.0, 3.0], [2.0, 0.0, 3.0]],
        vec![[2.0, 0.0, 3.0], [2.0, 1.0, 3.0]],
        vec![[2.0, 1.0, 3.0], [0.0, 1.0, 3.0]],
        vec![[0.0, 1.0, 3.0], [0.0, 0.0, 3.0]],
    ];
    let expected_upper = vec![
        vec![[0.0, 0.0, -3.0], [2.0, 0.0, -3.0]],
        vec![[2.0, 0.0, -3.0], [2.0, 1.0, -3.0]],
        vec![[2.0, 1.0, -3.0], [0.0, 1.0, -3.0]],
        vec![[0.0, 1.0, -3.0], [0.0, 0.0, -3.0]],
    ];
    let expected_connectors = vec![
        vec![[0.0, 0.0, 3.0], [0.0, 0.0, -3.0]],
        vec![[2.0, 0.0, 3.0], [2.0, 0.0, -3.0]],
        vec![[2.0, 1.0, 3.0], [2.0, 1.0, -3.0]],
        vec![[0.0, 1.0, 3.0], [0.0, 1.0, -3.0]],
    ];

    assert_eq!(&rows[0..4], expected_lower.as_slice());
    assert_eq!(&rows[4..8], expected_upper.as_slice());
    assert_eq!(&rows[8..12], expected_connectors.as_slice());
    assert_eq!(rows[8], vec![[0.0, 0.0, 3.0], [0.0, 0.0, -3.0]]);

    // Ensure no extra original middle edges at z=0 remain.
    for row in &rows[0..8] {
        for p in row {
            assert_ne!(p[2], 0.0, "BothSides must not keep unshifted z=0 edges");
        }
    }
}

#[test]
fn single_sided_keeps_original_edges_and_connectors_from_zero() {
    let (edges, corners) = planar_square_fixture();
    let rows = compute_extrudesrf_preview(
        &edges,
        &corners,
        [0.0, 0.0, 1.0],
        [0.0, 0.0, 0.0],
        [9.0, 8.0, -3.0],
        false,
    )
    .expect("single-sided fixture must succeed");

    assert_eq!(rows.len(), 12);
    assert_eq!(&rows[0..4], edges.as_slice());
    assert_eq!(rows[4], vec![[0.0, 0.0, -3.0], [2.0, 0.0, -3.0]]);
    assert_eq!(rows[8], vec![[0.0, 0.0, 0.0], [0.0, 0.0, -3.0]]);
    assert_eq!(rows[11], vec![[0.0, 1.0, 0.0], [0.0, 1.0, -3.0]]);
}

#[test]
fn oblique_direction_nonzero_origin_and_multipoint_curved_edge() {
    // Unit direction (3/5, 4/5, 0), origin (1, 2, 3), cursor (4, 6, 99).
    // (cursor - origin) = (3, 4, 96); dot with (0.6, 0.8, 0) = 1.8 + 3.2 = 5.0.
    // Shift vector = 5.0 * (0.6, 0.8, 0) = (3.0, 4.0, 0.0).
    let edge = vec![[0.0, 0.0, 1.0], [1.0, 0.5, 1.0], [2.0, 0.0, 1.0]];
    let corners = vec![[0.0, 0.0, 1.0], [2.0, 0.0, 1.0]];
    let rows = compute_extrudesrf_preview(
        std::slice::from_ref(&edge),
        &corners,
        [0.6, 0.8, 0.0],
        [1.0, 2.0, 3.0],
        [4.0, 6.0, 99.0],
        true,
    )
    .expect("oblique multipoint fixture must succeed");

    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].len(), 3);
    assert_eq!(rows[1].len(), 3);

    let expected_lo = [[-3.0, -4.0, 1.0], [-2.0, -3.5, 1.0], [-1.0, -4.0, 1.0]];
    let expected_hi = [[3.0, 4.0, 1.0], [4.0, 4.5, 1.0], [5.0, 4.0, 1.0]];
    for (got, exp) in rows[0].iter().zip(expected_lo.iter()) {
        for k in 0..3 {
            assert!((got[k] - exp[k]).abs() <= 1e-12);
        }
    }
    for (got, exp) in rows[1].iter().zip(expected_hi.iter()) {
        for k in 0..3 {
            assert!((got[k] - exp[k]).abs() <= 1e-12);
        }
    }
    // First connector from (-3,-4,1) to (3,4,1)
    for k in 0..3 {
        assert!((rows[2][0][k] - expected_lo[0][k]).abs() <= 1e-12);
        assert!((rows[2][1][k] - expected_hi[0][k]).abs() <= 1e-12);
    }
}

#[test]
fn zero_distance_and_empty_stages() {
    let (edges, corners) = planar_square_fixture();

    // Below 1e-12 tolerance: returns only input edges, no connectors.
    let zero_rows = compute_extrudesrf_preview(
        &edges,
        &corners,
        [0.0, 0.0, 1.0],
        [0.0, 0.0, 0.0],
        [5.0, 7.0, 1e-13],
        true,
    )
    .expect("near-zero distance must return edges only");
    assert_eq!(zero_rows, edges);

    // Above 1e-12 tolerance: full 12 rows.
    let nonzero_rows = compute_extrudesrf_preview(
        &edges,
        &corners,
        [0.0, 0.0, 1.0],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1e-11],
        false,
    )
    .expect("above tolerance must extrude");
    assert_eq!(nonzero_rows.len(), 12);

    // Empty edges and empty corners -> empty output (0 rows).
    let empty_rows = compute_extrudesrf_preview(
        &[],
        &[],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 5.0],
        false,
    )
    .expect("empty stage must succeed with 0 rows");
    assert!(empty_rows.is_empty());

    // Edges without corners -> 2 * edges rows.
    let no_corners = compute_extrudesrf_preview(
        &edges,
        &[],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 2.0],
        false,
    )
    .expect("edges without corners must succeed");
    assert_eq!(no_corners.len(), 8);

    // Empty edge_offsets [0] with empty edge_coords is also valid.
    let params = [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0];
    let zero_edges = compute_extrudesrf_packet(&[], &[0], &[], &params, 0)
        .expect("single zero offset with empty coords is valid");
    assert!(zero_edges.is_empty());
}

#[test]
fn malformed_nonfinite_unknown_flags_and_overflow_refusals() {
    let (edges, corners) = planar_square_fixture();
    let (edge_coords, edge_offsets) = flatten_edges(&edges);
    let corner_coords = flatten_points(&corners);
    let params = [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 3.0];

    // Unknown flag bits rejected.
    assert_eq!(
        compute_extrudesrf_packet(&edge_coords, &edge_offsets, &corner_coords, &params, 2),
        Err(-2)
    );
    assert_eq!(
        compute_extrudesrf_packet(
            &edge_coords,
            &edge_offsets,
            &corner_coords,
            &params,
            u32::MAX
        ),
        Err(-2)
    );

    // Wrong params length.
    assert_eq!(
        compute_extrudesrf_packet(&edge_coords, &edge_offsets, &corner_coords, &params[..8], 0),
        Err(-2)
    );

    // Nonfinite params / edge_coords / corner_coords.
    let mut bad_params = params;
    bad_params[8] = f64::NAN;
    assert_eq!(
        compute_extrudesrf_packet(&edge_coords, &edge_offsets, &corner_coords, &bad_params, 0),
        Err(-2)
    );
    let mut bad_edges = edge_coords.clone();
    bad_edges[2] = f64::INFINITY;
    assert_eq!(
        compute_extrudesrf_packet(&bad_edges, &edge_offsets, &corner_coords, &params, 0),
        Err(-2)
    );
    let mut bad_corners = corner_coords.clone();
    bad_corners[0] = f64::NEG_INFINITY;
    assert_eq!(
        compute_extrudesrf_packet(&edge_coords, &edge_offsets, &bad_corners, &params, 0),
        Err(-2)
    );

    // Overflowing distance / shifted coordinate.
    let huge_params = [1.0, 0.0, 0.0, -f64::MAX, 0.0, 0.0, f64::MAX, 0.0, 0.0];
    assert_eq!(
        compute_extrudesrf_packet(&edge_coords, &edge_offsets, &corner_coords, &huge_params, 0),
        Err(-2)
    );

    // Malformed edge_offsets.
    assert_eq!(
        compute_extrudesrf_packet(&edge_coords, &[1, 3, 5, 7, 9], &corner_coords, &params, 0),
        Err(-2)
    );
    assert_eq!(
        compute_extrudesrf_packet(&edge_coords, &[0, 4, 2, 6, 8], &corner_coords, &params, 0),
        Err(-2)
    );
    assert_eq!(
        compute_extrudesrf_packet(&edge_coords[..3], &[0, 1], &corner_coords, &params, 0),
        Err(-2)
    );
    assert_eq!(
        compute_extrudesrf_packet(&edge_coords, &[], &corner_coords, &params, 0),
        Err(-2)
    );
    assert_eq!(
        compute_extrudesrf_packet(
            &edge_coords[..edge_coords.len() - 3],
            &edge_offsets,
            &corner_coords,
            &params,
            0
        ),
        Err(-2)
    );

    // Corner coords length not multiple of 3.
    assert_eq!(
        compute_extrudesrf_packet(&edge_coords, &edge_offsets, &[0.0, 1.0], &params, 0),
        Err(-2)
    );
}

#[test]
fn c_abi_two_pass_transactional_and_pointer_safety() {
    let (edges, corners) = planar_square_fixture();
    let (edge_coords, edge_offsets) = flatten_edges(&edges);
    let corner_coords = flatten_points(&corners);
    let params = [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 9.0, 8.0, -3.0];

    let sentinel_meta = ExtrudeSrfPacketMetadata {
        values: 999,
        rows: 777,
    };
    let mut out_coords = [123.0_f64; 72];
    let mut out_offsets = [555_usize; 13];
    let mut meta = sentinel_meta;

    unsafe {
        // Pass 1: size query with null output pointers and zero caps -> -3, publishes exact sizes.
        let code = narwhal_pure_core_preview_extrudesrf_v1(
            edge_coords.as_ptr(),
            edge_coords.len(),
            edge_offsets.as_ptr(),
            edge_offsets.len(),
            corner_coords.as_ptr(),
            corner_coords.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        );
        assert_eq!(code, -3);
        assert_eq!(meta.rows, 12);
        assert_eq!(meta.values, 72);

        // Undersized coords cap (71) leaves output buffers untouched.
        meta = sentinel_meta;
        let code = narwhal_pure_core_preview_extrudesrf_v1(
            edge_coords.as_ptr(),
            edge_coords.len(),
            edge_offsets.as_ptr(),
            edge_offsets.len(),
            corner_coords.as_ptr(),
            corner_coords.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            out_coords.as_mut_ptr(),
            71,
            out_offsets.as_mut_ptr(),
            13,
            &mut meta,
        );
        assert_eq!(code, -3);
        assert_eq!(
            meta,
            ExtrudeSrfPacketMetadata {
                values: 72,
                rows: 12
            }
        );
        assert_eq!(out_coords, [123.0; 72]);
        assert_eq!(out_offsets, [555; 13]);

        // Undersized offsets cap (12) leaves output buffers untouched.
        meta = sentinel_meta;
        let code = narwhal_pure_core_preview_extrudesrf_v1(
            edge_coords.as_ptr(),
            edge_coords.len(),
            edge_offsets.as_ptr(),
            edge_offsets.len(),
            corner_coords.as_ptr(),
            corner_coords.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            out_coords.as_mut_ptr(),
            72,
            out_offsets.as_mut_ptr(),
            12,
            &mut meta,
        );
        assert_eq!(code, -3);
        assert_eq!(
            meta,
            ExtrudeSrfPacketMetadata {
                values: 72,
                rows: 12
            }
        );
        assert_eq!(out_coords, [123.0; 72]);
        assert_eq!(out_offsets, [555; 13]);

        // Pass 2: exact capacities -> 0, exact offsets and coordinates.
        meta = sentinel_meta;
        let code = narwhal_pure_core_preview_extrudesrf_v1(
            edge_coords.as_ptr(),
            edge_coords.len(),
            edge_offsets.as_ptr(),
            edge_offsets.len(),
            corner_coords.as_ptr(),
            corner_coords.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            out_coords.as_mut_ptr(),
            72,
            out_offsets.as_mut_ptr(),
            13,
            &mut meta,
        );
        assert_eq!(code, 0);
        assert_eq!(
            meta,
            ExtrudeSrfPacketMetadata {
                values: 72,
                rows: 12
            }
        );
        assert_eq!(out_offsets, [0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24]);
        // First row point 0 is (0, 0, 3), first connector (row 8) is [(0,0,3),(0,0,-3)].
        assert_eq!(&out_coords[0..3], &[0.0, 0.0, 3.0]);
        assert_eq!(
            &out_coords[16 * 3..18 * 3],
            &[0.0, 0.0, 3.0, 0.0, 0.0, -3.0]
        );

        // Empty stage succeeds on pass 1 with cap=0 and null outputs.
        meta = sentinel_meta;
        let code = narwhal_pure_core_preview_extrudesrf_v1(
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            params.as_ptr(),
            params.len(),
            0,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        );
        assert_eq!(code, 0);
        assert_eq!(meta, ExtrudeSrfPacketMetadata { values: 0, rows: 0 });

        // Reset sentinels for negative transactional tests.
        out_coords = [123.0; 72];
        out_offsets = [555; 13];
        meta = sentinel_meta;

        // Invalid input (-2) must not touch metadata or output buffers.
        let mut bad_params = params;
        bad_params[0] = f64::NAN;
        let code = narwhal_pure_core_preview_extrudesrf_v1(
            edge_coords.as_ptr(),
            edge_coords.len(),
            edge_offsets.as_ptr(),
            edge_offsets.len(),
            corner_coords.as_ptr(),
            corner_coords.len(),
            bad_params.as_ptr(),
            bad_params.len(),
            FLAG_BOTH_SIDES,
            out_coords.as_mut_ptr(),
            72,
            out_offsets.as_mut_ptr(),
            13,
            &mut meta,
        );
        assert_eq!(code, -2);
        assert_eq!(meta, sentinel_meta);
        assert_eq!(out_coords, [123.0; 72]);
        assert_eq!(out_offsets, [555; 13]);

        // Null metadata -> -1.
        assert_eq!(
            narwhal_pure_core_preview_extrudesrf_v1(
                edge_coords.as_ptr(),
                edge_coords.len(),
                edge_offsets.as_ptr(),
                edge_offsets.len(),
                corner_coords.as_ptr(),
                corner_coords.len(),
                params.as_ptr(),
                params.len(),
                FLAG_BOTH_SIDES,
                out_coords.as_mut_ptr(),
                72,
                out_offsets.as_mut_ptr(),
                13,
                std::ptr::null_mut(),
            ),
            -1
        );

        // Null params -> -1.
        assert_eq!(
            narwhal_pure_core_preview_extrudesrf_v1(
                edge_coords.as_ptr(),
                edge_coords.len(),
                edge_offsets.as_ptr(),
                edge_offsets.len(),
                corner_coords.as_ptr(),
                corner_coords.len(),
                std::ptr::null(),
                params.len(),
                FLAG_BOTH_SIDES,
                out_coords.as_mut_ptr(),
                72,
                out_offsets.as_mut_ptr(),
                13,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Null non-empty output buffer -> -1.
        assert_eq!(
            narwhal_pure_core_preview_extrudesrf_v1(
                edge_coords.as_ptr(),
                edge_coords.len(),
                edge_offsets.as_ptr(),
                edge_offsets.len(),
                corner_coords.as_ptr(),
                corner_coords.len(),
                params.as_ptr(),
                params.len(),
                FLAG_BOTH_SIDES,
                std::ptr::null_mut(),
                72,
                out_offsets.as_mut_ptr(),
                13,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Misaligned metadata pointer -> -1.
        let mut raw_meta = [0_usize; 4];
        let misaligned_meta =
            (raw_meta.as_mut_ptr() as *mut u8).add(1) as *mut ExtrudeSrfPacketMetadata;
        assert_eq!(
            narwhal_pure_core_preview_extrudesrf_v1(
                edge_coords.as_ptr(),
                edge_coords.len(),
                edge_offsets.as_ptr(),
                edge_offsets.len(),
                corner_coords.as_ptr(),
                corner_coords.len(),
                params.as_ptr(),
                params.len(),
                FLAG_BOTH_SIDES,
                out_coords.as_mut_ptr(),
                72,
                out_offsets.as_mut_ptr(),
                13,
                misaligned_meta,
            ),
            -1
        );

        // Aliasing: out_coords overlaps params -> -1.
        assert_eq!(
            narwhal_pure_core_preview_extrudesrf_v1(
                edge_coords.as_ptr(),
                edge_coords.len(),
                edge_offsets.as_ptr(),
                edge_offsets.len(),
                corner_coords.as_ptr(),
                corner_coords.len(),
                params.as_ptr(),
                params.len(),
                FLAG_BOTH_SIDES,
                params.as_ptr() as *mut f64,
                9,
                out_offsets.as_mut_ptr(),
                13,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Aliasing: out_coords overlaps out_row_offsets -> -1.
        assert_eq!(
            narwhal_pure_core_preview_extrudesrf_v1(
                edge_coords.as_ptr(),
                edge_coords.len(),
                edge_offsets.as_ptr(),
                edge_offsets.len(),
                corner_coords.as_ptr(),
                corner_coords.len(),
                params.as_ptr(),
                params.len(),
                FLAG_BOTH_SIDES,
                out_coords.as_mut_ptr(),
                72,
                out_coords.as_mut_ptr() as *mut usize,
                13,
                &mut meta,
            ),
            -1
        );
        assert_eq!(meta, sentinel_meta);

        // Aliasing: metadata overlaps out_coords -> -1.
        assert_eq!(
            narwhal_pure_core_preview_extrudesrf_v1(
                edge_coords.as_ptr(),
                edge_coords.len(),
                edge_offsets.as_ptr(),
                edge_offsets.len(),
                corner_coords.as_ptr(),
                corner_coords.len(),
                params.as_ptr(),
                params.len(),
                FLAG_BOTH_SIDES,
                out_coords.as_mut_ptr(),
                72,
                out_offsets.as_mut_ptr(),
                13,
                out_coords.as_mut_ptr() as *mut ExtrudeSrfPacketMetadata,
            ),
            -1
        );

        // Excessive capacity -> -2.
        assert_eq!(
            narwhal_pure_core_preview_extrudesrf_v1(
                edge_coords.as_ptr(),
                edge_coords.len(),
                edge_offsets.as_ptr(),
                edge_offsets.len(),
                corner_coords.as_ptr(),
                corner_coords.len(),
                params.as_ptr(),
                params.len(),
                FLAG_BOTH_SIDES,
                out_coords.as_mut_ptr(),
                MAX_OUTPUT_VALUES + 1,
                out_offsets.as_mut_ptr(),
                13,
                &mut meta,
            ),
            -2
        );
        assert_eq!(
            narwhal_pure_core_preview_extrudesrf_v1(
                edge_coords.as_ptr(),
                edge_coords.len(),
                edge_offsets.as_ptr(),
                edge_offsets.len(),
                corner_coords.as_ptr(),
                corner_coords.len(),
                params.as_ptr(),
                params.len(),
                FLAG_BOTH_SIDES,
                out_coords.as_mut_ptr(),
                72,
                out_offsets.as_mut_ptr(),
                MAX_OUTPUT_ROWS + 2,
                &mut meta,
            ),
            -2
        );
        // Excessive input lengths -> -2 (tested with valid non-null aligned dummy pointers).
        let dummy_f64 = 0.0_f64;
        let dummy_usize = 0_usize;
        assert_eq!(
            narwhal_pure_core_preview_extrudesrf_v1(
                &dummy_f64,
                0,
                &dummy_usize,
                MAX_INPUT_EDGES + 2,
                &dummy_f64,
                0,
                params.as_ptr(),
                params.len(),
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut meta,
            ),
            -2
        );
        assert_eq!(
            narwhal_pure_core_preview_extrudesrf_v1(
                &dummy_f64,
                0,
                &dummy_usize,
                0,
                &dummy_f64,
                (MAX_INPUT_CORNERS + 1) * 3,
                params.as_ptr(),
                params.len(),
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut meta,
            ),
            -2
        );
    }
}

#[test]
fn c_abi_accepts_uninit_outputs_and_preserves_short_and_error_sentinels() {
    let (edges, corners) = planar_square_fixture();
    let (edge_coords, edge_offsets) = flatten_edges(&edges);
    let corner_coords = flatten_points(&corners);
    let params = [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 9.0, 8.0, -3.0];

    unsafe {
        // 1. Uninitialized metadata on pass-1 capacity query (-3).
        let mut meta_uninit = MaybeUninit::<ExtrudeSrfPacketMetadata>::uninit();
        let code = narwhal_pure_core_preview_extrudesrf_v1(
            edge_coords.as_ptr(),
            edge_coords.len(),
            edge_offsets.as_ptr(),
            edge_offsets.len(),
            corner_coords.as_ptr(),
            corner_coords.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            meta_uninit.as_mut_ptr(),
        );
        assert_eq!(code, -3);
        let queried = meta_uninit.assume_init();
        assert_eq!(
            queried,
            ExtrudeSrfPacketMetadata {
                values: 72,
                rows: 12
            }
        );

        // 2. Uninitialized output storage (MaybeUninit::uninit) on pass-2 succeeds (0).
        // Trailing spare capacity holds distinct sentinels to verify no out-of-range writes.
        let mut out_coords = vec![MaybeUninit::<f64>::uninit(); 76];
        for (i, slot) in out_coords.iter_mut().enumerate().skip(72) {
            slot.write(900.0 + i as f64);
        }
        let mut out_offsets = vec![MaybeUninit::<usize>::uninit(); 15];
        for (i, slot) in out_offsets.iter_mut().enumerate().skip(13) {
            slot.write(8000 + i);
        }
        let mut meta2_uninit = MaybeUninit::<ExtrudeSrfPacketMetadata>::uninit();
        let code = narwhal_pure_core_preview_extrudesrf_v1(
            edge_coords.as_ptr(),
            edge_coords.len(),
            edge_offsets.as_ptr(),
            edge_offsets.len(),
            corner_coords.as_ptr(),
            corner_coords.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            out_coords.as_mut_ptr().cast::<f64>(),
            out_coords.len(),
            out_offsets.as_mut_ptr().cast::<usize>(),
            out_offsets.len(),
            meta2_uninit.as_mut_ptr(),
        );
        assert_eq!(code, 0);
        assert_eq!(meta2_uninit.assume_init(), queried);

        let coords_init: Vec<f64> = out_coords[..72].iter().map(|v| v.assume_init()).collect();
        let offsets_init: Vec<usize> = out_offsets[..13].iter().map(|v| v.assume_init()).collect();
        assert_eq!(
            offsets_init,
            vec![0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24]
        );
        assert_eq!(&coords_init[0..6], &[0.0, 0.0, 3.0, 2.0, 0.0, 3.0]);
        assert_eq!(
            &coords_init[16 * 3..18 * 3],
            &[0.0, 0.0, 3.0, 0.0, 0.0, -3.0]
        );
        for (i, slot) in out_coords.iter().enumerate().skip(72) {
            assert_eq!(slot.assume_init(), 900.0 + i as f64);
        }
        for (i, slot) in out_offsets.iter().enumerate().skip(13) {
            assert_eq!(slot.assume_init(), 8000 + i);
        }

        // 3. Short-buffer (-3) and error (-1, -2) sentinel controls.
        let mut sent_coords: Vec<f64> = (0..72).map(|i| 1000.0 + i as f64).collect();
        let mut sent_offsets: Vec<usize> = (0..13).map(|i| 5000 + i).collect();
        let sentinel_meta = ExtrudeSrfPacketMetadata {
            values: 0xDEAD,
            rows: 0xBEEF,
        };

        // Short coords cap -> -3: uninit metadata is initialized, output sentinels untouched.
        let mut short_meta = MaybeUninit::<ExtrudeSrfPacketMetadata>::uninit();
        let code = narwhal_pure_core_preview_extrudesrf_v1(
            edge_coords.as_ptr(),
            edge_coords.len(),
            edge_offsets.as_ptr(),
            edge_offsets.len(),
            corner_coords.as_ptr(),
            corner_coords.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            sent_coords.as_mut_ptr(),
            71,
            sent_offsets.as_mut_ptr(),
            13,
            short_meta.as_mut_ptr(),
        );
        assert_eq!(code, -3);
        assert_eq!(short_meta.assume_init(), queried);
        assert!(sent_coords
            .iter()
            .enumerate()
            .all(|(i, &v)| v == 1000.0 + i as f64));
        assert!(sent_offsets.iter().enumerate().all(|(i, &v)| v == 5000 + i));

        // Short offsets cap -> -3: metadata written, output sentinels untouched.
        let mut short_meta2 = MaybeUninit::<ExtrudeSrfPacketMetadata>::uninit();
        let code = narwhal_pure_core_preview_extrudesrf_v1(
            edge_coords.as_ptr(),
            edge_coords.len(),
            edge_offsets.as_ptr(),
            edge_offsets.len(),
            corner_coords.as_ptr(),
            corner_coords.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            sent_coords.as_mut_ptr(),
            72,
            sent_offsets.as_mut_ptr(),
            12,
            short_meta2.as_mut_ptr(),
        );
        assert_eq!(code, -3);
        assert_eq!(short_meta2.assume_init(), queried);
        assert!(sent_coords
            .iter()
            .enumerate()
            .all(|(i, &v)| v == 1000.0 + i as f64));
        assert!(sent_offsets.iter().enumerate().all(|(i, &v)| v == 5000 + i));

        // Error -1 (overlap) -> zero writes to metadata or output sentinels.
        let mut err_meta = sentinel_meta;
        let code = narwhal_pure_core_preview_extrudesrf_v1(
            edge_coords.as_ptr(),
            edge_coords.len(),
            edge_offsets.as_ptr(),
            edge_offsets.len(),
            corner_coords.as_ptr(),
            corner_coords.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            sent_coords.as_mut_ptr(),
            72,
            sent_coords.as_mut_ptr() as *mut usize,
            13,
            &mut err_meta,
        );
        assert_eq!(code, -1);
        assert_eq!(err_meta, sentinel_meta);
        assert!(sent_coords
            .iter()
            .enumerate()
            .all(|(i, &v)| v == 1000.0 + i as f64));

        // Error -2 (unknown flag) -> zero writes to metadata or output sentinels.
        let code = narwhal_pure_core_preview_extrudesrf_v1(
            edge_coords.as_ptr(),
            edge_coords.len(),
            edge_offsets.as_ptr(),
            edge_offsets.len(),
            corner_coords.as_ptr(),
            corner_coords.len(),
            params.as_ptr(),
            params.len(),
            0x40,
            sent_coords.as_mut_ptr(),
            72,
            sent_offsets.as_mut_ptr(),
            13,
            &mut err_meta,
        );
        assert_eq!(code, -2);
        assert_eq!(err_meta, sentinel_meta);
        assert!(sent_coords
            .iter()
            .enumerate()
            .all(|(i, &v)| v == 1000.0 + i as f64));
        assert!(sent_offsets.iter().enumerate().all(|(i, &v)| v == 5000 + i));
    }
}
