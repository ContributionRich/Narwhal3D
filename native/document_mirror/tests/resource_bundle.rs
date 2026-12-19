// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent literal acceptance and boundary tests for A1 resource bundles (#671).
//!
//! All expectations are derived directly from fixture literals and independent
//! little-endian byte decoding of the documented `NWRESB01` wire format, never
//! from the producer's own helper output.

use narwhal_document_mirror::resource_bundle::*;
use sha2::{Digest, Sha256};
use std::{
    ptr::{null, null_mut},
    sync::Mutex,
};

static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

const UUID_R: [u8; 16] = [
    0x77, 0x77, 0x77, 0x77, 0x11, 0x11, 0x22, 0x22, 0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x44, 0x01,
];
const UUID_IMG: [u8; 16] = [
    0x99, 0x99, 0x99, 0x99, 0x11, 0x11, 0x22, 0x22, 0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x44, 0x02,
];
const UUID_M: [u8; 16] = [
    0x88, 0x88, 0x88, 0x88, 0x11, 0x11, 0x22, 0x22, 0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x44, 0x03,
];
const LITERAL_BYTES: [u8; 4] = [0, 1, 0, 255];
const REPLACED_BYTES: [u8; 5] = [0, 1, 0, 42, 255];
const SENTINEL: u64 = 0xDEAD_BEEF_CAFE_BABEu64;

fn ensure_open() {
    let _ = narwhal_resource_bundle_close_v1();
    let mut stats = ResourceBundleStatsV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleStatsV1>() as u32,
        lifecycle: 0,
        reserved: 0,
        active_bundles: 0,
        total_bytes: 0,
        budget_bytes: 0,
        next_generation: 0,
    };
    // Drain any tokens left by a prior failed test if needed.
    assert_eq!(unsafe { narwhal_resource_bundle_stats_v1(&mut stats) }, OK);
    for t in 1..stats.next_generation {
        let _ = narwhal_resource_bundle_release_v1(t);
    }
    let _ = narwhal_resource_bundle_close_v1();
    assert_eq!(narwhal_resource_bundle_open_v1(), OK);
}

#[allow(clippy::too_many_arguments)]
fn entry_input(
    kind: u32,
    flags: u32,
    index: i32,
    archive_family: u32,
    id: [u8; 16],
    compressed_length: u64,
    component_name: &[u8],
    filename: &[u8],
    payload: &[u8],
) -> ResourceEntryInputV1 {
    ResourceEntryInputV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceEntryInputV1>() as u32,
        resource_kind: kind,
        flags,
        index,
        archive_family,
        id,
        compressed_length,
        component_name: if component_name.is_empty() {
            null()
        } else {
            component_name.as_ptr()
        },
        component_name_len: component_name.len() as u64,
        filename: if filename.is_empty() {
            null()
        } else {
            filename.as_ptr()
        },
        filename_len: filename.len() as u64,
        payload: if payload.is_empty() {
            null()
        } else {
            payload.as_ptr()
        },
        payload_len: payload.len() as u64,
    }
}

fn ref_input(
    ref_kind: u32,
    owner_index: i32,
    resource_index: i32,
    owner_id: [u8; 16],
    resource_id: [u8; 16],
    slot_name: &[u8],
    texture_filename: &[u8],
) -> ResourceRefInputV1 {
    ResourceRefInputV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceRefInputV1>() as u32,
        ref_kind,
        flags: 0,
        owner_index,
        resource_index,
        owner_id,
        resource_id,
        slot_name: if slot_name.is_empty() {
            null()
        } else {
            slot_name.as_ptr()
        },
        slot_name_len: slot_name.len() as u64,
        texture_filename: if texture_filename.is_empty() {
            null()
        } else {
            texture_filename.as_ptr()
        },
        texture_filename_len: texture_filename.len() as u64,
    }
}

