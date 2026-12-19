// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent literal acceptance and C ABI lifecycle tests for A1 historical
//! tables: native cross-reference and deleted-slot admission (#676).
//!
//! Expected values come from fixture literals and an independent decoder using
//! literal offsets from `include/narwhal_table_reference_admission.h`, never
//! from the producer's own serializer or constants.

use narwhal_document_mirror::table_reference_admission::{
    narwhal_table_reference_admission_abi, narwhal_table_reference_admission_acquire_lease_v1,
    narwhal_table_reference_admission_begin_close_v1, narwhal_table_reference_admission_cancel_v1,
    narwhal_table_reference_admission_drain_v1,
    narwhal_table_reference_admission_read_diagnostics_v1,
    narwhal_table_reference_admission_release_lease_v1,
    narwhal_table_reference_admission_release_v1, narwhal_table_reference_admission_reset_v1,
    narwhal_table_reference_admission_stats_v1, narwhal_table_reference_admission_validate_v1,
    TableReferenceAdmissionRequestV1,
};
use std::ptr::{null, null_mut};
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

const SENTINEL_TOKEN: u64 = 0xfeed_face_cafe_beef;

const UUID_L0: [u8; 16] = [0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00];
const UUID_L1: [u8; 16] = [0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01];
const UUID_L2: [u8; 16] = [0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02];
const UUID_A: [u8; 16] = [0xaa, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01];
const UUID_B: [u8; 16] = [0xbb, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02];
const UUID_H: [u8; 16] = [0xcc, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x03];
const UUID_G0: [u8; 16] = [0x20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00];
const UUID_M0: [u8; 16] = [0x30, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00];
const UUID_LT0: [u8; 16] = [0x40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00];
const UUID_DS0: [u8; 16] = [0x50, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00];
const UUID_SYS_DS: [u8; 16] = [0x55, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01];
const UUID_HP0: [u8; 16] = [0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00];
const UUID_IDEF0: [u8; 16] = [0x70, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00];
const UUID_IMG0: [u8; 16] = [0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00];
const UUID_MAP0: [u8; 16] = [0x90, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00];
const UUID_TXT0: [u8; 16] = [0xa1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00];
const UUID_SEC0: [u8; 16] = [0xa2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00];
const UUID_RCONTENT0: [u8; 16] = [0xa3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00];
const UUID_PLUGIN0: [u8; 16] = [0xa4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00];

struct TableSpec<'a> {
    name: &'a str,
    disposition: u32,
    indexed: bool,
    index_limit: u32,
    active_count: u32,
}

struct SlotSpec<'a> {
    state: u32,
    index: i32,
    id: [u8; 16],
    table: &'a str,
}

struct RefSpec<'a> {
    kind: u32,
    target_index: i32,
    source_id: [u8; 16],
    target_id: [u8; 16],
    source_table: &'a str,
    target_table: &'a str,
    field: &'a str,
    flags: u32,
}

fn encode_stream(
    stream_flags: u32,
    tables: &[TableSpec<'_>],
    slots: &[SlotSpec<'_>],
    refs: &[RefSpec<'_>],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"NWTR01\0\0");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&24u32.to_le_bytes());
    out.extend_from_slice(&(tables.len() as u32).to_le_bytes());
    out.extend_from_slice(&(slots.len() as u32).to_le_bytes());
    out.extend_from_slice(&(refs.len() as u32).to_le_bytes());
    out.extend_from_slice(&stream_flags.to_le_bytes());

    for t in tables {
        let sz = 28 + t.name.len() as u32;
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&sz.to_le_bytes());
        out.extend_from_slice(&t.disposition.to_le_bytes());
        out.extend_from_slice(&u32::from(t.indexed).to_le_bytes());
        out.extend_from_slice(&t.index_limit.to_le_bytes());
        out.extend_from_slice(&t.active_count.to_le_bytes());
        out.extend_from_slice(&(t.name.len() as u32).to_le_bytes());
        out.extend_from_slice(t.name.as_bytes());
    }

    for s in slots {
        let sz = 36 + s.table.len() as u32;
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&sz.to_le_bytes());
        out.extend_from_slice(&s.state.to_le_bytes());
        out.extend_from_slice(&s.index.to_le_bytes());
        out.extend_from_slice(&s.id);
        out.extend_from_slice(&(s.table.len() as u32).to_le_bytes());
        out.extend_from_slice(s.table.as_bytes());
    }

    for r in refs {
        let sz =
            64 + r.source_table.len() as u32 + r.target_table.len() as u32 + r.field.len() as u32;
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&sz.to_le_bytes());
        out.extend_from_slice(&r.kind.to_le_bytes());
        out.extend_from_slice(&r.target_index.to_le_bytes());
        out.extend_from_slice(&r.source_id);
        out.extend_from_slice(&r.target_id);
        out.extend_from_slice(&(r.source_table.len() as u32).to_le_bytes());
        out.extend_from_slice(&(r.target_table.len() as u32).to_le_bytes());
        out.extend_from_slice(&(r.field.len() as u32).to_le_bytes());
        out.extend_from_slice(&r.flags.to_le_bytes());
        out.extend_from_slice(r.source_table.as_bytes());
        out.extend_from_slice(r.target_table.as_bytes());
        out.extend_from_slice(r.field.as_bytes());
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedDiag {
    reason_code: u32,
    target_index: i32,
    object_id: [u8; 16],
    target_id: [u8; 16],
    table: String,
    source_table: String,
    field: String,
    message: String,
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedSummary {
    disposition: u32,
    indexed: u32,
    index_limit: u32,
    live_count: u32,
    deleted_count: u32,
    table: String,
}

#[derive(Debug)]
struct DecodedOutput {
    token: u64,
    admitted: u32,
    sdk_derived_tables: u32,
    nonwritten_tables: u32,
    deleted_slot_count: u32,
    diagnostics: Vec<DecodedDiag>,
    summaries: Vec<DecodedSummary>,
}

/// Independent decoder using literal byte offsets from `narwhal_table_reference_admission.h`.
fn decode_diagnostics(bytes: &[u8]) -> DecodedOutput {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let i32_at = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());

    assert!(bytes.len() >= 48);
    assert_eq!(u32_at(0), 1, "header abi_version");
    assert_eq!(u32_at(4), 48, "header record_size");
    let token = u64_at(8);
    let admitted = u32_at(16);
    let diag_count = u32_at(20) as usize;
    let summary_count = u32_at(24) as usize;
    let sdk_derived_tables = u32_at(28);
    let nonwritten_tables = u32_at(32);
    let deleted_slot_count = u32_at(36);
    assert_eq!(u64_at(40), 0, "header reserved");

    let mut at = 48usize;
    let mut diagnostics = Vec::with_capacity(diag_count);
    for _ in 0..diag_count {
        assert_eq!(u32_at(at), 1, "diag abi_version");
        let rec_sz = u32_at(at + 4) as usize;
        let reason_code = u32_at(at + 8);
        let target_index = i32_at(at + 12);
        let object_id: [u8; 16] = bytes[at + 16..at + 32].try_into().unwrap();
        let target_id: [u8; 16] = bytes[at + 32..at + 48].try_into().unwrap();
        let tlen = u32_at(at + 48) as usize;
        let slen = u32_at(at + 52) as usize;
        let flen = u32_at(at + 56) as usize;
        let mlen = u32_at(at + 60) as usize;
        assert_eq!(u32_at(at + 64), 0);
        assert_eq!(rec_sz, 68 + tlen + slen + flen + mlen);
        let mut p = at + 68;
        let take_str = |p: &mut usize, n: usize| {
            let s = std::str::from_utf8(&bytes[*p..*p + n]).unwrap().to_owned();
            *p += n;
            s
        };
        let table = take_str(&mut p, tlen);
        let source_table = take_str(&mut p, slen);
        let field = take_str(&mut p, flen);
        let message = take_str(&mut p, mlen);
        assert_eq!(p, at + rec_sz);
        diagnostics.push(DecodedDiag {
            reason_code,
            target_index,
            object_id,
            target_id,
            table,
            source_table,
            field,
            message,
        });
        at += rec_sz;
    }

    let mut summaries = Vec::with_capacity(summary_count);
    for _ in 0..summary_count {
        assert_eq!(u32_at(at), 1, "summary abi_version");
        let rec_sz = u32_at(at + 4) as usize;
        let disposition = u32_at(at + 8);
        let indexed = u32_at(at + 12);
        let index_limit = u32_at(at + 16);
        let live_count = u32_at(at + 20);
        let deleted_count = u32_at(at + 24);
        let tlen = u32_at(at + 28) as usize;
        assert_eq!(rec_sz, 32 + tlen);
        let table = std::str::from_utf8(&bytes[at + 32..at + 32 + tlen])
            .unwrap()
            .to_owned();
        summaries.push(DecodedSummary {
            disposition,
            indexed,
            index_limit,
            live_count,
            deleted_count,
            table,
        });
        at += rec_sz;
    }

    assert_eq!(at, bytes.len(), "records must consume entire buffer");
    DecodedOutput {
        token,
        admitted,
        sdk_derived_tables,
        nonwritten_tables,
        deleted_slot_count,
        diagnostics,
        summaries,
    }
}

fn validate_call(records: &[u8], archive: Option<&[u8]>, flags: u32) -> (i32, u64) {
    let req = TableReferenceAdmissionRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<TableReferenceAdmissionRequestV1>() as u32,
        flags,
        reserved: 0,
        records: records.as_ptr(),
        records_len: records.len() as u64,
        archive_bytes: archive.map_or(null(), |a| a.as_ptr()),
        archive_len: archive.map_or(0, |a| a.len() as u64),
        expected_epoch: 0,
    };
    let mut token = SENTINEL_TOKEN;
    // SAFETY: request, records, archive, and token are live non-overlapping locals.
    let status = unsafe { narwhal_table_reference_admission_validate_v1(&req, &mut token) };
    (status, token)
}

fn read_all_diagnostics(token: u64) -> DecodedOutput {
    // SAFETY: null/0 is the documented length query.
    let req =
        unsafe { narwhal_table_reference_admission_read_diagnostics_v1(token, null_mut(), 0) };
    assert!(req >= 48, "expected valid byte length, got {req}");
    let mut buf = vec![0u8; req as usize];
    // SAFETY: buf addresses `req` writable bytes.
    let got = unsafe {
        narwhal_table_reference_admission_read_diagnostics_v1(token, buf.as_mut_ptr(), buf.len())
    };
    assert_eq!(got, req);
    decode_diagnostics(&buf)
}

fn format_uuid_hex(id: &[u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        id[0],
        id[1],
        id[2],
        id[3],
        id[4],
        id[5],
        id[6],
        id[7],
        id[8],
        id[9],
        id[10],
        id[11],
        id[12],
        id[13],
        id[14],
        id[15]
    )
}

fn make_nwmrc01_record(out: &mut Vec<u8>, kind: u8, fields: &[(u8, &[u8])]) {
    out.push(kind);
    out.push(fields.len() as u8);
    for (tag, bytes) in fields {
        out.push(*tag);
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytes);
    }
}

