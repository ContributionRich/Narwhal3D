//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, refusal cases, and transactional C ABI tests
//! for `preview_compute_extrudecrv` (Issue #750).
mod portable;

use narwhal_pure_core::detmath::DetMath;

use narwhal_pure_core::preview_compute_extrudecrv::{
    compute_extrudecrv_packet, narwhal_pure_core_preview_extrudecrv_v1, ExtrudeCrvMetadata,
    FLAG_BOTH_SIDES, FLAG_DIR_PICK_BAND, FLAG_DIR_PICK_ONLY, MAX_OUTPUT_ROWS, MAX_OUTPUT_VALUES,
    MAX_PROFILES,
};

fn flatten_profiles(profiles: &[&[[f64; 3]]]) -> (Vec<f64>, Vec<usize>) {
    let mut coords = Vec::new();
    let mut offsets = vec![0usize];
    let mut count = 0usize;
    for profile in profiles {
        for pt in *profile {
            coords.extend_from_slice(pt);
        }
        count += profile.len();
        offsets.push(count);
    }
    (coords, offsets)
}

fn call_c_abi(
    coords: &[f64],
    offsets: &[usize],
    params: &[f64; 9],
    flags: u32,
) -> Result<Vec<Vec<[f64; 3]>>, i32> {
    let mut meta = ExtrudeCrvMetadata::default();
    let coords_ptr = if coords.is_empty() {
        std::ptr::null()
    } else {
        coords.as_ptr()
    };
    let offsets_ptr = if offsets.is_empty() {
        std::ptr::null()
    } else {
        offsets.as_ptr()
    };
    let status = unsafe {
        narwhal_pure_core_preview_extrudecrv_v1(
            coords_ptr,
            coords.len(),
            offsets_ptr,
            offsets.len(),
            params.as_ptr(),
            params.len(),
            flags,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    if status == 0 {
        assert_eq!(meta.rows, 0);
        assert_eq!(meta.values, 0);
        return Ok(Vec::new());
    }
    if status != -3 {
        return Err(status);
    }
    assert!(meta.rows > 0 && meta.rows <= MAX_OUTPUT_ROWS);
    assert!(meta.values > 0 && meta.values <= MAX_OUTPUT_VALUES && meta.values % 3 == 0);

    let mut out_coords = vec![f64::NAN; meta.values];
    let mut out_offsets = vec![usize::MAX; meta.rows + 1];
    let mut meta2 = ExtrudeCrvMetadata::default();
    let status2 = unsafe {
        narwhal_pure_core_preview_extrudecrv_v1(
            coords_ptr,
            coords.len(),
            offsets_ptr,
            offsets.len(),
            params.as_ptr(),
            params.len(),
            flags,
            out_coords.as_mut_ptr(),
            out_coords.len(),
            out_offsets.as_mut_ptr(),
            out_offsets.len(),
            &mut meta2,
        )
    };
    if status2 != 0 {
        return Err(status2);
    }
    assert_eq!(meta2, meta);
    assert_eq!(out_offsets[0], 0);
    assert_eq!(out_offsets[meta2.rows] * 3, meta2.values);

    let mut rows = Vec::with_capacity(meta2.rows);
    for w in out_offsets.windows(2) {
        assert!(w[0] <= w[1]);
        let mut row = Vec::with_capacity(w[1] - w[0]);
        for chunk in out_coords[w[0] * 3..w[1] * 3].chunks_exact(3) {
            row.push([chunk[0], chunk[1], chunk[2]]);
        }
        rows.push(row);
    }
    Ok(rows)
}

#[test]
fn literal_control_single_profile_both_sides() {
    let rect: [[f64; 3]; 5] = [
        [0.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [2.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0],
    ];
    let (coords, offsets) = flatten_profiles(&[&rect]);
    let params = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 8.0, 9.0, -2.0];

    let rows = compute_extrudecrv_packet(&coords, &offsets, &params, FLAG_BOTH_SIDES).unwrap();
    let abi_rows = call_c_abi(&coords, &offsets, &params, FLAG_BOTH_SIDES).unwrap();
    assert_eq!(rows, abi_rows);

    // Rows 0/1/2: original z=0, top z=-2, bottom z=+2; step=max(1, 5//8)=1 -> 5 connectors -> 8 rows.
    assert_eq!(rows.len(), 8);
    assert_eq!(rows[0], rect.to_vec());
    assert_eq!(
        rows[1],
        vec![
            [0.0, 0.0, -2.0],
            [2.0, 0.0, -2.0],
            [2.0, 1.0, -2.0],
            [0.0, 1.0, -2.0],
            [0.0, 0.0, -2.0],
        ]
    );
    assert_eq!(
        rows[2],
        vec![
            [0.0, 0.0, 2.0],
            [2.0, 0.0, 2.0],
            [2.0, 1.0, 2.0],
            [0.0, 1.0, 2.0],
            [0.0, 0.0, 2.0],
        ]
    );

    let expected_connectors = [
        vec![[0.0, 0.0, 2.0], [0.0, 0.0, -2.0]],
        vec![[2.0, 0.0, 2.0], [2.0, 0.0, -2.0]],
        vec![[2.0, 1.0, 2.0], [2.0, 1.0, -2.0]],
        vec![[0.0, 1.0, 2.0], [0.0, 1.0, -2.0]],
        vec![[0.0, 0.0, 2.0], [0.0, 0.0, -2.0]],
    ];
    for (idx, expected) in expected_connectors.iter().enumerate() {
        assert_eq!(
            &rows[3 + idx],
            expected,
            "BothSides connector {idx} must span bottom (+2) to top (-2)"
        );
    }
}

#[test]
fn disjoint_multi_profile_preserves_every_profile_both_and_one_sided() {
    let p1: [[f64; 3]; 5] = [
        [0.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [2.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0],
    ];
    let p2: [[f64; 3]; 4] = [
        [10.0, 0.0, 0.0],
        [12.0, 0.0, 0.0],
        [12.0, 2.0, 0.0],
        [10.0, 2.0, 0.0],
    ];
    let (coords, offsets) = flatten_profiles(&[&p1, &p2]);
    let params = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 8.0, 9.0, -2.0];

    // BothSides=true: p1 -> 8 rows, p2 -> 3 + 4 = 7 rows => 15 rows total.
    let both = call_c_abi(&coords, &offsets, &params, FLAG_BOTH_SIDES).unwrap();
    assert_eq!(both.len(), 15);
    assert_eq!(both[8], p2.to_vec());
    assert_eq!(
        both[9],
        vec![
            [10.0, 0.0, -2.0],
            [12.0, 0.0, -2.0],
            [12.0, 2.0, -2.0],
            [10.0, 2.0, -2.0],
        ]
    );
    assert_eq!(
        both[10],
        vec![
            [10.0, 0.0, 2.0],
            [12.0, 0.0, 2.0],
            [12.0, 2.0, 2.0],
            [10.0, 2.0, 2.0],
        ]
    );
    assert_eq!(both[11], vec![[10.0, 0.0, 2.0], [10.0, 0.0, -2.0]]);
    assert_eq!(both[14], vec![[10.0, 2.0, 2.0], [10.0, 2.0, -2.0]]);

    // BothSides=false: p1 -> 2 + 5 = 7 rows, p2 -> 2 + 4 = 6 rows => 13 rows total.
    let single = call_c_abi(&coords, &offsets, &params, 0).unwrap();
    assert_eq!(single.len(), 13);
    assert_eq!(single[0], p1.to_vec());
    assert_eq!(single[2], vec![[0.0, 0.0, 0.0], [0.0, 0.0, -2.0]]);
    assert_eq!(single[7], p2.to_vec());
    assert_eq!(single[9], vec![[10.0, 0.0, 0.0], [10.0, 0.0, -2.0]]);
    assert_eq!(single[12], vec![[10.0, 2.0, 0.0], [10.0, 2.0, -2.0]]);
}

#[test]
fn dense_profile_connector_stride_and_slanted_direction() {
    // 16-point profile -> step = 16 / 8 = 2 -> 8 connectors (indices 0, 2, ..., 14).
    let pts: Vec<[f64; 3]> = (0..16).map(|i| [i as f64, 0.0, 0.0]).collect();
    let (coords, offsets) = flatten_profiles(&[pts.as_slice()]);
    let inv_s2 = std::f64::consts::FRAC_1_SQRT_2;
    // origin = (3, 0, 0), direction = (1, 0, 1)/sqrt(2), cursor = (3, 0, 4)
    // height = 4/sqrt(2), shift = (2, 0, 2).
    let params = [3.0, 0.0, 0.0, inv_s2, 0.0, inv_s2, 3.0, 0.0, 4.0];
    let rows = call_c_abi(&coords, &offsets, &params, 0).unwrap();
    assert_eq!(rows.len(), 2 + 8);
    for (k, row) in rows[2..].iter().enumerate() {
        let i = (k * 2) as f64;
        assert_eq!(row.len(), 2);
        assert_eq!(row[0], [i, 0.0, 0.0]);
        assert!((row[1][0] - (i + 2.0)).abs() <= 1e-12);
        assert!(row[1][1].abs() <= 1e-12);
        assert!((row[1][2] - 2.0).abs() <= 1e-12);
    }
}

#[test]
fn direction_pick_and_empty_stages() {
    let p1 = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
    let p2 = [[0.0, 5.0, 0.0], [2.0, 5.0, 0.0]];
    let (coords, offsets) = flatten_profiles(&[&p1, &p2]);

    // Direction-pick profiles only (even if BothSides is set).
    let params_only = [0.0; 9];
    let only = call_c_abi(
        &coords,
        &offsets,
        &params_only,
        FLAG_DIR_PICK_ONLY | FLAG_BOTH_SIDES,
    )
    .unwrap();
    assert_eq!(only, vec![p1.to_vec(), p2.to_vec()]);

    // Direction-pick with rubber band base -> cursor.
    let params_band = [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 6.0];
    let band = call_c_abi(&coords, &offsets, &params_band, FLAG_DIR_PICK_BAND).unwrap();
    assert_eq!(
        band,
        vec![
            p1.to_vec(),
            p2.to_vec(),
            vec![[1.0, 1.0, 0.0], [1.0, 1.0, 6.0]],
        ]
    );

    // Zero height (cursor in origin plane) returns profiles only.
    let params_zero = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 5.0, 6.0, 0.0];
    let zero = call_c_abi(&coords, &offsets, &params_zero, FLAG_BOTH_SIDES).unwrap();
    assert_eq!(zero, vec![p1.to_vec(), p2.to_vec()]);

    // Empty profiles -> 0 rows, 0 values (both offsets=[] and offsets=[0]).
    assert_eq!(
        call_c_abi(&[], &[], &params_zero, 0).unwrap(),
        Vec::<Vec<[f64; 3]>>::new()
    );
    assert_eq!(
        call_c_abi(&[], &[0], &params_zero, 0).unwrap(),
        Vec::<Vec<[f64; 3]>>::new()
    );
}

#[test]
fn malformed_nonfinite_and_resource_refusals() {
    let p = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let (coords, offsets) = flatten_profiles(&[&p]);
    let valid_params = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 3.0];

    // Unknown or conflicting flags.
    assert_eq!(
        compute_extrudecrv_packet(&coords, &offsets, &valid_params, 8),
        Err(-2)
    );
    assert_eq!(
        compute_extrudecrv_packet(
            &coords,
            &offsets,
            &valid_params,
            FLAG_DIR_PICK_ONLY | FLAG_DIR_PICK_BAND
        ),
        Err(-2)
    );

    // Wrong params length.
    assert_eq!(
        compute_extrudecrv_packet(&coords, &offsets, &valid_params[..8], 0),
        Err(-2)
    );

    // Non-finite coords and params.
    let mut bad_coords = coords.clone();
    bad_coords[1] = f64::NAN;
    assert_eq!(
        compute_extrudecrv_packet(&bad_coords, &offsets, &valid_params, 0),
        Err(-2)
    );
    let mut bad_params = valid_params;
    bad_params[8] = f64::INFINITY;
    assert_eq!(
        compute_extrudecrv_packet(&coords, &offsets, &bad_params, 0),
        Err(-2)
    );

    // Overflow in shifted coordinates.
    let huge_params = [0.0, 0.0, 0.0, 0.0, 0.0, 1e308, 0.0, 0.0, 1e308];
    assert_eq!(
        compute_extrudecrv_packet(&coords, &offsets, &huge_params, 0),
        Err(-2)
    );

    // Malformed profile coords / offsets.
    assert_eq!(
        compute_extrudecrv_packet(&[0.0, 1.0], &[0, 1], &valid_params, 0),
        Err(-2)
    );
    assert_eq!(
        compute_extrudecrv_packet(&[0.0, 0.0, 0.0], &[0, 1], &valid_params, 0),
        Err(-2)
    );
    assert_eq!(
        compute_extrudecrv_packet(&coords, &[1, 2], &valid_params, 0),
        Err(-2)
    );
    assert_eq!(
        compute_extrudecrv_packet(&coords, &[0, 2, 1], &valid_params, 0),
        Err(-2)
    );
    assert_eq!(
        compute_extrudecrv_packet(&coords, &[], &valid_params, 0),
        Err(-2)
    );

    // Excess profile count.
    let too_many_offsets: Vec<usize> = (0..=(MAX_PROFILES + 1)).map(|i| i * 2).collect();
    let too_many_coords = vec![0.0; (MAX_PROFILES + 1) * 6];
    assert_eq!(
        compute_extrudecrv_packet(&too_many_coords, &too_many_offsets, &valid_params, 0),
        Err(-2)
    );
}