fn u32_le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn i32_le(bytes: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn u64_le(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedEntry {
    resource_kind: u32,
    flags: u32,
    index: i32,
    id: [u8; 16],
    archive_family: u32,
    compressed_length: u64,
    sha256: [u8; 32],
    component_name: Vec<u8>,
    filename: Vec<u8>,
    payload: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedRef {
    ref_kind: u32,
    owner_index: i32,
    owner_id: [u8; 16],
    resource_id: [u8; 16],
    resource_index: i32,
    slot_name: Vec<u8>,
    texture_filename: Vec<u8>,
}

fn decode_wire(bytes: &[u8]) -> (u64, u64, Vec<DecodedEntry>, Vec<DecodedRef>) {
    assert!(bytes.len() >= HEADER_SIZE);
    assert_eq!(u32_le(bytes, 0), 1);
    assert_eq!(u32_le(bytes, 4), HEADER_SIZE as u32);
    assert_eq!(&bytes[8..16], b"NWRESB01");
    let token = u64_le(bytes, 16);
    let source_token = u64_le(bytes, 24);
    let entry_count = u64_le(bytes, 32) as usize;
    let ref_count = u64_le(bytes, 40) as usize;
    let total_payload = u64_le(bytes, 48);
    let total_bytes = u64_le(bytes, 56);
    assert_eq!(total_bytes as usize, bytes.len());

    let mut at = HEADER_SIZE;
    let mut entries = Vec::with_capacity(entry_count);
    let mut sum_payload = 0u64;
    for _ in 0..entry_count {
        assert_eq!(u32_le(bytes, at), 1);
        let rec_size = u32_le(bytes, at + 4) as usize;
        assert_eq!(u32_le(bytes, at + 8), 1);
        let resource_kind = u32_le(bytes, at + 12);
        let flags = u32_le(bytes, at + 16);
        let index = i32_le(bytes, at + 20);
        let id: [u8; 16] = bytes[at + 24..at + 40].try_into().unwrap();
        let archive_family = u32_le(bytes, at + 40);
        assert_eq!(u32_le(bytes, at + 44), 0);
        let compressed_length = u64_le(bytes, at + 48);
        let comp_len = u64_le(bytes, at + 56) as usize;
        let file_len = u64_le(bytes, at + 64) as usize;
        let pay_len = u64_le(bytes, at + 72) as usize;
        let sha256: [u8; 32] = bytes[at + 80..at + 112].try_into().unwrap();
        assert_eq!(ENTRY_PREFIX_SIZE + comp_len + file_len + pay_len, rec_size);
        let mut cursor = at + ENTRY_PREFIX_SIZE;
        let component_name = bytes[cursor..cursor + comp_len].to_vec();
        cursor += comp_len;
        let filename = bytes[cursor..cursor + file_len].to_vec();
        cursor += file_len;
        let payload = bytes[cursor..cursor + pay_len].to_vec();
        sum_payload += pay_len as u64;
        entries.push(DecodedEntry {
            resource_kind,
            flags,
            index,
            id,
            archive_family,
            compressed_length,
            sha256,
            component_name,
            filename,
            payload,
        });
        at += rec_size;
    }
    assert_eq!(sum_payload, total_payload);

    let mut refs = Vec::with_capacity(ref_count);
    for _ in 0..ref_count {
        assert_eq!(u32_le(bytes, at), 1);
        let rec_size = u32_le(bytes, at + 4) as usize;
        assert_eq!(u32_le(bytes, at + 8), 2);
        let ref_kind = u32_le(bytes, at + 12);
        assert_eq!(u32_le(bytes, at + 16), 0);
        let owner_index = i32_le(bytes, at + 20);
        let owner_id: [u8; 16] = bytes[at + 24..at + 40].try_into().unwrap();
        let resource_id: [u8; 16] = bytes[at + 40..at + 56].try_into().unwrap();
        let resource_index = i32_le(bytes, at + 56);
        assert_eq!(u32_le(bytes, at + 60), 0);
        let slot_len = u64_le(bytes, at + 64) as usize;
        let tex_len = u64_le(bytes, at + 72) as usize;
        assert_eq!(REF_PREFIX_SIZE + slot_len + tex_len, rec_size);
        let mut cursor = at + REF_PREFIX_SIZE;
        let slot_name = bytes[cursor..cursor + slot_len].to_vec();
        cursor += slot_len;
        let texture_filename = bytes[cursor..cursor + tex_len].to_vec();
        refs.push(DecodedRef {
            ref_kind,
            owner_index,
            owner_id,
            resource_id,
            resource_index,
            slot_name,
            texture_filename,
        });
        at += rec_size;
    }
    assert_eq!(at, bytes.len());
    (token, source_token, entries, refs)
}

fn read_all(token: u64) -> Vec<u8> {
    let need = unsafe { narwhal_resource_bundle_read_v1(token, null_mut(), 0) };
    assert!(need > 0, "expected positive length, got {need}");
    let mut buf = vec![0u8; need as usize];
    let got = unsafe { narwhal_resource_bundle_read_v1(token, buf.as_mut_ptr(), buf.len()) };
    assert_eq!(got, need);
    buf
}

fn stats_now() -> ResourceBundleStatsV1 {
    let mut stats = ResourceBundleStatsV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleStatsV1>() as u32,
        lifecycle: 99,
        reserved: 0,
        active_bundles: 99,
        total_bytes: 99,
        budget_bytes: 0,
        next_generation: 0,
    };
    assert_eq!(unsafe { narwhal_resource_bundle_stats_v1(&mut stats) }, OK);
    stats
}

#[test]
fn c_abi_struct_sizes_match_documented_layout() {
    assert_eq!(narwhal_resource_bundle_abi_v1(), 1);
    assert_eq!(std::mem::size_of::<ResourceEntryInputV1>(), 96);
    assert_eq!(std::mem::size_of::<ResourceRefInputV1>(), 88);
    assert_eq!(std::mem::size_of::<ResourceBundleExtractV1>(), 72);
    assert_eq!(std::mem::size_of::<ResourceBundleReplaceV1>(), 56);
    assert_eq!(std::mem::size_of::<ResourceBundleStatsV1>(), 48);
    assert_eq!(HEADER_SIZE, 64);
    assert_eq!(ENTRY_PREFIX_SIZE, 112);
    assert_eq!(REF_PREFIX_SIZE, 80);
}

#[test]
fn literal_bytes_uuid_r_and_material_m_survive_extract_and_replace() {
    let _g = serial();
    ensure_open();

    // No external tex.png file exists on disk; everything is carried in-memory.
    let entries = [
        entry_input(
            KIND_EMBEDDED_FILE,
            FLAG_NAME_IS_SET,
            0,
            ARCHIVE_V8,
            UUID_R,
            12,
            b"TexFile",
            b"C:/public/tex.png",
            &LITERAL_BYTES,
        ),
        entry_input(
            KIND_IMAGE,
            FLAG_NAME_IS_SET,
            0,
            ARCHIVE_LOADED,
            UUID_IMG,
            0,
            b"ImgRes",
            b"C:/public/img.png",
            &LITERAL_BYTES,
        ),
    ];
    let refs = [ref_input(
        REF_MATERIAL_BITMAP,
        0,
        0,
        UUID_M,
        UUID_R,
        b"bitmap-texture",
        b"C:/public/tex.png",
    )];
    let req = ResourceBundleExtractV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleExtractV1>() as u32,
        flags: 0,
        reserved: 0,
        budget_bytes: 0,
        entries: entries.as_ptr(),
        entry_count: entries.len() as u64,
        entries_byte_len: std::mem::size_of_val(&entries) as u64,
        references: refs.as_ptr(),
        reference_count: refs.len() as u64,
        references_byte_len: std::mem::size_of_val(&refs) as u64,
    };

    let mut token = SENTINEL;
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&req, &mut token) },
        OK
    );
    assert_ne!(token, 0);
    assert_ne!(token, SENTINEL);

    let extracted = read_all(token);
    let (wire_token, src_token, dec_entries, dec_refs) = decode_wire(&extracted);
    assert_eq!(wire_token, token);
    assert_eq!(src_token, 0);
    assert_eq!(dec_entries.len(), 2);
    assert_eq!(dec_refs.len(), 1);

    let expected_sha: [u8; 32] = Sha256::digest(LITERAL_BYTES).into();
    assert_eq!(dec_entries[0].resource_kind, KIND_EMBEDDED_FILE);
    assert_eq!(dec_entries[0].index, 0);
    assert_eq!(dec_entries[0].id, UUID_R);
    assert_eq!(dec_entries[0].archive_family, ARCHIVE_V8);
    assert_eq!(dec_entries[0].compressed_length, 12);
    assert_eq!(dec_entries[0].component_name, b"TexFile");
    assert_eq!(dec_entries[0].filename, b"C:/public/tex.png");
    assert_eq!(dec_entries[0].payload, LITERAL_BYTES);
    assert_eq!(dec_entries[0].sha256, expected_sha);

    assert_eq!(dec_entries[1].resource_kind, KIND_IMAGE);
    assert_eq!(dec_entries[1].index, 0);
    assert_eq!(dec_entries[1].id, UUID_IMG);
    assert_eq!(dec_entries[1].archive_family, ARCHIVE_LOADED);
    assert_eq!(dec_entries[1].compressed_length, 0);
    assert_eq!(dec_entries[1].filename, b"C:/public/img.png");
    assert_eq!(dec_entries[1].payload, LITERAL_BYTES);
    assert_eq!(dec_entries[1].sha256, expected_sha);

    assert_eq!(dec_refs[0].ref_kind, REF_MATERIAL_BITMAP);
    assert_eq!(dec_refs[0].owner_index, 0);
    assert_eq!(dec_refs[0].owner_id, UUID_M);
    assert_eq!(dec_refs[0].resource_id, UUID_R);
    assert_eq!(dec_refs[0].resource_index, 0);
    assert_eq!(dec_refs[0].slot_name, b"bitmap-texture");
    assert_eq!(dec_refs[0].texture_filename, b"C:/public/tex.png");

    // Private replacement of R preserves UUID R, index 0, image IMG, and material M reference.
    let rep_entries = [entry_input(
        KIND_EMBEDDED_FILE,
        FLAG_NAME_IS_SET,
        0,
        ARCHIVE_V80,
        UUID_R,
        14,
        b"TexFile",
        b"C:/public/tex_v2.png",
        &REPLACED_BYTES,
    )];
    let rep_req = ResourceBundleReplaceV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleReplaceV1>() as u32,
        flags: 0,
        reserved: 0,
        source_token: token,
        budget_bytes: 0,
        replacements: rep_entries.as_ptr(),
        replacement_count: rep_entries.len() as u64,
        replacements_byte_len: std::mem::size_of_val(&rep_entries) as u64,
    };

    let mut rep_token = SENTINEL;
    assert_eq!(
        unsafe { narwhal_resource_bundle_replace_v1(&rep_req, &mut rep_token) },
        OK
    );
    assert_ne!(rep_token, 0);
    assert_ne!(rep_token, token);

    let replaced = read_all(rep_token);
    let (r_wire_token, r_src_token, r_entries, r_refs) = decode_wire(&replaced);
    assert_eq!(r_wire_token, rep_token);
    assert_eq!(r_src_token, token);
    assert_eq!(r_entries[0].id, UUID_R);
    assert_eq!(r_entries[0].index, 0);
    assert_eq!(r_entries[0].archive_family, ARCHIVE_V80);
    assert_eq!(r_entries[0].compressed_length, 14);
    assert_eq!(r_entries[0].filename, b"C:/public/tex_v2.png");
    assert_eq!(r_entries[0].payload, REPLACED_BYTES);
    let replaced_sha: [u8; 32] = Sha256::digest(REPLACED_BYTES).into();
    assert_eq!(r_entries[0].sha256, replaced_sha);
    assert_eq!(r_entries[1].id, UUID_IMG);
    assert_eq!(r_entries[1].payload, LITERAL_BYTES);
    assert_eq!(r_refs[0].owner_id, UUID_M);
    assert_eq!(r_refs[0].resource_id, UUID_R);
    assert_eq!(r_refs[0].resource_index, 0);
    assert_eq!(r_refs[0].texture_filename, b"C:/public/tex_v2.png");

    // Source bundle remains untouched and immutable until its own release.
    let (_, _, orig_entries_again, _) = decode_wire(&read_all(token));
    assert_eq!(orig_entries_again[0].payload, LITERAL_BYTES);

    assert_eq!(narwhal_resource_bundle_release_v1(token), OK);
    assert_eq!(narwhal_resource_bundle_release_v1(rep_token), OK);
    let s = stats_now();
    assert_eq!(s.active_bundles, 0);
    assert_eq!(s.total_bytes, 0);
}