fn make_nwmrc01_stream(layers: &[&str], objects: &[&str]) -> Vec<u8> {
    let mut out = b"NWMRC01\0".to_vec();
    let total = 1 + layers.len() + objects.len();
    out.extend_from_slice(&(total as u32).to_le_bytes());
    make_nwmrc01_record(
        &mut out,
        3,
        &[
            (11, b"settings"),
            (12, b"properties"),
            (5, b""),
            (15, b"<rdk/>"),
        ],
    );
    for (idx, id) in layers.iter().enumerate() {
        make_nwmrc01_record(
            &mut out,
            1,
            &[
                (1, id.as_bytes()),
                (2, b"L"),
                (3, &(idx as i32).to_le_bytes()),
                (9, b""),
                (5, b""),
                (10, b"layer-archive"),
            ],
        );
    }
    for id in objects {
        make_nwmrc01_record(
            &mut out,
            2,
            &[
                (1, id.as_bytes()),
                (2, b"Obj"),
                (3, &0i32.to_le_bytes()),
                (4, layers.first().copied().unwrap_or("").as_bytes()),
                (5, b""),
                (6, b"ON_Point"),
                (7, b"geom"),
                (8, b"attrs"),
            ],
        );
    }
    out
}

#[test]
fn layer_deleted_slot_witness_admits_live_2_and_refuses_deleted_1() {
    let _g = serial();
    assert_eq!(narwhal_table_reference_admission_abi(), 1);

    let tables = [
        TableSpec {
            name: "Layer",
            disposition: 1,
            indexed: true,
            index_limit: 3,
            active_count: 2,
        },
        TableSpec {
            name: "ModelGeometry",
            disposition: 1,
            indexed: false,
            index_limit: 0,
            active_count: 1,
        },
    ];
    let slots = [
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_L0,
            table: "Layer",
        },
        SlotSpec {
            state: 2, // deleted1 tombstone
            index: 1,
            id: UUID_L1,
            table: "Layer",
        },
        SlotSpec {
            state: 1,
            index: 2,
            id: UUID_L2,
            table: "Layer",
        },
        SlotSpec {
            state: 1,
            index: -1,
            id: UUID_A,
            table: "ModelGeometry",
        },
    ];

    // Valid: A -> 2
    let valid_stream = encode_stream(
        0,
        &tables,
        &slots,
        &[RefSpec {
            kind: 1,
            target_index: 2,
            source_id: UUID_A,
            target_id: [0u8; 16],
            source_table: "ModelGeometry",
            target_table: "Layer",
            field: "layer_index",
            flags: 0,
        }],
    );
    let (status, tok_ok) = validate_call(&valid_stream, None, 0);
    assert_eq!(status, 0);
    assert_ne!(tok_ok, 0);
    assert_ne!(tok_ok, SENTINEL_TOKEN);
    let decoded = read_all_diagnostics(tok_ok);
    assert_eq!(decoded.token, tok_ok);
    assert_eq!(decoded.admitted, 1);
    assert_eq!(decoded.deleted_slot_count, 1);
    assert!(decoded.diagnostics.is_empty());
    assert_eq!(narwhal_table_reference_admission_release_v1(tok_ok), 0);

    // Invalid: A -> deleted slot 1
    let bad_stream = encode_stream(
        0,
        &tables,
        &slots,
        &[RefSpec {
            kind: 1,
            target_index: 1,
            source_id: UUID_A,
            target_id: [0u8; 16],
            source_table: "ModelGeometry",
            target_table: "Layer",
            field: "layer_index",
            flags: 0,
        }],
    );
    let (status, tok_bad) = validate_call(&bad_stream, None, 0);
    assert_eq!(status, 1, "A->deleted1 must refuse with STATUS_REFUSED");
    let decoded_bad = read_all_diagnostics(tok_bad);
    assert_eq!(decoded_bad.admitted, 0);
    assert_eq!(decoded_bad.diagnostics.len(), 1);
    let d = &decoded_bad.diagnostics[0];
    assert_eq!(d.reason_code, 1, "REASON_DELETED_SLOT");
    assert_eq!(d.target_index, 1);
    assert_eq!(d.object_id, UUID_A);
    assert_eq!(d.table, "Layer");
    assert_eq!(d.source_table, "ModelGeometry");
    assert_eq!(d.field, "layer_index");
    assert_eq!(narwhal_table_reference_admission_release_v1(tok_bad), 0);
}

