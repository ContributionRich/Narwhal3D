// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for A1 tables exact layer snapshot/replacement (`layer_archive`).
//!
//! All expectations are derived directly from fixture literals and independent
//! binary-layout assertions (never from the tested producer's own output).

use narwhal_document_mirror::layer_archive::*;
use std::mem::{align_of, offset_of, size_of};
use std::ptr;

const UUID_A: [u8; 16] = [
    0x11, 0x11, 0x11, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];
const UUID_B: [u8; 16] = [
    0x22, 0x22, 0x22, 0x22, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
];
const UUID_C: [u8; 16] = [
    0x33, 0x33, 0x33, 0x33, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03,
];
const UUID_MISSING: [u8; 16] = [
    0x99, 0x99, 0x99, 0x99, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x99,
];
const NIL: [u8; 16] = [0u8; 16];

struct OwnedUserString {
    key: Vec<u8>,
    value: Vec<u8>,
}

struct OwnedLayer {
    id: [u8; 16],
    parent_id: [u8; 16],
    slot_index: u32,
    flags: u32,
    color_rgba: [u8; 4],
    plot_color_rgba: [u8; 4],
    linetype_index: i32,
    render_material_index: i32,
    plot_weight: f64,
    name: Vec<u8>,
    user_strings: Vec<OwnedUserString>,
    c_user_strings: Vec<NlarUserString>,
    archive: Vec<u8>,
}

impl OwnedLayer {
    fn new(id: [u8; 16], parent_id: [u8; 16], slot_index: u32, name: &str) -> Self {
        Self {
            id,
            parent_id,
            slot_index,
            flags: NLAR_FLAG_VISIBLE,
            color_rgba: [255, 255, 255, 0],
            plot_color_rgba: [0, 0, 0, 0],
            linetype_index: -1,
            render_material_index: -1,
            plot_weight: 0.0,
            name: name.as_bytes().to_vec(),
            user_strings: Vec::new(),
            c_user_strings: Vec::new(),
            archive: Vec::new(),
        }
    }

    fn as_c_record(&mut self) -> NlarLayerRecord {
        self.c_user_strings.clear();
        for us in &self.user_strings {
            self.c_user_strings.push(NlarUserString {
                abi_version: NLAR_ABI_VERSION,
                record_size: size_of::<NlarUserString>() as u32,
                key_ptr: if us.key.is_empty() {
                    ptr::null()
                } else {
                    us.key.as_ptr()
                },
                key_len: us.key.len(),
                value_ptr: if us.value.is_empty() {
                    ptr::null()
                } else {
                    us.value.as_ptr()
                },
                value_len: us.value.len(),
                flags: 0,
                reserved: 0,
            });
        }
        NlarLayerRecord {
            abi_version: NLAR_ABI_VERSION,
            record_size: size_of::<NlarLayerRecord>() as u32,
            id: self.id,
            parent_id: self.parent_id,
            slot_index: self.slot_index,
            flags: self.flags,
            color_rgba: self.color_rgba,
            plot_color_rgba: self.plot_color_rgba,
            linetype_index: self.linetype_index,
            render_material_index: self.render_material_index,
            plot_weight: self.plot_weight,
            name_ptr: if self.name.is_empty() {
                ptr::null()
            } else {
                self.name.as_ptr()
            },
            name_len: self.name.len(),
            user_strings_ptr: if self.c_user_strings.is_empty() {
                ptr::null()
            } else {
                self.c_user_strings.as_ptr()
            },
            user_string_count: self.c_user_strings.len(),
            archive_ptr: if self.archive.is_empty() {
                ptr::null()
            } else {
                self.archive.as_ptr()
            },
            archive_len: self.archive.len(),
            reserved: 0,
        }
    }
}

fn fixture_layers() -> Vec<OwnedLayer> {
    let mut a = OwnedLayer::new(UUID_A, NIL, 0, "Root A");
    a.flags = NLAR_FLAG_VISIBLE;
    a.color_rgba = [10, 20, 30, 0];
    a.plot_color_rgba = [1, 2, 3, 0];
    a.plot_weight = 0.25;
    a.render_material_index = 4;
    a.archive = b"OPN-LAYER-A-ARCHIVE".to_vec();

    // Slot 1 is deleted (gap!). Child B is at slot 2 with parent A.
    let mut b = OwnedLayer::new(UUID_B, UUID_A, 2, "Child B");
    b.flags = NLAR_FLAG_LOCKED; // visible = false, locked = true
    b.color_rgba = [200, 100, 50, 0];
    b.plot_color_rgba = [10, 11, 12, 0];
    b.plot_weight = 0.5;
    b.linetype_index = 1;
    b.user_strings.push(OwnedUserString {
        key: b"k".to_vec(),
        value: b"v".to_vec(),
    });
    b.archive = b"OPN-LAYER-B-ARCHIVE-USERDATA".to_vec();

    vec![a, b]
}

fn take_snapshot(
    layers: &mut [OwnedLayer],
    current_layer_id: [u8; 16],
    slot_limit: u32,
    object_layers: &[i32],
) -> (i32, NlarResult) {
    let c_layers: Vec<NlarLayerRecord> = layers.iter_mut().map(OwnedLayer::as_c_record).collect();
    let req = NlarSnapshotRequest {
        abi_version: NLAR_ABI_VERSION,
        record_size: size_of::<NlarSnapshotRequest>() as u32,
        current_layer_id,
        slot_limit,
        flags: 0,
        layers_ptr: if c_layers.is_empty() {
            ptr::null()
        } else {
            c_layers.as_ptr()
        },
        layer_count: c_layers.len(),
        object_layer_indices_ptr: if object_layers.is_empty() {
            ptr::null()
        } else {
            object_layers.as_ptr()
        },
        object_layer_index_count: object_layers.len(),
        reserved: 0,
    };
    let mut res = NlarResult {
        abi_version: 0,
        record_size: 0,
        status: -1,
        error_code: 999,
        token: 999,
        required_bytes: 999,
        reserved: 999,
    };
    let rc = unsafe { narwhal_layer_archive_snapshot_v1(&req, &mut res) };
    (rc, res)
}