#[test]
fn c_abi_transactional_capacity_pointer_alignment_and_aliasing() {
    let rect: [[f64; 3]; 5] = [
        [0.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [2.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0],
    ];
    let (coords, offsets) = flatten_profiles(&[&rect]);
    let params = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 8.0, 9.0, -2.0];

    let mut out_coords = [123.0_f64; 75];
    let mut out_offsets = [999_usize; 9];
    let sentinel = ExtrudeCrvMetadata {
        values: 17,
        rows: 19,
    };

    unsafe {
        // Undersized out_coords_cap (74 < 75): returns -3, publishes metadata, no buffer writes.
        let mut meta = sentinel;
        let rc = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            out_coords.as_mut_ptr(),
            74,
            out_offsets.as_mut_ptr(),
            9,
            &mut meta,
        );
        assert_eq!(rc, -3);
        assert_eq!(
            meta,
            ExtrudeCrvMetadata {
                values: 75,
                rows: 8
            }
        );
        assert_eq!(out_coords, [123.0_f64; 75]);
        assert_eq!(out_offsets, [999_usize; 9]);

        // Undersized out_row_offsets_cap (8 < 9): returns -3, publishes metadata, no buffer writes.
        meta = sentinel;
        let rc = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            out_coords.as_mut_ptr(),
            75,
            out_offsets.as_mut_ptr(),
            8,
            &mut meta,
        );
        assert_eq!(rc, -3);
        assert_eq!(
            meta,
            ExtrudeCrvMetadata {
                values: 75,
                rows: 8
            }
        );
        assert_eq!(out_coords, [123.0_f64; 75]);
        assert_eq!(out_offsets, [999_usize; 9]);

        // Invalid input (-2) must not touch metadata or outputs.
        let mut bad_params = params;
        bad_params[0] = f64::NAN;
        meta = sentinel;
        let rc = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            bad_params.as_ptr(),
            bad_params.len(),
            FLAG_BOTH_SIDES,
            out_coords.as_mut_ptr(),
            75,
            out_offsets.as_mut_ptr(),
            9,
            &mut meta,
        );
        assert_eq!(rc, -2);
        assert_eq!(meta, sentinel);
        assert_eq!(out_coords, [123.0_f64; 75]);
        assert_eq!(out_offsets, [999_usize; 9]);

        // Null metadata -> -1.
        let rc = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            out_coords.as_mut_ptr(),
            75,
            out_offsets.as_mut_ptr(),
            9,
            std::ptr::null_mut(),
        );
        assert_eq!(rc, -1);

        // Null non-empty out_coords -> -1, metadata untouched.
        meta = sentinel;
        let rc = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            std::ptr::null_mut(),
            75,
            out_offsets.as_mut_ptr(),
            9,
            &mut meta,
        );
        assert_eq!(rc, -1);
        assert_eq!(meta, sentinel);

        // Misaligned pointer -> -1, metadata untouched.
        let misaligned = (out_coords.as_mut_ptr() as usize + 1) as *mut f64;
        meta = sentinel;
        let rc = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            misaligned,
            1,
            out_offsets.as_mut_ptr(),
            9,
            &mut meta,
        );
        assert_eq!(rc, -1);
        assert_eq!(meta, sentinel);

        // Aliasing out_coords with input coords -> -1.
        meta = sentinel;
        let rc = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            coords.as_ptr() as *mut f64,
            coords.len(),
            out_offsets.as_mut_ptr(),
            9,
            &mut meta,
        );
        assert_eq!(rc, -1);
        assert_eq!(meta, sentinel);

        // Aliasing metadata with out_coords -> -1.
        let rc = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            out_coords.as_mut_ptr(),
            75,
            out_offsets.as_mut_ptr(),
            9,
            out_coords.as_mut_ptr() as *mut ExtrudeCrvMetadata,
        );
        assert_eq!(rc, -1);

        // Exact capacity succeeds.
        meta = sentinel;
        let rc = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            out_coords.as_mut_ptr(),
            75,
            out_offsets.as_mut_ptr(),
            9,
            &mut meta,
        );
        assert_eq!(rc, 0);
        assert_eq!(
            meta,
            ExtrudeCrvMetadata {
                values: 75,
                rows: 8
            }
        );
        assert_eq!(out_offsets, [0, 5, 10, 15, 17, 19, 21, 23, 25]);
    }
}