#[test]
fn history_antecedent_descendant_preserves_ids_and_names_missing_b() {
    let _g = serial();
    let tables = [
        TableSpec {
            name: "ModelGeometry",
            disposition: 1,
            indexed: false,
            index_limit: 0,
            active_count: 2,
        },
        TableSpec {
            name: "HistoryRecord",
            disposition: 1,
            indexed: false,
            index_limit: 0,
            active_count: 1,
        },
    ];
    let slots = [
        SlotSpec {
            state: 1,
            index: -1,
            id: UUID_A,
            table: "ModelGeometry",
        },
        SlotSpec {
            state: 1,
            index: -1,
            id: UUID_B,
            table: "ModelGeometry",
        },
        SlotSpec {
            state: 1,
            index: -1,
            id: UUID_H,
            table: "HistoryRecord",
        },
    ];
    let refs = [
        RefSpec {
            kind: 2,
            target_index: -1,
            source_id: UUID_H,
            target_id: UUID_A,
            source_table: "HistoryRecord",
            target_table: "ModelGeometry",
            field: "antecedents",
            flags: 0,
        },
        RefSpec {
            kind: 2,
            target_index: -1,
            source_id: UUID_H,
            target_id: UUID_B,
            source_table: "HistoryRecord",
            target_table: "ModelGeometry",
            field: "descendants",
            flags: 0,
        },
    ];

    let ok_stream = encode_stream(0, &tables, &slots, &refs);
    let (status, tok_ok) = validate_call(&ok_stream, None, 0);
    assert_eq!(status, 0);
    let dec = read_all_diagnostics(tok_ok);
    assert_eq!(dec.admitted, 1);
    assert!(dec.diagnostics.is_empty());
    assert_eq!(narwhal_table_reference_admission_release_v1(tok_ok), 0);

    // Missing B: only A and H are live.
    let missing_b_tables = [
        TableSpec {
            name: "ModelGeometry",
            disposition: 1,
            indexed: false,
            index_limit: 0,
            active_count: 1,
        },
        TableSpec {
            name: "HistoryRecord",
            disposition: 1,
            indexed: false,
            index_limit: 0,
            active_count: 1,
        },
    ];
    let missing_b_slots = [slots[0].id, slots[2].id];
    let missing_b_slot_specs = [
        SlotSpec {
            state: 1,
            index: -1,
            id: missing_b_slots[0],
            table: "ModelGeometry",
        },
        SlotSpec {
            state: 1,
            index: -1,
            id: missing_b_slots[1],
            table: "HistoryRecord",
        },
    ];
    let bad_stream = encode_stream(0, &missing_b_tables, &missing_b_slot_specs, &refs);
    let (status, tok_bad) = validate_call(&bad_stream, None, 0);
    assert_eq!(status, 1);
    let dec_bad = read_all_diagnostics(tok_bad);
    assert_eq!(dec_bad.admitted, 0);
    assert_eq!(dec_bad.diagnostics.len(), 1);
    let d = &dec_bad.diagnostics[0];
    assert_eq!(d.reason_code, 4, "REASON_MISSING_UUID");
    assert_eq!(d.object_id, UUID_H);
    assert_eq!(d.target_id, UUID_B);
    assert_eq!(d.table, "ModelGeometry");
    assert_eq!(d.source_table, "HistoryRecord");
    assert_eq!(d.field, "descendants");
    assert!(
        d.message.contains(&format_uuid_hex(&UUID_B)),
        "diagnostic message must name missing descendant B: {}",
        d.message
    );
    assert_eq!(narwhal_table_reference_admission_release_v1(tok_bad), 0);
}

