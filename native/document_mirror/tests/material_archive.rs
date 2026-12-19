// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for A1 exact material archives and transactional reference-safe
//! replacement (#668).
//!
//! All expected values are derived from fixture literals and an independent little-endian
//! decoder built directly from the record offsets documented in
//! `native/document_mirror/include/narwhal_material_archive.h`.

use narwhal_document_mirror::material_archive::{
    self, narwhal_material_archive_abi, narwhal_material_archive_read_v1,
    narwhal_material_archive_release_v1, narwhal_material_archive_replace_v1,
    narwhal_material_archive_snapshot_v1, LayerMaterialRef, MaterialArchiveEntryV1,
    MaterialArchiveLease, MaterialArchiveReplaceRequestV1, MaterialArchiveSnapshotRequestV1,
    MaterialLayerRefV1, MaterialObjectRefV1, MaterialRecord, ObjectMaterialRef, ABI_VERSION,
    ABSENT, BUSY, CANCELLED, DANGLING_REF, FLAG_INHERIT_SOURCE_REFS, INVALID,
    LAYER_REF_RECORD_SIZE, LIMIT, MATERIAL_RECORD_PREFIX_SIZE, MATERIAL_SOURCE_FROM_LAYER,
    MATERIAL_SOURCE_FROM_OBJECT, MATERIAL_SOURCE_FROM_PARENT, MAX_MATERIALS, MAX_OUTPUT_CAPACITY,
    OBJECT_REF_RECORD_SIZE, OK, RECORD_KIND_LAYER_REF, RECORD_KIND_MATERIAL,
    RECORD_KIND_OBJECT_REF, STALE, STREAM_HEADER_SIZE, STREAM_KIND_REPLACEMENT,
    STREAM_KIND_SNAPSHOT, UNSET_INDEX,
};
use sha2::{Digest, Sha256};
use std::mem::size_of;

