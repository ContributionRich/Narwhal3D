//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, refusal cases, and transactional C ABI tests
//! for display mesh polygon flattening and face accounting.

use narwhal_pure_core::preview_compute_mesh_record::{
    count_unique_valid_bulk_triangles, count_unique_valid_raw_polygons,
    narwhal_pure_core_preview_mesh_record_v1, normalize_bulk_triangles, normalize_raw_polygons,
    MeshRecordMetadata, FLAG_COUNT_ONLY, FLAG_NORMALIZE, MAX_VERTICES, MODE_BULK_TRIANGLES,
    MODE_RAW_POLYGONS, STATUS_CAPACITY, STATUS_INVALID_INPUT, STATUS_OK, STATUS_POINTER_ERROR,
};
use std::mem::MaybeUninit;
use std::ptr;

#[test]
fn literal_control_raw_faces_preserve_order_and_count_unique_valid() {
    // Raw faces: [(0,1,2), (2,1,0), (0,0,1), (1,2,3,4)]
    // Expected:
    //   offsets = [0, 3, 6, 9, 13]
    //   indices = [0, 1, 2, 2, 1, 0, 0, 0, 1, 1, 2, 3, 4]
    //   unique_valid_faces = 2 (frozenset identity ignores winding)
    let sizes = [3u32, 3, 3, 4];
    let raw = [0u32, 1, 2, 2, 1, 0, 0, 0, 1, 1, 2, 3, 4];

    let norm = normalize_raw_polygons(5, &sizes, &raw).expect("valid raw polygon record");
    assert_eq!(norm.offsets, vec![0, 3, 6, 9, 13]);
    assert_eq!(norm.indices, raw.to_vec());
    assert_eq!(norm.unique_valid_faces, 2);

    let counted = count_unique_valid_raw_polygons(5, &sizes, &raw).expect("count-only succeeds");
    assert_eq!(
        counted,
        MeshRecordMetadata {
            recorded_polygons: 4,
            offsets_len: 5,
            indices_len: 13,
            unique_valid_faces: 2,
        }
    );

    // Two-pass C ABI round-trip.
    let mut meta = MeshRecordMetadata::default();
    let status_q = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_RAW_POLYGONS,
            FLAG_NORMALIZE,
            5,
            sizes.as_ptr(),
            sizes.len(),
            raw.as_ptr(),
            raw.len(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(status_q, STATUS_CAPACITY);
    assert_eq!(meta, counted);

    let mut out_offsets = vec![0xDEAD_BEEFu32; meta.offsets_len];
    let mut out_indices = vec![0xCAFE_BABEu32; meta.indices_len];
    let mut meta2 = MeshRecordMetadata::default();
    let status_w = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_RAW_POLYGONS,
            FLAG_NORMALIZE,
            5,
            sizes.as_ptr(),
            sizes.len(),
            raw.as_ptr(),
            raw.len(),
            out_offsets.as_mut_ptr(),
            out_offsets.len(),
            out_indices.as_mut_ptr(),
            out_indices.len(),
            &mut meta2,
        )
    };
    assert_eq!(status_w, STATUS_OK);
    assert_eq!(out_offsets, vec![0, 3, 6, 9, 13]);
    assert_eq!(out_indices, raw.to_vec());
    assert_eq!(meta2.unique_valid_faces, 2);
}

#[test]
fn literal_control_bulk_triangles_two_give_offsets_0_3_6() {
    let raw_distinct = [0u32, 1, 2, 0, 2, 3];
    let norm = normalize_bulk_triangles(4, 2, &raw_distinct).expect("valid bulk triangles");
    assert_eq!(norm.offsets, vec![0, 3, 6]);
    assert_eq!(norm.indices, raw_distinct.to_vec());
    assert_eq!(norm.unique_valid_faces, 2);

    // Reversed duplicate in bulk triangles: recorded order kept, unique valid count = 1.
    let raw_reversed = [0u32, 1, 2, 2, 1, 0];
    let norm_rev = normalize_bulk_triangles(3, 2, &raw_reversed).expect("valid bulk reversed");
    assert_eq!(norm_rev.offsets, vec![0, 3, 6]);
    assert_eq!(norm_rev.indices, raw_reversed.to_vec());
    assert_eq!(norm_rev.unique_valid_faces, 1);

    let count_rev = count_unique_valid_bulk_triangles(3, 2, &raw_reversed).expect("count bulk");
    assert_eq!(count_rev.unique_valid_faces, 1);
    assert_eq!(count_rev.offsets_len, 3);
    assert_eq!(count_rev.indices_len, 6);
}

