//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal-control and C ABI contract tests for
//! `narwhal_pure_core_polyhedron_signed_volume_v1` (Issue #753).

use narwhal_pure_core::preview_compute_polyhedron_winding::{
    narwhal_pure_core_polyhedron_signed_volume_v1, polyhedron_signed_volume,
    PolyhedronWindingError, ERR_INPUT, ERR_NULL, MAX_INDICES, MAX_LOOPS, MAX_VERTICES,
};

const SENTINEL: f64 = -987654.321;

unsafe fn call_abi(verts: &[f64], indices: &[u32], lengths: &[u32]) -> (i32, f64) {
    let mut out = SENTINEL;
    let code = unsafe {
        narwhal_pure_core_polyhedron_signed_volume_v1(
            verts.as_ptr(),
            verts.len() / 3,
            indices.as_ptr(),
            indices.len(),
            lengths.as_ptr(),
            lengths.len(),
            &mut out,
        )
    };
    (code, out)
}

#[test]
fn literal_unit_tetrahedron_outward_inward_translated_and_scaled() {
    // Vertices: 1=(0,0,0), 2=(1,0,0), 3=(0,1,0), 4=(0,0,1).
    let base_verts = [
        0.0, 0.0, 0.0, // 1
        1.0, 0.0, 0.0, // 2
        0.0, 1.0, 0.0, // 3
        0.0, 0.0, 1.0, // 4
    ];
    // Outward triangle loops: [1,3,2], [1,2,4], [1,4,3], [2,3,4].
    // The only nonzero origin-tetrahedron face contribution is dot(Newell([2,3,4]), p2) = 1, / 6.
    let outward = [1u32, 3, 2, 1, 2, 4, 1, 4, 3, 2, 3, 4];
    let lengths = [3u32, 3, 3, 3];

    let (code, vol) = unsafe { call_abi(&base_verts, &outward, &lengths) };
    assert_eq!(code, 0);
    assert!(
        (vol - (1.0 / 6.0)).abs() <= 1e-15,
        "expected 1/6, got {vol}"
    );

    // Reversing every loop yields -1/6.
    let reversed = [2u32, 3, 1, 4, 2, 1, 3, 4, 1, 4, 3, 2];
    let (code, neg_vol) = unsafe { call_abi(&base_verts, &reversed, &lengths) };
    assert_eq!(code, 0);
    assert!(
        (neg_vol + (1.0 / 6.0)).abs() <= 1e-15,
        "expected -1/6, got {neg_vol}"
    );

    // Translation (+10, -2, +3) preserves 1/6.
    let translated: Vec<f64> = base_verts
        .chunks_exact(3)
        .flat_map(|p| [p[0] + 10.0, p[1] - 2.0, p[2] + 3.0])
        .collect();
    let (code, trans_vol) = unsafe { call_abi(&translated, &outward, &lengths) };
    assert_eq!(code, 0);
    assert!(
        (trans_vol - (1.0 / 6.0)).abs() <= 1e-13,
        "expected translated 1/6, got {trans_vol}"
    );

    // Uniform scale 2 gives 4/3.
    let scaled: Vec<f64> = base_verts.iter().map(|c| c * 2.0).collect();
    let (code, scaled_vol) = unsafe { call_abi(&scaled, &outward, &lengths) };
    assert_eq!(code, 0);
    assert!(
        (scaled_vol - (4.0 / 3.0)).abs() <= 1e-14,
        "expected scaled 4/3, got {scaled_vol}"
    );
}