fn read_all(token: u64) -> (NlarReadResult, Vec<u8>) {
    let mut query = NlarReadResult {
        abi_version: 0,
        record_size: 0,
        status: -1,
        kind: 0,
        required_bytes: 0,
        written_bytes: 999,
        reserved: 0,
    };
    let rc = unsafe { narwhal_layer_archive_read_v1(token, ptr::null_mut(), 0, &mut query) };
    assert_eq!(rc, NLAR_CAPACITY);
    assert_eq!(query.written_bytes, 0);
    let mut buf = vec![0xCDu8; query.required_bytes];
    let mut out_res = query;
    let rc2 =
        unsafe { narwhal_layer_archive_read_v1(token, buf.as_mut_ptr(), buf.len(), &mut out_res) };
    assert_eq!(rc2, NLAR_OK);
    assert_eq!(out_res.written_bytes, buf.len());
    (out_res, buf)
}

#[test]
fn c_abi_struct_layout_and_constants() {
    #[cfg(target_pointer_width = "64")]
    {
        assert_eq!(size_of::<NlarUserString>(), 48);
        assert_eq!(align_of::<NlarUserString>(), 8);
        assert_eq!(offset_of!(NlarUserString, key_ptr), 8);
        assert_eq!(offset_of!(NlarUserString, flags), 40);

        assert_eq!(size_of::<NlarLayerRecord>(), 128);
        assert_eq!(align_of::<NlarLayerRecord>(), 8);
        assert_eq!(offset_of!(NlarLayerRecord, id), 8);
        assert_eq!(offset_of!(NlarLayerRecord, parent_id), 24);
        assert_eq!(offset_of!(NlarLayerRecord, slot_index), 40);
        assert_eq!(offset_of!(NlarLayerRecord, plot_weight), 64);
        assert_eq!(offset_of!(NlarLayerRecord, reserved), 120);

        assert_eq!(size_of::<NlarSnapshotRequest>(), 72);
        assert_eq!(offset_of!(NlarSnapshotRequest, current_layer_id), 8);
        assert_eq!(offset_of!(NlarSnapshotRequest, layers_ptr), 32);

        assert_eq!(size_of::<NlarReplaceRequest>(), 80);
        assert_eq!(offset_of!(NlarReplaceRequest, source_token), 8);
        assert_eq!(offset_of!(NlarReplaceRequest, layers_ptr), 40);

        assert_eq!(size_of::<NlarResult>(), 40);
        assert_eq!(size_of::<NlarReadResult>(), 40);
    }

    assert!(size_of::<NlarUserString>() >= 8 * 4);
    assert!(size_of::<NlarLayerRecord>() >= 64);
    assert!(size_of::<NlarResult>() >= 24);
    assert!(size_of::<NlarReadResult>() >= 24);
}

