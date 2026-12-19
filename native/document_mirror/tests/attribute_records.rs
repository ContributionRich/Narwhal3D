// SPDX-License-Identifier: GPL-3.0-or-later

//! #674 A1 native view foundation: owned versioned attribute batches.
//!
//! Expected values are derived strictly from literal fixture bytes and an
//! independent byte-offset decoder matching `include/narwhal_attribute_records.h`,
//! never from the producer's own serializer or constants.

use narwhal_document_mirror::attribute_records::{
    narwhal_attribute_records_abi, narwhal_attribute_records_close_v1,
    narwhal_attribute_records_next_v1, narwhal_attribute_records_open_v1,
    AttributeRecordsNextRequestV1, AttributeRecordsOpenRequestV1,
};
use std::ptr::{null, null_mut};

const OK: i32 = 0;
const ABSENT: i32 = 1;
const CAPACITY: i32 = 2;
const INVALID: i32 = 3;
const LIMIT: i32 = 5;
const CORRUPT: i32 = 6;
const STALE: i32 = 14;
const UNSUPPORTED_VERSION: i32 = 15;

const UUID_A: [u8; 16] = [
    0xAA, 0xAA, 0xAA, 0xAA, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];
const UUID_B: [u8; 16] = [
    0xBB, 0xBB, 0xBB, 0xBB, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
];
const UUID_C: [u8; 16] = [
    0xCC, 0xCC, 0xCC, 0xCC, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03,
];
const LAYER2_UUID: [u8; 16] = [
    0x22, 0x22, 0x22, 0x22, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
];
const LAYER0_UUID: [u8; 16] = [
    0x11, 0x11, 0x11, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const SENTINEL_U64: u64 = 0xDEAD_BEEF_CAFE_BABE;

struct FixtureRecord<'a> {
    uuid: [u8; 16],
    order: u64,
    layer_id: [u8; 16],
    layer_index: i32,
    material_index: i32,
    linetype_index: i32,
    display_order: i32,
    color_rgba: [u8; 4],
    plot_color_rgba: [u8; 4],
    plot_weight_mm: f64,
    color_source: u8,
    material_source: u8,
    linetype_source: u8,
    plot_color_source: u8,
    plot_weight_source: u8,
    mode: u8,
    visible: u8,
    name: &'a [u8],
    groups: &'a [i32],
    archive: &'a [u8],
}