#[test]
fn all_ten_reference_categories_and_deleted_slots_validated() {
    let _g = serial();
    let tables = [
        TableSpec {
            name: "Layer",
            disposition: 1,
            indexed: true,
            index_limit: 2,
            active_count: 1,
        },
        TableSpec {
            name: "Group",
            disposition: 1,
            indexed: true,
            index_limit: 2,
            active_count: 1,
        },
        TableSpec {
            name: "RenderMaterial",
            disposition: 1,
            indexed: true,
            index_limit: 2,
            active_count: 1,
        },
        TableSpec {
            name: "LinePattern",
            disposition: 1,
            indexed: true,
            index_limit: 2,
            active_count: 1,
        },
        TableSpec {
            name: "DimStyle",
            disposition: 1,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        },
        TableSpec {
            name: "TextStyle",
            disposition: 3,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        },
        TableSpec {
            name: "HatchPattern",
            disposition: 1,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        },
        TableSpec {
            name: "InstanceDefinition",
            disposition: 1,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        },
        TableSpec {
            name: "Image",
            disposition: 1,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        },
        TableSpec {
            name: "TextureMapping",
            disposition: 1,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        },
        TableSpec {
            name: "SectionStyle",
            disposition: 3,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        },
        TableSpec {
            name: "EmbeddedFile",
            disposition: 2,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        },
        TableSpec {
            name: "RenderContent",
            disposition: 2,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        },
        TableSpec {
            name: "PluginUserData",
            disposition: 1,
            indexed: false,
            index_limit: 0,
            active_count: 1,
        },
        TableSpec {
            name: "HistoryRecord",
            disposition: 1,
            indexed: false,
            index_limit: 0,
            active_count: 1,
        },
        TableSpec {
            name: "ModelGeometry",
            disposition: 1,
            indexed: false,
            index_limit: 0,
            active_count: 2,
        },
    ];
    let slots = [
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_L0,
            table: "Layer",
        },
        SlotSpec {
            state: 2,
            index: 1,
            id: [0; 16],
            table: "Layer",
        },
        SlotSpec {
            state: 2,
            index: 0,
            id: [0; 16],
            table: "Group",
        },
        SlotSpec {
            state: 1,
            index: 1,
            id: UUID_G0,
            table: "Group",
        },
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_M0,
            table: "RenderMaterial",
        },
        SlotSpec {
            state: 2,
            index: 1,
            id: [0; 16],
            table: "RenderMaterial",
        },
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_LT0,
            table: "LinePattern",
        },
        SlotSpec {
            state: 2,
            index: 1,
            id: [0; 16],
            table: "LinePattern",
        },
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_DS0,
            table: "DimStyle",
        },
        SlotSpec {
            state: 3,
            index: -1,
            id: UUID_SYS_DS,
            table: "DimStyle",
        },
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_TXT0,
            table: "TextStyle",
        },
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_HP0,
            table: "HatchPattern",
        },
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_IDEF0,
            table: "InstanceDefinition",
        },
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_IMG0,
            table: "Image",
        },
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_MAP0,
            table: "TextureMapping",
        },
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_SEC0,
            table: "SectionStyle",
        },
        SlotSpec {
            state: 1,
            index: 0,
            id: [0; 16],
            table: "EmbeddedFile",
        },
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_RCONTENT0,
            table: "RenderContent",
        },
        SlotSpec {
            state: 1,
            index: -1,
            id: UUID_PLUGIN0,
            table: "PluginUserData",
        },
        SlotSpec {
            state: 1,
            index: -1,
            id: UUID_H,
            table: "HistoryRecord",
        },
        SlotSpec {
            state: 1,
            index: -1,
            id: UUID_A,
            table: "ModelGeometry",
        },
        SlotSpec {
            state: 1,
            index: -1,
            id: UUID_B,
            table: "ModelGeometry",
        },
    ];
    let refs = [
        // Object -> Layer(0), Group(1), RenderMaterial(0), RenderMaterial UUID, LinePattern(0),
        // DimStyle(system constant), HatchPattern(0), InstanceDefinition UUID, TextureMapping UUID
        RefSpec {
            kind: 1,
            target_index: 0,
            source_id: UUID_A,
            target_id: [0; 16],
            source_table: "ModelGeometry",
            target_table: "Layer",
            field: "layer_index",
            flags: 0,
        },
        RefSpec {
            kind: 1,
            target_index: 1,
            source_id: UUID_A,
            target_id: [0; 16],
            source_table: "ModelGeometry",
            target_table: "Group",
            field: "group_list",
            flags: 0,
        },
        RefSpec {
            kind: 1,
            target_index: 0,
            source_id: UUID_A,
            target_id: [0; 16],
            source_table: "ModelGeometry",
            target_table: "RenderMaterial",
            field: "material_index",
            flags: 1,
        },
        RefSpec {
            kind: 2,
            target_index: -1,
            source_id: UUID_A,
            target_id: UUID_M0,
            source_table: "ModelGeometry",
            target_table: "RenderMaterial",
            field: "material_ref_id",
            flags: 0,
        },
        RefSpec {
            kind: 1,
            target_index: 0,
            source_id: UUID_A,
            target_id: [0; 16],
            source_table: "ModelGeometry",
            target_table: "LinePattern",
            field: "linetype_index",
            flags: 1,
        },
        RefSpec {
            kind: 3,
            target_index: -1,
            source_id: UUID_A,
            target_id: UUID_SYS_DS,
            source_table: "ModelGeometry",
            target_table: "DimStyle",
            field: "dimension_style_id",
            flags: 0,
        },
        RefSpec {
            kind: 1,
            target_index: 0,
            source_id: UUID_A,
            target_id: [0; 16],
            source_table: "ModelGeometry",
            target_table: "HatchPattern",
            field: "pattern_index",
            flags: 1,
        },
        RefSpec {
            kind: 2,
            target_index: -1,
            source_id: UUID_A,
            target_id: UUID_IDEF0,
            source_table: "ModelGeometry",
            target_table: "InstanceDefinition",
            field: "instance_definition_uuid",
            flags: 0,
        },
        RefSpec {
            kind: 2,
            target_index: -1,
            source_id: UUID_A,
            target_id: UUID_MAP0,
            source_table: "ModelGeometry",
            target_table: "TextureMapping",
            field: "mapping_id",
            flags: 0,
        },
        // Object B uses -1 default sentinel for material/linetype
        RefSpec {
            kind: 1,
            target_index: -1,
            source_id: UUID_B,
            target_id: [0; 16],
            source_table: "ModelGeometry",
            target_table: "RenderMaterial",
            field: "material_index",
            flags: 1,
        },
        // Layer -> RenderMaterial(-1), LinePattern(0)
        RefSpec {
            kind: 1,
            target_index: -1,
            source_id: UUID_L0,
            target_id: [0; 16],
            source_table: "Layer",
            target_table: "RenderMaterial",
            field: "render_material_index",
            flags: 1,
        },
        RefSpec {
            kind: 1,
            target_index: 0,
            source_id: UUID_L0,
            target_id: [0; 16],
            source_table: "Layer",
            target_table: "LinePattern",
            field: "linetype_index",
            flags: 1,
        },
        // Material -> RenderContent
        RefSpec {
            kind: 2,
            target_index: -1,
            source_id: UUID_M0,
            target_id: UUID_RCONTENT0,
            source_table: "RenderMaterial",
            target_table: "RenderContent",
            field: "rdk_material_instance_id",
            flags: 0,
        },
        // InstanceDefinition -> ModelGeometry(B)
        RefSpec {
            kind: 2,
            target_index: -1,
            source_id: UUID_IDEF0,
            target_id: UUID_B,
            source_table: "InstanceDefinition",
            target_table: "ModelGeometry",
            field: "geometry_id_list",
            flags: 0,
        },
        // SectionStyle -> HatchPattern(0)
        RefSpec {
            kind: 1,
            target_index: 0,
            source_id: UUID_SEC0,
            target_id: [0; 16],
            source_table: "SectionStyle",
            target_table: "HatchPattern",
            field: "hatch_index",
            flags: 1,
        },
        // History -> antecedents(A), descendants(B)
        RefSpec {
            kind: 2,
            target_index: -1,
            source_id: UUID_H,
            target_id: UUID_A,
            source_table: "HistoryRecord",
            target_table: "ModelGeometry",
            field: "antecedents",
            flags: 0,
        },
        RefSpec {
            kind: 2,
            target_index: -1,
            source_id: UUID_H,
            target_id: UUID_B,
            source_table: "HistoryRecord",
            target_table: "ModelGeometry",
            field: "descendants",
            flags: 0,
        },
    ];

    let stream = encode_stream(0, &tables, &slots, &refs);
    let (status, tok) = validate_call(&stream, None, 0);
    assert_eq!(status, 0);
    let out = read_all_diagnostics(tok);
    assert_eq!(out.admitted, 1);
    assert_eq!(out.sdk_derived_tables, 2, "EmbeddedFile + RenderContent");
    assert_eq!(out.nonwritten_tables, 2, "TextStyle + SectionStyle");
    assert_eq!(out.deleted_slot_count, 4, "Layer1, Group0, Mat1, Line1");
    let find_summary = |name: &str| {
        out.summaries
            .iter()
            .find(|s| s.table == name)
            .expect("table summary present")
    };
    assert_eq!(find_summary("Layer").disposition, 1);
    assert_eq!(find_summary("Layer").deleted_count, 1);
    assert_eq!(find_summary("EmbeddedFile").disposition, 2);
    assert_eq!(find_summary("RenderContent").disposition, 2);
    assert_eq!(find_summary("TextStyle").disposition, 3);
    assert_eq!(find_summary("SectionStyle").disposition, 3);
    assert_eq!(find_summary("HistoryRecord").indexed, 0);
    assert_eq!(narwhal_table_reference_admission_release_v1(tok), 0);

    // Strict nonwritten flag refuses TextStyle and SectionStyle.
    let (strict_status, tok_strict) = validate_call(&stream, None, 1);
    assert_eq!(strict_status, 1);
    let out_strict = read_all_diagnostics(tok_strict);
    assert_eq!(out_strict.admitted, 0);
    assert_eq!(out_strict.diagnostics.len(), 2);
    assert!(out_strict.diagnostics.iter().all(|d| d.reason_code == 8));
    assert_eq!(narwhal_table_reference_admission_release_v1(tok_strict), 0);
}