#[test]
fn unsupported_userdata_refuses_r_without_partial_bundle() {
    let _g = serial();
    ensure_open();

    let entries = [entry_input(
        KIND_EMBEDDED_FILE,
        FLAG_HAS_USERDATA | FLAG_NAME_IS_SET,
        0,
        ARCHIVE_LOADED,
        UUID_R,
        0,
        b"WithUserdata",
        b"C:/public/tex.png",
        &LITERAL_BYTES,
    )];
    let req = ResourceBundleExtractV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleExtractV1>() as u32,
        flags: 0,
        reserved: 0,
        budget_bytes: 0,
        entries: entries.as_ptr(),
        entry_count: 1,
        entries_byte_len: std::mem::size_of_val(&entries) as u64,
        references: null(),
        reference_count: 0,
        references_byte_len: 0,
    };
    let mut token = SENTINEL;
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&req, &mut token) },
        UNSUPPORTED
    );
    assert_eq!(token, SENTINEL);
    let s = stats_now();
    assert_eq!(s.active_bundles, 0);
    assert_eq!(s.total_bytes, 0);

    // Also test userdata refusal on replace_v1 while preserving source bundle cleanly.
    let valid = [entry_input(
        KIND_EMBEDDED_FILE,
        FLAG_NAME_IS_SET,
        0,
        ARCHIVE_LOADED,
        UUID_R,
        0,
        b"Clean",
        b"C:/public/tex.png",
        &LITERAL_BYTES,
    )];
    let valid_req = ResourceBundleExtractV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleExtractV1>() as u32,
        flags: 0,
        reserved: 0,
        budget_bytes: 0,
        entries: valid.as_ptr(),
        entry_count: 1,
        entries_byte_len: std::mem::size_of_val(&valid) as u64,
        references: null(),
        reference_count: 0,
        references_byte_len: 0,
    };
    let mut src_token = SENTINEL;
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&valid_req, &mut src_token) },
        OK
    );

    let rep_req = ResourceBundleReplaceV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleReplaceV1>() as u32,
        flags: 0,
        reserved: 0,
        source_token: src_token,
        budget_bytes: 0,
        replacements: entries.as_ptr(),
        replacement_count: 1,
        replacements_byte_len: std::mem::size_of_val(&entries) as u64,
    };
    let mut rep_token = SENTINEL;
    assert_eq!(
        unsafe { narwhal_resource_bundle_replace_v1(&rep_req, &mut rep_token) },
        UNSUPPORTED
    );
    assert_eq!(rep_token, SENTINEL);
    assert_eq!(stats_now().active_bundles, 1);
    assert_eq!(narwhal_resource_bundle_release_v1(src_token), OK);
}