fn encode_fixture_batch(records: &[FixtureRecord<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"NWARB01\0");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&24u32.to_le_bytes());
    out.extend_from_slice(&(records.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    for r in records {
        let rec_size = 104 + r.name.len() + r.groups.len() * 4 + r.archive.len();
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(rec_size as u32).to_le_bytes());
        out.extend_from_slice(&r.uuid);
        out.extend_from_slice(&r.order.to_le_bytes());
        out.extend_from_slice(&r.layer_id);
        out.extend_from_slice(&r.layer_index.to_le_bytes());
        out.extend_from_slice(&r.material_index.to_le_bytes());
        out.extend_from_slice(&r.linetype_index.to_le_bytes());
        out.extend_from_slice(&r.display_order.to_le_bytes());
        out.extend_from_slice(&r.color_rgba);
        out.extend_from_slice(&r.plot_color_rgba);
        out.extend_from_slice(&r.plot_weight_mm.to_le_bytes());
        out.push(r.color_source);
        out.push(r.material_source);
        out.push(r.linetype_source);
        out.push(r.plot_color_source);
        out.push(r.plot_weight_source);
        out.push(r.mode);
        out.push(r.visible);
        out.push(0u8);
        out.extend_from_slice(&(r.name.len() as u32).to_le_bytes());
        out.extend_from_slice(&(r.groups.len() as u32).to_le_bytes());
        out.extend_from_slice(&(r.archive.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(r.name);
        for g in r.groups {
            out.extend_from_slice(&g.to_le_bytes());
        }
        out.extend_from_slice(r.archive);
    }
    out
}

#[derive(Debug, PartialEq)]
struct DecodedRecord {
    uuid: [u8; 16],
    order: u64,
    layer_id: [u8; 16],
    layer_index: i32,
    material_index: i32,
    linetype_index: i32,
    display_order: i32,
    color_rgba: [u8; 4],
    plot_color_rgba: [u8; 4],
    plot_weight_mm: f64,
    color_source: u8,
    material_source: u8,
    linetype_source: u8,
    plot_color_source: u8,
    plot_weight_source: u8,
    mode: u8,
    visible: u8,
    name: Vec<u8>,
    groups: Vec<i32>,
    archive: Vec<u8>,
}

#[derive(Debug)]
struct DecodedPage {
    token: u64,
    start_index: u64,
    total_records: u64,
    has_more: u32,
    records: Vec<DecodedRecord>,
}

fn decode_page(bytes: &[u8]) -> DecodedPage {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let i32_at = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());

    assert!(bytes.len() >= 48);
    assert_eq!(u32_at(0), 1, "page abi_version");
    assert_eq!(u32_at(4), 48, "page record_size");
    let token = u64_at(8);
    let start_index = u64_at(16);
    let total_records = u64_at(24);
    let record_count = u32_at(32);
    let has_more = u32_at(36);
    let page_bytes = u64_at(40) as usize;
    assert_eq!(page_bytes, bytes.len());

    let mut at = 48usize;
    let mut records = Vec::new();
    for _ in 0..record_count {
        assert_eq!(u32_at(at), 1, "record abi_version");
        let rec_size = u32_at(at + 4) as usize;
        assert!(rec_size >= 104);
        assert!(at + rec_size <= bytes.len());
        let uuid: [u8; 16] = bytes[at + 8..at + 24].try_into().unwrap();
        let order = u64_at(at + 24);
        let layer_id: [u8; 16] = bytes[at + 32..at + 48].try_into().unwrap();
        let layer_index = i32_at(at + 48);
        let material_index = i32_at(at + 52);
        let linetype_index = i32_at(at + 56);
        let display_order = i32_at(at + 60);
        let color_rgba: [u8; 4] = bytes[at + 64..at + 68].try_into().unwrap();
        let plot_color_rgba: [u8; 4] = bytes[at + 68..at + 72].try_into().unwrap();
        let plot_weight_mm = f64_at(at + 72);
        let color_source = bytes[at + 80];
        let material_source = bytes[at + 81];
        let linetype_source = bytes[at + 82];
        let plot_color_source = bytes[at + 83];
        let plot_weight_source = bytes[at + 84];
        let mode = bytes[at + 85];
        let visible = bytes[at + 86];
        assert_eq!(bytes[at + 87], 0);
        let name_len = u32_at(at + 88) as usize;
        let group_count = u32_at(at + 92) as usize;
        let archive_len = u32_at(at + 96) as usize;
        assert_eq!(u32_at(at + 100), 0);
        assert_eq!(rec_size, 104 + name_len + group_count * 4 + archive_len);

        let name_start = at + 104;
        let groups_start = name_start + name_len;
        let archive_start = groups_start + group_count * 4;
        let name = bytes[name_start..groups_start].to_vec();
        let mut groups = Vec::with_capacity(group_count);
        for g in 0..group_count {
            groups.push(i32_at(groups_start + g * 4));
        }
        let archive = bytes[archive_start..archive_start + archive_len].to_vec();

        records.push(DecodedRecord {
            uuid,
            order,
            layer_id,
            layer_index,
            material_index,
            linetype_index,
            display_order,
            color_rgba,
            plot_color_rgba,
            plot_weight_mm,
            color_source,
            material_source,
            linetype_source,
            plot_color_source,
            plot_weight_source,
            mode,
            visible,
            name,
            groups,
            archive,
        });
        at += rec_size;
    }
    assert_eq!(at, bytes.len());
    DecodedPage {
        token,
        start_index,
        total_records,
        has_more,
        records,
    }
}

fn fixture_ab_records() -> Vec<FixtureRecord<'static>> {
    vec![
        FixtureRecord {
            uuid: UUID_A,
            order: 0,
            layer_id: LAYER2_UUID,
            layer_index: 2,
            material_index: 5,
            linetype_index: 4,
            display_order: 7,
            color_rgba: [1, 2, 3, 255],
            plot_color_rgba: [10, 20, 30, 255],
            plot_weight_mm: 0.25,
            color_source: 1,
            material_source: 1,
            linetype_source: 1,
            plot_color_source: 1,
            plot_weight_source: 1,
            mode: 0,
            visible: 1,
            name: b"z",
            groups: &[1, 3],
            archive: b"OPAQUE_ON3DM_ATTR_ARCHIVE_A",
        },
        FixtureRecord {
            uuid: UUID_B,
            order: 1,
            layer_id: LAYER0_UUID,
            layer_index: 0,
            material_index: -1,
            linetype_index: -1,
            display_order: 0,
            color_rgba: [0, 0, 0, 255],
            plot_color_rgba: [0, 0, 0, 255],
            plot_weight_mm: 0.0,
            color_source: 0,
            material_source: 0,
            linetype_source: 0,
            plot_color_source: 0,
            plot_weight_source: 0,
            mode: 0,
            visible: 1,
            name: b"",
            groups: &[],
            archive: b"OPAQUE_ON3DM_ATTR_ARCHIVE_B",
        },
    ]
}