#[test]
fn independent_literal_acceptance_gaps_hierarchy_userdata_current_layer() {
    let mut layers = fixture_layers();
    let (rc, res) = take_snapshot(&mut layers, UUID_B, 3, &[2]);
    assert_eq!(rc, NLAR_OK);
    assert_eq!(res.abi_version, NLAR_ABI_VERSION);
    assert_eq!(res.record_size as usize, size_of::<NlarResult>());
    assert_eq!(res.error_code, NLAR_ERR_NONE);
    assert_ne!(res.token, 0);
    assert!(res.required_bytes > 48);

    // Insufficient capacity leaves output bytes completely untouched.
    let mut canary = vec![0xA5u8; res.required_bytes - 1];
    let mut cap_res = NlarReadResult {
        abi_version: 0,
        record_size: 0,
        status: -1,
        kind: 0,
        required_bytes: 0,
        written_bytes: 1234,
        reserved: 1,
    };
    let cap_rc = unsafe {
        narwhal_layer_archive_read_v1(res.token, canary.as_mut_ptr(), canary.len(), &mut cap_res)
    };
    assert_eq!(cap_rc, NLAR_CAPACITY);
    assert_eq!(cap_res.status, NLAR_CAPACITY);
    assert_eq!(cap_res.kind, NLAR_RESULT_SNAPSHOT);
    assert_eq!(cap_res.required_bytes, res.required_bytes);
    assert_eq!(cap_res.written_bytes, 0);
    assert_eq!(cap_res.reserved, 0);
    assert!(canary.iter().all(|&b| b == 0xA5));

    // Readback full payload and independently verify raw binary header + literals.
    let (rr, bytes) = read_all(res.token);
    assert_eq!(rr.kind, NLAR_RESULT_SNAPSHOT);
    assert_eq!(&bytes[0..8], b"NWLYR01\0");
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 1);
    assert_eq!(
        u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
        NLAR_RESULT_SNAPSHOT
    );
    assert_eq!(&bytes[16..32], &UUID_B);
    assert_eq!(u32::from_le_bytes(bytes[32..36].try_into().unwrap()), 3); // slot_limit
    assert_eq!(u32::from_le_bytes(bytes[36..40].try_into().unwrap()), 2); // layer_count
    assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 1); // gap_count
    assert_eq!(u32::from_le_bytes(bytes[44..48].try_into().unwrap()), 0); // reserved
    assert_eq!(u32::from_le_bytes(bytes[48..52].try_into().unwrap()), 1); // gap slot 1

    let decoded = decode_payload(&bytes).expect("independent payload decode");
    assert_eq!(decoded.kind, NLAR_RESULT_SNAPSHOT);
    assert_eq!(decoded.snapshot.current_layer_id, UUID_B);
    assert_eq!(decoded.snapshot.slot_limit, 3);
    assert_eq!(decoded.snapshot.gap_slots, vec![1]);
    assert_eq!(decoded.snapshot.layers.len(), 2);

    let out_a = &decoded.snapshot.layers[0];
    assert_eq!(out_a.id, UUID_A);
    assert_eq!(out_a.parent_id, NIL);
    assert_eq!(out_a.slot_index, 0);
    assert_eq!(out_a.flags, NLAR_FLAG_VISIBLE);
    assert_eq!(out_a.name, "Root A");
    assert_eq!(out_a.color_rgba, [10, 20, 30, 0]);
    assert_eq!(out_a.render_material_index, 4);
    assert_eq!(out_a.archive_bytes, b"OPN-LAYER-A-ARCHIVE");

    let out_b = &decoded.snapshot.layers[1];
    assert_eq!(out_b.id, UUID_B);
    assert_eq!(out_b.parent_id, UUID_A);
    assert_eq!(out_b.slot_index, 2); // Never renumbered!
    assert_eq!(out_b.flags, NLAR_FLAG_LOCKED); // visible=false, locked=true
    assert_eq!(out_b.name, "Child B");
    assert_eq!(
        out_b.user_strings,
        vec![LayerUserString {
            key: "k".into(),
            value: "v".into()
        }]
    );
    assert_eq!(out_b.archive_bytes, b"OPN-LAYER-B-ARCHIVE-USERDATA");

    // Mutate caller buffers after snapshot to confirm Rust copied everything.
    layers[1].parent_id = NIL;
    layers[1].name = b"Mutated".to_vec();
    layers[1].user_strings[0].value = b"mutated".to_vec();
    layers[1].archive = b"MUTATED".to_vec();

    // Replace using the immutable snapshot token and an object on slot 2.
    let obj_indices = [2i32];
    let rep_req = NlarReplaceRequest {
        abi_version: NLAR_ABI_VERSION,
        record_size: size_of::<NlarReplaceRequest>() as u32,
        source_token: res.token,
        current_layer_id: NIL,
        slot_limit: 0,
        flags: 0,
        layers_ptr: ptr::null(),
        layer_count: 0,
        object_layer_indices_ptr: obj_indices.as_ptr(),
        object_layer_index_count: obj_indices.len(),
        reserved: 0,
    };
    let mut rep_res = res;
    assert_eq!(
        unsafe { narwhal_layer_archive_replace_v1(&rep_req, &mut rep_res) },
        NLAR_OK
    );
    assert_ne!(rep_res.token, 0);
    assert_ne!(rep_res.token, res.token);

    let (rep_rr, rep_bytes) = read_all(rep_res.token);
    assert_eq!(rep_rr.kind, NLAR_RESULT_REPLACE);
    let rep_decoded = decode_payload(&rep_bytes).unwrap();
    assert_eq!(rep_decoded.snapshot, decoded.snapshot);

    assert_eq!(narwhal_layer_archive_release_v1(res.token), NLAR_OK);
    assert_eq!(narwhal_layer_archive_release_v1(rep_res.token), NLAR_OK);
    assert_eq!(narwhal_layer_archive_release_v1(res.token), NLAR_STALE);
}

#[test]
fn preserves_unsorted_input_and_leading_interior_trailing_gaps_without_renumbering() {
    // Pass layers in reverse slot order with gaps at 0, 1, 3, 5 (slot_limit = 6).
    let mut l4 = OwnedLayer::new(UUID_B, UUID_A, 4, "Slot4");
    l4.flags = NLAR_FLAG_LOCKED;
    let l2 = OwnedLayer::new(UUID_A, NIL, 2, "Slot2");
    let mut layers = vec![l4, l2];
    let (rc, res) = take_snapshot(&mut layers, UUID_A, 6, &[2, 4]);
    assert_eq!(rc, NLAR_OK);
    let (_, bytes) = read_all(res.token);
    let decoded = decode_payload(&bytes).unwrap();
    assert_eq!(decoded.snapshot.slot_limit, 6);
    assert_eq!(decoded.snapshot.gap_slots, vec![0, 1, 3, 5]);
    assert_eq!(
        decoded
            .snapshot
            .layers
            .iter()
            .map(|l| l.slot_index)
            .collect::<Vec<_>>(),
        vec![2, 4]
    );
    assert_eq!(decoded.snapshot.layers[0].id, UUID_A);
    assert_eq!(decoded.snapshot.layers[1].id, UUID_B);
    assert_eq!(narwhal_layer_archive_release_v1(res.token), NLAR_OK);
}