#[test]
fn over_budget_produces_no_partial_bundle() {
    let _g = serial();
    ensure_open();

    let entries = [entry_input(
        KIND_EMBEDDED_FILE,
        0,
        0,
        ARCHIVE_LOADED,
        UUID_R,
        0,
        b"",
        b"tex.png",
        &LITERAL_BYTES,
    )];
    let req_too_tight = ResourceBundleExtractV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleExtractV1>() as u32,
        flags: 0,
        reserved: 0,
        budget_bytes: 120,
        entries: entries.as_ptr(),
        entry_count: 1,
        entries_byte_len: std::mem::size_of_val(&entries) as u64,
        references: null(),
        reference_count: 0,
        references_byte_len: 0,
    };
    let mut token = SENTINEL;
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&req_too_tight, &mut token) },
        LIMIT
    );
    assert_eq!(token, SENTINEL);
    assert_eq!(stats_now().active_bundles, 0);
    assert_eq!(stats_now().total_bytes, 0);

    let req_above_hard = ResourceBundleExtractV1 {
        budget_bytes: DEFAULT_BUNDLE_BUDGET + 1,
        ..req_too_tight
    };
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&req_above_hard, &mut token) },
        LIMIT
    );
    assert_eq!(token, SENTINEL);

    // Direct store total-budget enforcement across multiple bundles.
    let mut store = BundleStore::new(250);
    let e1 = vec![ResourceEntry {
        resource_kind: KIND_EMBEDDED_FILE,
        flags: 0,
        index: 0,
        archive_family: ARCHIVE_LOADED,
        id: UUID_R,
        compressed_length: 0,
        component_name: String::new(),
        filename: "a.bin".into(),
        payload: LITERAL_BYTES.to_vec(),
        payload_sha256: Sha256::digest(LITERAL_BYTES).into(),
    }];
    let t1 = store.extract(e1.clone(), vec![], 0).unwrap();
    let before = store.stats();
    assert_eq!(store.extract(e1, vec![], 0), Err(LIMIT));
    assert_eq!(store.stats().active_bundles, before.active_bundles);
    assert_eq!(store.stats().total_bytes, before.total_bytes);
    assert_eq!(store.release(t1), Ok(()));
}