#[derive(Debug, PartialEq, Eq)]
struct DecodedMaterial {
    slot_index: i32,
    material_id: [u8; 16],
    archive_sha256: [u8; 32],
    name: String,
    archive: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedLayerRef {
    layer_index: i32,
    material_index: i32,
    layer_id: [u8; 16],
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedObjectRef {
    layer_index: i32,
    material_index: i32,
    material_source: u32,
    object_id: [u8; 16],
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedStream {
    token: u64,
    generation: u64,
    stream_kind: u32,
    manifest_limit: u32,
    materials: Vec<DecodedMaterial>,
    layer_refs: Vec<DecodedLayerRef>,
    object_refs: Vec<DecodedObjectRef>,
}

fn u32_le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

fn i32_le(bytes: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

fn u64_le(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"))
}

/// Independent decoder implementing the byte layout from `narwhal_material_archive.h`.
fn decode_stream(bytes: &[u8]) -> DecodedStream {
    assert!(bytes.len() >= STREAM_HEADER_SIZE);
    assert_eq!(u32_le(bytes, 0), ABI_VERSION);
    assert_eq!(u32_le(bytes, 4), STREAM_HEADER_SIZE as u32);
    let token = u64_le(bytes, 8);
    let generation = u64_le(bytes, 16);
    let stream_kind = u32_le(bytes, 24);
    let manifest_limit = u32_le(bytes, 28);
    let mat_count = u64_le(bytes, 32) as usize;
    let layer_count = u64_le(bytes, 40) as usize;
    let obj_count = u64_le(bytes, 48) as usize;
    assert_eq!(u64_le(bytes, 56), 0);

    let mut at = STREAM_HEADER_SIZE;
    let mut materials = Vec::with_capacity(mat_count);
    for _ in 0..mat_count {
        assert_eq!(u32_le(bytes, at), ABI_VERSION);
        let rec_size = u32_le(bytes, at + 4) as usize;
        assert!(rec_size >= MATERIAL_RECORD_PREFIX_SIZE);
        assert_eq!(u32_le(bytes, at + 8), RECORD_KIND_MATERIAL);
        let slot_index = i32_le(bytes, at + 12);
        let material_id: [u8; 16] = bytes[at + 16..at + 32].try_into().expect("uuid");
        let name_len = u64_le(bytes, at + 32) as usize;
        let archive_len = u64_le(bytes, at + 40) as usize;
        assert_eq!(
            MATERIAL_RECORD_PREFIX_SIZE + name_len + archive_len,
            rec_size
        );
        let archive_sha256: [u8; 32] = bytes[at + 48..at + 80].try_into().expect("sha256");
        let name_start = at + MATERIAL_RECORD_PREFIX_SIZE;
        let arch_start = name_start + name_len;
        let name = std::str::from_utf8(&bytes[name_start..arch_start])
            .expect("utf8")
            .to_owned();
        let archive = bytes[arch_start..arch_start + archive_len].to_vec();
        let expected_sha: [u8; 32] = Sha256::digest(&archive).into();
        assert_eq!(archive_sha256, expected_sha);
        materials.push(DecodedMaterial {
            slot_index,
            material_id,
            archive_sha256,
            name,
            archive,
        });
        at += rec_size;
    }

    let mut layer_refs = Vec::with_capacity(layer_count);
    for _ in 0..layer_count {
        assert_eq!(u32_le(bytes, at), ABI_VERSION);
        assert_eq!(u32_le(bytes, at + 4), LAYER_REF_RECORD_SIZE as u32);
        assert_eq!(u32_le(bytes, at + 8), RECORD_KIND_LAYER_REF);
        layer_refs.push(DecodedLayerRef {
            layer_index: i32_le(bytes, at + 12),
            material_index: i32_le(bytes, at + 16),
            layer_id: bytes[at + 24..at + 40].try_into().expect("uuid"),
        });
        at += LAYER_REF_RECORD_SIZE;
    }

    let mut object_refs = Vec::with_capacity(obj_count);
    for _ in 0..obj_count {
        assert_eq!(u32_le(bytes, at), ABI_VERSION);
        assert_eq!(u32_le(bytes, at + 4), OBJECT_REF_RECORD_SIZE as u32);
        assert_eq!(u32_le(bytes, at + 8), RECORD_KIND_OBJECT_REF);
        object_refs.push(DecodedObjectRef {
            layer_index: i32_le(bytes, at + 12),
            material_index: i32_le(bytes, at + 16),
            material_source: u32_le(bytes, at + 20),
            object_id: bytes[at + 32..at + 48].try_into().expect("uuid"),
        });
        at += OBJECT_REF_RECORD_SIZE;
    }
    assert_eq!(at, bytes.len());

    DecodedStream {
        token,
        generation,
        stream_kind,
        manifest_limit,
        materials,
        layer_refs,
        object_refs,
    }
}

fn uuid(tag: u8) -> [u8; 16] {
    [
        tag,
        0x11,
        0x22,
        0x33,
        0x44,
        0x55,
        0x66,
        0x77,
        0x88,
        0x99,
        0xAA,
        0xBB,
        0xCC,
        0xDD,
        0xEE,
        tag.max(1),
    ]
}

/// Literal archive payload encoding name="M", diffuse RGB(10, 20, 30), texture="tex.png".
fn literal_m3_archive() -> Vec<u8> {
    let mut out = Vec::from(b"3DM-MAT-V8\0".as_slice());
    out.extend_from_slice(&[10u8, 20u8, 30u8, 255u8]);
    out.extend_from_slice(b"tex.png");
    out
}

fn read_checked_c(token: u64) -> Vec<u8> {
    let needed = unsafe { narwhal_material_archive_read_v1(token, std::ptr::null_mut(), 0) };
    assert!(
        needed >= STREAM_HEADER_SIZE as i64,
        "unexpected read query {needed}"
    );

    // Short capacity must leave caller sentinel bytes byte-for-byte untouched.
    let mut sentinel = vec![0xA5u8; (needed as usize) - 1];
    let got_short =
        unsafe { narwhal_material_archive_read_v1(token, sentinel.as_mut_ptr(), sentinel.len()) };
    assert_eq!(got_short, needed);
    assert!(
        sentinel.iter().all(|&b| b == 0xA5),
        "short read must not write"
    );

    let mut exact = vec![0u8; needed as usize];
    let got_exact =
        unsafe { narwhal_material_archive_read_v1(token, exact.as_mut_ptr(), exact.len()) };
    assert_eq!(got_exact, needed);
    exact
}

#[test]
fn literal_slot3_gaps_sources_and_transactional_replace() {
    assert_eq!(narwhal_material_archive_abi(), ABI_VERSION);

    let m_id = uuid(0x30);
    let l_id = uuid(0x10);
    let a_id = uuid(0xA1);
    let b_id = uuid(0xB2);
    let m_name = b"M";
    let m_archive = literal_m3_archive();
    let expected_sha: [u8; 32] = Sha256::digest(&m_archive).into();

    let mat_entry = MaterialArchiveEntryV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<MaterialArchiveEntryV1>() as u32,
        slot_index: 3,
        flags: 0,
        material_id: m_id,
        name: m_name.as_ptr(),
        name_len: m_name.len() as u64,
        archive: m_archive.as_ptr(),
        archive_len: m_archive.len() as u64,
    };
    let layer_ref = MaterialLayerRefV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<MaterialLayerRefV1>() as u32,
        layer_index: 0,
        material_index: 3,
        layer_id: l_id,
    };
    let obj_refs = [
        MaterialObjectRefV1 {
            abi_version: ABI_VERSION,
            record_size: size_of::<MaterialObjectRefV1>() as u32,
            layer_index: 0,
            material_index: 3,
            material_source: MATERIAL_SOURCE_FROM_OBJECT,
            flags: 0,
            object_id: a_id,
        },
        MaterialObjectRefV1 {
            abi_version: ABI_VERSION,
            record_size: size_of::<MaterialObjectRefV1>() as u32,
            layer_index: 0,
            material_index: UNSET_INDEX,
            material_source: MATERIAL_SOURCE_FROM_LAYER,
            flags: 0,
            object_id: b_id,
        },
    ];

    let snap_req = MaterialArchiveSnapshotRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<MaterialArchiveSnapshotRequestV1>() as u32,
        manifest_limit: 4,
        flags: 0,
        generation: 10,
        materials: &mat_entry,
        material_count: 1,
        layer_refs: &layer_ref,
        layer_ref_count: 1,
        object_refs: obj_refs.as_ptr(),
        object_ref_count: obj_refs.len() as u64,
    };

    let mut snap_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(&snap_req, &mut snap_tok) },
        OK
    );
    assert_ne!(snap_tok, 0);

    let snap_decoded = decode_stream(&read_checked_c(snap_tok));
    assert_eq!(snap_decoded.token, snap_tok);
    assert_eq!(snap_decoded.generation, 10);
    assert_eq!(snap_decoded.stream_kind, STREAM_KIND_SNAPSHOT);
    assert_eq!(snap_decoded.manifest_limit, 4);
    assert_eq!(snap_decoded.materials.len(), 1);
    assert_eq!(snap_decoded.materials[0].slot_index, 3);
    assert_eq!(snap_decoded.materials[0].material_id, m_id);
    assert_eq!(snap_decoded.materials[0].name, "M");
    assert_eq!(snap_decoded.materials[0].archive, m_archive);
    assert_eq!(snap_decoded.materials[0].archive_sha256, expected_sha);
    assert_eq!(
        snap_decoded.layer_refs,
        vec![DecodedLayerRef {
            layer_index: 0,
            material_index: 3,
            layer_id: l_id
        }]
    );
    assert_eq!(
        snap_decoded.object_refs,
        vec![
            DecodedObjectRef {
                layer_index: 0,
                material_index: 3,
                material_source: MATERIAL_SOURCE_FROM_OBJECT,
                object_id: a_id,
            },
            DecodedObjectRef {
                layer_index: 0,
                material_index: UNSET_INDEX,
                material_source: MATERIAL_SOURCE_FROM_LAYER,
                object_id: b_id,
            },
        ]
    );

    // Transactional replacement inheriting source refs preserves slot 3, gaps, UUID, archive, modes.
    let repl_req = MaterialArchiveReplaceRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<MaterialArchiveReplaceRequestV1>() as u32,
        target_manifest_limit: 4,
        flags: FLAG_INHERIT_SOURCE_REFS,
        source_token: snap_tok,
        expected_source_generation: 10,
        materials: &mat_entry,
        material_count: 1,
        layer_refs: std::ptr::null(),
        layer_ref_count: 0,
        object_refs: std::ptr::null(),
        object_ref_count: 0,
    };
    let mut repl_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_material_archive_replace_v1(&repl_req, &mut repl_tok) },
        OK
    );
    assert_ne!(repl_tok, 0);
    assert_ne!(repl_tok, snap_tok);

    let repl_decoded = decode_stream(&read_checked_c(repl_tok));
    assert_eq!(repl_decoded.stream_kind, STREAM_KIND_REPLACEMENT);
    assert_eq!(repl_decoded.materials[0].slot_index, 3);
    assert_eq!(repl_decoded.materials[0].material_id, m_id);
    assert_eq!(repl_decoded.materials[0].archive, m_archive);
    assert!(repl_decoded.materials[0]
        .archive
        .windows(4)
        .any(|w| w == [10, 20, 30, 255]));
    assert!(repl_decoded.materials[0]
        .archive
        .windows(7)
        .any(|w| w == b"tex.png"));
    assert_eq!(repl_decoded.layer_refs, snap_decoded.layer_refs);
    assert_eq!(repl_decoded.object_refs, snap_decoded.object_refs);

    assert_eq!(narwhal_material_archive_release_v1(repl_tok), OK);
    assert_eq!(narwhal_material_archive_release_v1(snap_tok), OK);
}