#[test]
fn refuses_missing_parent_cycle_duplicate_uuid_and_dangling_refs_without_replacement() {
    // Missing parent
    let mut missing_parent = fixture_layers();
    missing_parent[1].parent_id = UUID_MISSING;
    let (rc, res) = take_snapshot(&mut missing_parent, UUID_A, 3, &[0, 2]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_MISSING_PARENT);
    assert_eq!(res.token, 0);

    // Self parent
    let mut self_parent = fixture_layers();
    self_parent[0].parent_id = UUID_A;
    let (rc, res) = take_snapshot(&mut self_parent, UUID_A, 3, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_SELF_PARENT);
    assert_eq!(res.token, 0);

    // 3-node cycle A -> B -> C -> A
    let mut cycle = vec![
        OwnedLayer::new(UUID_A, UUID_C, 0, "A"),
        OwnedLayer::new(UUID_B, UUID_A, 1, "B"),
        OwnedLayer::new(UUID_C, UUID_B, 2, "C"),
    ];
    let (rc, res) = take_snapshot(&mut cycle, UUID_A, 3, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_PARENT_CYCLE);
    assert_eq!(res.token, 0);

    // Duplicate UUID
    let mut dup_id = fixture_layers();
    dup_id[1].id = UUID_A;
    dup_id[1].parent_id = NIL;
    let (rc, res) = take_snapshot(&mut dup_id, UUID_A, 3, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_DUPLICATE_UUID);
    assert_eq!(res.token, 0);

    // Nil layer UUID
    let mut nil_id = fixture_layers();
    nil_id[0].id = NIL;
    nil_id[1].parent_id = NIL;
    let (rc, res) = take_snapshot(&mut nil_id, UUID_B, 3, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_NIL_LAYER_UUID);
    assert_eq!(res.token, 0);

    // Duplicate slot_index
    let mut dup_slot = fixture_layers();
    dup_slot[1].slot_index = 0;
    let (rc, res) = take_snapshot(&mut dup_slot, UUID_A, 3, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_DUPLICATE_INDEX);
    assert_eq!(res.token, 0);

    // Index >= slot_limit
    let mut oob_slot = fixture_layers();
    let (rc, res) = take_snapshot(&mut oob_slot, UUID_A, 2, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_INDEX_OUT_OF_RANGE);
    assert_eq!(res.token, 0);

    // Missing current layer UUID
    let mut bad_cur = fixture_layers();
    let (rc, res) = take_snapshot(&mut bad_cur, UUID_MISSING, 3, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_MISSING_CURRENT_LAYER);
    assert_eq!(res.token, 0);

    // Dangling object layer index (points to deleted gap slot 1, negative -1, or missing 9)
    for bad_obj_slot in [1i32, -1i32, 9i32] {
        let mut ok_layers = fixture_layers();
        let (rc, res) = take_snapshot(&mut ok_layers, UUID_B, 3, &[bad_obj_slot]);
        assert_eq!(rc, NLAR_VALIDATION_FAILED);
        assert_eq!(res.error_code, NLAR_ERR_DANGLING_OBJECT_LAYER);
        assert_eq!(res.token, 0);

        // Also test via replace_v1 using a valid snapshot token against a dangling object
        let (ok_rc, snap_res) = take_snapshot(&mut ok_layers, UUID_B, 3, &[2]);
        assert_eq!(ok_rc, NLAR_OK);
        let rep_req = NlarReplaceRequest {
            abi_version: NLAR_ABI_VERSION,
            record_size: size_of::<NlarReplaceRequest>() as u32,
            source_token: snap_res.token,
            current_layer_id: NIL,
            slot_limit: 0,
            flags: 0,
            layers_ptr: ptr::null(),
            layer_count: 0,
            object_layer_indices_ptr: &bad_obj_slot,
            object_layer_index_count: 1,
            reserved: 0,
        };
        let mut rep_res = NlarResult {
            abi_version: 0,
            record_size: 0,
            status: -1,
            error_code: 0,
            token: 123,
            required_bytes: 123,
            reserved: 0,
        };
        let rep_rc = unsafe { narwhal_layer_archive_replace_v1(&rep_req, &mut rep_res) };
        assert_eq!(rep_rc, NLAR_VALIDATION_FAILED);
        assert_eq!(rep_res.error_code, NLAR_ERR_DANGLING_OBJECT_LAYER);
        assert_eq!(rep_res.token, 0);
        assert_eq!(narwhal_layer_archive_release_v1(snap_res.token), NLAR_OK);
    }

    // Invalid UTF-8, embedded NUL, empty user key, duplicate user key, non-finite plot_weight, invalid flags
    let mut bad_utf8 = fixture_layers();
    bad_utf8[0].name = vec![0xFF, 0xFE];
    let (rc, res) = take_snapshot(&mut bad_utf8, UUID_A, 3, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_INVALID_UTF8);

    let mut nul_name = fixture_layers();
    nul_name[0].name = b"a\0b".to_vec();
    let (rc, res) = take_snapshot(&mut nul_name, UUID_A, 3, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_EMBEDDED_NUL);

    let mut empty_key = fixture_layers();
    empty_key[0].user_strings.push(OwnedUserString {
        key: Vec::new(),
        value: b"v".to_vec(),
    });
    let (rc, res) = take_snapshot(&mut empty_key, UUID_A, 3, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_EMPTY_USER_KEY);

    let mut dup_key = fixture_layers();
    dup_key[1].user_strings.push(OwnedUserString {
        key: b"k".to_vec(),
        value: b"v2".to_vec(),
    });
    let (rc, res) = take_snapshot(&mut dup_key, UUID_A, 3, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_DUPLICATE_USER_KEY);

    // Case-insensitive duplicate user key ("k" and "K") -> NLAR_ERR_DUPLICATE_USER_KEY
    let mut case_dup_key = fixture_layers();
    case_dup_key[1].user_strings.push(OwnedUserString {
        key: b"K".to_vec(),
        value: b"v2".to_vec(),
    });
    let (rc, res) = take_snapshot(&mut case_dup_key, UUID_A, 3, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_DUPLICATE_USER_KEY);

    let mut nan_weight = fixture_layers();
    nan_weight[0].plot_weight = f64::NAN;
    let (rc, res) = take_snapshot(&mut nan_weight, UUID_A, 3, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_NON_FINITE_VALUE);

    let mut bad_flags = fixture_layers();
    bad_flags[0].flags = 0x80;
    let (rc, res) = take_snapshot(&mut bad_flags, UUID_A, 3, &[]);
    assert_eq!(rc, NLAR_VALIDATION_FAILED);
    assert_eq!(res.error_code, NLAR_ERR_INVALID_FLAGS);
}