#[test]
fn mixed_arities_ngon_duplicates_and_degenerate_faces() {
    // Faces:
    //  0: ()             -> len < 3 (ignored in count)
    //  1: (0,)           -> len < 3 (ignored in count)
    //  2: (0, 1)         -> len < 3 (ignored in count)
    //  3: (4, 3, 2, 1, 0)-> valid 5-gon (#1)
    //  4: (0, 2, 4, 1, 3)-> same 5-gon vertex set (duplicate)
    //  5: (0, 1, 2, 3, 2)-> repeated vertex 2 (invalid)
    //  6: (3, 2, 1, 0)   -> valid quad (#2)
    //  7: (0, 1, 2, 3)   -> same quad vertex set (duplicate)
    //  8: (0, 1, 2, 2)   -> repeated vertex 2 (invalid)
    let sizes = [0u32, 1, 2, 5, 5, 5, 4, 4, 4];
    let raw = [
        0u32, // (0,)
        0, 1, // (0,1)
        4, 3, 2, 1, 0, // 5-gon
        0, 2, 4, 1, 3, // permuted 5-gon
        0, 1, 2, 3, 2, // degenerate 5-gon
        3, 2, 1, 0, // quad
        0, 1, 2, 3, // reversed quad
        0, 1, 2, 2, // degenerate quad
    ];
    let norm = normalize_raw_polygons(5, &sizes, &raw).expect("mixed arities valid");
    assert_eq!(norm.offsets, vec![0, 0, 1, 3, 8, 13, 18, 22, 26, 30]);
    assert_eq!(norm.indices, raw.to_vec());
    assert_eq!(norm.unique_valid_faces, 2);
}

#[test]
fn empty_stage_raw_and_bulk_succeed_with_single_zero_offset() {
    let raw_empty = normalize_raw_polygons(0, &[], &[]).expect("empty raw");
    assert_eq!(raw_empty.offsets, vec![0]);
    assert!(raw_empty.indices.is_empty());
    assert_eq!(raw_empty.unique_valid_faces, 0);

    let bulk_empty = normalize_bulk_triangles(0, 0, &[]).expect("empty bulk");
    assert_eq!(bulk_empty.offsets, vec![0]);
    assert!(bulk_empty.indices.is_empty());
    assert_eq!(bulk_empty.unique_valid_faces, 0);

    // Empty C ABI call with null input and empty indices buffer.
    let mut out_offsets = [99u32; 1];
    let mut meta = MeshRecordMetadata::default();
    let status = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_RAW_POLYGONS,
            FLAG_NORMALIZE,
            0,
            ptr::null(),
            0,
            ptr::null(),
            0,
            out_offsets.as_mut_ptr(),
            1,
            ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(status, STATUS_OK);
    assert_eq!(out_offsets, [0]);
    assert_eq!(
        meta,
        MeshRecordMetadata {
            recorded_polygons: 0,
            offsets_len: 1,
            indices_len: 0,
            unique_valid_faces: 0,
        }
    );
}

#[test]
fn invalid_vertex_indices_overflow_and_inconsistent_lengths_refuse() {
    // Out-of-range vertex index (== vertex_count and > vertex_count).
    assert_eq!(
        normalize_raw_polygons(3, &[3], &[0, 1, 3]),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        normalize_raw_polygons(5, &[3], &[0, 1, 9]),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        normalize_bulk_triangles(3, 1, &[0, 1, 3]),
        Err(STATUS_INVALID_INPUT)
    );

    // u32 overflow in face_sizes cumulative sum.
    assert_eq!(
        normalize_raw_polygons(5, &[u32::MAX, 1], &[]),
        Err(STATUS_INVALID_INPUT)
    );

    // Bulk triangle count overflow (u32 and usize).
    assert_eq!(
        normalize_bulk_triangles(5, (u32::MAX as usize / 3) + 1, &[]),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        normalize_bulk_triangles(5, usize::MAX / 2, &[]),
        Err(STATUS_INVALID_INPUT)
    );

    // Inconsistent lengths.
    assert_eq!(
        normalize_raw_polygons(5, &[3, 3], &[0, 1, 2, 1, 2]),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        normalize_raw_polygons(5, &[3], &[0, 1, 2, 3]),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        normalize_bulk_triangles(5, 2, &[0, 1, 2, 1, 2]),
        Err(STATUS_INVALID_INPUT)
    );

    // Vertex count exceeding resource cap.
    assert_eq!(
        normalize_raw_polygons(MAX_VERTICES + 1, &[], &[]),
        Err(STATUS_INVALID_INPUT)
    );
}