#[test]
fn unknown_table_and_disposition_mismatch_and_self_ref_are_refused() {
    let _g = serial();

    // Unknown table even with active_count == 0 must NOT be silently accepted.
    let unknown_tables = [TableSpec {
        name: "FutureTable",
        disposition: 1,
        indexed: true,
        index_limit: 0,
        active_count: 0,
    }];
    let unknown_stream = encode_stream(0, &unknown_tables, &[], &[]);
    let (status, tok) = validate_call(&unknown_stream, None, 0);
    assert_eq!(status, 1);
    let dec = read_all_diagnostics(tok);
    assert_eq!(dec.admitted, 0);
    assert_eq!(dec.diagnostics[0].reason_code, 7, "REASON_UNKNOWN_TABLE");
    assert_eq!(dec.diagnostics[0].table, "FutureTable");
    assert_eq!(narwhal_table_reference_admission_release_v1(tok), 0);

    // Misclassified disposition + self-referencing Layer parent_layer_id + negative -2 index.
    let bad_tables = [
        TableSpec {
            name: "EmbeddedFile",
            disposition: 1,
            indexed: true,
            index_limit: 0,
            active_count: 0,
        },
        TableSpec {
            name: "Layer",
            disposition: 1,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        },
        TableSpec {
            name: "ModelGeometry",
            disposition: 1,
            indexed: false,
            index_limit: 0,
            active_count: 1,
        },
    ];
    let bad_slots = [
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_L0,
            table: "Layer",
        },
        SlotSpec {
            state: 1,
            index: -1,
            id: UUID_A,
            table: "ModelGeometry",
        },
    ];
    let bad_refs = [
        RefSpec {
            kind: 2,
            target_index: -1,
            source_id: UUID_L0,
            target_id: UUID_L0,
            source_table: "Layer",
            target_table: "Layer",
            field: "parent_layer_id",
            flags: 0,
        },
        RefSpec {
            kind: 1,
            target_index: -2,
            source_id: UUID_A,
            target_id: [0; 16],
            source_table: "ModelGeometry",
            target_table: "Layer",
            field: "layer_index",
            flags: 1,
        },
    ];
    let bad_stream = encode_stream(0, &bad_tables, &bad_slots, &bad_refs);
    let (status, tok_bad) = validate_call(&bad_stream, None, 0);
    assert_eq!(status, 1);
    let dec_bad = read_all_diagnostics(tok_bad);
    assert_eq!(dec_bad.diagnostics.len(), 3);
    assert_eq!(
        dec_bad.diagnostics[0].reason_code, 9,
        "REASON_DISPOSITION_MISMATCH"
    );
    assert_eq!(
        dec_bad.diagnostics[1].reason_code, 6,
        "REASON_SELF_REFERENCE"
    );
    assert_eq!(
        dec_bad.diagnostics[2].reason_code, 3,
        "REASON_NEGATIVE_INDEX"
    );
    assert_eq!(narwhal_table_reference_admission_release_v1(tok_bad), 0);
}

#[test]
fn archive_nwmrc01_crosscheck_reuses_mirror_parser() {
    let _g = serial();
    let l0_str = format_uuid_hex(&UUID_L0);
    let a_str = format_uuid_hex(&UUID_A);
    let b_str = format_uuid_hex(&UUID_B);

    let tables = [
        TableSpec {
            name: "Layer",
            disposition: 1,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        },
        TableSpec {
            name: "ModelGeometry",
            disposition: 1,
            indexed: false,
            index_limit: 0,
            active_count: 1,
        },
    ];
    let slots = [
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_L0,
            table: "Layer",
        },
        SlotSpec {
            state: 1,
            index: -1,
            id: UUID_A,
            table: "ModelGeometry",
        },
    ];
    let stream = encode_stream(0, &tables, &slots, &[]);

    let matching_archive = make_nwmrc01_stream(&[&l0_str], &[&a_str]);
    let (status, tok) = validate_call(&stream, Some(&matching_archive), 0);
    assert_eq!(status, 0);
    assert_eq!(narwhal_table_reference_admission_release_v1(tok), 0);

    let divergent_archive = make_nwmrc01_stream(&[&l0_str], &[&a_str, &b_str]);
    let (status_div, tok_div) = validate_call(&stream, Some(&divergent_archive), 0);
    assert_eq!(status_div, 1);
    let dec = read_all_diagnostics(tok_div);
    assert_eq!(
        dec.diagnostics[0].reason_code, 10,
        "REASON_MANIFEST_MISMATCH"
    );
    assert_eq!(narwhal_table_reference_admission_release_v1(tok_div), 0);

    // Malformed NWMRC01 fails with CORRUPT (6) and leaves *token untouched.
    let (status_corrupt, tok_corrupt) = validate_call(&stream, Some(b"NOT_NWMRC01"), 0);
    assert_eq!(status_corrupt, 6);
    assert_eq!(tok_corrupt, SENTINEL_TOKEN);
}