#[test]
fn deep_non_cyclic_hierarchy_succeeds_without_recursion_overflow() {
    let depth = 1500usize;
    let mut layers = Vec::with_capacity(depth);
    for i in 0..depth {
        let mut id = [0u8; 16];
        id[0..8].copy_from_slice(&(i as u64 + 1).to_be_bytes());
        let parent_id = if i == 0 {
            NIL
        } else {
            let mut p = [0u8; 16];
            p[0..8].copy_from_slice(&(i as u64).to_be_bytes());
            p
        };
        layers.push(OwnedLayer::new(id, parent_id, i as u32, &format!("L{i}")));
    }
    let last_id = layers.last().unwrap().id;
    let (rc, res) = take_snapshot(&mut layers, last_id, depth as u32, &[]);
    assert_eq!(rc, NLAR_OK);
    let (_, bytes) = read_all(res.token);
    let decoded = decode_payload(&bytes).unwrap();
    assert_eq!(decoded.snapshot.layers.len(), depth);
    assert_eq!(narwhal_layer_archive_release_v1(res.token), NLAR_OK);
}

#[test]
fn malformed_abi_version_size_reserved_pointers_aliasing_and_limits() {
    let mut layers = fixture_layers();
    let c_layers: Vec<NlarLayerRecord> = layers.iter_mut().map(OwnedLayer::as_c_record).collect();
    let base_req = NlarSnapshotRequest {
        abi_version: NLAR_ABI_VERSION,
        record_size: size_of::<NlarSnapshotRequest>() as u32,
        current_layer_id: UUID_B,
        slot_limit: 3,
        flags: 0,
        layers_ptr: c_layers.as_ptr(),
        layer_count: c_layers.len(),
        object_layer_indices_ptr: ptr::null(),
        object_layer_index_count: 0,
        reserved: 0,
    };

    let sentinel = || NlarResult {
        abi_version: 0xDEAD_BEEFu32,
        record_size: 0xBEEF_DEADu32,
        status: -77,
        error_code: 777,
        token: 99,
        required_bytes: 99,
        reserved: 55,
    };

    // Null out_result / null request -> NLAR_MALFORMED, no writes to out_result.
    assert_eq!(
        unsafe { narwhal_layer_archive_snapshot_v1(&base_req, ptr::null_mut()) },
        NLAR_MALFORMED
    );
    let mut res = sentinel();
    assert_eq!(
        unsafe { narwhal_layer_archive_snapshot_v1(ptr::null(), &mut res) },
        NLAR_MALFORMED
    );
    assert_eq!(res.abi_version, 0xDEAD_BEEF);
    assert_eq!(res.status, -77);
    assert_eq!(res.token, 99);

    // Wrong abi_version -> writes NLAR_VERSION_MISMATCH with token = 0.
    let mut bad_ver = base_req;
    bad_ver.abi_version = 2;
    assert_eq!(
        unsafe { narwhal_layer_archive_snapshot_v1(&bad_ver, &mut res) },
        NLAR_VERSION_MISMATCH
    );
    assert_eq!(res.status, NLAR_VERSION_MISMATCH);
    assert_eq!(res.token, 0);

    // Wrong record_size -> NLAR_MALFORMED, no writes to out_result.
    res = sentinel();
    let mut bad_size = base_req;
    bad_size.record_size = 4;
    assert_eq!(
        unsafe { narwhal_layer_archive_snapshot_v1(&bad_size, &mut res) },
        NLAR_MALFORMED
    );
    assert_eq!(res.abi_version, 0xDEAD_BEEF);
    assert_eq!(res.token, 99);

    // Non-zero flags / reserved -> NLAR_MALFORMED, no writes to out_result.
    let mut bad_resv = base_req;
    bad_resv.reserved = 1;
    assert_eq!(
        unsafe { narwhal_layer_archive_snapshot_v1(&bad_resv, &mut res) },
        NLAR_MALFORMED
    );
    assert_eq!(res.token, 99);
    let mut bad_flags = base_req;
    bad_flags.flags = 1;
    assert_eq!(
        unsafe { narwhal_layer_archive_snapshot_v1(&bad_flags, &mut res) },
        NLAR_MALFORMED
    );
    assert_eq!(res.token, 99);

    // Null pointer with nonzero count -> NLAR_MALFORMED, no writes to out_result.
    let mut null_layers = base_req;
    null_layers.layers_ptr = ptr::null();
    null_layers.layer_count = 1;
    assert_eq!(
        unsafe { narwhal_layer_archive_snapshot_v1(&null_layers, &mut res) },
        NLAR_MALFORMED
    );
    assert_eq!(res.token, 99);

    // Limit exceeded
    let mut over_slots = base_req;
    over_slots.slot_limit = NLAR_MAX_SLOTS + 1;
    assert_eq!(
        unsafe { narwhal_layer_archive_snapshot_v1(&over_slots, &mut res) },
        NLAR_LIMIT
    );

    // Aliasing: out_result overlapping read output buffer
    let (ok_rc, ok_res) = take_snapshot(&mut layers, UUID_B, 3, &[]);
    assert_eq!(ok_rc, NLAR_OK);
    let mut read_res = NlarReadResult {
        abi_version: 0x1234,
        record_size: 0x5678,
        status: -7,
        kind: 99,
        required_bytes: 99,
        written_bytes: 99,
        reserved: 99,
    };
    let alias_rc = unsafe {
        narwhal_layer_archive_read_v1(
            ok_res.token,
            (&mut read_res as *mut NlarReadResult).cast::<u8>(),
            size_of::<NlarReadResult>(),
            &mut read_res,
        )
    };
    assert_eq!(alias_rc, NLAR_MALFORMED);
    assert_eq!(read_res.abi_version, 0x1234); // untouched!

    // Null output with capacity > 0 -> NLAR_MALFORMED, leaves read_res untouched.
    assert_eq!(
        unsafe { narwhal_layer_archive_read_v1(ok_res.token, ptr::null_mut(), 8, &mut read_res) },
        NLAR_MALFORMED
    );
    assert_eq!(read_res.abi_version, 0x1234);
    assert_eq!(read_res.written_bytes, 99);

    // Ambiguous dual source in replace_v1 -> NLAR_MALFORMED, leaves res untouched.
    res = sentinel();
    let dual_req = NlarReplaceRequest {
        abi_version: NLAR_ABI_VERSION,
        record_size: size_of::<NlarReplaceRequest>() as u32,
        source_token: ok_res.token,
        current_layer_id: NIL,
        slot_limit: 1,
        flags: 0,
        layers_ptr: ptr::null(),
        layer_count: 0,
        object_layer_indices_ptr: ptr::null(),
        object_layer_index_count: 0,
        reserved: 0,
    };
    assert_eq!(
        unsafe { narwhal_layer_archive_replace_v1(&dual_req, &mut res) },
        NLAR_MALFORMED
    );
    assert_eq!(res.abi_version, 0xDEAD_BEEF);
    assert_eq!(res.token, 99);

    // Mixed replacement mode + oversized object count -> NLAR_MALFORMED without writes (not NLAR_LIMIT).
    res = sentinel();
    let mixed_over_obj = NlarReplaceRequest {
        abi_version: NLAR_ABI_VERSION,
        record_size: size_of::<NlarReplaceRequest>() as u32,
        source_token: ok_res.token,
        current_layer_id: NIL,
        slot_limit: 1,
        flags: 0,
        layers_ptr: ptr::null(),
        layer_count: 0,
        object_layer_indices_ptr: [0i32].as_ptr(),
        object_layer_index_count: NLAR_MAX_OBJECTS + 1,
        reserved: 0,
    };
    assert_eq!(
        unsafe { narwhal_layer_archive_replace_v1(&mixed_over_obj, &mut res) },
        NLAR_MALFORMED
    );
    assert_eq!(res.abi_version, 0xDEAD_BEEF);
    assert_eq!(res.status, -77);
    assert_eq!(res.token, 99);

    // Invalid UTF-8 in layer 0 + overlapping name_ptr on layer 1 -> NLAR_MALFORMED without writes.
    res = sentinel();
    let mut overlap_layers = fixture_layers();
    overlap_layers[0].name = vec![0xFF, 0xFE];
    let mut overlap_c: Vec<NlarLayerRecord> = overlap_layers
        .iter_mut()
        .map(OwnedLayer::as_c_record)
        .collect();
    overlap_c[1].name_ptr = (&mut res as *mut NlarResult).cast::<u8>();
    overlap_c[1].name_len = 4;
    let overlap_req = NlarSnapshotRequest {
        abi_version: NLAR_ABI_VERSION,
        record_size: size_of::<NlarSnapshotRequest>() as u32,
        current_layer_id: UUID_B,
        slot_limit: 3,
        flags: 0,
        layers_ptr: overlap_c.as_ptr(),
        layer_count: overlap_c.len(),
        object_layer_indices_ptr: ptr::null(),
        object_layer_index_count: 0,
        reserved: 0,
    };
    assert_eq!(
        unsafe { narwhal_layer_archive_snapshot_v1(&overlap_req, &mut res) },
        NLAR_MALFORMED
    );
    assert_eq!(res.abi_version, 0xDEAD_BEEF);
    assert_eq!(res.status, -77);
    assert_eq!(res.token, 99);

    // Unsupported ABI version with v1-sized descriptor whose object span overlaps out_result
    // -> NLAR_MALFORMED without writes (not NLAR_VERSION_MISMATCH).
    res = sentinel();
    let ver_overlap_req = NlarSnapshotRequest {
        abi_version: 2,
        record_size: size_of::<NlarSnapshotRequest>() as u32,
        current_layer_id: NIL,
        slot_limit: 0,
        flags: 0,
        layers_ptr: ptr::null(),
        layer_count: 0,
        object_layer_indices_ptr: (&mut res as *mut NlarResult).cast::<i32>(),
        object_layer_index_count: 1,
        reserved: 0,
    };
    assert_eq!(
        unsafe { narwhal_layer_archive_snapshot_v1(&ver_overlap_req, &mut res) },
        NLAR_MALFORMED
    );
    assert_eq!(res.abi_version, 0xDEAD_BEEF);
    assert_eq!(res.status, -77);
    assert_eq!(res.token, 99);

    // Over-limit descriptor count with valid non-overlapping records -> NLAR_LIMIT cleanly.
    let over_layers = vec![c_layers[0]; NLAR_MAX_LAYERS + 1];
    let over_count_req = NlarSnapshotRequest {
        abi_version: NLAR_ABI_VERSION,
        record_size: size_of::<NlarSnapshotRequest>() as u32,
        current_layer_id: UUID_B,
        slot_limit: 3,
        flags: 0,
        layers_ptr: over_layers.as_ptr(),
        layer_count: over_layers.len(),
        object_layer_indices_ptr: ptr::null(),
        object_layer_index_count: 0,
        reserved: 0,
    };
    assert_eq!(
        unsafe { narwhal_layer_archive_snapshot_v1(&over_count_req, &mut res) },
        NLAR_LIMIT
    );
    assert_eq!(res.token, 0);

    // Byte-length overflow on object indices -> NLAR_MALFORMED without writes.
    let over_objs_req = NlarSnapshotRequest {
        abi_version: NLAR_ABI_VERSION,
        record_size: size_of::<NlarSnapshotRequest>() as u32,
        current_layer_id: UUID_B,
        slot_limit: 3,
        flags: 0,
        layers_ptr: c_layers.as_ptr(),
        layer_count: c_layers.len(),
        object_layer_indices_ptr: [2i32].as_ptr(),
        object_layer_index_count: usize::MAX / size_of::<i32>(),
        reserved: 0,
    };
    res = sentinel();
    assert_eq!(
        unsafe { narwhal_layer_archive_snapshot_v1(&over_objs_req, &mut res) },
        NLAR_MALFORMED
    );
    assert_eq!(res.status, -77);

    // Per-request aggregate byte budget exceeded even when each archive < NLAR_MAX_ARCHIVE_BYTES
    let big_archive = vec![0x42u8; 14 * 1024 * 1024]; // 10 * 14 MiB = 140 MiB > 128 MiB
    let mut big_layers: Vec<OwnedLayer> = (0..10u32)
        .map(|i| {
            let mut id = [0u8; 16];
            id[0] = (i + 1) as u8;
            let mut layer = OwnedLayer::new(id, NIL, i, &format!("Big{i}"));
            layer.archive = big_archive.clone();
            layer
        })
        .collect();
    let first_id = big_layers[0].id;
    let (big_rc, big_res) = take_snapshot(&mut big_layers, first_id, 10, &[]);
    assert_eq!(big_rc, NLAR_LIMIT);
    assert_eq!(big_res.token, 0);

    assert_eq!(narwhal_layer_archive_release_v1(ok_res.token), NLAR_OK);
}