#[test]
fn c_abi_transactional_capacity_error_and_pointer_guards() {
    let sizes = [3u32, 3];
    let raw = [0u32, 1, 2, 2, 1, 0];

    // 1. Null metadata -> STATUS_POINTER_ERROR.
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_mesh_record_v1(
                MODE_RAW_POLYGONS,
                FLAG_COUNT_ONLY,
                3,
                sizes.as_ptr(),
                sizes.len(),
                raw.as_ptr(),
                raw.len(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
            )
        },
        STATUS_POINTER_ERROR
    );

    // 2. Unknown mode and unknown flags leave metadata sentinel untouched.
    let sentinel_meta = MeshRecordMetadata {
        recorded_polygons: 77,
        offsets_len: 88,
        indices_len: 99,
        unique_valid_faces: 111,
    };
    let mut meta = sentinel_meta;
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_mesh_record_v1(
                9,
                FLAG_COUNT_ONLY,
                3,
                sizes.as_ptr(),
                sizes.len(),
                raw.as_ptr(),
                raw.len(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                &mut meta,
            )
        },
        STATUS_INVALID_INPUT
    );
    assert_eq!(meta, sentinel_meta);

    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_mesh_record_v1(
                MODE_RAW_POLYGONS,
                2,
                3,
                sizes.as_ptr(),
                sizes.len(),
                raw.as_ptr(),
                raw.len(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                &mut meta,
            )
        },
        STATUS_INVALID_INPUT
    );
    assert_eq!(meta, sentinel_meta);

    // 3. Non-null face_sizes in bulk mode -> STATUS_POINTER_ERROR.
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_mesh_record_v1(
                MODE_BULK_TRIANGLES,
                FLAG_COUNT_ONLY,
                3,
                sizes.as_ptr(),
                2,
                raw.as_ptr(),
                raw.len(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                &mut meta,
            )
        },
        STATUS_POINTER_ERROR
    );
    assert_eq!(meta, sentinel_meta);

    // 4. Transactional -3 capacity: undersized offsets or indices writes ZERO output elements.
    let mut out_offsets = [0xAA55_AA55u32; 3];
    let mut out_indices = [0x55AA_55AAu32; 6];
    let mut cap_meta = sentinel_meta;
    let status_short_off = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_RAW_POLYGONS,
            FLAG_NORMALIZE,
            3,
            sizes.as_ptr(),
            sizes.len(),
            raw.as_ptr(),
            raw.len(),
            out_offsets.as_mut_ptr(),
            2, // needs 3
            out_indices.as_mut_ptr(),
            6,
            &mut cap_meta,
        )
    };
    assert_eq!(status_short_off, STATUS_CAPACITY);
    assert_eq!(cap_meta.offsets_len, 3);
    assert_eq!(cap_meta.indices_len, 6);
    assert_eq!(cap_meta.unique_valid_faces, 1);
    assert_eq!(out_offsets, [0xAA55_AA55u32; 3]);
    assert_eq!(out_indices, [0x55AA_55AAu32; 6]);

    let status_short_idx = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_RAW_POLYGONS,
            FLAG_NORMALIZE,
            3,
            sizes.as_ptr(),
            sizes.len(),
            raw.as_ptr(),
            raw.len(),
            out_offsets.as_mut_ptr(),
            3,
            out_indices.as_mut_ptr(),
            5, // needs 6
            &mut cap_meta,
        )
    };
    assert_eq!(status_short_idx, STATUS_CAPACITY);
    assert_eq!(out_offsets, [0xAA55_AA55u32; 3]);
    assert_eq!(out_indices, [0x55AA_55AAu32; 6]);

    // 5. Overlapping output buffers -> STATUS_POINTER_ERROR, buffer untouched.
    let mut shared = [0x1122_3344u32; 8];
    let mut ov_meta = sentinel_meta;
    let status_overlap = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_RAW_POLYGONS,
            FLAG_NORMALIZE,
            3,
            sizes.as_ptr(),
            sizes.len(),
            raw.as_ptr(),
            raw.len(),
            shared.as_mut_ptr(),
            3,
            shared.as_mut_ptr().add(2), // overlaps shared[2]
            6,
            &mut ov_meta,
        )
    };
    assert_eq!(status_overlap, STATUS_POINTER_ERROR);
    assert_eq!(shared, [0x1122_3344u32; 8]);
    assert_eq!(ov_meta, sentinel_meta);

    // 6. Unaligned output pointer -> STATUS_POINTER_ERROR.
    let mut bytes = [0xABu8; 64];
    let unaligned_u32 = unsafe { bytes.as_mut_ptr().add(1) as *mut u32 };
    let status_unaligned = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_RAW_POLYGONS,
            FLAG_NORMALIZE,
            3,
            sizes.as_ptr(),
            sizes.len(),
            raw.as_ptr(),
            raw.len(),
            unaligned_u32,
            3,
            out_indices.as_mut_ptr(),
            6,
            &mut ov_meta,
        )
    };
    assert_eq!(status_unaligned, STATUS_POINTER_ERROR);
    assert!(bytes.iter().all(|&b| b == 0xAB));
    assert_eq!(ov_meta, sentinel_meta);

    // 7. FLAG_COUNT_ONLY succeeds with null outputs and reports exact metadata.
    let mut count_meta = MeshRecordMetadata::default();
    let status_count = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_BULK_TRIANGLES,
            FLAG_COUNT_ONLY,
            3,
            ptr::null(),
            2,
            raw.as_ptr(),
            raw.len(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            &mut count_meta,
        )
    };
    assert_eq!(status_count, STATUS_OK);
    assert_eq!(
        count_meta,
        MeshRecordMetadata {
            recorded_polygons: 2,
            offsets_len: 3,
            indices_len: 6,
            unique_valid_faces: 1,
        }
    );

    // 8. FLAG_COUNT_ONLY rejects non-null outputs or non-zero capacities.
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_mesh_record_v1(
                MODE_BULK_TRIANGLES,
                FLAG_COUNT_ONLY,
                3,
                ptr::null(),
                2,
                raw.as_ptr(),
                raw.len(),
                out_offsets.as_mut_ptr(),
                3,
                ptr::null_mut(),
                0,
                &mut ov_meta,
            )
        },
        STATUS_POINTER_ERROR
    );

    // 9. Input-vs-output and metadata-vs-input/output aliasing controls leave buffers untouched.
    let mut aliased_raw = [0u32, 1, 2, 2, 1, 0];
    let mut alias_offsets = [0x1111_2222u32; 3];
    let mut alias_meta = sentinel_meta;
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_mesh_record_v1(
                MODE_RAW_POLYGONS,
                FLAG_NORMALIZE,
                3,
                sizes.as_ptr(),
                sizes.len(),
                aliased_raw.as_ptr(),
                aliased_raw.len(),
                alias_offsets.as_mut_ptr(),
                alias_offsets.len(),
                aliased_raw.as_mut_ptr(),
                aliased_raw.len(),
                &mut alias_meta,
            )
        },
        STATUS_POINTER_ERROR
    );
    assert_eq!(aliased_raw, [0, 1, 2, 2, 1, 0]);
    assert_eq!(alias_offsets, [0x1111_2222u32; 3]);
    assert_eq!(alias_meta, sentinel_meta);

    let mut aliased_sizes = [3u32, 3];
    let mut alias_indices = [0x3333_4444u32; 6];
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_mesh_record_v1(
                MODE_RAW_POLYGONS,
                FLAG_NORMALIZE,
                3,
                aliased_sizes.as_ptr(),
                aliased_sizes.len(),
                raw.as_ptr(),
                raw.len(),
                aliased_sizes.as_mut_ptr(),
                aliased_sizes.len(),
                alias_indices.as_mut_ptr(),
                alias_indices.len(),
                &mut alias_meta,
            )
        },
        STATUS_POINTER_ERROR
    );
    assert_eq!(aliased_sizes, [3, 3]);
    assert_eq!(alias_indices, [0x3333_4444u32; 6]);
    assert_eq!(alias_meta, sentinel_meta);

    // Metadata overlapping output buffer -> STATUS_POINTER_ERROR, metadata untouched.
    let mut overlap_storage = [0x5555_6666u32; 16];
    let overlap_meta_ptr = overlap_storage.as_mut_ptr().cast::<MeshRecordMetadata>();
    unsafe { overlap_meta_ptr.write(sentinel_meta) };
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_mesh_record_v1(
                MODE_BULK_TRIANGLES,
                FLAG_NORMALIZE,
                3,
                ptr::null(),
                2,
                raw.as_ptr(),
                raw.len(),
                overlap_storage.as_mut_ptr(),
                3,
                alias_indices.as_mut_ptr(),
                6,
                overlap_meta_ptr,
            )
        },
        STATUS_POINTER_ERROR
    );
    assert_eq!(unsafe { overlap_meta_ptr.read() }, sentinel_meta);
}