#[test]
fn literal_box_and_pocket_with_opposite_wound_hole_loop() {
    // 20x20x10 box: [0,20] x [0,20] x [0,10] -> volume 4000.
    // With a 10x10 pocket of depth 6 in the top face ([5,15] x [5,15] x [4,10]):
    // volume = 4000 - 600 = 3400.
    // Outer top loop is CCW (+Z normal), hole loop on top face is CW (-Z normal).
    let verts = [
        // Outer box bottom (z = 0): 1..4
        0.0, 0.0, 0.0, // 1
        20.0, 0.0, 0.0, // 2
        20.0, 20.0, 0.0, // 3
        0.0, 20.0, 0.0, // 4
        // Outer box top (z = 10): 5..8
        0.0, 0.0, 10.0, // 5
        20.0, 0.0, 10.0, // 6
        20.0, 20.0, 10.0, // 7
        0.0, 20.0, 10.0, // 8
        // Pocket rim (z = 10): 9..12
        5.0, 5.0, 10.0, // 9
        15.0, 5.0, 10.0, // 10
        15.0, 15.0, 10.0, // 11
        5.0, 15.0, 10.0, // 12
        // Pocket floor (z = 4): 13..16
        5.0, 5.0, 4.0, // 13
        15.0, 5.0, 4.0, // 14
        15.0, 15.0, 4.0, // 15
        5.0, 15.0, 4.0, // 16
    ];
    let indices = [
        // Outer bottom (-Z)
        1u32, 4, 3, 2, // Outer sides
        1, 2, 6, 5, // y=0 (-Y)
        2, 3, 7, 6, // x=20 (+X)
        3, 4, 8, 7, // y=20 (+Y)
        4, 1, 5, 8, // x=0 (-X)
        // Outer top (+Z) + opposite-wound hole loop (-Z)
        5, 6, 7, 8, // outer top
        9, 12, 11, 10, // top hole (CW viewed from +Z)
        // Pocket walls (normals point into the pocket cavity)
        9, 10, 14, 13, // y=5 (+Y into pocket)
        10, 11, 15, 14, // x=15 (-X into pocket)
        11, 12, 16, 15, // y=15 (-Y into pocket)
        12, 9, 13, 16, // x=5 (+X into pocket)
        // Pocket floor (+Z into pocket)
        13, 14, 15, 16,
    ];
    let lengths = [4u32; 12];
    let (code, vol) = unsafe { call_abi(&verts, &indices, &lengths) };
    assert_eq!(code, 0);
    assert!((vol - 3400.0).abs() <= 1e-11, "expected 3400.0, got {vol}");

    // Raising the pocket floor by +7 (z = 4 -> z = 11) turns the pocket into a 10x10x1 boss:
    // volume = 4000 + 100 = 4100 (documented in bridge.py move_subobject guard).
    let mut boss_verts = verts;
    for v in 12..16 {
        boss_verts[v * 3 + 2] = 11.0;
    }
    let (code, boss_vol) = unsafe { call_abi(&boss_verts, &indices, &lengths) };
    assert_eq!(code, 0);
    assert!(
        (boss_vol - 4100.0).abs() <= 1e-11,
        "expected 4100.0, got {boss_vol}"
    );
}

#[test]
fn zero_volume_and_move_guard_threshold() {
    // Flattened tetrahedron (all vertices in z = 0) yields exact 0.0 volume.
    let flat_verts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.25, 0.25, 0.0];
    let loops = [1u32, 3, 2, 1, 2, 4, 1, 4, 3, 2, 3, 4];
    let lengths = [3u32, 3, 3, 3];
    let (code, vol) = unsafe { call_abi(&flat_verts, &loops, &lengths) };
    assert_eq!(code, 0);
    assert_eq!(vol, 0.0);

    // Caller dimensional guard: vol <= tol * size * size refuses nonpositive / too-small solids.
    let size = 1.0_f64;
    let tol = 1e-9_f64 * size;
    assert!(vol <= tol * size * size);

    // Empty loop list also yields 0.0 cleanly, even with null input pointers.
    let mut out = SENTINEL;
    let code = unsafe {
        narwhal_pure_core_polyhedron_signed_volume_v1(
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            &mut out,
        )
    };
    assert_eq!(code, 0);
    assert_eq!(out, 0.0);
}

#[test]
fn malformed_indices_lengths_nonfinite_and_caps_leave_output_untouched() {
    let verts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

    // Invalid 1-based index 0.
    let (code, out) = unsafe { call_abi(&verts, &[0, 2, 3], &[3]) };
    assert_eq!(code, ERR_INPUT);
    assert_eq!(out, SENTINEL);

    // Out-of-range 1-based index (> vertex_count).
    let (code, out) = unsafe { call_abi(&verts, &[1, 2, 5], &[3]) };
    assert_eq!(code, ERR_INPUT);
    assert_eq!(out, SENTINEL);

    // Loop lengths < 3 (0, 1, 2).
    for bad_len in [0u32, 1, 2] {
        let indices = vec![1u32; bad_len as usize];
        let (code, out) = unsafe { call_abi(&verts, &indices, &[bad_len]) };
        assert_eq!(code, ERR_INPUT, "bad_len={bad_len}");
        assert_eq!(out, SENTINEL);
    }

    // Sum of loop lengths != index_count (too few and too many).
    let (code, out) = unsafe { call_abi(&verts, &[1, 2, 3, 4], &[3]) };
    assert_eq!(code, ERR_INPUT);
    assert_eq!(out, SENTINEL);

    let (code, out) = unsafe { call_abi(&verts, &[1, 2, 3], &[4]) };
    assert_eq!(code, ERR_INPUT);
    assert_eq!(out, SENTINEL);

    // Non-finite vertex coordinates (NaN, +inf, -inf).
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut bad_verts = verts;
        bad_verts[5] = bad;
        let (code, out) = unsafe { call_abi(&bad_verts, &[1, 2, 3], &[3]) };
        assert_eq!(code, ERR_INPUT);
        assert_eq!(out, SENTINEL);
    }

    // Finite coordinates whose Newell/dot product overflows to non-finite.
    let huge_verts = [
        0.0, 0.0, 0.0, // 1
        1e200, 0.0, 0.0, // 2
        0.0, 1e200, 0.0, // 3
        0.0, 0.0, 1e200, // 4
    ];
    let (code, out) = unsafe { call_abi(&huge_verts, &[2, 3, 4], &[3]) };
    assert_eq!(code, ERR_INPUT);
    assert_eq!(out, SENTINEL);

    // Direct Rust API malformed vertex buffer length (not multiple of 3).
    assert_eq!(
        polyhedron_signed_volume(&[0.0, 1.0], &[], &[]),
        Err(PolyhedronWindingError::MalformedVertexBuffer)
    );

    // Excessive count caps rejected before forming slices, leaving out untouched.
    let mut out = SENTINEL;
    let code = unsafe {
        narwhal_pure_core_polyhedron_signed_volume_v1(
            verts.as_ptr(),
            MAX_VERTICES + 1,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            &mut out,
        )
    };
    assert_eq!(code, ERR_INPUT);
    assert_eq!(out, SENTINEL);

    let mut out = SENTINEL;
    let code = unsafe {
        narwhal_pure_core_polyhedron_signed_volume_v1(
            verts.as_ptr(),
            4,
            [1u32, 2, 3].as_ptr(),
            MAX_INDICES + 1,
            [3u32].as_ptr(),
            1,
            &mut out,
        )
    };
    assert_eq!(code, ERR_INPUT);
    assert_eq!(out, SENTINEL);

    let mut out = SENTINEL;
    let code = unsafe {
        narwhal_pure_core_polyhedron_signed_volume_v1(
            verts.as_ptr(),
            4,
            [1u32, 2, 3].as_ptr(),
            3,
            [3u32].as_ptr(),
            MAX_LOOPS + 1,
            &mut out,
        )
    };
    assert_eq!(code, ERR_INPUT);
    assert_eq!(out, SENTINEL);
}