#[test]
fn lifecycle_stale_release_cancel_busy_and_close_and_drain() {
    let mut store: u64 = 0;
    assert_eq!(
        unsafe { narwhal_layer_archive_store_open_v1(&mut store) },
        NLAR_OK
    );
    assert_ne!(store, 0);

    let mut layers = fixture_layers();
    let c_layers: Vec<NlarLayerRecord> = layers.iter_mut().map(OwnedLayer::as_c_record).collect();
    let req = NlarSnapshotRequest {
        abi_version: NLAR_ABI_VERSION,
        record_size: size_of::<NlarSnapshotRequest>() as u32,
        current_layer_id: UUID_B,
        slot_limit: 3,
        flags: 0,
        layers_ptr: c_layers.as_ptr(),
        layer_count: c_layers.len(),
        object_layer_indices_ptr: ptr::null(),
        object_layer_index_count: 0,
        reserved: 0,
    };

    let mut leased_res = NlarResult {
        abi_version: 0,
        record_size: 0,
        status: -1,
        error_code: 0,
        token: 0,
        required_bytes: 0,
        reserved: 0,
    };
    let mut pending_res = leased_res;

    assert_eq!(
        unsafe { narwhal_layer_archive_store_snapshot_v1(store, &req, &mut leased_res) },
        NLAR_OK
    );
    assert_eq!(
        unsafe { narwhal_layer_archive_store_snapshot_v1(store, &req, &mut pending_res) },
        NLAR_OK
    );

    // Acquire lease on leased_res.token
    assert_eq!(
        narwhal_layer_archive_acquire_lease_v1(leased_res.token),
        NLAR_OK
    );

    // Release and cancel must refuse with NLAR_BUSY while lease is active (and retain token!).
    assert_eq!(
        narwhal_layer_archive_release_v1(leased_res.token),
        NLAR_BUSY
    );
    assert_eq!(narwhal_layer_archive_cancel_v1(leased_res.token), NLAR_BUSY);
    let (_, leased_bytes) = read_all(leased_res.token);
    assert!(!leased_bytes.is_empty());

    // Cancel pending_res.token directly (unleased) -> NLAR_OK, idempotent.
    assert_eq!(narwhal_layer_archive_cancel_v1(pending_res.token), NLAR_OK);
    assert_eq!(narwhal_layer_archive_cancel_v1(pending_res.token), NLAR_OK);
    let mut read_res = NlarReadResult {
        abi_version: 0,
        record_size: 0,
        status: 0,
        kind: 0,
        required_bytes: 0,
        written_bytes: 0,
        reserved: 0,
    };
    assert_eq!(
        unsafe {
            narwhal_layer_archive_read_v1(pending_res.token, ptr::null_mut(), 0, &mut read_res)
        },
        NLAR_CANCELLED
    );
    assert_eq!(
        narwhal_layer_archive_acquire_lease_v1(pending_res.token),
        NLAR_CANCELLED
    );

    // Also create a second unleased token to verify store close cancels unleased pending work.
    let mut unleased_res = leased_res;
    unleased_res.token = 0;
    assert_eq!(
        unsafe { narwhal_layer_archive_store_snapshot_v1(store, &req, &mut unleased_res) },
        NLAR_OK
    );

    // Close store while leased_res still holds an active lease -> NLAR_BUSY!
    assert_eq!(narwhal_layer_archive_store_close_v1(store), NLAR_BUSY);

    // Closing store rejects new acquisitions with NLAR_CLOSED.
    let mut rejected = leased_res;
    rejected.token = 123;
    assert_eq!(
        unsafe { narwhal_layer_archive_store_snapshot_v1(store, &req, &mut rejected) },
        NLAR_CLOSED
    );
    assert_eq!(rejected.token, 0);
    assert_eq!(
        narwhal_layer_archive_acquire_lease_v1(leased_res.token),
        NLAR_CLOSED
    );
    // Unleased token was cancelled by close!
    assert_eq!(
        unsafe {
            narwhal_layer_archive_read_v1(unleased_res.token, ptr::null_mut(), 0, &mut read_res)
        },
        NLAR_CANCELLED
    );

    // Existing lease holder can still finish reading before releasing lease.
    let (_, drained_bytes) = read_all(leased_res.token);
    assert_eq!(drained_bytes, leased_bytes);

    // Release lease, then retry close -> NLAR_OK (drained and freed!).
    assert_eq!(
        narwhal_layer_archive_release_lease_v1(leased_res.token),
        NLAR_OK
    );
    assert_eq!(
        narwhal_layer_archive_release_lease_v1(leased_res.token),
        NLAR_MALFORMED
    );
    assert_eq!(narwhal_layer_archive_store_close_v1(store), NLAR_OK);

    // Store and all its tokens are now permanently retired -> NLAR_STALE.
    assert_eq!(narwhal_layer_archive_store_close_v1(store), NLAR_STALE);
    assert_eq!(
        unsafe { narwhal_layer_archive_store_snapshot_v1(store, &req, &mut rejected) },
        NLAR_STALE
    );
    assert_eq!(
        unsafe {
            narwhal_layer_archive_read_v1(leased_res.token, ptr::null_mut(), 0, &mut read_res)
        },
        NLAR_STALE
    );
    assert_eq!(
        narwhal_layer_archive_release_v1(leased_res.token),
        NLAR_STALE
    );
}

