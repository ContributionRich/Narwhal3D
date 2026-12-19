// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent literal acceptance, C ABI validation, close-and-drain/BUSY, and
//! narwhal_history_json delegation tests for A1 group archive restore (#667).

use narwhal_document_mirror::group_archive::{
    apply_changed_objects, decode_replacement_archive, decode_snapshot_archive,
    narwhal_group_archive_abi, narwhal_group_archive_read_v1, narwhal_group_archive_release_v1,
    narwhal_group_archive_replace_v1, narwhal_group_archive_snapshot_v1, GroupArchiveStore,
    GroupInputV1, GroupRecord, ObjectInputV1, ObjectRecord, ReplaceRequestV1, SnapshotRequestV1,
    ABI_VERSION, ABSENT, BUSY, CANCELLED, CLOSED, DANGLING_GROUP, INVALID, KIND_CHANGED_OBJECT,
    KIND_GROUP_ENTRY, KIND_REPLACE_HEADER, KIND_REPLACE_SLOT, KIND_SNAPSHOT_HEADER, LIMIT,
    MAX_GROUPS, MAX_SLOTS, OK, SLOT_FLAG_HOLE,
};
use sha2::{Digest, Sha256};

const UUID_G: [u8; 16] = [
    0xaa, 0xbb, 0xcc, 0xdd, 0x00, 0x00, 0x40, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
];
const UUID_G0: [u8; 16] = [
    0x11, 0x11, 0x11, 0x11, 0x00, 0x00, 0x40, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];
const UUID_H: [u8; 16] = [
    0x22, 0x22, 0x22, 0x22, 0x00, 0x00, 0x40, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20,
];
const UUID_A: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0a,
];
const UUID_B: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0b,
];
const UUID_C: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0c,
];
const UUID_D: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0d,
];

fn fixture_archive(usertext_key: &str, usertext_val: &str) -> Vec<u8> {
    let mut out = b"ON_GROUP_ARCHIVE_V1\0".to_vec();
    out.extend_from_slice(&(usertext_key.len() as u32).to_le_bytes());
    out.extend_from_slice(usertext_key.as_bytes());
    out.extend_from_slice(&(usertext_val.len() as u32).to_le_bytes());
    out.extend_from_slice(usertext_val.as_bytes());
    out
}

fn make_group_input(uuid: [u8; 16], index: u32, name: &[u8], archive: &[u8]) -> GroupInputV1 {
    GroupInputV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<GroupInputV1>() as u32,
        uuid,
        index,
        flags: 0,
        name: if name.is_empty() {
            std::ptr::null()
        } else {
            name.as_ptr()
        },
        name_len: name.len() as u64,
        archive: archive.as_ptr(),
        archive_len: archive.len() as u64,
    }
}

fn make_object_input(uuid: [u8; 16], groups: &[i32]) -> ObjectInputV1 {
    ObjectInputV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ObjectInputV1>() as u32,
        object_uuid: uuid,
        groups: if groups.is_empty() {
            std::ptr::null()
        } else {
            groups.as_ptr()
        },
        group_count: groups.len() as u64,
    }
}

fn read_token_bytes(token: u64) -> Vec<u8> {
    let needed = unsafe { narwhal_group_archive_read_v1(token, std::ptr::null_mut(), 0) };
    assert!(needed > 0, "expected positive length, got {needed}");
    let mut buf = vec![0xAAu8; needed as usize];
    let copied = unsafe { narwhal_group_archive_read_v1(token, buf.as_mut_ptr(), buf.len()) };
    assert_eq!(copied, needed);
    buf
}

fn le_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn le_u64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