#[test]
fn c_abi_maybe_uninit_outputs_and_sentinel_controls() {
    use std::mem::MaybeUninit;

    let rect: [[f64; 3]; 5] = [
        [0.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [2.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0],
    ];
    let (coords, offsets) = flatten_profiles(&[&rect]);
    let params = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 8.0, 9.0, -2.0];
    let expected_rows =
        compute_extrudecrv_packet(&coords, &offsets, &params, FLAG_BOTH_SIDES).unwrap();
    let expected_coords: Vec<f64> = expected_rows.iter().flatten().flatten().copied().collect();
    assert_eq!(expected_coords.len(), 75);

    unsafe {
        // 1. Two-pass query (-3) into MaybeUninit<ExtrudeCrvMetadata> with null/zero buffers.
        let mut uninit_meta = MaybeUninit::<ExtrudeCrvMetadata>::uninit();
        let rc_query = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            uninit_meta.as_mut_ptr(),
        );
        assert_eq!(rc_query, -3);
        let queried_meta = uninit_meta.assume_init();
        assert_eq!(
            queried_meta,
            ExtrudeCrvMetadata {
                values: 75,
                rows: 8,
            }
        );

        // 2. Undersized MaybeUninit output buffers return -3 and initialize metadata.
        let mut short_coords = [MaybeUninit::<f64>::uninit(); 74];
        let mut short_offsets = [MaybeUninit::<usize>::uninit(); 9];
        let mut short_meta = MaybeUninit::<ExtrudeCrvMetadata>::uninit();
        let rc_short = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            short_coords.as_mut_ptr().cast::<f64>(),
            short_coords.len(),
            short_offsets.as_mut_ptr().cast::<usize>(),
            short_offsets.len(),
            short_meta.as_mut_ptr(),
        );
        assert_eq!(rc_short, -3);
        assert_eq!(short_meta.assume_init(), queried_meta);

        // 3. Full write (0) into oversized uninitialized MaybeUninit<f64>, MaybeUninit<usize>,
        //    and MaybeUninit<ExtrudeCrvMetadata>.
        let mut uninit_coords = [MaybeUninit::<f64>::uninit(); 80];
        let mut uninit_offsets = [MaybeUninit::<usize>::uninit(); 12];
        let mut uninit_meta_ok = MaybeUninit::<ExtrudeCrvMetadata>::uninit();
        let rc_ok = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            uninit_coords.as_mut_ptr().cast::<f64>(),
            uninit_coords.len(),
            uninit_offsets.as_mut_ptr().cast::<usize>(),
            uninit_offsets.len(),
            uninit_meta_ok.as_mut_ptr(),
        );
        assert_eq!(rc_ok, 0);
        let ok_meta = uninit_meta_ok.assume_init();
        assert_eq!(ok_meta, queried_meta);

        let actual_coords: Vec<f64> = uninit_coords[..ok_meta.values]
            .iter()
            .map(|slot| slot.assume_init())
            .collect();
        assert_eq!(actual_coords, expected_coords);

        let actual_offsets: Vec<usize> = uninit_offsets[..=ok_meta.rows]
            .iter()
            .map(|slot| slot.assume_init())
            .collect();
        assert_eq!(actual_offsets, vec![0, 5, 10, 15, 17, 19, 21, 23, 25]);

        // 4. Empty stage (rows == 0, values == 0) with MaybeUninit<ExtrudeCrvMetadata> and
        //    non-empty uninitialized buffers succeeds without requiring element writes.
        let mut empty_meta = MaybeUninit::<ExtrudeCrvMetadata>::uninit();
        let mut empty_coords = [MaybeUninit::<f64>::uninit(); 6];
        let mut empty_offsets = [MaybeUninit::<usize>::uninit(); 2];
        let rc_empty = narwhal_pure_core_preview_extrudecrv_v1(
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            params.as_ptr(),
            params.len(),
            0,
            empty_coords.as_mut_ptr().cast::<f64>(),
            empty_coords.len(),
            empty_offsets.as_mut_ptr().cast::<usize>(),
            empty_offsets.len(),
            empty_meta.as_mut_ptr(),
        );
        assert_eq!(rc_empty, 0);
        assert_eq!(
            empty_meta.assume_init(),
            ExtrudeCrvMetadata { values: 0, rows: 0 }
        );

        // 5. Sentinel controls: error/short paths (-1, -2, -3) and oversized tail on 0
        //    leave untouched sentinel slots completely unmodified.
        const COORD_SENTINEL: f64 = -98765.4321;
        const OFFSET_SENTINEL: usize = 0x5A5A_5A5A;
        let meta_sentinel = ExtrudeCrvMetadata {
            values: 111,
            rows: 222,
        };
        let mut s_coords = [COORD_SENTINEL; 80];
        let mut s_offsets = [OFFSET_SENTINEL; 12];
        let mut s_meta = meta_sentinel;

        // Overlap between out_coords and out_row_offsets -> -1, nothing written.
        let aliased_offsets = s_coords.as_mut_ptr().cast::<usize>();
        let rc_overlap = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            s_coords.as_mut_ptr(),
            80,
            aliased_offsets,
            12,
            &mut s_meta,
        );
        assert_eq!(rc_overlap, -1);
        assert_eq!(s_meta, meta_sentinel);
        assert!(s_coords.iter().all(|&v| v == COORD_SENTINEL));

        // Unknown flag -> -2, nothing written.
        let rc_flag = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            0x80,
            s_coords.as_mut_ptr(),
            80,
            s_offsets.as_mut_ptr(),
            12,
            &mut s_meta,
        );
        assert_eq!(rc_flag, -2);
        assert_eq!(s_meta, meta_sentinel);
        assert!(s_coords.iter().all(|&v| v == COORD_SENTINEL));
        assert!(s_offsets.iter().all(|&v| v == OFFSET_SENTINEL));

        // Short out_row_offsets_cap -> -3, metadata updated, buffers untouched.
        let rc_short_off = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            s_coords.as_mut_ptr(),
            80,
            s_offsets.as_mut_ptr(),
            8,
            &mut s_meta,
        );
        assert_eq!(rc_short_off, -3);
        assert_eq!(s_meta, queried_meta);
        assert!(s_coords.iter().all(|&v| v == COORD_SENTINEL));
        assert!(s_offsets.iter().all(|&v| v == OFFSET_SENTINEL));

        // Successful write into oversized sentinel buffers leaves tail untouched.
        s_meta = meta_sentinel;
        let rc_tail = narwhal_pure_core_preview_extrudecrv_v1(
            coords.as_ptr(),
            coords.len(),
            offsets.as_ptr(),
            offsets.len(),
            params.as_ptr(),
            params.len(),
            FLAG_BOTH_SIDES,
            s_coords.as_mut_ptr(),
            80,
            s_offsets.as_mut_ptr(),
            12,
            &mut s_meta,
        );
        assert_eq!(rc_tail, 0);
        assert_eq!(s_meta, queried_meta);
        assert_eq!(&s_coords[..75], expected_coords.as_slice());
        assert!(s_coords[75..].iter().all(|&v| v == COORD_SENTINEL));
        assert_eq!(&s_offsets[..9], &[0, 5, 10, 15, 17, 19, 21, 23, 25]);
        assert!(s_offsets[9..].iter().all(|&v| v == OFFSET_SENTINEL));
    }
}