fn open_ok(batch: &[u8]) -> u64 {
    assert_eq!(std::mem::size_of::<AttributeRecordsOpenRequestV1>(), 32);
    let req = AttributeRecordsOpenRequestV1 {
        abi_version: 1,
        record_size: 32,
        flags: 0,
        batch: batch.as_ptr(),
        batch_len: batch.len() as u64,
    };
    let mut token = SENTINEL_U64;
    let status = unsafe { narwhal_attribute_records_open_v1(&req, &mut token) };
    assert_eq!(status, OK);
    assert_ne!(token, 0);
    assert_ne!(token, SENTINEL_U64);
    token
}

fn next_page_with_query(token: u64, max_records: u32) -> DecodedPage {
    assert_eq!(std::mem::size_of::<AttributeRecordsNextRequestV1>(), 40);
    let query = AttributeRecordsNextRequestV1 {
        abi_version: 1,
        record_size: 40,
        cursor_token: token,
        max_records,
        flags: 0,
        output: null_mut(),
        capacity: 0,
    };
    let mut required = SENTINEL_U64;
    let qstatus = unsafe { narwhal_attribute_records_next_v1(&query, &mut required) };
    assert_eq!(qstatus, CAPACITY);
    assert!(required >= 48);
    assert_ne!(required, SENTINEL_U64);

    // Insufficient capacity (required - 1) must leave sentinel bytes completely untouched.
    let short_cap = (required as usize) - 1;
    let mut short_buf = vec![0xA5u8; short_cap];
    let short_req = AttributeRecordsNextRequestV1 {
        abi_version: 1,
        record_size: 40,
        cursor_token: token,
        max_records,
        flags: 0,
        output: short_buf.as_mut_ptr(),
        capacity: short_cap as u64,
    };
    let mut short_req_len = SENTINEL_U64;
    let sstatus = unsafe { narwhal_attribute_records_next_v1(&short_req, &mut short_req_len) };
    assert_eq!(sstatus, CAPACITY);
    assert_eq!(short_req_len, required);
    assert!(
        short_buf.iter().all(|b| *b == 0xA5),
        "short buffer was modified"
    );

    // Exact capacity read succeeds and advances cursor.
    let mut buf = vec![0u8; required as usize];
    let read_req = AttributeRecordsNextRequestV1 {
        abi_version: 1,
        record_size: 40,
        cursor_token: token,
        max_records,
        flags: 0,
        output: buf.as_mut_ptr(),
        capacity: buf.len() as u64,
    };
    let mut written = SENTINEL_U64;
    let rstatus = unsafe { narwhal_attribute_records_next_v1(&read_req, &mut written) };
    assert_eq!(rstatus, OK);
    assert_eq!(written, required);
    decode_page(&buf)
}

#[test]
fn abi_version_is_one() {
    assert_eq!(narwhal_attribute_records_abi(), 1);
}