#[test]
fn dangling_references_and_failed_addition_refuse_without_replacement_or_source_mutation() {
    let m_id = uuid(0x31);
    let l_id = uuid(0x12);
    let a_id = uuid(0xA2);
    let b_id = uuid(0xB3);
    let m_archive = literal_m3_archive();

    let src_tok = material_archive::snapshot(
        4,
        20,
        &[MaterialRecord {
            slot_index: 3,
            material_id: m_id,
            name: "M".into(),
            archive: m_archive.clone(),
        }],
        &[LayerMaterialRef {
            layer_index: 0,
            material_index: 3,
            layer_id: l_id,
        }],
        &[
            ObjectMaterialRef {
                layer_index: 0,
                material_index: 3,
                material_source: MATERIAL_SOURCE_FROM_OBJECT,
                object_id: a_id,
            },
            ObjectMaterialRef {
                layer_index: 0,
                material_index: UNSET_INDEX,
                material_source: MATERIAL_SOURCE_FROM_LAYER,
                object_id: b_id,
            },
        ],
    )
    .expect("snapshot");

    let before_bytes = material_archive::read(src_tok).expect("read before");

    // 1. Renumbering M3 -> 0 without remapping L->3 / A->3 must refuse DANGLING_REF.
    let renumbered = MaterialArchiveEntryV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<MaterialArchiveEntryV1>() as u32,
        slot_index: 0,
        flags: 0,
        material_id: m_id,
        name: b"M".as_ptr(),
        name_len: 1,
        archive: m_archive.as_ptr(),
        archive_len: m_archive.len() as u64,
    };
    let bad_req = MaterialArchiveReplaceRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<MaterialArchiveReplaceRequestV1>() as u32,
        target_manifest_limit: 4,
        flags: FLAG_INHERIT_SOURCE_REFS,
        source_token: src_tok,
        expected_source_generation: 20,
        materials: &renumbered,
        material_count: 1,
        layer_refs: std::ptr::null(),
        layer_ref_count: 0,
        object_refs: std::ptr::null(),
        object_ref_count: 0,
    };
    let mut sentinel_tok = 0xDEADBEEFCAFEBABEu64;
    assert_eq!(
        unsafe { narwhal_material_archive_replace_v1(&bad_req, &mut sentinel_tok) },
        DANGLING_REF
    );
    assert_eq!(sentinel_tok, 0xDEADBEEFCAFEBABEu64);

    // 2. Empty replacement material table while refs still target slot 3 -> DANGLING_REF.
    let empty_req = MaterialArchiveReplaceRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<MaterialArchiveReplaceRequestV1>() as u32,
        target_manifest_limit: 0,
        flags: FLAG_INHERIT_SOURCE_REFS,
        source_token: src_tok,
        expected_source_generation: 20,
        materials: std::ptr::null(),
        material_count: 0,
        layer_refs: std::ptr::null(),
        layer_ref_count: 0,
        object_refs: std::ptr::null(),
        object_ref_count: 0,
    };
    assert_eq!(
        unsafe { narwhal_material_archive_replace_v1(&empty_req, &mut sentinel_tok) },
        DANGLING_REF
    );
    assert_eq!(sentinel_tok, 0xDEADBEEFCAFEBABEu64);

    // 3. Object FromParent targeting absent slot 7 -> DANGLING_REF.
    assert_eq!(
        material_archive::replace(
            src_tok,
            20,
            false,
            4,
            &[MaterialRecord {
                slot_index: 3,
                material_id: m_id,
                name: "M".into(),
                archive: m_archive.clone(),
            }],
            &[LayerMaterialRef {
                layer_index: 0,
                material_index: 3,
                layer_id: l_id,
            }],
            &[ObjectMaterialRef {
                layer_index: 0,
                material_index: 7,
                material_source: MATERIAL_SOURCE_FROM_PARENT,
                object_id: a_id,
            }],
        ),
        Err(DANGLING_REF)
    );

    // 4. Object referencing absent layer index -> DANGLING_REF.
    assert_eq!(
        material_archive::replace(
            src_tok,
            20,
            false,
            4,
            &[MaterialRecord {
                slot_index: 3,
                material_id: m_id,
                name: "M".into(),
                archive: m_archive,
            }],
            &[LayerMaterialRef {
                layer_index: 0,
                material_index: 3,
                layer_id: l_id,
            }],
            &[ObjectMaterialRef {
                layer_index: 9,
                material_index: UNSET_INDEX,
                material_source: MATERIAL_SOURCE_FROM_LAYER,
                object_id: b_id,
            }],
        ),
        Err(DANGLING_REF)
    );

    // Source snapshot remains byte-identical after all refused replacements.
    assert_eq!(
        material_archive::read(src_tok).expect("read after"),
        before_bytes
    );
    assert_eq!(narwhal_material_archive_release_v1(src_tok), OK);
}