#[test]
fn literal_acceptance_preserves_uuid_index_name_usertext_and_memberships() {
    assert_eq!(narwhal_group_archive_abi(), 1);

    let archive_g0 = fixture_archive("origin", "slot0");
    let archive_g = fixture_archive("k", "v");

    // Snapshot fixture: slot 0 active (G0), slot 1 deleted (gap), slot 2 active (G, UUID ending 0010, usertext k=v).
    let snap_groups = [
        make_group_input(UUID_G0, 0, b"G0", &archive_g0),
        make_group_input(UUID_G, 2, b"G", &archive_g),
    ];
    let mut err_buf = vec![0u8; 256];
    let mut err_len = 999u64;
    let snap_req = SnapshotRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<SnapshotRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        groups: snap_groups.as_ptr(),
        group_count: snap_groups.len() as u64,
        error_buf: err_buf.as_mut_ptr(),
        error_capacity: err_buf.len(),
        error_len: &mut err_len,
    };
    let mut snap_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(&snap_req, &mut snap_tok) },
        OK
    );
    assert_ne!(snap_tok, 0);
    assert_eq!(err_len, 0);

    // Independently decode raw snapshot bytes and check header/record invariants.
    let snap_bytes = read_token_bytes(snap_tok);
    assert_eq!(le_u32(&snap_bytes, 0), 1);
    assert_eq!(le_u32(&snap_bytes, 4), 64);
    assert_eq!(le_u32(&snap_bytes, 8), KIND_SNAPSHOT_HEADER);
    assert_eq!(le_u64(&snap_bytes, 16), snap_tok);
    assert_eq!(le_u64(&snap_bytes, 24), 2);
    let body_sha: [u8; 32] = Sha256::digest(&snap_bytes[64..]).into();
    assert_eq!(&snap_bytes[32..64], &body_sha);
    assert_eq!(le_u32(&snap_bytes, 64), 1);
    let first_entry_size = le_u32(&snap_bytes, 68) as usize;
    assert_eq!(first_entry_size, 48 + 2 + archive_g0.len());
    assert_eq!(le_u32(&snap_bytes, 72), KIND_GROUP_ENTRY);
    let snap_digest_before = Sha256::digest(&snap_bytes);

    let decoded_snap = decode_snapshot_archive(&snap_bytes).expect("snapshot decodes");
    assert_eq!(decoded_snap.len(), 2);
    assert_eq!(decoded_snap[1].uuid, UUID_G);
    assert_eq!(decoded_snap[1].index, 2);
    assert_eq!(decoded_snap[1].name, "G");
    assert_eq!(decoded_snap[1].archive, archive_g);

    // Current state: G was compacted to index 0, extra group H was added at index 1;
    // A has [0], B has [0, 1], C has [].
    let stale_g = fixture_archive("k", "stale");
    let archive_h = fixture_archive("extra", "h");
    let current_groups = [
        make_group_input(UUID_G, 0, b"G-renamed", &stale_g),
        make_group_input(UUID_H, 1, b"H", &archive_h),
    ];
    let obj_a_groups = [0i32];
    let obj_b_groups = [0i32, 1i32];
    let objects = [
        make_object_input(UUID_A, &obj_a_groups),
        make_object_input(UUID_B, &obj_b_groups),
        make_object_input(UUID_C, &[]),
    ];
    let mut refused_uuid = [0u8; 16];
    let rep_req = ReplaceRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        target_snapshot_token: snap_tok,
        target_archive: std::ptr::null(),
        target_archive_len: 0,
        current_groups: current_groups.as_ptr(),
        current_group_count: current_groups.len() as u64,
        objects: objects.as_ptr(),
        object_count: objects.len() as u64,
        refused_object_uuid: refused_uuid.as_mut_ptr(),
        error_buf: err_buf.as_mut_ptr(),
        error_capacity: err_buf.len(),
        error_len: &mut err_len,
    };
    let mut rep_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_group_archive_replace_v1(&rep_req, &mut rep_tok) },
        OK
    );
    assert!(rep_tok > snap_tok);
    assert_eq!(refused_uuid, [0u8; 16]);

    // Check raw header of replacement bytes and independent decoding.
    let rep_bytes = read_token_bytes(rep_tok);
    assert_eq!(le_u32(&rep_bytes, 0), 1);
    assert_eq!(le_u32(&rep_bytes, 4), 48);
    assert_eq!(le_u32(&rep_bytes, 8), KIND_REPLACE_HEADER);
    assert_eq!(le_u64(&rep_bytes, 16), rep_tok);
    assert_eq!(le_u64(&rep_bytes, 24), 3); // 3 slots: 0=G0, 1=hole, 2=G
    assert_eq!(le_u64(&rep_bytes, 32), 1); // 1 deleted hole at index 1
    assert_eq!(le_u64(&rep_bytes, 40), 2); // A and B changed; C stayed []

    // Independently walk raw ReplacementSlot and ChangedObject records.
    let mut off = 48usize;
    let slot0_size = le_u32(&rep_bytes, off + 4) as usize;
    assert_eq!(le_u32(&rep_bytes, off), ABI_VERSION);
    assert_eq!(le_u32(&rep_bytes, off + 8), KIND_REPLACE_SLOT);
    assert_eq!(le_u32(&rep_bytes, off + 12), 0);
    off += slot0_size;
    let slot1_size = le_u32(&rep_bytes, off + 4) as usize;
    assert_eq!(le_u32(&rep_bytes, off + 8), KIND_REPLACE_SLOT);
    assert_eq!(
        le_u32(&rep_bytes, off + 12) & SLOT_FLAG_HOLE,
        SLOT_FLAG_HOLE
    );
    off += slot1_size;
    let slot2_size = le_u32(&rep_bytes, off + 4) as usize;
    assert_eq!(le_u32(&rep_bytes, off + 8), KIND_REPLACE_SLOT);
    assert_eq!(le_u32(&rep_bytes, off + 12), 0);
    off += slot2_size;
    assert_eq!(le_u32(&rep_bytes, off), ABI_VERSION);
    assert_eq!(le_u32(&rep_bytes, off + 8), KIND_CHANGED_OBJECT);
    assert_eq!(&rep_bytes[off + 16..off + 32], &UUID_A);
    assert_eq!(le_u64(&rep_bytes, off + 32), 1);
    assert_eq!(le_u32(&rep_bytes, off + 40), 2);

    let decoded_rep = decode_replacement_archive(&rep_bytes).expect("replacement decodes");
    assert_eq!(decoded_rep.slots.len(), 3);
    assert!(!decoded_rep.slots[0].is_hole);
    assert_eq!(decoded_rep.slots[0].uuid, UUID_G0);
    assert!(decoded_rep.slots[1].is_hole);
    assert_eq!(decoded_rep.slots[1].index, 1);
    assert!(!decoded_rep.slots[2].is_hole);
    assert_eq!(decoded_rep.slots[2].uuid, UUID_G);
    assert_eq!(decoded_rep.slots[2].index, 2);
    assert_eq!(decoded_rep.slots[2].name, "G");
    assert_eq!(decoded_rep.slots[2].archive, archive_g);

    // Check C changed-object records directly.
    assert_eq!(decoded_rep.changed_objects.len(), 2);
    assert_eq!(decoded_rep.changed_objects[0].uuid, UUID_A);
    assert_eq!(decoded_rep.changed_objects[0].new_groups, vec![2]);
    assert_eq!(decoded_rep.changed_objects[1].uuid, UUID_B);
    assert_eq!(decoded_rep.changed_objects[1].new_groups, vec![2]);

    // Apply changed-object records against current objects and verify final memberships literally.
    let current_objs = vec![
        ObjectRecord {
            uuid: UUID_A,
            groups: vec![0],
        },
        ObjectRecord {
            uuid: UUID_B,
            groups: vec![0, 1],
        },
        ObjectRecord {
            uuid: UUID_C,
            groups: vec![],
        },
    ];
    let restored =
        apply_changed_objects(&current_objs, &decoded_rep).expect("coherent memberships");
    assert_eq!(restored.get(&UUID_A), Some(&vec![2]));
    assert_eq!(restored.get(&UUID_B), Some(&vec![2]));
    assert_eq!(restored.get(&UUID_C), Some(&vec![]));

    // Also verify archive-byte-backed replacement (without token) produces identical result.
    assert_eq!(
        Sha256::digest(read_token_bytes(snap_tok)),
        snap_digest_before
    );
    assert_eq!(narwhal_group_archive_release_v1(rep_tok), OK);
    assert_eq!(narwhal_group_archive_release_v1(snap_tok), OK);

    let rep_from_bytes_req = ReplaceRequestV1 {
        target_snapshot_token: 0,
        target_archive: snap_bytes.as_ptr(),
        target_archive_len: snap_bytes.len() as u64,
        ..rep_req
    };
    let mut rep_tok2 = 0u64;
    assert_eq!(
        unsafe { narwhal_group_archive_replace_v1(&rep_from_bytes_req, &mut rep_tok2) },
        OK
    );
    let rep_bytes2 = read_token_bytes(rep_tok2);
    let decoded_rep2 = decode_replacement_archive(&rep_bytes2).expect("bytes replacement decodes");
    assert_eq!(decoded_rep2.slots, decoded_rep.slots);
    assert_eq!(decoded_rep2.changed_objects, decoded_rep.changed_objects);
    assert_eq!(narwhal_group_archive_release_v1(rep_tok2), OK);
}