#[test]
fn independent_literal_ab_file_order_paging_immutability_and_stale_release() {
    let mut batch = encode_fixture_batch(&fixture_ab_records());
    let token = open_ok(&batch);

    // Mutating the caller's source buffer and opening/mutating another batch must leave
    // the already-opened cursor completely unchanged.
    batch.fill(0xFF);
    let other_batch = encode_fixture_batch(&[FixtureRecord {
        uuid: UUID_C,
        order: 0,
        layer_id: LAYER0_UUID,
        layer_index: 9,
        material_index: 3,
        linetype_index: 2,
        display_order: -1,
        color_rgba: [9, 8, 7, 255],
        plot_color_rgba: [4, 5, 6, 255],
        plot_weight_mm: 1.5,
        color_source: 1,
        material_source: 1,
        linetype_source: 1,
        plot_color_source: 1,
        plot_weight_source: 1,
        mode: 1,
        visible: 0,
        name: b"other-doc",
        groups: &[7],
        archive: b"OTHER_ARCHIVE",
    }]);
    let other_token = open_ok(&other_batch);
    let other_page = next_page_with_query(other_token, 4);
    assert_eq!(other_page.records.len(), 1);
    assert_eq!(other_page.records[0].uuid, UUID_C);
    assert_eq!(narwhal_attribute_records_close_v1(other_token), OK);

    // Page size 1 from original cursor: A first (name "z", RGB(1,2,3), width 0.25, groups [1,3], layer 2),
    // then B (blank name ""). File order [A, B] must be preserved even though "" < "z".
    let page0 = next_page_with_query(token, 1);
    assert_eq!(page0.token, token);
    assert_eq!(page0.start_index, 0);
    assert_eq!(page0.total_records, 2);
    assert_eq!(page0.has_more, 1);
    assert_eq!(page0.records.len(), 1);
    assert_eq!(
        page0.records[0],
        DecodedRecord {
            uuid: UUID_A,
            order: 0,
            layer_id: LAYER2_UUID,
            layer_index: 2,
            material_index: 5,
            linetype_index: 4,
            display_order: 7,
            color_rgba: [1, 2, 3, 255],
            plot_color_rgba: [10, 20, 30, 255],
            plot_weight_mm: 0.25,
            color_source: 1,
            material_source: 1,
            linetype_source: 1,
            plot_color_source: 1,
            plot_weight_source: 1,
            mode: 0,
            visible: 1,
            name: b"z".to_vec(),
            groups: vec![1, 3],
            archive: b"OPAQUE_ON3DM_ATTR_ARCHIVE_A".to_vec(),
        }
    );

    let page1 = next_page_with_query(token, 1);
    assert_eq!(page1.token, token);
    assert_eq!(page1.start_index, 1);
    assert_eq!(page1.total_records, 2);
    assert_eq!(page1.has_more, 0);
    assert_eq!(page1.records.len(), 1);
    assert_eq!(
        page1.records[0],
        DecodedRecord {
            uuid: UUID_B,
            order: 1,
            layer_id: LAYER0_UUID,
            layer_index: 0,
            material_index: -1,
            linetype_index: -1,
            display_order: 0,
            color_rgba: [0, 0, 0, 255],
            plot_color_rgba: [0, 0, 0, 255],
            plot_weight_mm: 0.0,
            color_source: 0,
            material_source: 0,
            linetype_source: 0,
            plot_color_source: 0,
            plot_weight_source: 0,
            mode: 0,
            visible: 1,
            name: b"".to_vec(),
            groups: vec![],
            archive: b"OPAQUE_ON3DM_ATTR_ARCHIVE_B".to_vec(),
        }
    );

    // Explicit [A, B] UUID file-order assertion (never display-name sorted).
    assert_eq!(
        [page0.records[0].uuid, page1.records[0].uuid],
        [UUID_A, UUID_B]
    );

    // EOF page returns 0 records and has_more = 0.
    let eof = next_page_with_query(token, 1);
    assert_eq!(eof.start_index, 2);
    assert_eq!(eof.total_records, 2);
    assert_eq!(eof.has_more, 0);
    assert!(eof.records.is_empty());

    // Release cursor -> stale-next and double-close refuse; outputs untouched.
    assert_eq!(narwhal_attribute_records_close_v1(token), OK);
    assert_eq!(narwhal_attribute_records_close_v1(token), ABSENT);

    let mut out = [0x7Eu8; 128];
    let mut written = SENTINEL_U64;
    let stale_req = AttributeRecordsNextRequestV1 {
        abi_version: 1,
        record_size: 40,
        cursor_token: token,
        max_records: 1,
        flags: 0,
        output: out.as_mut_ptr(),
        capacity: out.len() as u64,
    };
    assert_eq!(
        unsafe { narwhal_attribute_records_next_v1(&stale_req, &mut written) },
        STALE
    );
    assert_eq!(written, SENTINEL_U64);
    assert!(out.iter().all(|b| *b == 0x7E));
}