#[test]
fn malformed_abi_pointers_aliasing_overflow_and_utf8_refuse_cleanly() {
    let m_id = uuid(0x41);
    let m_archive = literal_m3_archive();
    let valid_entry = MaterialArchiveEntryV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<MaterialArchiveEntryV1>() as u32,
        slot_index: 1,
        flags: 0,
        material_id: m_id,
        name: b"M1".as_ptr(),
        name_len: 2,
        archive: m_archive.as_ptr(),
        archive_len: m_archive.len() as u64,
    };

    let mut out_tok = 0x1234_5678_9ABC_DEF0u64;

    // Null request / null token
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(std::ptr::null(), &mut out_tok) },
        INVALID
    );
    let base_req = MaterialArchiveSnapshotRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<MaterialArchiveSnapshotRequestV1>() as u32,
        manifest_limit: 2,
        flags: 0,
        generation: 1,
        materials: &valid_entry,
        material_count: 1,
        layer_refs: std::ptr::null(),
        layer_ref_count: 0,
        object_refs: std::ptr::null(),
        object_ref_count: 0,
    };
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(&base_req, std::ptr::null_mut()) },
        INVALID
    );

    // Wrong ABI version and wrong record_size
    let mut bad_ver = base_req;
    bad_ver.abi_version = 2;
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(&bad_ver, &mut out_tok) },
        INVALID
    );
    let mut bad_size = base_req;
    bad_size.record_size -= 4;
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(&bad_size, &mut out_tok) },
        INVALID
    );
    assert_eq!(out_tok, 0x1234_5678_9ABC_DEF0u64);

    // Misaligned token pointer
    let mut aligned_buf = [0u64; 2];
    let misaligned_tok = unsafe { aligned_buf.as_mut_ptr().cast::<u8>().add(1).cast::<u64>() };
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(&base_req, misaligned_tok) },
        INVALID
    );

    // Overlapping token and request
    let mut req_copy = base_req;
    let alias_tok = (&mut req_copy as *mut MaterialArchiveSnapshotRequestV1).cast::<u64>();
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(&req_copy, alias_tok) },
        INVALID
    );

    // Count overflow / limit
    let mut huge_count = base_req;
    huge_count.material_count = (MAX_MATERIALS as u64) + 1;
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(&huge_count, &mut out_tok) },
        LIMIT
    );

    // Bad entry: invalid UTF-8 name, interior NUL, empty archive, nil UUID, slot >= limit, duplicate slot
    let bad_utf8 = [0xFFu8, 0xFEu8];
    let mut bad_entry = valid_entry;
    bad_entry.name = bad_utf8.as_ptr();
    bad_entry.name_len = bad_utf8.len() as u64;
    let mut bad_entry_req = base_req;
    bad_entry_req.materials = &bad_entry;
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(&bad_entry_req, &mut out_tok) },
        INVALID
    );

    let nul_name = b"a\0b";
    let mut nul_entry = valid_entry;
    nul_entry.name = nul_name.as_ptr();
    nul_entry.name_len = nul_name.len() as u64;
    bad_entry_req.materials = &nul_entry;
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(&bad_entry_req, &mut out_tok) },
        INVALID
    );

    let mut empty_arch = valid_entry;
    empty_arch.archive_len = 0;
    bad_entry_req.materials = &empty_arch;
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(&bad_entry_req, &mut out_tok) },
        INVALID
    );

    let mut nil_uuid_entry = valid_entry;
    nil_uuid_entry.material_id = [0u8; 16];
    bad_entry_req.materials = &nil_uuid_entry;
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(&bad_entry_req, &mut out_tok) },
        INVALID
    );

    let mut oob_slot = valid_entry;
    oob_slot.slot_index = 2; // == manifest_limit
    bad_entry_req.materials = &oob_slot;
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(&bad_entry_req, &mut out_tok) },
        INVALID
    );

    // Invalid read_v1 descriptors
    assert_eq!(
        unsafe { narwhal_material_archive_read_v1(1, std::ptr::null_mut(), 16) },
        -(INVALID as i64)
    );
    let mut small = [0u8; 8];
    assert_eq!(
        unsafe { narwhal_material_archive_read_v1(1, small.as_mut_ptr(), MAX_OUTPUT_CAPACITY + 1) },
        -(INVALID as i64)
    );
    assert_eq!(
        unsafe { narwhal_material_archive_read_v1(0, std::ptr::null_mut(), 0) },
        -(ABSENT as i64)
    );
    assert_eq!(narwhal_material_archive_release_v1(0), ABSENT);
}