#[test]
fn abi_preflight_capacity_no_write_and_aliasing_guards() {
    let _g = serial();
    let mut tok = SENTINEL_TOKEN;

    // Null pointers.
    // SAFETY: testing explicit null rejection.
    assert_eq!(
        unsafe { narwhal_table_reference_admission_validate_v1(null(), &mut tok) },
        3
    );
    assert_eq!(tok, SENTINEL_TOKEN);

    let valid_stream = encode_stream(
        0,
        &[TableSpec {
            name: "Layer",
            disposition: 1,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        }],
        &[SlotSpec {
            state: 1,
            index: 0,
            id: UUID_L0,
            table: "Layer",
        }],
        &[],
    );

    // Wrong abi_version and wrong record_size.
    for (abi, sz) in [(0u32, 56u32), (2, 56), (1, 52), (1, 60)] {
        let bad_req = TableReferenceAdmissionRequestV1 {
            abi_version: abi,
            record_size: sz,
            flags: 0,
            reserved: 0,
            records: valid_stream.as_ptr(),
            records_len: valid_stream.len() as u64,
            archive_bytes: null(),
            archive_len: 0,
            expected_epoch: 0,
        };
        // SAFETY: valid local pointers.
        assert_eq!(
            unsafe { narwhal_table_reference_admission_validate_v1(&bad_req, &mut tok) },
            3
        );
        assert_eq!(tok, SENTINEL_TOKEN);
    }

    // Unknown flags / nonzero reserved / empty records / oversized span.
    let bad_flags = TableReferenceAdmissionRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<TableReferenceAdmissionRequestV1>() as u32,
        flags: 0x80,
        reserved: 0,
        records: valid_stream.as_ptr(),
        records_len: valid_stream.len() as u64,
        archive_bytes: null(),
        archive_len: 0,
        expected_epoch: 0,
    };
    assert_eq!(
        unsafe { narwhal_table_reference_admission_validate_v1(&bad_flags, &mut tok) },
        3
    );
    assert_eq!(tok, SENTINEL_TOKEN);

    let bad_limit = TableReferenceAdmissionRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<TableReferenceAdmissionRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        records: valid_stream.as_ptr(),
        records_len: u64::MAX,
        archive_bytes: null(),
        archive_len: 0,
        expected_epoch: 0,
    };
    assert_eq!(
        unsafe { narwhal_table_reference_admission_validate_v1(&bad_limit, &mut tok) },
        5
    );
    assert_eq!(tok, SENTINEL_TOKEN);

    // Aliasing: token overlaps records buffer.
    let mut aliased = valid_stream.clone();
    aliased.resize(aliased.len() + 16, 0);
    let alias_ptr = aliased.as_mut_ptr() as *mut u64;
    let alias_req = TableReferenceAdmissionRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<TableReferenceAdmissionRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        records: aliased.as_ptr(),
        records_len: valid_stream.len() as u64,
        archive_bytes: null(),
        archive_len: 0,
        expected_epoch: 0,
    };
    // SAFETY: deliberately testing overlap rejection before any write.
    assert_eq!(
        unsafe { narwhal_table_reference_admission_validate_v1(&alias_req, alias_ptr) },
        3
    );
    assert_eq!(&aliased[..valid_stream.len()], valid_stream.as_slice());

    // Capacity / no-write check on read_diagnostics_v1.
    let (status, live_tok) = validate_call(&valid_stream, None, 0);
    assert_eq!(status, 0);
    let required =
        unsafe { narwhal_table_reference_admission_read_diagnostics_v1(live_tok, null_mut(), 0) };
    assert!(required > 48);
    let short_cap = (required as usize) - 1;
    let mut short_buf = vec![0xA5u8; short_cap + 8];
    let got = unsafe {
        narwhal_table_reference_admission_read_diagnostics_v1(
            live_tok,
            short_buf.as_mut_ptr(),
            short_cap,
        )
    };
    assert_eq!(got, required);
    assert!(
        short_buf.iter().all(|&b| b == 0xA5),
        "insufficient capacity must leave output buffer byte-for-byte untouched"
    );
    assert_eq!(
        unsafe { narwhal_table_reference_admission_read_diagnostics_v1(live_tok, null_mut(), 16) },
        -3
    );
    assert_eq!(narwhal_table_reference_admission_release_v1(live_tok), 0);
    assert_eq!(narwhal_table_reference_admission_release_v1(live_tok), 2);
    assert_eq!(
        unsafe { narwhal_table_reference_admission_read_diagnostics_v1(live_tok, null_mut(), 0) },
        -2
    );
}

#[test]
fn close_and_drain_busy_cancel_and_stale_epoch_lifecycle() {
    let _g = serial();
    assert_eq!(narwhal_table_reference_admission_reset_v1(), 0);

    let mut epoch = 0u64;
    let mut tokens = 0u64;
    let mut leases = 0u64;
    let mut state = 99u32;
    assert_eq!(
        unsafe {
            narwhal_table_reference_admission_stats_v1(
                &mut epoch,
                &mut tokens,
                &mut leases,
                &mut state,
            )
        },
        0
    );
    assert_eq!(state, 0, "STATE_OPEN");

    let stream = encode_stream(
        0,
        &[TableSpec {
            name: "Layer",
            disposition: 1,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        }],
        &[SlotSpec {
            state: 1,
            index: 0,
            id: UUID_L0,
            table: "Layer",
        }],
        &[],
    );

    let (status, tok) = validate_call(&stream, None, 0);
    assert_eq!(status, 0);
    assert_eq!(narwhal_table_reference_admission_acquire_lease_v1(tok), 0);

    // Release while leased -> BUSY (9), token stays readable.
    assert_eq!(narwhal_table_reference_admission_release_v1(tok), 9);
    assert_eq!(read_all_diagnostics(tok).admitted, 1);

    // begin_close while leased -> BUSY (9), rejects new validate_v1 with CLOSED (10).
    assert_eq!(narwhal_table_reference_admission_begin_close_v1(), 9);
    let (closed_status, closed_tok) = validate_call(&stream, None, 0);
    assert_eq!(closed_status, 10, "CLOSED");
    assert_eq!(closed_tok, SENTINEL_TOKEN);

    // reset while leased -> BUSY (9).
    assert_eq!(narwhal_table_reference_admission_reset_v1(), 9);

    // Release lease, then drain completes with OK (0) and frees token.
    assert_eq!(narwhal_table_reference_admission_release_lease_v1(tok), 0);
    assert_eq!(narwhal_table_reference_admission_drain_v1(), 0);
    assert_eq!(
        unsafe {
            narwhal_table_reference_admission_stats_v1(
                &mut epoch,
                &mut tokens,
                &mut leases,
                &mut state,
            )
        },
        0
    );
    assert_eq!(state, 2, "STATE_CLOSED");
    assert_eq!(tokens, 0);
    assert_eq!(leases, 0);

    // Reopen into a new epoch; old token must report STALE (14).
    assert_eq!(narwhal_table_reference_admission_reset_v1(), 0);
    assert_eq!(
        narwhal_table_reference_admission_release_v1(tok),
        14,
        "STALE"
    );
    assert_eq!(
        unsafe { narwhal_table_reference_admission_read_diagnostics_v1(tok, null_mut(), 0) },
        -14
    );

    // Cancel current epoch refuses new validate_v1 with CANCELLED (11); wrong epoch -> STALE (14).
    assert_eq!(narwhal_table_reference_admission_cancel_v1(epoch), 14);
    assert_eq!(narwhal_table_reference_admission_cancel_v1(0), 0);
    let (cancel_status, cancel_tok) = validate_call(&stream, None, 0);
    assert_eq!(cancel_status, 11, "CANCELLED");
    assert_eq!(cancel_tok, SENTINEL_TOKEN);

    // Cleanly reopen for subsequent tests.
    assert_eq!(narwhal_table_reference_admission_reset_v1(), 0);
}