#[test]
fn unsupported_version_and_malformed_abi_and_spans_refuse_without_writing() {
    let batch = encode_fixture_batch(&fixture_ab_records());

    // Null / unaligned pointers.
    let mut token = SENTINEL_U64;
    assert_eq!(
        unsafe { narwhal_attribute_records_open_v1(null(), &mut token) },
        INVALID
    );
    assert_eq!(token, SENTINEL_U64);

    let valid_open = AttributeRecordsOpenRequestV1 {
        abi_version: 1,
        record_size: 32,
        flags: 0,
        batch: batch.as_ptr(),
        batch_len: batch.len() as u64,
    };
    assert_eq!(
        unsafe { narwhal_attribute_records_open_v1(&valid_open, null_mut()) },
        INVALID
    );

    // Unsupported ABI version in open_v1 request.
    for bad_ver in [0u32, 2, 99] {
        let bad_req = AttributeRecordsOpenRequestV1 {
            abi_version: bad_ver,
            record_size: 32,
            flags: 0,
            batch: batch.as_ptr(),
            batch_len: batch.len() as u64,
        };
        let mut tok = SENTINEL_U64;
        assert_eq!(
            unsafe { narwhal_attribute_records_open_v1(&bad_req, &mut tok) },
            UNSUPPORTED_VERSION
        );
        assert_eq!(tok, SENTINEL_U64);
    }

    // Wrong record_size or nonzero flags in open_v1 request.
    for bad_size in [0u32, 24, 31, 33, 64] {
        let bad_req = AttributeRecordsOpenRequestV1 {
            abi_version: 1,
            record_size: bad_size,
            flags: 0,
            batch: batch.as_ptr(),
            batch_len: batch.len() as u64,
        };
        let mut tok = SENTINEL_U64;
        assert_eq!(
            unsafe { narwhal_attribute_records_open_v1(&bad_req, &mut tok) },
            INVALID
        );
        assert_eq!(tok, SENTINEL_U64);
    }
    let bad_flags_open = AttributeRecordsOpenRequestV1 {
        abi_version: 1,
        record_size: 32,
        flags: 1,
        batch: batch.as_ptr(),
        batch_len: batch.len() as u64,
    };
    assert_eq!(
        unsafe { narwhal_attribute_records_open_v1(&bad_flags_open, &mut token) },
        INVALID
    );
    assert_eq!(token, SENTINEL_U64);

    // Null batch pointer with nonzero len; over-limit batch_len.
    let null_batch = AttributeRecordsOpenRequestV1 {
        abi_version: 1,
        record_size: 32,
        flags: 0,
        batch: null(),
        batch_len: 32,
    };
    assert_eq!(
        unsafe { narwhal_attribute_records_open_v1(&null_batch, &mut token) },
        INVALID
    );
    let huge_batch = AttributeRecordsOpenRequestV1 {
        abi_version: 1,
        record_size: 32,
        flags: 0,
        batch: batch.as_ptr(),
        batch_len: u64::MAX,
    };
    assert_eq!(
        unsafe { narwhal_attribute_records_open_v1(&huge_batch, &mut token) },
        LIMIT
    );

    // Aliasing: cursor_token overlapping request or batch.
    #[repr(C)]
    struct AliasedOpen {
        req: AttributeRecordsOpenRequestV1,
    }
    let mut aliased = AliasedOpen {
        req: AttributeRecordsOpenRequestV1 {
            abi_version: 1,
            record_size: 32,
            flags: 0,
            batch: batch.as_ptr(),
            batch_len: batch.len() as u64,
        },
    };
    let aliased_ptr = (&mut aliased.req as *mut AttributeRecordsOpenRequestV1).cast::<u64>();
    assert_eq!(
        unsafe { narwhal_attribute_records_open_v1(&aliased.req, aliased_ptr) },
        INVALID
    );
    let mut batch_copy = batch.clone();
    let batch_alias = batch_copy.as_mut_ptr().cast::<u64>();
    let batch_alias_req = AttributeRecordsOpenRequestV1 {
        abi_version: 1,
        record_size: 32,
        flags: 0,
        batch: batch_copy.as_ptr(),
        batch_len: batch_copy.len() as u64,
    };
    assert_eq!(
        unsafe { narwhal_attribute_records_open_v1(&batch_alias_req, batch_alias) },
        INVALID
    );

    // next_v1 malformed / unsupported version / aliasing / capacity / absent checks.
    let live_tok = open_ok(&batch);
    let mut out = [0x3Cu8; 256];
    let mut written = SENTINEL_U64;

    assert_eq!(
        unsafe { narwhal_attribute_records_next_v1(null(), &mut written) },
        INVALID
    );
    assert_eq!(written, SENTINEL_U64);

    let bad_ver_next = AttributeRecordsNextRequestV1 {
        abi_version: 2,
        record_size: 40,
        cursor_token: live_tok,
        max_records: 1,
        flags: 0,
        output: out.as_mut_ptr(),
        capacity: out.len() as u64,
    };
    assert_eq!(
        unsafe { narwhal_attribute_records_next_v1(&bad_ver_next, &mut written) },
        UNSUPPORTED_VERSION
    );
    assert_eq!(written, SENTINEL_U64);
    assert!(out.iter().all(|b| *b == 0x3C));

    let bad_size_next = AttributeRecordsNextRequestV1 {
        abi_version: 1,
        record_size: 32,
        cursor_token: live_tok,
        max_records: 1,
        flags: 0,
        output: out.as_mut_ptr(),
        capacity: out.len() as u64,
    };
    assert_eq!(
        unsafe { narwhal_attribute_records_next_v1(&bad_size_next, &mut written) },
        INVALID
    );
    assert_eq!(written, SENTINEL_U64);

    let zero_page_next = AttributeRecordsNextRequestV1 {
        abi_version: 1,
        record_size: 40,
        cursor_token: live_tok,
        max_records: 0,
        flags: 0,
        output: out.as_mut_ptr(),
        capacity: out.len() as u64,
    };
    assert_eq!(
        unsafe { narwhal_attribute_records_next_v1(&zero_page_next, &mut written) },
        INVALID
    );

    let over_page_next = AttributeRecordsNextRequestV1 {
        abi_version: 1,
        record_size: 40,
        cursor_token: live_tok,
        max_records: 16_385,
        flags: 0,
        output: out.as_mut_ptr(),
        capacity: out.len() as u64,
    };
    assert_eq!(
        unsafe { narwhal_attribute_records_next_v1(&over_page_next, &mut written) },
        LIMIT
    );

    let null_out_nonzero_cap = AttributeRecordsNextRequestV1 {
        abi_version: 1,
        record_size: 40,
        cursor_token: live_tok,
        max_records: 1,
        flags: 0,
        output: null_mut(),
        capacity: 16,
    };
    assert_eq!(
        unsafe { narwhal_attribute_records_next_v1(&null_out_nonzero_cap, &mut written) },
        INVALID
    );

    // Output aliasing written_or_required.
    let alias_out_wr = AttributeRecordsNextRequestV1 {
        abi_version: 1,
        record_size: 40,
        cursor_token: live_tok,
        max_records: 1,
        flags: 0,
        output: out.as_mut_ptr(),
        capacity: out.len() as u64,
    };
    let wr_in_out = out.as_mut_ptr().cast::<u64>();
    assert_eq!(
        unsafe { narwhal_attribute_records_next_v1(&alias_out_wr, wr_in_out) },
        INVALID
    );

    // Unknown / zero token.
    assert_eq!(narwhal_attribute_records_close_v1(0), ABSENT);
    assert_eq!(narwhal_attribute_records_close_v1(9_999_999), ABSENT);
    let absent_next = AttributeRecordsNextRequestV1 {
        abi_version: 1,
        record_size: 40,
        cursor_token: 0,
        max_records: 1,
        flags: 0,
        output: out.as_mut_ptr(),
        capacity: out.len() as u64,
    };
    assert_eq!(
        unsafe { narwhal_attribute_records_next_v1(&absent_next, &mut written) },
        ABSENT
    );
    assert_eq!(narwhal_attribute_records_close_v1(live_tok), OK);
}