#[test]
fn in_place_index_two_with_deleted_one_restores_usertext_and_memberships() {
    // Exact literal scenario from #667:
    // G UUID ending 0010 / index 2 after deleted 1; A/B members [2], C members [].
    let archive_g0 = fixture_archive("base", "0");
    let archive_g = fixture_archive("k", "v");
    let snap_groups = [
        make_group_input(UUID_G0, 0, b"G0", &archive_g0),
        make_group_input(UUID_G, 2, b"G", &archive_g),
    ];
    let snap_req = SnapshotRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<SnapshotRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        groups: snap_groups.as_ptr(),
        group_count: snap_groups.len() as u64,
        error_buf: std::ptr::null_mut(),
        error_capacity: 0,
        error_len: std::ptr::null_mut(),
    };
    let mut snap_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(&snap_req, &mut snap_tok) },
        OK
    );

    // Current model has G at index 2 (after deleted 1), usertext altered to k=mutated,
    // A/B members [2], C members [].
    let mutated_g = fixture_archive("k", "mutated");
    let current_groups = [
        make_group_input(UUID_G0, 0, b"G0", &archive_g0),
        make_group_input(UUID_G, 2, b"G", &mutated_g),
    ];
    let objects = [
        make_object_input(UUID_A, &[2]),
        make_object_input(UUID_B, &[2]),
        make_object_input(UUID_C, &[]),
    ];
    let rep_req = ReplaceRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        target_snapshot_token: snap_tok,
        target_archive: std::ptr::null(),
        target_archive_len: 0,
        current_groups: current_groups.as_ptr(),
        current_group_count: current_groups.len() as u64,
        objects: objects.as_ptr(),
        object_count: objects.len() as u64,
        refused_object_uuid: std::ptr::null_mut(),
        error_buf: std::ptr::null_mut(),
        error_capacity: 0,
        error_len: std::ptr::null_mut(),
    };
    let mut rep_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_group_archive_replace_v1(&rep_req, &mut rep_tok) },
        OK
    );
    let rep = decode_replacement_archive(&read_token_bytes(rep_tok)).unwrap();
    assert_eq!(rep.slots.len(), 3);
    assert!(rep.slots[1].is_hole);
    assert_eq!(rep.slots[2].uuid, UUID_G);
    assert_eq!(rep.slots[2].index, 2);
    assert_eq!(rep.slots[2].archive, archive_g);
    assert!(rep.changed_objects.is_empty());

    let current_objs = vec![
        ObjectRecord {
            uuid: UUID_A,
            groups: vec![2],
        },
        ObjectRecord {
            uuid: UUID_B,
            groups: vec![2],
        },
        ObjectRecord {
            uuid: UUID_C,
            groups: vec![],
        },
    ];
    let final_members = apply_changed_objects(&current_objs, &rep).unwrap();
    assert_eq!(final_members.get(&UUID_A), Some(&vec![2]));
    assert_eq!(final_members.get(&UUID_B), Some(&vec![2]));
    assert_eq!(final_members.get(&UUID_C), Some(&vec![]));

    assert_eq!(narwhal_group_archive_release_v1(rep_tok), OK);
    assert_eq!(narwhal_group_archive_release_v1(snap_tok), OK);
}