#[test]
fn closing_store_cancels_last_lease_on_release_and_rejects_cross_kind_handles() {
    let mut store: u64 = 0;
    assert_eq!(
        unsafe { narwhal_layer_archive_store_open_v1(&mut store) },
        NLAR_OK
    );

    let mut layers = fixture_layers();
    let c_layers: Vec<NlarLayerRecord> = layers.iter_mut().map(OwnedLayer::as_c_record).collect();
    let req = NlarSnapshotRequest {
        abi_version: NLAR_ABI_VERSION,
        record_size: size_of::<NlarSnapshotRequest>() as u32,
        current_layer_id: UUID_B,
        slot_limit: 3,
        flags: 0,
        layers_ptr: c_layers.as_ptr(),
        layer_count: c_layers.len(),
        object_layer_indices_ptr: ptr::null(),
        object_layer_index_count: 0,
        reserved: 0,
    };
    let mut res_a = NlarResult {
        abi_version: 0,
        record_size: 0,
        status: 0,
        error_code: 0,
        token: 0,
        required_bytes: 0,
        reserved: 0,
    };
    let mut res_b = res_a;
    assert_eq!(
        unsafe { narwhal_layer_archive_store_snapshot_v1(store, &req, &mut res_a) },
        NLAR_OK
    );
    assert_eq!(
        unsafe { narwhal_layer_archive_store_snapshot_v1(store, &req, &mut res_b) },
        NLAR_OK
    );

    // Cross-kind handle rejections -> NLAR_STALE
    let mut dummy_read = NlarReadResult {
        abi_version: 0,
        record_size: 0,
        status: 0,
        kind: 0,
        required_bytes: 0,
        written_bytes: 0,
        reserved: 0,
    };
    assert_eq!(
        narwhal_layer_archive_store_close_v1(res_a.token),
        NLAR_STALE
    );
    assert_eq!(narwhal_layer_archive_release_v1(store), NLAR_STALE);
    assert_eq!(
        unsafe { narwhal_layer_archive_read_v1(store, ptr::null_mut(), 0, &mut dummy_read) },
        NLAR_STALE
    );

    // Lease both A and B, close store -> NLAR_BUSY
    assert_eq!(narwhal_layer_archive_acquire_lease_v1(res_a.token), NLAR_OK);
    assert_eq!(narwhal_layer_archive_acquire_lease_v1(res_b.token), NLAR_OK);
    assert_eq!(narwhal_layer_archive_store_close_v1(store), NLAR_BUSY);

    // Release A's final lease while store is closing -> A immediately cancels, B stays readable
    assert_eq!(narwhal_layer_archive_release_lease_v1(res_a.token), NLAR_OK);
    assert_eq!(
        unsafe { narwhal_layer_archive_read_v1(res_a.token, ptr::null_mut(), 0, &mut dummy_read) },
        NLAR_CANCELLED
    );
    let (_, b_bytes) = read_all(res_b.token);
    assert!(!b_bytes.is_empty());

    // Release B's lease and complete drain
    assert_eq!(narwhal_layer_archive_release_lease_v1(res_b.token), NLAR_OK);
    assert_eq!(narwhal_layer_archive_store_close_v1(store), NLAR_OK);
}