#[test]
fn stale_generation_busy_close_and_drain_and_slot_reuse_are_enforced() {
    let tok = material_archive::snapshot(
        4,
        55,
        &[MaterialRecord {
            slot_index: 3,
            material_id: uuid(0x61),
            name: "M".into(),
            archive: literal_m3_archive(),
        }],
        &[],
        &[],
    )
    .expect("snapshot");

    // Stale expected_source_generation refuses STALE.
    assert_eq!(
        material_archive::replace(tok, 54, true, 4, &[], &[], &[]),
        Err(STALE)
    );

    // Acquire a reader lease -> release must return BUSY without freeing.
    let lease = MaterialArchiveLease::acquire(tok).expect("acquire lease");
    assert_eq!(lease.generation(), 55);
    assert_eq!(narwhal_material_archive_release_v1(tok), BUSY);
    assert!(lease.is_cancelled().expect("still present while BUSY"));

    // New acquisitions on closing token must refuse CANCELLED.
    assert_eq!(
        unsafe { narwhal_material_archive_read_v1(tok, std::ptr::null_mut(), 0) },
        -(CANCELLED as i64)
    );
    assert_eq!(
        material_archive::replace(tok, 55, true, 4, &[], &[], &[]),
        Err(CANCELLED)
    );

    // Still BUSY on second release attempt while lease is held.
    assert_eq!(narwhal_material_archive_release_v1(tok), BUSY);

    // Drop lease -> retry release succeeds and frees token.
    drop(lease);
    assert_eq!(narwhal_material_archive_release_v1(tok), OK);
    assert_eq!(narwhal_material_archive_release_v1(tok), ABSENT);
    assert_eq!(
        unsafe { narwhal_material_archive_read_v1(tok, std::ptr::null_mut(), 0) },
        -(ABSENT as i64)
    );

    // Allocate a new token (may reuse the freed slot) -> generation tag distinguishes it from retired `tok`.
    let tok2 = material_archive::snapshot(
        1,
        0,
        &[MaterialRecord {
            slot_index: 0,
            material_id: uuid(0x62),
            name: "M0".into(),
            archive: literal_m3_archive(),
        }],
        &[],
        &[],
    )
    .expect("snapshot 2");
    assert_ne!(tok2, tok);
    assert_eq!(narwhal_material_archive_release_v1(tok), ABSENT);
    assert_eq!(narwhal_material_archive_release_v1(tok2), OK);
}