#[test]
fn batch_admission_rejects_corrupt_utf8_nil_duplicate_uuid_non_finite_and_overflow() {
    let open_expect = |batch: &[u8], expected: i32| {
        let req = AttributeRecordsOpenRequestV1 {
            abi_version: 1,
            record_size: 32,
            flags: 0,
            batch: batch.as_ptr(),
            batch_len: batch.len() as u64,
        };
        let mut tok = SENTINEL_U64;
        let status = unsafe { narwhal_attribute_records_open_v1(&req, &mut tok) };
        assert_eq!(status, expected, "expected {expected}, got {status}");
        assert_eq!(tok, SENTINEL_U64);
    };

    // Bad magic / truncated / trailing byte.
    let valid = encode_fixture_batch(&fixture_ab_records());
    let mut bad_magic = valid.clone();
    bad_magic[0] = b'X';
    open_expect(&bad_magic, CORRUPT);
    open_expect(&valid[..10], CORRUPT);
    open_expect(&valid[..valid.len() - 1], CORRUPT);
    let mut trailing = valid.clone();
    trailing.push(0);
    open_expect(&trailing, CORRUPT);

    // Unsupported batch header version and record version.
    let mut bad_hdr_ver = valid.clone();
    bad_hdr_ver[8..12].copy_from_slice(&2u32.to_le_bytes());
    open_expect(&bad_hdr_ver, UNSUPPORTED_VERSION);
    let mut bad_rec_ver = valid.clone();
    bad_rec_ver[24..28].copy_from_slice(&7u32.to_le_bytes());
    open_expect(&bad_rec_ver, UNSUPPORTED_VERSION);

    // Invalid UTF-8 name.
    let bad_utf8 = encode_fixture_batch(&[FixtureRecord {
        name: &[0xFF, 0xFE],
        ..fixture_ab_records().remove(0)
    }]);
    open_expect(&bad_utf8, INVALID);

    // Nil UUID.
    let nil_uuid = encode_fixture_batch(&[FixtureRecord {
        uuid: [0u8; 16],
        ..fixture_ab_records().remove(0)
    }]);
    open_expect(&nil_uuid, INVALID);

    // Duplicate UUID.
    let dup_uuid = encode_fixture_batch(&[
        FixtureRecord {
            order: 0,
            ..fixture_ab_records().remove(0)
        },
        FixtureRecord {
            uuid: UUID_A,
            order: 1,
            ..fixture_ab_records().remove(1)
        },
    ]);
    open_expect(&dup_uuid, INVALID);

    // Non-sequential order_index.
    let bad_order = encode_fixture_batch(&[FixtureRecord {
        order: 1,
        ..fixture_ab_records().remove(0)
    }]);
    open_expect(&bad_order, INVALID);

    // Non-finite plot_weight_mm.
    let nan_weight = encode_fixture_batch(&[FixtureRecord {
        plot_weight_mm: f64::NAN,
        ..fixture_ab_records().remove(0)
    }]);
    open_expect(&nan_weight, INVALID);

    // Empty attribute archive refused.
    let empty_archive = encode_fixture_batch(&[FixtureRecord {
        archive: &[],
        ..fixture_ab_records().remove(0)
    }]);
    open_expect(&empty_archive, INVALID);

    // Invalid visible flag (> 1).
    let bad_visible = encode_fixture_batch(&[FixtureRecord {
        visible: 2,
        ..fixture_ab_records().remove(0)
    }]);
    open_expect(&bad_visible, INVALID);

    // Unsupported source enum value 2 for material/linetype/plot_weight sources.
    let bad_mat_src = encode_fixture_batch(&[FixtureRecord {
        material_source: 2,
        ..fixture_ab_records().remove(0)
    }]);
    open_expect(&bad_mat_src, INVALID);
    let bad_lt_src = encode_fixture_batch(&[FixtureRecord {
        linetype_source: 2,
        ..fixture_ab_records().remove(0)
    }]);
    open_expect(&bad_lt_src, INVALID);
    let bad_pw_src = encode_fixture_batch(&[FixtureRecord {
        plot_weight_source: 2,
        ..fixture_ab_records().remove(0)
    }]);
    open_expect(&bad_pw_src, INVALID);

    // Record count exceeding MAX_RECORDS.
    let mut over_count = valid[..24].to_vec();
    over_count[16..20].copy_from_slice(&200_001u32.to_le_bytes());
    open_expect(&over_count, LIMIT);
}