fn taper_hex(field: &str) -> Vec<f64> {
    field
        .split(',')
        .map(|v| f64::from_bits(u64::from_str_radix(v, 16).unwrap()))
        .collect()
}

/// The APPROXIMATE tapered top replays bits captured from the retired CPython 3.13
/// `preview._taper_profile` route (closed circle, open triangle, zigzag and 30 seeded random profiles; draft
/// +/-; BothSides; FlipAngle). 40,000 randomized cases matched before deletion.
#[test]
fn tapered_top_matches_retired_python_bits() {
    let mut seen = 0;
    // The original capture plus the portable-math overrides (fixtures/PORTABLE_MATH.md).
    for line in portable::apply_keyed(
        include_str!("data/extrudecrv_taper_frozen.tsv"),
        include_str!("data/extrudecrv_taper_frozen.portable"),
        '\t',
        3,
    ) {
        if line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let flags: u32 = f[0].parse().unwrap();
        let coords = taper_hex(f[1]);
        let params = taper_hex(f[2]);
        let lengths: Vec<usize> = f[3].split(',').map(|v| v.parse().unwrap()).collect();
        let want = taper_hex(f[4]);
        let rows = narwhal_pure_core::preview_compute_extrudecrv::compute_extrudecrv_packet(
            &coords,
            &[0, coords.len() / 3],
            &params,
            flags,
        )
        .unwrap();
        assert_eq!(rows.iter().map(Vec::len).collect::<Vec<_>>(), lengths);
        let got: Vec<u64> = rows
            .iter()
            .flatten()
            .flatten()
            .map(|v| v.to_bits())
            .collect();
        assert_eq!(
            got,
            want.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "{line:.40}"
        );
        seen += 1;
    }
    assert_eq!(seen, 66);
}