#[test]
fn empty_layer_table_refuses_from_layer_and_high_caller_generation_does_not_exhaust_allocator() {
    // Empty layer table with a FromLayer object must refuse DANGLING_REF, not skip validation.
    assert_eq!(
        material_archive::snapshot(
            4,
            1,
            &[MaterialRecord {
                slot_index: 3,
                material_id: uuid(0x71),
                name: "M".into(),
                archive: literal_m3_archive(),
            }],
            &[],
            &[ObjectMaterialRef {
                layer_index: 9,
                material_index: UNSET_INDEX,
                material_source: MATERIAL_SOURCE_FROM_LAYER,
                object_id: uuid(0x72),
            }],
        ),
        Err(DANGLING_REF)
    );

    // A high caller-supplied generation must not exhaust the shared automatic allocator.
    let high_tok = material_archive::snapshot(
        4,
        u64::MAX - 2,
        &[MaterialRecord {
            slot_index: 3,
            material_id: uuid(0x73),
            name: "M".into(),
            archive: literal_m3_archive(),
        }],
        &[],
        &[],
    )
    .expect("high-generation snapshot");

    let repl_tok = material_archive::replace(
        high_tok,
        u64::MAX - 2,
        true,
        4,
        &[MaterialRecord {
            slot_index: 3,
            material_id: uuid(0x73),
            name: "M".into(),
            archive: literal_m3_archive(),
        }],
        &[],
        &[],
    )
    .expect("replace on high-generation snapshot");

    let auto_tok = material_archive::snapshot(
        1,
        0,
        &[MaterialRecord {
            slot_index: 0,
            material_id: uuid(0x74),
            name: "Auto".into(),
            archive: literal_m3_archive(),
        }],
        &[],
        &[],
    )
    .expect("unrelated automatic snapshot must still succeed");

    assert_eq!(narwhal_material_archive_release_v1(auto_tok), OK);
    assert_eq!(narwhal_material_archive_release_v1(repl_tok), OK);
    assert_eq!(narwhal_material_archive_release_v1(high_tok), OK);
}