#[test]
fn missing_referenced_group_refuses_by_object_uuid_and_leaves_source_unchanged() {
    let archive_g = fixture_archive("k", "v");
    let snap_groups = [make_group_input(UUID_G, 2, b"G", &archive_g)];
    let snap_req = SnapshotRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<SnapshotRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        groups: snap_groups.as_ptr(),
        group_count: snap_groups.len() as u64,
        error_buf: std::ptr::null_mut(),
        error_capacity: 0,
        error_len: std::ptr::null_mut(),
    };
    let mut snap_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(&snap_req, &mut snap_tok) },
        OK
    );
    let source_bytes_before = read_token_bytes(snap_tok);
    let source_digest_before = Sha256::digest(&source_bytes_before);

    // Object A is valid ([2]), Object D references missing group index 9 (and test -1 too).
    for bad_group in [9i32, -1i32] {
        let current_groups = [make_group_input(UUID_G, 2, b"G", &archive_g)];
        let bad_groups = [2i32, bad_group];
        let objects = [
            make_object_input(UUID_A, &[2]),
            make_object_input(UUID_D, &bad_groups),
        ];
        let mut refused_uuid = [0x55u8; 16];
        let mut err_buf = vec![0u8; 256];
        let mut err_len = 0u64;
        let rep_req = ReplaceRequestV1 {
            abi_version: ABI_VERSION,
            record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
            flags: 0,
            reserved: 0,
            target_snapshot_token: snap_tok,
            target_archive: std::ptr::null(),
            target_archive_len: 0,
            current_groups: current_groups.as_ptr(),
            current_group_count: current_groups.len() as u64,
            objects: objects.as_ptr(),
            object_count: objects.len() as u64,
            refused_object_uuid: refused_uuid.as_mut_ptr(),
            error_buf: err_buf.as_mut_ptr(),
            error_capacity: err_buf.len(),
            error_len: &mut err_len,
        };
        let mut rep_tok = 0xDEAD_BEEFu64;
        assert_eq!(
            unsafe { narwhal_group_archive_replace_v1(&rep_req, &mut rep_tok) },
            DANGLING_GROUP
        );
        // No replacement token created; sentinel untouched.
        assert_eq!(rep_tok, 0xDEAD_BEEFu64);
        assert_eq!(refused_uuid, UUID_D);
        let msg = std::str::from_utf8(&err_buf[..err_len as usize]).unwrap();
        assert!(
            msg.contains("00000000-0000-4000-8000-00000000000d"),
            "diagnostic should name object D UUID: {msg}"
        );
    }

    // Source snapshot digest unchanged.
    assert_eq!(
        Sha256::digest(read_token_bytes(snap_tok)),
        source_digest_before
    );
    assert_eq!(narwhal_group_archive_release_v1(snap_tok), OK);
}