#[test]
fn read_capacity_and_output_no_write() {
    let _g = serial();
    ensure_open();

    let entries = [entry_input(
        KIND_EMBEDDED_FILE,
        0,
        0,
        ARCHIVE_LOADED,
        UUID_R,
        0,
        b"",
        b"tex.png",
        &LITERAL_BYTES,
    )];
    let req = ResourceBundleExtractV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleExtractV1>() as u32,
        flags: 0,
        reserved: 0,
        budget_bytes: 0,
        entries: entries.as_ptr(),
        entry_count: 1,
        entries_byte_len: std::mem::size_of_val(&entries) as u64,
        references: null(),
        reference_count: 0,
        references_byte_len: 0,
    };
    let mut token = 0u64;
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&req, &mut token) },
        OK
    );

    let need = unsafe { narwhal_resource_bundle_read_v1(token, null_mut(), 0) };
    assert!(need > 64);

    let mut short_buf = vec![0xAAu8; (need as usize) - 1];
    let queried =
        unsafe { narwhal_resource_bundle_read_v1(token, short_buf.as_mut_ptr(), short_buf.len()) };
    assert_eq!(queried, need);
    assert!(
        short_buf.iter().all(|b| *b == 0xAA),
        "short buffer must remain byte-for-byte untouched"
    );

    assert_eq!(
        unsafe { narwhal_resource_bundle_read_v1(token, null_mut(), 8) },
        -(INVALID as i64)
    );

    let full = read_all(token);
    assert_eq!(full.len(), need as usize);
    assert_eq!(narwhal_resource_bundle_release_v1(token), OK);
}

#[test]
fn malformed_abi_spans_utf8_aliasing_and_missing_resource_refusals() {
    let _g = serial();
    ensure_open();

    let mut token = SENTINEL;
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(null(), &mut token) },
        INVALID
    );
    assert_eq!(token, SENTINEL);

    let entries = [entry_input(
        KIND_EMBEDDED_FILE,
        0,
        0,
        ARCHIVE_LOADED,
        UUID_R,
        0,
        b"",
        b"tex.png",
        &LITERAL_BYTES,
    )];
    let base_req = ResourceBundleExtractV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleExtractV1>() as u32,
        flags: 0,
        reserved: 0,
        budget_bytes: 0,
        entries: entries.as_ptr(),
        entry_count: 1,
        entries_byte_len: std::mem::size_of_val(&entries) as u64,
        references: null(),
        reference_count: 0,
        references_byte_len: 0,
    };

    // Null token.
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&base_req, null_mut()) },
        INVALID
    );
    // Bad ABI version.
    let bad_abi = ResourceBundleExtractV1 {
        abi_version: 2,
        ..base_req
    };
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&bad_abi, &mut token) },
        INVALID
    );
    // Bad record_size.
    let bad_size = ResourceBundleExtractV1 {
        record_size: 4,
        ..base_req
    };
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&bad_size, &mut token) },
        INVALID
    );
    // Mismatched entries_byte_len.
    let bad_len = ResourceBundleExtractV1 {
        entries_byte_len: 1,
        ..base_req
    };
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&bad_len, &mut token) },
        INVALID
    );
    // Count overflow.
    let overflow_count = ResourceBundleExtractV1 {
        entry_count: u64::MAX,
        ..base_req
    };
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&overflow_count, &mut token) },
        LIMIT
    );
    // Aliasing: token inside request struct.
    let mut aliased_req = base_req;
    let alias_ptr = &mut aliased_req.budget_bytes as *mut u64;
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&aliased_req, alias_ptr) },
        INVALID
    );
    assert_eq!(aliased_req.budget_bytes, 0);

    // Embedded NUL in text field refused (binary NUL in payload remains exact).
    let nul_name = [entry_input(
        KIND_EMBEDDED_FILE,
        0,
        0,
        ARCHIVE_LOADED,
        UUID_R,
        0,
        b"",
        b"textures/a\0b.png",
        &LITERAL_BYTES,
    )];
    let nul_name_req = ResourceBundleExtractV1 {
        entries: nul_name.as_ptr(),
        entries_byte_len: std::mem::size_of_val(&nul_name) as u64,
        ..base_req
    };
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&nul_name_req, &mut token) },
        INVALID
    );

    // Invalid UTF-8 filename.
    let bad_utf8 = [entry_input(
        KIND_EMBEDDED_FILE,
        0,
        0,
        ARCHIVE_LOADED,
        UUID_R,
        0,
        b"",
        &[0xFF, 0xFE],
        &LITERAL_BYTES,
    )];
    let bad_utf8_req = ResourceBundleExtractV1 {
        entries: bad_utf8.as_ptr(),
        entries_byte_len: std::mem::size_of_val(&bad_utf8) as u64,
        ..base_req
    };
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&bad_utf8_req, &mut token) },
        INVALID
    );

    // Nil UUID R.
    let nil_uuid = [entry_input(
        KIND_EMBEDDED_FILE,
        0,
        0,
        ARCHIVE_LOADED,
        [0u8; 16],
        0,
        b"",
        b"tex.png",
        &LITERAL_BYTES,
    )];
    let nil_uuid_req = ResourceBundleExtractV1 {
        entries: nil_uuid.as_ptr(),
        entries_byte_len: std::mem::size_of_val(&nil_uuid) as u64,
        ..base_req
    };
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&nil_uuid_req, &mut token) },
        INVALID
    );

    // Missing resource reference (never resolves external paths).
    let missing_ref = [ref_input(
        REF_MATERIAL_BITMAP,
        0,
        0,
        UUID_M,
        UUID_IMG,
        b"bitmap-texture",
        b"C:/external/missing_tex.png",
    )];
    let missing_ref_req = ResourceBundleExtractV1 {
        references: missing_ref.as_ptr(),
        reference_count: 1,
        references_byte_len: std::mem::size_of_val(&missing_ref) as u64,
        ..base_req
    };
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&missing_ref_req, &mut token) },
        ABSENT
    );

    // Error state flag refused.
    let err_entry = [entry_input(
        KIND_EMBEDDED_FILE,
        FLAG_ERROR_STATE,
        0,
        ARCHIVE_LOADED,
        UUID_R,
        0,
        b"",
        b"tex.png",
        &LITERAL_BYTES,
    )];
    let err_req = ResourceBundleExtractV1 {
        entries: err_entry.as_ptr(),
        entries_byte_len: std::mem::size_of_val(&err_entry) as u64,
        ..base_req
    };
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&err_req, &mut token) },
        INVALID
    );

    // Bad stats header.
    let mut bad_stats = ResourceBundleStatsV1 {
        abi_version: 9,
        record_size: std::mem::size_of::<ResourceBundleStatsV1>() as u32,
        lifecycle: 0,
        reserved: 0,
        active_bundles: 0,
        total_bytes: 0,
        budget_bytes: 0,
        next_generation: 0,
    };
    assert_eq!(
        unsafe { narwhal_resource_bundle_stats_v1(&mut bad_stats) },
        INVALID
    );
    assert_eq!(token, SENTINEL);
    assert_eq!(stats_now().active_bundles, 0);
}