#[test]
fn oversized_total_stream_budget_refuses_before_payload_copy() {
    let chunk = vec![0xABu8; 64 * 1024 * 1024]; // MAX_ARCHIVE_BYTES (64 MiB)
    let mut entries = Vec::with_capacity(9);
    for idx in 0..9u8 {
        entries.push(MaterialArchiveEntryV1 {
            abi_version: ABI_VERSION,
            record_size: size_of::<MaterialArchiveEntryV1>() as u32,
            slot_index: i32::from(idx),
            flags: 0,
            material_id: uuid(0x80 + idx),
            name: b"Big".as_ptr(),
            name_len: 3,
            archive: chunk.as_ptr(),
            archive_len: chunk.len() as u64,
        });
    }
    let req = MaterialArchiveSnapshotRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<MaterialArchiveSnapshotRequestV1>() as u32,
        manifest_limit: 9,
        flags: 0,
        generation: 1,
        materials: entries.as_ptr(),
        material_count: entries.len() as u64,
        layer_refs: std::ptr::null(),
        layer_ref_count: 0,
        object_refs: std::ptr::null(),
        object_ref_count: 0,
    };
    let mut tok = 0x99u64;
    assert_eq!(
        unsafe { narwhal_material_archive_snapshot_v1(&req, &mut tok) },
        LIMIT
    );
    assert_eq!(tok, 0x99u64);
}