#[test]
fn retained_byte_budget_rejects_excess_and_reclaims_on_close() {
    // Open a large batch (> 128 MiB) multiple times to verify the 512 MiB retained
    // budget rejects cleanly with LIMIT and reclaims after close_v1.
    let big_archive = vec![0x42u8; 16 * 1024 * 1024];
    let recs: Vec<FixtureRecord<'_>> = (0..9)
        .map(|idx| FixtureRecord {
            uuid: [
                0xE0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                (idx + 1) as u8,
            ],
            order: idx as u64,
            layer_id: LAYER0_UUID,
            layer_index: 0,
            material_index: -1,
            linetype_index: -1,
            display_order: 0,
            color_rgba: [0, 0, 0, 255],
            plot_color_rgba: [0, 0, 0, 255],
            plot_weight_mm: 0.0,
            color_source: 0,
            material_source: 0,
            linetype_source: 0,
            plot_color_source: 0,
            plot_weight_source: 0,
            mode: 0,
            visible: 1,
            name: b"big",
            groups: &[],
            archive: &big_archive,
        })
        .collect();
    let big_batch = encode_fixture_batch(&recs); // ~144 MiB

    let t1 = open_ok(&big_batch);
    let t2 = open_ok(&big_batch);
    let t3 = open_ok(&big_batch);

    let req = AttributeRecordsOpenRequestV1 {
        abi_version: 1,
        record_size: 32,
        flags: 0,
        batch: big_batch.as_ptr(),
        batch_len: big_batch.len() as u64,
    };
    let mut t4 = SENTINEL_U64;
    assert_eq!(
        unsafe { narwhal_attribute_records_open_v1(&req, &mut t4) },
        LIMIT
    );
    assert_eq!(t4, SENTINEL_U64);

    assert_eq!(narwhal_attribute_records_close_v1(t1), OK);
    let t4_ok = open_ok(&big_batch);
    assert_eq!(narwhal_attribute_records_close_v1(t2), OK);
    assert_eq!(narwhal_attribute_records_close_v1(t3), OK);
    assert_eq!(narwhal_attribute_records_close_v1(t4_ok), OK);
}