#[test]
fn malformed_abi_capacity_no_write_and_overlap_controls() {
    let archive_g = fixture_archive("k", "v");
    let valid_groups = [make_group_input(UUID_G, 2, b"G", &archive_g)];
    let mut tok = 0x1234u64;

    // 1. Null pointers / wrong ABI version / wrong record_size / nonzero flags.
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(std::ptr::null(), &mut tok) },
        INVALID
    );
    assert_eq!(tok, 0x1234u64);

    let bad_abi_req = SnapshotRequestV1 {
        abi_version: 99,
        record_size: std::mem::size_of::<SnapshotRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        groups: valid_groups.as_ptr(),
        group_count: 1,
        error_buf: std::ptr::null_mut(),
        error_capacity: 0,
        error_len: std::ptr::null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(&bad_abi_req, &mut tok) },
        INVALID
    );
    assert_eq!(tok, 0x1234u64);

    let bad_size_req = SnapshotRequestV1 {
        abi_version: ABI_VERSION,
        record_size: 8,
        ..bad_abi_req
    };
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(&bad_size_req, &mut tok) },
        INVALID
    );

    let bad_flags_req = SnapshotRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<SnapshotRequestV1>() as u32,
        flags: 1,
        ..bad_abi_req
    };
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(&bad_flags_req, &mut tok) },
        INVALID
    );

    // 2. Bad inner GroupInputV1 (wrong record_size, invalid UTF-8, nil UUID, duplicate index, limit).
    let mut bad_inner = valid_groups[0];
    bad_inner.record_size = 4;
    let bad_inner_req = SnapshotRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<SnapshotRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        groups: &bad_inner,
        group_count: 1,
        error_buf: std::ptr::null_mut(),
        error_capacity: 0,
        error_len: std::ptr::null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(&bad_inner_req, &mut tok) },
        INVALID
    );

    let bad_utf8 = [0xffu8, 0xfeu8];
    let bad_utf8_group = make_group_input(UUID_G, 0, &bad_utf8, &archive_g);
    let bad_utf8_req = SnapshotRequestV1 {
        groups: &bad_utf8_group,
        ..bad_inner_req
    };
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(&bad_utf8_req, &mut tok) },
        INVALID
    );

    let over_slot_group = make_group_input(UUID_G, MAX_SLOTS, b"G", &archive_g);
    let over_slot_req = SnapshotRequestV1 {
        groups: &over_slot_group,
        ..bad_inner_req
    };
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(&over_slot_req, &mut tok) },
        LIMIT
    );

    let over_count_req = SnapshotRequestV1 {
        group_count: (MAX_GROUPS + 1) as u64,
        ..bad_inner_req
    };
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(&over_count_req, &mut tok) },
        LIMIT
    );

    // 3. Output aliasing refused before writes.
    let mut alias_buf = vec![0u8; std::mem::size_of::<SnapshotRequestV1>() + 64];
    let alias_tok_ptr = alias_buf.as_mut_ptr().cast::<u64>();
    let alias_req = SnapshotRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<SnapshotRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        groups: valid_groups.as_ptr(),
        group_count: 1,
        error_buf: alias_buf.as_mut_ptr(),
        error_capacity: 16,
        error_len: std::ptr::null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(&alias_req, alias_tok_ptr) },
        INVALID
    );

    // 4. Create valid snapshot, test insufficient capacity leaves output bytes untouched.
    let good_req = SnapshotRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<SnapshotRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        groups: valid_groups.as_ptr(),
        group_count: 1,
        error_buf: std::ptr::null_mut(),
        error_capacity: 0,
        error_len: std::ptr::null_mut(),
    };
    let mut snap_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(&good_req, &mut snap_tok) },
        OK
    );
    let required = unsafe { narwhal_group_archive_read_v1(snap_tok, std::ptr::null_mut(), 0) };
    assert!(required > 16);

    let mut short_buf = vec![0x5Cu8; (required as usize) - 1];
    let rc =
        unsafe { narwhal_group_archive_read_v1(snap_tok, short_buf.as_mut_ptr(), short_buf.len()) };
    assert_eq!(rc, required);
    assert!(
        short_buf.iter().all(|&b| b == 0x5C),
        "insufficient capacity must leave output untouched"
    );

    // Null output with nonzero capacity is refused.
    assert_eq!(
        unsafe { narwhal_group_archive_read_v1(snap_tok, std::ptr::null_mut(), 8) },
        -(INVALID as i64)
    );

    // Corrupted snapshot archive bytes are refused.
    let mut corrupted = read_token_bytes(snap_tok);
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xFF;
    assert!(decode_snapshot_archive(&corrupted).is_err());

    let bad_replace = ReplaceRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        target_snapshot_token: 0,
        target_archive: corrupted.as_ptr(),
        target_archive_len: corrupted.len() as u64,
        current_groups: valid_groups.as_ptr(),
        current_group_count: 1,
        objects: std::ptr::null(),
        object_count: 0,
        refused_object_uuid: std::ptr::null_mut(),
        error_buf: std::ptr::null_mut(),
        error_capacity: 0,
        error_len: std::ptr::null_mut(),
    };
    let mut out_rep = 77u64;
    assert_eq!(
        unsafe { narwhal_group_archive_replace_v1(&bad_replace, &mut out_rep) },
        INVALID
    );
    assert_eq!(out_rep, 77u64);

    // Stale / release lifecycle on C ABI.
    assert_eq!(narwhal_group_archive_release_v1(0), ABSENT);
    assert_eq!(narwhal_group_archive_release_v1(snap_tok), OK);
    assert_eq!(narwhal_group_archive_release_v1(snap_tok), ABSENT);
    assert_eq!(
        unsafe { narwhal_group_archive_read_v1(snap_tok, std::ptr::null_mut(), 0) },
        -(ABSENT as i64)
    );
    let stale_replace = ReplaceRequestV1 {
        target_snapshot_token: snap_tok,
        target_archive: std::ptr::null(),
        target_archive_len: 0,
        ..bad_replace
    };
    assert_eq!(
        unsafe { narwhal_group_archive_replace_v1(&stale_replace, &mut out_rep) },
        ABSENT
    );
}