#[test]
fn concurrent_isolated_stores_are_safe() {
    let mut handles = Vec::new();
    for thread_idx in 0..8u8 {
        handles.push(std::thread::spawn(move || {
            let mut store: u64 = 0;
            assert_eq!(
                unsafe { narwhal_layer_archive_store_open_v1(&mut store) },
                NLAR_OK
            );
            let mut layers = fixture_layers();
            layers[0].id[15] = thread_idx.wrapping_add(10);
            layers[1].parent_id[15] = thread_idx.wrapping_add(10);
            let c_layers: Vec<NlarLayerRecord> =
                layers.iter_mut().map(OwnedLayer::as_c_record).collect();
            let req = NlarSnapshotRequest {
                abi_version: NLAR_ABI_VERSION,
                record_size: size_of::<NlarSnapshotRequest>() as u32,
                current_layer_id: UUID_B,
                slot_limit: 3,
                flags: 0,
                layers_ptr: c_layers.as_ptr(),
                layer_count: c_layers.len(),
                object_layer_indices_ptr: ptr::null(),
                object_layer_index_count: 0,
                reserved: 0,
            };
            let mut res = NlarResult {
                abi_version: 0,
                record_size: 0,
                status: 0,
                error_code: 0,
                token: 0,
                required_bytes: 0,
                reserved: 0,
            };
            assert_eq!(
                unsafe { narwhal_layer_archive_store_snapshot_v1(store, &req, &mut res) },
                NLAR_OK
            );
            let (_, bytes) = read_all(res.token);
            let decoded = decode_payload(&bytes).unwrap();
            assert_eq!(
                decoded.snapshot.layers[1].parent_id[15],
                thread_idx.wrapping_add(10)
            );
            assert_eq!(narwhal_layer_archive_store_close_v1(store), NLAR_OK);
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
}