#[test]
fn empty_batch_and_multi_record_paging_and_concurrent_cursors() {
    let empty_batch = encode_fixture_batch(&[]);
    let empty_tok = open_ok(&empty_batch);
    let eof = next_page_with_query(empty_tok, 10);
    assert_eq!(eof.total_records, 0);
    assert_eq!(eof.has_more, 0);
    assert!(eof.records.is_empty());
    assert_eq!(narwhal_attribute_records_close_v1(empty_tok), OK);

    let mut recs = fixture_ab_records();
    recs.push(FixtureRecord {
        uuid: UUID_C,
        order: 2,
        layer_id: LAYER2_UUID,
        layer_index: 2,
        material_index: 1,
        linetype_index: 2,
        display_order: 3,
        color_rgba: [4, 5, 6, 255],
        plot_color_rgba: [7, 8, 9, 255],
        plot_weight_mm: 0.5,
        color_source: 1,
        material_source: 1,
        linetype_source: 1,
        plot_color_source: 1,
        plot_weight_source: 1,
        mode: 0,
        visible: 1,
        name: b"c",
        groups: &[2],
        archive: b"ARCHIVE_C",
    });
    let batch3 = encode_fixture_batch(&recs);

    let handles: Vec<_> = (0..4)
        .map(|_| {
            let b = batch3.clone();
            std::thread::spawn(move || {
                let tok = open_ok(&b);
                let p0 = next_page_with_query(tok, 2);
                assert_eq!(p0.records.len(), 2);
                assert_eq!(p0.has_more, 1);
                assert_eq!([p0.records[0].uuid, p0.records[1].uuid], [UUID_A, UUID_B]);
                let p1 = next_page_with_query(tok, 2);
                assert_eq!(p1.records.len(), 1);
                assert_eq!(p1.has_more, 0);
                assert_eq!(p1.records[0].uuid, UUID_C);
                assert_eq!(narwhal_attribute_records_close_v1(tok), OK);
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
}