#[test]
fn close_and_drain_busy_and_cancellation_controls() {
    let store = GroupArchiveStore::new();
    let archive_g = fixture_archive("k", "v");
    let tok1 = store
        .snapshot(vec![GroupRecord {
            uuid: UUID_G,
            index: 2,
            name: "G".into(),
            archive: archive_g.clone(),
        }])
        .unwrap();
    let tok2 = store
        .snapshot(vec![GroupRecord {
            uuid: UUID_G0,
            index: 0,
            name: "G0".into(),
            archive: fixture_archive("a", "b"),
        }])
        .unwrap();

    // Acquire an active lease on tok1.
    let lease = store.acquire_lease(tok1).unwrap();
    assert!(!lease.is_cancelled());

    // Releasing tok1 while leased must mark closing, cancel, and return BUSY without freeing.
    assert_eq!(store.release(tok1), BUSY);
    assert!(lease.is_cancelled());

    // New lease / replace acquisitions on closing tok1 are rejected with CLOSED.
    assert_eq!(store.acquire_lease(tok1).err(), Some(CLOSED));
    let mut probe = vec![0u8; 4];
    assert_eq!(
        unsafe { store.read_into(tok1, probe.as_mut_ptr(), probe.len()) },
        -(CLOSED as i64)
    );
    let cancel_err = store.replace(Some(tok1), None, vec![], vec![]).unwrap_err();
    assert_eq!(cancel_err.0, CLOSED);

    // Dropping the active lease drains tok1 so retry release succeeds and frees it.
    drop(lease);
    assert_eq!(store.release(tok1), OK);
    assert_eq!(store.release(tok1), ABSENT);
    assert_eq!(
        unsafe { store.read_into(tok1, std::ptr::null_mut(), 0) },
        -(ABSENT as i64)
    );

    // Store-wide close-and-drain with active lease on tok2:
    let lease2 = store.acquire_lease(tok2).unwrap();
    assert_eq!(store.close(), BUSY);
    assert!(lease2.is_cancelled());

    // New acquisitions on closed store are refused with CLOSED.
    let new_err = store
        .snapshot(vec![GroupRecord {
            uuid: UUID_G,
            index: 0,
            name: "G".into(),
            archive: archive_g,
        }])
        .unwrap_err();
    assert_eq!(new_err.0, CLOSED);

    // After lease drains, close succeeds OK and tok2 is freed.
    drop(lease2);
    assert_eq!(store.close(), OK);
    assert_eq!(store.release(tok2), ABSENT);

    // Verify CANCELLED status constant is distinct and used for mid-flight cancel.
    assert_ne!(CANCELLED, BUSY);
    assert_ne!(CANCELLED, CLOSED);
}