#[test]
fn tapered_top_insets_a_circle_and_refuses_bad_draft() {
    use narwhal_pure_core::preview_compute_extrudecrv::compute_extrudecrv_packet as packet;
    let circle: Vec<f64> = (0..=16)
        .flat_map(|i| {
            let a = std::f64::consts::TAU * (i % 16) as f64 / 16.0;
            [2.0 * a.dcos(), 2.0 * a.dsin(), 0.0]
        })
        .collect();
    let offs = [0, 17];
    // height 1, draft 45 deg: the top radius is 2 - 1 (inward), FlipAngle 2 + 1.
    for (flags, radius) in [(0, 1.0), (8, 3.0)] {
        let p = [2.0, 0.0, 0.0, 0.0, 0.0, 1.0, 9.0, 9.0, 1.0, 45.0];
        let rows = packet(&circle, &offs, &p, flags).unwrap();
        for q in &rows[1] {
            assert!((q[0].dhypot(q[1]) - radius).abs() < 1e-12 && (q[2] - 1.0).abs() < 1e-12);
        }
    }
    let p = [2.0, 0.0, 0.0, 0.0, 0.0, 1.0, 9.0, 9.0, 1.0];
    assert_eq!(
        packet(&circle, &offs, &[&p[..], &[f64::NAN]].concat(), 0),
        Err(-2)
    );
    assert_eq!(
        packet(&circle, &offs, &p, 8),
        Err(-2),
        "FlipAngle without a draft"
    );
    assert_eq!(
        packet(&circle, &offs, &[&p[..], &[1.0, 2.0]].concat(), 0),
        Err(-2)
    );
}