#[test]
fn c_abi_supports_uninitialized_maybe_uninit_outputs() {
    // 1. Raw polygons: two-pass capacity query + OK write into MaybeUninit storage.
    let sizes = [3u32, 4];
    let raw = [0u32, 1, 2, 1, 2, 3, 4];
    let mut meta_q = MaybeUninit::<MeshRecordMetadata>::uninit();
    let status_q = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_RAW_POLYGONS,
            FLAG_NORMALIZE,
            5,
            sizes.as_ptr(),
            sizes.len(),
            raw.as_ptr(),
            raw.len(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            meta_q.as_mut_ptr(),
        )
    };
    assert_eq!(status_q, STATUS_CAPACITY);
    let meta_q = unsafe { meta_q.assume_init() };
    assert_eq!(
        meta_q,
        MeshRecordMetadata {
            recorded_polygons: 2,
            offsets_len: 3,
            indices_len: 7,
            unique_valid_faces: 2,
        }
    );

    // Short MaybeUninit capacity query returns -3 and publishes metadata.
    let mut short_offsets = [MaybeUninit::<u32>::uninit(); 2];
    let mut full_indices = [MaybeUninit::<u32>::uninit(); 7];
    let mut meta_short = MaybeUninit::<MeshRecordMetadata>::uninit();
    let status_short = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_RAW_POLYGONS,
            FLAG_NORMALIZE,
            5,
            sizes.as_ptr(),
            sizes.len(),
            raw.as_ptr(),
            raw.len(),
            short_offsets.as_mut_ptr().cast::<u32>(),
            short_offsets.len(),
            full_indices.as_mut_ptr().cast::<u32>(),
            full_indices.len(),
            meta_short.as_mut_ptr(),
        )
    };
    assert_eq!(status_short, STATUS_CAPACITY);
    assert_eq!(unsafe { meta_short.assume_init() }, meta_q);

    // Full MaybeUninit write succeeds and initializes every output element.
    let mut out_offsets = [MaybeUninit::<u32>::uninit(); 3];
    let mut out_indices = [MaybeUninit::<u32>::uninit(); 7];
    let mut meta_ok = MaybeUninit::<MeshRecordMetadata>::uninit();
    let status_ok = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_RAW_POLYGONS,
            FLAG_NORMALIZE,
            5,
            sizes.as_ptr(),
            sizes.len(),
            raw.as_ptr(),
            raw.len(),
            out_offsets.as_mut_ptr().cast::<u32>(),
            out_offsets.len(),
            out_indices.as_mut_ptr().cast::<u32>(),
            out_indices.len(),
            meta_ok.as_mut_ptr(),
        )
    };
    assert_eq!(status_ok, STATUS_OK);
    let init_offsets: Vec<u32> = out_offsets
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    let init_indices: Vec<u32> = out_indices
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_eq!(init_offsets, vec![0, 3, 7]);
    assert_eq!(init_indices, raw.to_vec());
    assert_eq!(unsafe { meta_ok.assume_init() }, meta_q);

    // 2. Bulk triangles into MaybeUninit outputs + FLAG_COUNT_ONLY into MaybeUninit metadata.
    let bulk_raw = [0u32, 1, 2, 2, 1, 0];
    let mut bulk_offsets = [MaybeUninit::<u32>::uninit(); 3];
    let mut bulk_indices = [MaybeUninit::<u32>::uninit(); 6];
    let mut bulk_meta = MaybeUninit::<MeshRecordMetadata>::uninit();
    let status_bulk = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_BULK_TRIANGLES,
            FLAG_NORMALIZE,
            3,
            ptr::null(),
            2,
            bulk_raw.as_ptr(),
            bulk_raw.len(),
            bulk_offsets.as_mut_ptr().cast::<u32>(),
            bulk_offsets.len(),
            bulk_indices.as_mut_ptr().cast::<u32>(),
            bulk_indices.len(),
            bulk_meta.as_mut_ptr(),
        )
    };
    assert_eq!(status_bulk, STATUS_OK);
    let init_bulk_offsets: Vec<u32> = bulk_offsets
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    let init_bulk_indices: Vec<u32> = bulk_indices
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_eq!(init_bulk_offsets, vec![0, 3, 6]);
    assert_eq!(init_bulk_indices, bulk_raw.to_vec());
    assert_eq!(
        unsafe { bulk_meta.assume_init() },
        MeshRecordMetadata {
            recorded_polygons: 2,
            offsets_len: 3,
            indices_len: 6,
            unique_valid_faces: 1,
        }
    );

    let mut count_meta = MaybeUninit::<MeshRecordMetadata>::uninit();
    let status_count = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_BULK_TRIANGLES,
            FLAG_COUNT_ONLY,
            3,
            ptr::null(),
            2,
            bulk_raw.as_ptr(),
            bulk_raw.len(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            count_meta.as_mut_ptr(),
        )
    };
    assert_eq!(status_count, STATUS_OK);
    assert_eq!(
        unsafe { count_meta.assume_init() },
        MeshRecordMetadata {
            recorded_polygons: 2,
            offsets_len: 3,
            indices_len: 6,
            unique_valid_faces: 1,
        }
    );

    // 3. Empty stage with MaybeUninit<u32> single offset and null indices.
    let mut empty_offset = [MaybeUninit::<u32>::uninit(); 1];
    let mut empty_meta = MaybeUninit::<MeshRecordMetadata>::uninit();
    let status_empty = unsafe {
        narwhal_pure_core_preview_mesh_record_v1(
            MODE_RAW_POLYGONS,
            FLAG_NORMALIZE,
            0,
            ptr::null(),
            0,
            ptr::null(),
            0,
            empty_offset.as_mut_ptr().cast::<u32>(),
            1,
            ptr::null_mut(),
            0,
            empty_meta.as_mut_ptr(),
        )
    };
    assert_eq!(status_empty, STATUS_OK);
    assert_eq!(unsafe { empty_offset[0].assume_init() }, 0);
    assert_eq!(
        unsafe { empty_meta.assume_init() },
        MeshRecordMetadata {
            recorded_polygons: 0,
            offsets_len: 1,
            indices_len: 0,
            unique_valid_faces: 0,
        }
    );
}