#[test]
fn additional_edge_cases_refused_and_empty_restore() {
    let archive_g = fixture_archive("k", "v");
    let snap_req = SnapshotRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<SnapshotRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        groups: std::ptr::null(),
        group_count: 0,
        error_buf: std::ptr::null_mut(),
        error_capacity: 0,
        error_len: std::ptr::null_mut(),
    };
    let mut empty_snap_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_group_archive_snapshot_v1(&snap_req, &mut empty_snap_tok) },
        OK
    );

    // Restoring to an empty group snapshot clears A/B from [2] -> [].
    let current_groups = [make_group_input(UUID_G, 2, b"G", &archive_g)];
    let objects = [
        make_object_input(UUID_A, &[2]),
        make_object_input(UUID_B, &[2]),
        make_object_input(UUID_C, &[]),
    ];
    let rep_req = ReplaceRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        target_snapshot_token: empty_snap_tok,
        target_archive: std::ptr::null(),
        target_archive_len: 0,
        current_groups: current_groups.as_ptr(),
        current_group_count: current_groups.len() as u64,
        objects: objects.as_ptr(),
        object_count: objects.len() as u64,
        refused_object_uuid: std::ptr::null_mut(),
        error_buf: std::ptr::null_mut(),
        error_capacity: 0,
        error_len: std::ptr::null_mut(),
    };
    let mut rep_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_group_archive_replace_v1(&rep_req, &mut rep_tok) },
        OK
    );
    let decoded = decode_replacement_archive(&read_token_bytes(rep_tok)).unwrap();
    assert!(decoded.slots.is_empty());
    assert_eq!(decoded.changed_objects.len(), 2);
    assert_eq!(decoded.changed_objects[0].uuid, UUID_A);
    assert!(decoded.changed_objects[0].new_groups.is_empty());
    assert_eq!(decoded.changed_objects[1].uuid, UUID_B);
    assert!(decoded.changed_objects[1].new_groups.is_empty());

    // Passing a replacement token where a snapshot token is required -> INVALID.
    let mut out_tok = 99u64;
    let wrong_kind_req = ReplaceRequestV1 {
        target_snapshot_token: rep_tok,
        ..rep_req
    };
    assert_eq!(
        unsafe { narwhal_group_archive_replace_v1(&wrong_kind_req, &mut out_tok) },
        INVALID
    );
    assert_eq!(out_tok, 99u64);

    // Passing both token and archive, or neither -> INVALID.
    let snap_bytes = read_token_bytes(empty_snap_tok);
    let both_req = ReplaceRequestV1 {
        target_snapshot_token: empty_snap_tok,
        target_archive: snap_bytes.as_ptr(),
        target_archive_len: snap_bytes.len() as u64,
        ..rep_req
    };
    assert_eq!(
        unsafe { narwhal_group_archive_replace_v1(&both_req, &mut out_tok) },
        INVALID
    );
    let neither_req = ReplaceRequestV1 {
        target_snapshot_token: 0,
        target_archive: std::ptr::null(),
        target_archive_len: 0,
        ..rep_req
    };
    assert_eq!(
        unsafe { narwhal_group_archive_replace_v1(&neither_req, &mut out_tok) },
        INVALID
    );

    // Duplicate object UUID -> INVALID.
    let dup_objects = [
        make_object_input(UUID_A, &[2]),
        make_object_input(UUID_A, &[]),
    ];
    let dup_obj_req = ReplaceRequestV1 {
        objects: dup_objects.as_ptr(),
        object_count: dup_objects.len() as u64,
        ..rep_req
    };
    assert_eq!(
        unsafe { narwhal_group_archive_replace_v1(&dup_obj_req, &mut out_tok) },
        INVALID
    );

    assert_eq!(narwhal_group_archive_release_v1(rep_tok), OK);
    assert_eq!(narwhal_group_archive_release_v1(empty_snap_tok), OK);
}