#[test]
fn system_constants_isolated_from_live_slots_and_validated() {
    let _g = serial();
    let fabricated_sys = [0x99u8; 16];

    // 1. Fabricated DimStyle system constant without SLOT_SDK_SYSTEM_CONSTANT refuses.
    let tables = [
        TableSpec {
            name: "DimStyle",
            disposition: 1,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        },
        TableSpec {
            name: "ModelGeometry",
            disposition: 1,
            indexed: false,
            index_limit: 0,
            active_count: 1,
        },
        TableSpec {
            name: "LinePattern",
            disposition: 1,
            indexed: true,
            index_limit: 0,
            active_count: 0,
        },
        TableSpec {
            name: "HatchPattern",
            disposition: 1,
            indexed: true,
            index_limit: 0,
            active_count: 0,
        },
    ];
    let slots = [
        SlotSpec {
            state: 1,
            index: 0,
            id: UUID_DS0,
            table: "DimStyle",
        },
        SlotSpec {
            state: 3,
            index: -1,
            id: UUID_SYS_DS,
            table: "DimStyle",
        },
        SlotSpec {
            state: 3,
            index: -5,
            id: [0; 16],
            table: "LinePattern",
        },
        SlotSpec {
            state: 3,
            index: -2,
            id: [0; 16],
            table: "HatchPattern",
        },
        SlotSpec {
            state: 1,
            index: -1,
            id: UUID_A,
            table: "ModelGeometry",
        },
    ];
    let ok_refs = [
        RefSpec {
            kind: 3,
            target_index: -1,
            source_id: UUID_A,
            target_id: UUID_SYS_DS,
            source_table: "ModelGeometry",
            target_table: "DimStyle",
            field: "dimension_style_id",
            flags: 0,
        },
        RefSpec {
            kind: 1,
            target_index: -5,
            source_id: UUID_A,
            target_id: [0; 16],
            source_table: "ModelGeometry",
            target_table: "LinePattern",
            field: "linetype_index",
            flags: 1,
        },
        RefSpec {
            kind: 1,
            target_index: -2,
            source_id: UUID_A,
            target_id: [0; 16],
            source_table: "ModelGeometry",
            target_table: "HatchPattern",
            field: "pattern_index",
            flags: 1,
        },
    ];
    let ok_stream = encode_stream(0, &tables, &slots, &ok_refs);
    let (status, tok) = validate_call(&ok_stream, None, 0);
    assert_eq!(status, 0);
    assert_eq!(narwhal_table_reference_admission_release_v1(tok), 0);

    // Unregistered system dimstyle constant + undeclared negative preset index -9 -> refused.
    let bad_refs = [
        RefSpec {
            kind: 3,
            target_index: -1,
            source_id: UUID_A,
            target_id: fabricated_sys,
            source_table: "ModelGeometry",
            target_table: "DimStyle",
            field: "dimension_style_id",
            flags: 0,
        },
        RefSpec {
            kind: 1,
            target_index: -9,
            source_id: UUID_A,
            target_id: [0; 16],
            source_table: "ModelGeometry",
            target_table: "LinePattern",
            field: "linetype_index",
            flags: 1,
        },
    ];
    let bad_stream = encode_stream(0, &tables, &slots, &bad_refs);
    let (bad_status, bad_tok) = validate_call(&bad_stream, None, 0);
    assert_eq!(bad_status, 1);
    let dec = read_all_diagnostics(bad_tok);
    assert_eq!(dec.diagnostics.len(), 2);
    assert_eq!(
        dec.diagnostics[0].reason_code, 11,
        "REASON_INVALID_SYSTEM_CONSTANT"
    );
    assert_eq!(dec.diagnostics[1].reason_code, 3, "REASON_NEGATIVE_INDEX");
    assert_eq!(narwhal_table_reference_admission_release_v1(bad_tok), 0);

    // 2. SLOT_SDK_SYSTEM_CONSTANT on Layer is rejected as CORRUPT (6).
    let illegal_layer_sys = encode_stream(
        0,
        &[TableSpec {
            name: "Layer",
            disposition: 1,
            indexed: true,
            index_limit: 0,
            active_count: 0,
        }],
        &[SlotSpec {
            state: 3,
            index: -1,
            id: UUID_L0,
            table: "Layer",
        }],
        &[],
    );
    let (corrupt_status, corrupt_tok) = validate_call(&illegal_layer_sys, None, 0);
    assert_eq!(corrupt_status, 6);
    assert_eq!(corrupt_tok, SENTINEL_TOKEN);
}

#[test]
fn embedded_file_source_lookup_and_nwmrc01_plugin_dimstyle_identity_checks() {
    let _g = serial();
    let unknown_ef = [0xefu8; 16];
    let stream_no_ef = encode_stream(
        0,
        &[TableSpec {
            name: "Image",
            disposition: 1,
            indexed: true,
            index_limit: 1,
            active_count: 1,
        }],
        &[SlotSpec {
            state: 1,
            index: 0,
            id: UUID_IMG0,
            table: "Image",
        }],
        &[RefSpec {
            kind: 1,
            target_index: 0,
            source_id: unknown_ef,
            target_id: [0; 16],
            source_table: "EmbeddedFile",
            target_table: "Image",
            field: "image_index",
            flags: 0,
        }],
    );
    let (status, tok) = validate_call(&stream_no_ef, None, 0);
    assert_eq!(status, 1);
    let dec = read_all_diagnostics(tok);
    assert_eq!(
        dec.diagnostics[0].reason_code, 10,
        "REASON_MANIFEST_MISMATCH"
    );
    assert_eq!(narwhal_table_reference_admission_release_v1(tok), 0);

    // Same-count, different-UUID PluginUserData in NWMRC01 must be caught.
    let l0_str = format_uuid_hex(&UUID_L0);
    let plugin_other = format_uuid_hex(&UUID_B);
    let mut nwm = b"NWMRC01\0".to_vec();
    nwm.extend_from_slice(&3u32.to_le_bytes());
    make_nwmrc01_record(
        &mut nwm,
        3,
        &[(11, b"s"), (12, b"p"), (5, b""), (15, b"<rdk/>")],
    );
    make_nwmrc01_record(
        &mut nwm,
        1,
        &[
            (1, l0_str.as_bytes()),
            (2, b"L"),
            (3, &0i32.to_le_bytes()),
            (9, b""),
            (5, b""),
            (10, b"la"),
        ],
    );
    make_nwmrc01_record(&mut nwm, 5, &[(1, plugin_other.as_bytes()), (13, b"data")]);

    let manifest = encode_stream(
        0,
        &[
            TableSpec {
                name: "Layer",
                disposition: 1,
                indexed: true,
                index_limit: 1,
                active_count: 1,
            },
            TableSpec {
                name: "PluginUserData",
                disposition: 1,
                indexed: false,
                index_limit: 0,
                active_count: 1,
            },
        ],
        &[
            SlotSpec {
                state: 1,
                index: 0,
                id: UUID_L0,
                table: "Layer",
            },
            SlotSpec {
                state: 1,
                index: -1,
                id: UUID_PLUGIN0,
                table: "PluginUserData",
            },
        ],
        &[],
    );
    let (mismatch_status, mismatch_tok) = validate_call(&manifest, Some(&nwm), 0);
    assert_eq!(mismatch_status, 1);
    let dec_m = read_all_diagnostics(mismatch_tok);
    assert_eq!(
        dec_m.diagnostics[0].reason_code, 10,
        "REASON_MANIFEST_MISMATCH"
    );
    assert_eq!(dec_m.diagnostics[0].table, "PluginUserData");
    assert_eq!(
        narwhal_table_reference_admission_release_v1(mismatch_tok),
        0
    );
}