#[test]
fn pointer_null_alignment_overflow_and_aliasing_guards() {
    let verts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    let indices = [1u32, 3, 2, 1, 2, 4, 1, 4, 3, 2, 3, 4];
    let lengths = [3u32, 3, 3, 3];

    // Null output pointer.
    let code = unsafe {
        narwhal_pure_core_polyhedron_signed_volume_v1(
            verts.as_ptr(),
            4,
            indices.as_ptr(),
            indices.len(),
            lengths.as_ptr(),
            lengths.len(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(code, ERR_NULL);

    // Null non-empty input pointers leave output untouched.
    let mut out = SENTINEL;
    assert_eq!(
        unsafe {
            narwhal_pure_core_polyhedron_signed_volume_v1(
                std::ptr::null(),
                4,
                indices.as_ptr(),
                indices.len(),
                lengths.as_ptr(),
                lengths.len(),
                &mut out,
            )
        },
        ERR_NULL
    );
    assert_eq!(out, SENTINEL);

    assert_eq!(
        unsafe {
            narwhal_pure_core_polyhedron_signed_volume_v1(
                verts.as_ptr(),
                4,
                std::ptr::null(),
                indices.len(),
                lengths.as_ptr(),
                lengths.len(),
                &mut out,
            )
        },
        ERR_NULL
    );
    assert_eq!(out, SENTINEL);

    assert_eq!(
        unsafe {
            narwhal_pure_core_polyhedron_signed_volume_v1(
                verts.as_ptr(),
                4,
                indices.as_ptr(),
                indices.len(),
                std::ptr::null(),
                lengths.len(),
                &mut out,
            )
        },
        ERR_NULL
    );
    assert_eq!(out, SENTINEL);

    // Overflowing vertex_count * 3.
    assert_eq!(
        unsafe {
            narwhal_pure_core_polyhedron_signed_volume_v1(
                verts.as_ptr(),
                usize::MAX,
                indices.as_ptr(),
                indices.len(),
                lengths.as_ptr(),
                lengths.len(),
                &mut out,
            )
        },
        ERR_NULL
    );
    assert_eq!(out, SENTINEL);

    // Misaligned output pointer.
    let mut raw_bytes = [0u8; 32];
    let misaligned_out = unsafe { raw_bytes.as_mut_ptr().add(1) }.cast::<f64>();
    assert_eq!(
        unsafe {
            narwhal_pure_core_polyhedron_signed_volume_v1(
                verts.as_ptr(),
                4,
                indices.as_ptr(),
                indices.len(),
                lengths.as_ptr(),
                lengths.len(),
                misaligned_out,
            )
        },
        ERR_NULL
    );

    // Misaligned vertices pointer.
    let misaligned_verts = unsafe { raw_bytes.as_ptr().add(1) }.cast::<f64>();
    assert_eq!(
        unsafe {
            narwhal_pure_core_polyhedron_signed_volume_v1(
                misaligned_verts,
                1,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                &mut out,
            )
        },
        ERR_NULL
    );
    assert_eq!(out, SENTINEL);

    // Aliasing: out_volume aliases vertices buffer -> ERR_NULL and vertices untouched.
    let mut aliased_verts = verts;
    let before = aliased_verts;
    let code = unsafe {
        narwhal_pure_core_polyhedron_signed_volume_v1(
            aliased_verts.as_ptr(),
            4,
            indices.as_ptr(),
            indices.len(),
            lengths.as_ptr(),
            lengths.len(),
            aliased_verts.as_mut_ptr(),
        )
    };
    assert_eq!(code, ERR_NULL);
    assert_eq!(aliased_verts, before);
}