#[test]
fn lifecycle_release_stale_cancel_and_close_drain_busy() {
    let _g = serial();
    ensure_open();

    // Token 0 and unissued tokens.
    assert_eq!(narwhal_resource_bundle_release_v1(0), INVALID);
    assert_eq!(narwhal_resource_bundle_cancel_v1(0), INVALID);
    assert_eq!(
        unsafe { narwhal_resource_bundle_read_v1(0, null_mut(), 0) },
        -(INVALID as i64)
    );
    assert_eq!(narwhal_resource_bundle_release_v1(999_999), ABSENT);
    assert_eq!(
        unsafe { narwhal_resource_bundle_read_v1(999_999, null_mut(), 0) },
        -(ABSENT as i64)
    );

    let entries = [entry_input(
        KIND_EMBEDDED_FILE,
        0,
        0,
        ARCHIVE_LOADED,
        UUID_R,
        0,
        b"",
        b"tex.png",
        &LITERAL_BYTES,
    )];
    let req = ResourceBundleExtractV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleExtractV1>() as u32,
        flags: 0,
        reserved: 0,
        budget_bytes: 0,
        entries: entries.as_ptr(),
        entry_count: 1,
        entries_byte_len: std::mem::size_of_val(&entries) as u64,
        references: null(),
        reference_count: 0,
        references_byte_len: 0,
    };

    let mut t1 = 0u64;
    let mut t2 = 0u64;
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&req, &mut t1) },
        OK
    );
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&req, &mut t2) },
        OK
    );

    // Cancel t1: read refuses CANCELLED without touching buffer, cancel is idempotent, release still drains.
    assert_eq!(narwhal_resource_bundle_cancel_v1(t1), OK);
    assert_eq!(narwhal_resource_bundle_cancel_v1(t1), OK);
    let mut guard_buf = [0xAAu8; 32];
    assert_eq!(
        unsafe { narwhal_resource_bundle_read_v1(t1, guard_buf.as_mut_ptr(), guard_buf.len()) },
        -(CANCELLED as i64)
    );
    assert!(guard_buf.iter().all(|b| *b == 0xAA));
    assert_eq!(narwhal_resource_bundle_release_v1(t1), OK);
    assert_eq!(narwhal_resource_bundle_release_v1(t1), STALE);
    assert_eq!(
        unsafe { narwhal_resource_bundle_read_v1(t1, null_mut(), 0) },
        -(STALE as i64)
    );

    // Close while t2 is still leased -> BUSY (retains t2), rejects new extract/replace with CLOSED.
    assert_eq!(narwhal_resource_bundle_close_v1(), BUSY);
    assert_eq!(stats_now().lifecycle, LIFECYCLE_CLOSING);
    assert_eq!(stats_now().active_bundles, 1);

    let mut rejected = SENTINEL;
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&req, &mut rejected) },
        CLOSED
    );
    assert_eq!(rejected, SENTINEL);

    // t2 was cancelled by close_v1; read refuses CANCELLED, release_v1 drains it, then close_v1 finishes OK.
    assert_eq!(
        unsafe { narwhal_resource_bundle_read_v1(t2, null_mut(), 0) },
        -(CANCELLED as i64)
    );
    assert_eq!(narwhal_resource_bundle_release_v1(t2), OK);
    assert_eq!(narwhal_resource_bundle_close_v1(), OK);
    assert_eq!(stats_now().lifecycle, LIFECYCLE_CLOSED);
    assert_eq!(stats_now().active_bundles, 0);
    assert_eq!(stats_now().total_bytes, 0);

    // Reopen preserves monotonic generation: t1/t2 remain STALE forever.
    assert_eq!(narwhal_resource_bundle_open_v1(), OK);
    assert_eq!(
        unsafe { narwhal_resource_bundle_read_v1(t1, null_mut(), 0) },
        -(STALE as i64)
    );
    assert_eq!(
        unsafe { narwhal_resource_bundle_read_v1(t2, null_mut(), 0) },
        -(STALE as i64)
    );
}