/// A singleton valid triangle (or quad) in nonascending/cyclic/reversed order is one face:
/// only the identity key is canonicalized, the recorded index order is kept (#908 review).
#[test]
fn singleton_nonascending_faces_count_once_and_keep_recorded_order() {
    for tri in [[2u32, 0, 1], [1, 2, 0], [2, 1, 0], [1, 0, 2]] {
        let norm = normalize_raw_polygons(3, &[3], &tri).expect("valid raw triangle");
        assert_eq!(norm.unique_valid_faces, 1, "raw {tri:?}");
        assert_eq!(norm.indices, tri.to_vec());
        assert_eq!(norm.offsets, vec![0, 3]);
        let counted = count_unique_valid_raw_polygons(3, &[3], &tri).expect("count raw");
        assert_eq!(counted.unique_valid_faces, 1, "raw count {tri:?}");
        let bulk = normalize_bulk_triangles(3, 1, &tri).expect("valid bulk triangle");
        assert_eq!(bulk.unique_valid_faces, 1, "bulk {tri:?}");
        assert_eq!(bulk.indices, tri.to_vec());
        let counted = count_unique_valid_bulk_triangles(3, 1, &tri).expect("count bulk");
        assert_eq!(counted.unique_valid_faces, 1, "bulk count {tri:?}");
    }
    let quad = [3u32, 1, 0, 2];
    let norm = normalize_raw_polygons(4, &[4], &quad).expect("valid raw quad");
    assert_eq!(norm.unique_valid_faces, 1);
    assert_eq!(norm.indices, quad.to_vec());
}