#[test]
fn allow_minus_one_omitted_table_bidirectional_uppercase_nwmrc01_and_unindexed_slot_index() {
    let _g = serial();

    // 1. Live object with material_index = -1 (REF_ALLOW_MINUS_ONE) and RenderMaterial omitted -> OK.
    let minus_one_stream = encode_stream(
        0,
        &[TableSpec {
            name: "ModelGeometry",
            disposition: 1,
            indexed: false,
            index_limit: 0,
            active_count: 1,
        }],
        &[SlotSpec {
            state: 1,
            index: -1,
            id: UUID_A,
            table: "ModelGeometry",
        }],
        &[RefSpec {
            kind: 1,
            target_index: -1,
            source_id: UUID_A,
            target_id: [0; 16],
            source_table: "ModelGeometry",
            target_table: "RenderMaterial",
            field: "material_index",
            flags: 1,
        }],
    );
    let (ok_status, ok_tok) = validate_call(&minus_one_stream, None, 0);
    assert_eq!(ok_status, 0);
    assert_eq!(narwhal_table_reference_admission_release_v1(ok_tok), 0);

    // 2. Unindexed SLOT_LIVE with slot_index = 7 (!= -1) -> CORRUPT (6).
    let bad_unindexed = encode_stream(
        0,
        &[TableSpec {
            name: "ModelGeometry",
            disposition: 1,
            indexed: false,
            index_limit: 0,
            active_count: 1,
        }],
        &[SlotSpec {
            state: 1,
            index: 7,
            id: UUID_A,
            table: "ModelGeometry",
        }],
        &[],
    );
    let (corrupt_status, corrupt_tok) = validate_call(&bad_unindexed, None, 0);
    assert_eq!(corrupt_status, 6);
    assert_eq!(corrupt_tok, SENTINEL_TOKEN);

    // 3. Uppercase NWMRC01 UUID matches native UUID; omitted native object B in archive refuses;
    //    archive DimStyle when manifest omits DimStyle refuses.
    let l0_upper = format_uuid_hex(&UUID_L0).to_ascii_uppercase();
    let a_upper = format_uuid_hex(&UUID_A).to_ascii_uppercase();
    let two_obj_manifest = encode_stream(
        0,
        &[
            TableSpec {
                name: "Layer",
                disposition: 1,
                indexed: true,
                index_limit: 1,
                active_count: 1,
            },
            TableSpec {
                name: "ModelGeometry",
                disposition: 1,
                indexed: false,
                index_limit: 0,
                active_count: 2,
            },
        ],
        &[
            SlotSpec {
                state: 1,
                index: 0,
                id: UUID_L0,
                table: "Layer",
            },
            SlotSpec {
                state: 1,
                index: -1,
                id: UUID_A,
                table: "ModelGeometry",
            },
            SlotSpec {
                state: 1,
                index: -1,
                id: UUID_B,
                table: "ModelGeometry",
            },
        ],
        &[],
    );
    // Single-object matching case-insensitive archive check: A only matches OK.
    let single_obj_manifest = encode_stream(
        0,
        &[
            TableSpec {
                name: "Layer",
                disposition: 1,
                indexed: true,
                index_limit: 1,
                active_count: 1,
            },
            TableSpec {
                name: "ModelGeometry",
                disposition: 1,
                indexed: false,
                index_limit: 0,
                active_count: 1,
            },
        ],
        &[
            SlotSpec {
                state: 1,
                index: 0,
                id: UUID_L0,
                table: "Layer",
            },
            SlotSpec {
                state: 1,
                index: -1,
                id: UUID_A,
                table: "ModelGeometry",
            },
        ],
        &[],
    );
    let upper_archive = make_nwmrc01_stream(&[&l0_upper], &[&a_upper]);
    let (up_status, up_tok) = validate_call(&single_obj_manifest, Some(&upper_archive), 0);
    assert_eq!(up_status, 0);
    assert_eq!(narwhal_table_reference_admission_release_v1(up_tok), 0);

    // Omitted B in archive must refuse bidirectional check.
    let (omitted_status, omitted_tok) = validate_call(&two_obj_manifest, Some(&upper_archive), 0);
    assert_eq!(omitted_status, 1);
    let omitted_dec = read_all_diagnostics(omitted_tok);
    assert_eq!(omitted_dec.diagnostics[0].reason_code, 10);
    assert!(omitted_dec.diagnostics[0]
        .message
        .contains("missing from archive"));
    assert_eq!(narwhal_table_reference_admission_release_v1(omitted_tok), 0);

    // Archive containing DimStyle row when manifest omits DimStyle must refuse.
    let mut ds_nwm = b"NWMRC01\0".to_vec();
    ds_nwm.extend_from_slice(&4u32.to_le_bytes());
    make_nwmrc01_record(
        &mut ds_nwm,
        3,
        &[(11, b"s"), (12, b"p"), (5, b""), (15, b"<rdk/>")],
    );
    make_nwmrc01_record(
        &mut ds_nwm,
        1,
        &[
            (1, l0_upper.as_bytes()),
            (2, b"L"),
            (3, &0i32.to_le_bytes()),
            (9, b""),
            (5, b""),
            (10, b"la"),
        ],
    );
    make_nwmrc01_record(
        &mut ds_nwm,
        4,
        &[
            (1, b"00000000-0000-0000-0000-000000000000"),
            (2, b"Default"),
            (3, &0i32.to_le_bytes()),
            (10, b"ds"),
        ],
    );
    make_nwmrc01_record(
        &mut ds_nwm,
        2,
        &[
            (1, a_upper.as_bytes()),
            (2, b"A"),
            (3, &0i32.to_le_bytes()),
            (4, l0_upper.as_bytes()),
            (5, b""),
            (6, b"ON_Point"),
            (7, b"g"),
            (8, b"a"),
        ],
    );
    let (ds_status, ds_tok) = validate_call(&single_obj_manifest, Some(&ds_nwm), 0);
    assert_eq!(ds_status, 1);
    let ds_dec = read_all_diagnostics(ds_tok);
    assert_eq!(ds_dec.diagnostics[0].reason_code, 10);
    assert_eq!(ds_dec.diagnostics[0].table, "DimStyle");
    assert_eq!(narwhal_table_reference_admission_release_v1(ds_tok), 0);
}