#[test]
fn active_reader_causes_busy_until_drained() {
    let mut store = BundleStore::default();
    let e = vec![ResourceEntry {
        resource_kind: KIND_EMBEDDED_FILE,
        flags: 0,
        index: 0,
        archive_family: ARCHIVE_LOADED,
        id: UUID_R,
        compressed_length: 0,
        component_name: String::new(),
        filename: "tex.png".into(),
        payload: LITERAL_BYTES.to_vec(),
        payload_sha256: Sha256::digest(LITERAL_BYTES).into(),
    }];
    let token = store.extract(e.clone(), vec![], 0).unwrap();
    let ticket1 = store.acquire_read(token).unwrap();
    let ticket2 = store.acquire_read(token).unwrap();
    assert_eq!(store.stats().total_bytes, ticket1.bytes().len() as u64);
    assert_eq!(store.release(token), Err(BUSY));
    assert_eq!(store.close(), Err(BUSY));
    // CLOSING refuses open() until close() reaches CLOSED.
    assert_eq!(store.open(), Err(BUSY));
    assert_eq!(store.stats().active_bundles, 1);
    assert!(!ticket1.bytes().is_empty());

    // Passing a ticket from a different store must not decrement `store`'s reader count.
    let mut other_store = BundleStore::default();
    let other_token = other_store.extract(e, vec![], 0).unwrap();
    let other_ticket = other_store.acquire_read(other_token).unwrap();
    store.release_read(other_ticket);
    assert_eq!(other_store.release(other_token), Ok(()));
    assert_eq!(store.release(token), Err(BUSY));

    // Explicit release_read and implicit Drop both release their acquisition counts.
    store.release_read(ticket1);
    assert_eq!(store.release(token), Err(BUSY));
    drop(ticket2);
    assert_eq!(store.release(token), Ok(()));
    // Still CLOSING until close() completes to CLOSED.
    assert_eq!(store.open(), Err(BUSY));
    assert_eq!(store.close(), Ok(()));
    assert_eq!(store.open(), Ok(()));
    assert_eq!(store.stats().active_bundles, 0);
    assert_eq!(store.stats().total_bytes, 0);
}

#[test]
fn direct_store_recomputes_sha256_and_enforces_name_limit() {
    let mut store = BundleStore::default();
    let e = vec![ResourceEntry {
        resource_kind: KIND_EMBEDDED_FILE,
        flags: 0,
        index: 0,
        archive_family: ARCHIVE_LOADED,
        id: UUID_R,
        compressed_length: 0,
        component_name: String::new(),
        filename: "tex.png".into(),
        payload: LITERAL_BYTES.to_vec(),
        payload_sha256: [0x99u8; 32],
    }];
    let token = store.extract(e, vec![], 0).unwrap();
    let ticket = store.acquire_read(token).unwrap();
    let (_, _, dec_entries, _) = decode_wire(ticket.bytes());
    let expected_sha: [u8; 32] = Sha256::digest(LITERAL_BYTES).into();
    assert_eq!(dec_entries[0].sha256, expected_sha);
    store.release_read(ticket);
    assert_eq!(store.release(token), Ok(()));

    let oversized = vec![ResourceEntry {
        resource_kind: KIND_EMBEDDED_FILE,
        flags: 0,
        index: 0,
        archive_family: ARCHIVE_LOADED,
        id: UUID_R,
        compressed_length: 0,
        component_name: String::new(),
        filename: "a".repeat(MAX_NAME_BYTES + 1),
        payload: LITERAL_BYTES.to_vec(),
        payload_sha256: [0u8; 32],
    }];
    assert_eq!(store.extract(oversized, vec![], 0), Err(LIMIT));
    assert_eq!(store.stats().active_bundles, 0);
}

#[test]
fn replace_renames_reference_by_resolved_uuid_even_if_texture_filename_differed() {
    let _g = serial();
    ensure_open();

    let entries = [entry_input(
        KIND_EMBEDDED_FILE,
        FLAG_NAME_IS_SET,
        0,
        ARCHIVE_LOADED,
        UUID_R,
        0,
        b"TexFile",
        b"C:/public/tex.png",
        &LITERAL_BYTES,
    )];
    // Reference holds short/basename texture_filename while resolved to UUID_R.
    let refs = [ref_input(
        REF_MATERIAL_BITMAP,
        0,
        0,
        UUID_M,
        UUID_R,
        b"bitmap-texture:0",
        b"tex.png",
    )];
    let req = ResourceBundleExtractV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleExtractV1>() as u32,
        flags: 0,
        reserved: 0,
        budget_bytes: 0,
        entries: entries.as_ptr(),
        entry_count: entries.len() as u64,
        entries_byte_len: std::mem::size_of_val(&entries) as u64,
        references: refs.as_ptr(),
        reference_count: refs.len() as u64,
        references_byte_len: std::mem::size_of_val(&refs) as u64,
    };
    let mut token = 0u64;
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&req, &mut token) },
        OK
    );

    let rep_entries = [entry_input(
        KIND_EMBEDDED_FILE,
        FLAG_NAME_IS_SET,
        0,
        ARCHIVE_LOADED,
        UUID_R,
        0,
        b"TexFile",
        b"C:/public/tex_v2.png",
        &REPLACED_BYTES,
    )];
    let rep_req = ResourceBundleReplaceV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleReplaceV1>() as u32,
        flags: 0,
        reserved: 0,
        source_token: token,
        budget_bytes: 0,
        replacements: rep_entries.as_ptr(),
        replacement_count: 1,
        replacements_byte_len: std::mem::size_of_val(&rep_entries) as u64,
    };
    let mut rep_token = 0u64;
    assert_eq!(
        unsafe { narwhal_resource_bundle_replace_v1(&rep_req, &mut rep_token) },
        OK
    );
    let (_, _, _, dec_refs) = decode_wire(&read_all(rep_token));
    assert_eq!(dec_refs[0].slot_name, b"bitmap-texture:0");
    assert_eq!(dec_refs[0].texture_filename, b"C:/public/tex_v2.png");

    // Verify replacement preflight counts the renamed reference filename bytes too.
    let rep_tight_name = b"C:/public/very_long_renamed_texture_path_for_budget_check.png";
    let rep_tight_entries = [entry_input(
        KIND_EMBEDDED_FILE,
        FLAG_NAME_IS_SET,
        0,
        ARCHIVE_LOADED,
        UUID_R,
        0,
        b"TexFile",
        rep_tight_name,
        &LITERAL_BYTES,
    )];
    let tight_budget = (HEADER_SIZE
        + ENTRY_PREFIX_SIZE
        + b"TexFile".len()
        + rep_tight_name.len()
        + LITERAL_BYTES.len()
        + REF_PREFIX_SIZE
        + b"bitmap-texture:0".len()
        + b"tex.png".len()) as u64;
    let tight_req = ResourceBundleReplaceV1 {
        budget_bytes: tight_budget,
        replacements: rep_tight_entries.as_ptr(),
        replacements_byte_len: std::mem::size_of_val(&rep_tight_entries) as u64,
        ..rep_req
    };
    let mut tight_token = SENTINEL;
    assert_eq!(
        unsafe { narwhal_resource_bundle_replace_v1(&tight_req, &mut tight_token) },
        LIMIT
    );
    assert_eq!(tight_token, SENTINEL);

    assert_eq!(narwhal_resource_bundle_release_v1(token), OK);
    assert_eq!(narwhal_resource_bundle_release_v1(rep_token), OK);
}

#[test]
fn sdk_epoch_coordination_and_isolated_test_store_work() {
    let _g = serial();
    ensure_open();

    // Live token in the global store must remain unaffected by the isolated test store.
    let entries = [entry_input(
        KIND_EMBEDDED_FILE,
        0,
        0,
        ARCHIVE_LOADED,
        UUID_R,
        0,
        b"",
        b"tex.png",
        &LITERAL_BYTES,
    )];
    let req = ResourceBundleExtractV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleExtractV1>() as u32,
        flags: 0,
        reserved: 0,
        budget_bytes: 0,
        entries: entries.as_ptr(),
        entry_count: 1,
        entries_byte_len: std::mem::size_of_val(&entries) as u64,
        references: null(),
        reference_count: 0,
        references_byte_len: 0,
    };
    let mut global_token = 0u64;
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&req, &mut global_token) },
        OK
    );

    narwhal_resource_bundle_test_store_enter_v1();
    let mut epoch = 0u64;
    let mut avail = 0u64;
    assert_eq!(
        unsafe { narwhal_resource_bundle_sdk_begin_extract_v1(0, &mut epoch, &mut avail) },
        OK
    );
    assert!(epoch > 0 && avail > 0);
    // Closing and reopening inside isolated store advances epoch without touching global store.
    assert_eq!(narwhal_resource_bundle_close_v1(), OK);
    assert_eq!(narwhal_resource_bundle_open_v1(), OK);
    let mut stale_epoch_token = SENTINEL;
    assert_eq!(
        unsafe {
            narwhal_resource_bundle_sdk_commit_extract_v1(epoch, &req, &mut stale_epoch_token)
        },
        CLOSED
    );
    assert_eq!(stale_epoch_token, SENTINEL);
    narwhal_resource_bundle_test_store_exit_v1();

    // Global store token is still open and readable.
    assert_eq!(stats_now().active_bundles, 1);
    assert!(!read_all(global_token).is_empty());
    assert_eq!(narwhal_resource_bundle_release_v1(global_token), OK);
}

#[test]
fn preflight_rejects_aggregate_over_budget() {
    let _g = serial();
    ensure_open();

    let payload_a = vec![1u8; 400];
    let payload_b = vec![2u8; 400];
    let id_b = [
        0x77, 0x77, 0x77, 0x77, 0x11, 0x11, 0x22, 0x22, 0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x44,
        0x09,
    ];
    let entries = [
        entry_input(
            KIND_EMBEDDED_FILE,
            0,
            0,
            ARCHIVE_LOADED,
            UUID_R,
            0,
            b"",
            b"a.png",
            &payload_a,
        ),
        entry_input(
            KIND_EMBEDDED_FILE,
            0,
            1,
            ARCHIVE_LOADED,
            id_b,
            0,
            b"",
            b"b.png",
            &payload_b,
        ),
    ];
    // Each entry individually (~517 B) fits under 800 B, while the sum (>1090 B) exceeds 800 B.
    let req = ResourceBundleExtractV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<ResourceBundleExtractV1>() as u32,
        flags: 0,
        reserved: 0,
        budget_bytes: 800,
        entries: entries.as_ptr(),
        entry_count: 2,
        entries_byte_len: std::mem::size_of_val(&entries) as u64,
        references: null(),
        reference_count: 0,
        references_byte_len: 0,
    };
    let mut token = SENTINEL;
    assert_eq!(
        unsafe { narwhal_resource_bundle_extract_v1(&req, &mut token) },
        LIMIT
    );
    assert_eq!(token, SENTINEL);
    assert_eq!(stats_now().active_bundles, 0);
}
