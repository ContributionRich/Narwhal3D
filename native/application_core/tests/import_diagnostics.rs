//! #682 import diagnostics: ordered accumulator, bounded formatting, durable
//! report redaction, C ABI admission/capacity, and close-and-drain tests.
//! Expected values are fixture literals and independent wire/JSON decoders.

use narwhal_application_core::import_diagnostics::*;
use narwhal_application_core::master_store::{ABSENT, INVALID, LIMIT, OK};
use serde_json::Value;
use std::mem::{MaybeUninit, align_of, offset_of, size_of};
use std::ptr::{null, null_mut};

const TOKEN_SENTINEL: u64 = 0xDEAD_BEEF_CAFE_BABEu64;
const UUID_A: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
const UUID_B: [u8; 16] = [16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1];

fn make_create(source: &[u8], named_limit: u32, max_records: u32) -> ImportDiagnosticsCreateV1 {
    ImportDiagnosticsCreateV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<ImportDiagnosticsCreateV1>() as u32,
        flags: 0,
        named_limit,
        max_records,
        reserved: 0,
        source_name: if source.is_empty() {
            null()
        } else {
            source.as_ptr()
        },
        source_name_len: source.len(),
    }
}

#[allow(clippy::too_many_arguments)]
fn make_record(
    severity: u32,
    disposition: u32,
    table_kind: u32,
    table_index: i32,
    uuid: [u8; 16],
    name: &[u8],
    kind: &[u8],
    reason: &[u8],
    approx: &[u8],
) -> ImportDiagnosticRecordV1 {
    ImportDiagnosticRecordV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<ImportDiagnosticRecordV1>() as u32,
        severity,
        disposition,
        table_kind,
        table_index,
        object_uuid: uuid,
        name: if name.is_empty() {
            null()
        } else {
            name.as_ptr()
        },
        name_len: name.len(),
        kind: if kind.is_empty() {
            null()
        } else {
            kind.as_ptr()
        },
        kind_len: kind.len(),
        reason: if reason.is_empty() {
            null()
        } else {
            reason.as_ptr()
        },
        reason_len: reason.len(),
        approximation: if approx.is_empty() {
            null()
        } else {
            approx.as_ptr()
        },
        approximation_len: approx.len(),
    }
}

fn create_ok(source: &[u8], named_limit: u32, max_records: u32) -> u64 {
    let req = make_create(source, named_limit, max_records);
    let mut token = MaybeUninit::<u64>::uninit();
    // SAFETY: live aligned request and uninitialized output slot.
    let status = unsafe { narwhal_import_diagnostics_create_v1(&req, token.as_mut_ptr()) };
    assert_eq!(status, OK);
    // SAFETY: `create_v1` returned OK and initialized `token`.
    let tok = unsafe { token.assume_init() };
    assert_ne!(tok, 0);
    tok
}

fn read_part_bytes(token: u64, part: u32) -> Vec<u8> {
    // SAFETY: null/0 query is documented for required length.
    let required = unsafe { narwhal_import_diagnostics_read_v1(token, part, null_mut(), 0) };
    assert!(required >= 0, "query failed for part {part}: {required}");
    let len = required as usize;
    let mut buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::new(0xA5); len];
    // SAFETY: `buf` addresses `len` writable bytes.
    let got =
        unsafe { narwhal_import_diagnostics_read_v1(token, part, buf.as_mut_ptr().cast(), len) };
    assert_eq!(got, required);
    // SAFETY: `read_v1` initialized all `len` bytes on `got == required`.
    buf.into_iter()
        .map(|b| unsafe { b.assume_init() })
        .collect()
}

struct WireRecord {
    seq: u32,
    severity: u32,
    disposition: u32,
    table_kind: u32,
    table_index: i32,
    flags: u32,
    uuid: [u8; 16],
    name: String,
    kind: String,
    reason: String,
    approx: String,
}

struct WireDecoded {
    token: u64,
    carried_objects: u64,
    carried_resources: u64,
    refused_count: u64,
    approximated_count: u64,
    named_limit: u32,
    records: Vec<WireRecord>,
    report_json: Vec<u8>,
    display_message: Vec<u8>,
}

/// Independent decoder using literal header byte offsets from `narwhal_import_diagnostics.h`.
fn decode_wire(bytes: &[u8]) -> WireDecoded {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let i32_at = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());

    assert!(bytes.len() >= 64, "wire smaller than 64-byte header");
    assert_eq!(u32_at(0), 1, "header abi_version");
    assert_eq!(u32_at(4), 64, "header record_size");
    let token = u64_at(8);
    let carried_objects = u64_at(16);
    let carried_resources = u64_at(24);
    let refused_count = u64_at(32);
    let approximated_count = u64_at(40);
    let record_count = u32_at(48) as usize;
    let named_limit = u32_at(52);
    let report_len = u32_at(56) as usize;
    let message_len = u32_at(60) as usize;

    let mut at = 64usize;
    let mut records = Vec::with_capacity(record_count);
    for _ in 0..record_count {
        assert_eq!(u32_at(at), 1, "record abi_version");
        let rec_size = u32_at(at + 4) as usize;
        assert!(rec_size >= 64);
        let seq = u32_at(at + 8);
        let severity = u32_at(at + 12);
        let disposition = u32_at(at + 16);
        let table_kind = u32_at(at + 20);
        let table_index = i32_at(at + 24);
        let flags = u32_at(at + 28);
        let uuid: [u8; 16] = bytes[at + 32..at + 48].try_into().unwrap();
        let name_len = u32_at(at + 48) as usize;
        let kind_len = u32_at(at + 52) as usize;
        let reason_len = u32_at(at + 56) as usize;
        let approx_len = u32_at(at + 60) as usize;
        assert_eq!(rec_size, 64 + name_len + kind_len + reason_len + approx_len);
        let mut p = at + 64;
        let mut take_str = |n: usize| {
            let s = std::str::from_utf8(&bytes[p..p + n]).unwrap().to_owned();
            p += n;
            s
        };
        let name = take_str(name_len);
        let kind = take_str(kind_len);
        let reason = take_str(reason_len);
        let approx = take_str(approx_len);
        assert_eq!(p, at + rec_size);
        records.push(WireRecord {
            seq,
            severity,
            disposition,
            table_kind,
            table_index,
            flags,
            uuid,
            name,
            kind,
            reason,
            approx,
        });
        at += rec_size;
    }
    let report_json = bytes[at..at + report_len].to_vec();
    at += report_len;
    let display_message = bytes[at..at + message_len].to_vec();
    at += message_len;
    assert_eq!(at, bytes.len());

    WireDecoded {
        token,
        carried_objects,
        carried_resources,
        refused_count,
        approximated_count,
        named_limit,
        records,
        report_json,
        display_message,
    }
}

#[test]
fn c_abi_struct_layouts_match_header() {
    assert_eq!(size_of::<ImportDiagnosticsCreateV1>(), 40);
    assert_eq!(align_of::<ImportDiagnosticsCreateV1>(), 8);
    assert_eq!(offset_of!(ImportDiagnosticsCreateV1, abi_version), 0);
    assert_eq!(offset_of!(ImportDiagnosticsCreateV1, record_size), 4);
    assert_eq!(offset_of!(ImportDiagnosticsCreateV1, flags), 8);
    assert_eq!(offset_of!(ImportDiagnosticsCreateV1, named_limit), 12);
    assert_eq!(offset_of!(ImportDiagnosticsCreateV1, max_records), 16);
    assert_eq!(offset_of!(ImportDiagnosticsCreateV1, reserved), 20);
    assert_eq!(offset_of!(ImportDiagnosticsCreateV1, source_name), 24);
    assert_eq!(offset_of!(ImportDiagnosticsCreateV1, source_name_len), 32);

    assert_eq!(size_of::<ImportDiagnosticRecordV1>(), 104);
    assert_eq!(align_of::<ImportDiagnosticRecordV1>(), 8);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, abi_version), 0);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, record_size), 4);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, severity), 8);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, disposition), 12);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, table_kind), 16);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, table_index), 20);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, object_uuid), 24);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, name), 40);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, name_len), 48);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, kind), 56);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, kind_len), 64);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, reason), 72);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, reason_len), 80);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, approximation), 88);
    assert_eq!(offset_of!(ImportDiagnosticRecordV1, approximation_len), 96);
}

#[test]
fn literal_13_items_limit_12_and_blank_unnamed() {
    let token = create_ok(b"lot.3dm", 12, 0);
    let names = [
        "a01", "a02", "a03", "a04", "a05", "a06", "a07", "a08", "a09", "a10", "a11", "a12", "a13",
    ];
    for (idx, name) in names.iter().enumerate() {
        let rec = make_record(
            SEVERITY_REFUSED,
            DISPOSITION_REFUSED,
            TABLE_LAYER,
            idx as i32,
            [0; 16],
            name.as_bytes(),
            b"layers",
            b"",
            b"",
        );
        // SAFETY: live record and byte spans.
        assert_eq!(
            unsafe { narwhal_import_diagnostics_append_v1(token, &rec) },
            OK
        );
    }
    let blank_rec = make_record(
        SEVERITY_REFUSED,
        DISPOSITION_REFUSED,
        TABLE_MATERIAL,
        0,
        [0; 16],
        b"",
        b"materials",
        b"",
        b"",
    );
    // SAFETY: live record.
    assert_eq!(
        unsafe { narwhal_import_diagnostics_append_v1(token, &blank_rec) },
        OK
    );
    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_finalize_v1(token) }, OK);

    let msg = String::from_utf8(read_part_bytes(token, PART_MESSAGE)).unwrap();
    assert_eq!(
        msg,
        "Imported 0 object(s) from lot.3dm. NOT imported -- \
         layers: 13 ('a01', 'a02', 'a03', 'a04', 'a05', 'a06', 'a07', 'a08', 'a09', 'a10', 'a11', 'a12' and 1 more); \
         materials: 1 ('(unnamed)')"
    );
    assert!(
        !msg.contains("'a13'"),
        "13th name must be omitted by limit=12"
    );

    let report: Value = serde_json::from_slice(&read_part_bytes(token, PART_REPORT)).unwrap();
    assert_eq!(report["counts"]["carried"], 0);
    assert_eq!(report["counts"]["refused"], 14);
    assert_eq!(report["refused_groups"][0]["count"], 13);
    assert_eq!(report["refused_groups"][0]["omitted"], 1);
    assert_eq!(
        report["refused_groups"][0]["shown"],
        serde_json::json!([
            "a01", "a02", "a03", "a04", "a05", "a06", "a07", "a08", "a09", "a10", "a11", "a12"
        ])
    );
    assert_eq!(
        report["refused_groups"][1]["shown"],
        serde_json::json!(["(unnamed)"])
    );

    let wire = decode_wire(&read_part_bytes(token, PART_WIRE));
    assert_eq!(wire.token, token);
    assert_eq!(wire.named_limit, 12);
    assert_eq!(wire.records.len(), 14);
    for (idx, rec) in wire.records.iter().enumerate() {
        assert_eq!(rec.seq, idx as u32);
    }

    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_release_v1(token) }, OK);
}

#[test]
fn literal_circle_circle_line_sorted_summary() {
    // Use named_limit = 0 to also prove default limit 12; append Line first to prove sorting.
    let token = create_ok(b"", 0, 0);
    for (kind, uuid) in [("Line", UUID_A), ("Circle", UUID_B), ("Circle", UUID_A)] {
        let rec = make_record(
            SEVERITY_INFO,
            DISPOSITION_CARRIED_OBJECT,
            TABLE_OBJECT,
            -1,
            uuid,
            b"",
            kind.as_bytes(),
            b"",
            b"",
        );
        // SAFETY: live record.
        assert_eq!(
            unsafe { narwhal_import_diagnostics_append_v1(token, &rec) },
            OK
        );
    }
    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_finalize_v1(token) }, OK);

    let msg = String::from_utf8(read_part_bytes(token, PART_MESSAGE)).unwrap();
    assert_eq!(msg, "Imported 3 object(s): 2 circles, 1 line");

    let report: Value = serde_json::from_slice(&read_part_bytes(token, PART_REPORT)).unwrap();
    assert_eq!(report["counts"]["carried"], 3);
    assert_eq!(report["counts"]["carried_objects"], 3);
    assert_eq!(report["counts"]["carried_resources"], 0);
    assert_eq!(report["counts"]["refused"], 0);
    assert_eq!(
        report["carried_kinds"],
        serde_json::json!([
            {"kind": "Circle", "count": 2},
            {"kind": "Line", "count": 1}
        ])
    );

    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_release_v1(token) }, OK);
}

#[test]
fn literal_refused_r_stays_refused_and_carried_zero_in_report_and_message() {
    let token = create_ok(b"refused_case.3dm", 12, 0);
    let rec = make_record(
        SEVERITY_REFUSED,
        DISPOSITION_REFUSED,
        TABLE_INSTANCE_DEFINITION,
        3,
        UUID_B,
        b"R",
        b"definitions",
        b"not implemented yet",
        b"",
    );
    // SAFETY: live record.
    assert_eq!(
        unsafe { narwhal_import_diagnostics_append_v1(token, &rec) },
        OK
    );
    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_finalize_v1(token) }, OK);

    let wire = decode_wire(&read_part_bytes(token, PART_WIRE));
    assert_eq!(wire.carried_objects, 0);
    assert_eq!(wire.carried_resources, 0);
    assert_eq!(wire.refused_count, 1);
    assert_eq!(wire.approximated_count, 0);
    assert_eq!(wire.records.len(), 1);
    assert_eq!(wire.records[0].severity, SEVERITY_REFUSED);
    assert_eq!(wire.records[0].disposition, DISPOSITION_REFUSED);
    assert_eq!(wire.records[0].table_kind, TABLE_INSTANCE_DEFINITION);
    assert_eq!(wire.records[0].table_index, 3);
    assert_eq!(wire.records[0].uuid, UUID_B);
    assert_eq!(wire.records[0].name, "R");
    assert_eq!(wire.records[0].kind, "definitions");
    assert_eq!(wire.records[0].reason, "not implemented yet");
    assert_eq!(wire.records[0].approx, "");

    let report_bytes = read_part_bytes(token, PART_REPORT);
    assert_eq!(report_bytes, wire.report_json);
    let report: Value = serde_json::from_slice(&report_bytes).unwrap();
    assert_eq!(report["counts"]["carried"], 0);
    assert_eq!(report["counts"]["carried_objects"], 0);
    assert_eq!(report["counts"]["carried_resources"], 0);
    assert_eq!(report["counts"]["refused"], 1);
    assert_eq!(report["diagnostics"][0]["disposition"], "refused");
    assert_eq!(report["diagnostics"][0]["severity"], "refused");
    assert_eq!(report["diagnostics"][0]["name"], "R");

    let msg_bytes = read_part_bytes(token, PART_MESSAGE);
    assert_eq!(msg_bytes, wire.display_message);
    let msg = String::from_utf8(msg_bytes).unwrap();
    assert_eq!(
        msg,
        "Imported 0 object(s) from refused_case.3dm. NOT imported -- definitions: 1 ('R') [not implemented yet]"
    );
    assert!(
        !msg.contains("carried "),
        "refused R must not produce a carried resource clause: {msg}"
    );

    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_release_v1(token) }, OK);
}

#[test]
fn durable_report_excludes_paths_usertext_geometry_while_display_names_resources() {
    let token = create_ok(br"C:\Users\private\vault\assembly.3dm", 12, 0);

    let embedded = make_record(
        SEVERITY_REFUSED,
        DISPOSITION_REFUSED,
        TABLE_EMBEDDED_FILE,
        0,
        [0; 16],
        br"C:\Users\private\textures\unused_tex.png",
        b"embedded files",
        b"",
        b"",
    );
    let usertext = make_record(
        SEVERITY_REFUSED,
        DISPOSITION_REFUSED,
        TABLE_DOCUMENT_USER_TEXT,
        0,
        [0; 16],
        b"secret-owner-key",
        b"document user text entries",
        b"",
        b"",
    );
    let approx = make_record(
        SEVERITY_WARNING,
        DISPOSITION_APPROXIMATED,
        TABLE_UNITS,
        -1,
        [0; 16],
        b"",
        b"units",
        b"",
        b"scaled from Inches to Millimeters by 25.4",
    );
    let carried_group = make_record(
        SEVERITY_INFO,
        DISPOSITION_CARRIED_RESOURCE,
        TABLE_GROUP,
        1,
        UUID_A,
        b"Assembly",
        b"group(s)",
        b"",
        b"",
    );

    for rec in [embedded, usertext, approx, carried_group] {
        // SAFETY: live record.
        assert_eq!(
            unsafe { narwhal_import_diagnostics_append_v1(token, &rec) },
            OK
        );
    }
    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_finalize_v1(token) }, OK);

    let msg = String::from_utf8(read_part_bytes(token, PART_MESSAGE)).unwrap();
    assert!(msg.contains("from assembly.3dm"));
    assert!(msg.contains("scaled from Inches to Millimeters by 25.4"));
    assert!(msg.contains("carried 1 group(s)"));
    assert!(msg.contains("embedded files: 1 ('unused_tex.png')"));
    assert!(msg.contains("document user text entries: 1 ('secret-owner-key')"));
    assert!(!msg.contains(r"C:\Users\private"));

    let report_str = String::from_utf8(read_part_bytes(token, PART_REPORT)).unwrap();
    for forbidden in [
        "private",
        "vault",
        "assembly.3dm",
        "unused_tex.png",
        "secret-owner-key",
        "C:\\",
    ] {
        assert!(
            !report_str.contains(forbidden),
            "durable report leaked {forbidden}: {report_str}"
        );
    }
    let report: Value = serde_json::from_str(&report_str).unwrap();
    assert_eq!(report["counts"]["carried"], 1);
    assert_eq!(report["counts"]["carried_resources"], 1);
    assert_eq!(report["counts"]["refused"], 2);
    assert_eq!(report["counts"]["approximated"], 1);
    assert_eq!(report["diagnostics"][0]["redacted"], true);
    assert_eq!(report["diagnostics"][0]["name"], Value::Null);
    assert_eq!(report["diagnostics"][1]["redacted"], true);
    assert_eq!(report["diagnostics"][1]["name"], Value::Null);
    assert_eq!(report["diagnostics"][3]["redacted"], false);
    assert_eq!(report["diagnostics"][3]["name"], "Assembly");

    let wire = decode_wire(&read_part_bytes(token, PART_WIRE));
    assert_ne!(wire.records[0].flags & FLAG_REDACTED, 0);
    assert_eq!(wire.records[0].name, "");
    assert_ne!(wire.records[1].flags & FLAG_REDACTED, 0);
    assert_eq!(wire.records[1].name, "");

    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_release_v1(token) }, OK);
}

#[test]
fn embedded_paths_relative_paths_kind_paths_usertext_reason_and_whitespace_names() {
    let token = create_ok(b"redaction.3dm", 12, 0);
    let recs = [
        // Whitespace-only name must format as (unnamed) in message and report.
        make_record(
            SEVERITY_REFUSED,
            DISPOSITION_REFUSED,
            TABLE_LAYER,
            0,
            [0; 16],
            b"   ",
            b"Layer A",
            b"Could not open /home/alice/private/model.3dm",
            b"",
        ),
        // Relative path in name and path in kind.
        make_record(
            SEVERITY_REFUSED,
            DISPOSITION_REFUSED,
            TABLE_MATERIAL,
            1,
            [0; 16],
            b"textures/private.png",
            b"custom/kind",
            b"missing",
            b"",
        ),
        // User-text record with a sensitive reason must redact reason in refused_groups too.
        make_record(
            SEVERITY_REFUSED,
            DISPOSITION_REFUSED,
            TABLE_DOCUMENT_USER_TEXT,
            2,
            [0; 16],
            b"user_key",
            b"document user text entries",
            b"owner=Alice",
            b"",
        ),
    ];
    for rec in recs {
        // SAFETY: live record.
        assert_eq!(
            unsafe { narwhal_import_diagnostics_append_v1(token, &rec) },
            OK
        );
    }
    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_finalize_v1(token) }, OK);

    let msg = String::from_utf8(read_part_bytes(token, PART_MESSAGE)).unwrap();
    assert!(msg.contains("Layer A: 1 ('(unnamed)')"), "{msg}");
    assert!(msg.contains("textures/private.png"), "{msg}");
    assert!(msg.contains("user_key"), "{msg}");

    let report_str = String::from_utf8(read_part_bytes(token, PART_REPORT)).unwrap();
    for forbidden in [
        "/home/alice",
        "private/model.3dm",
        "textures/private.png",
        "custom/kind",
        "owner=Alice",
        "user_key",
    ] {
        assert!(
            !report_str.contains(forbidden),
            "durable report leaked {forbidden}: {report_str}"
        );
    }
    let report: Value = serde_json::from_str(&report_str).unwrap();
    assert_eq!(
        report["refused_groups"][0]["kind"], "Layer A",
        "ordinary label must survive"
    );
    assert_eq!(
        report["refused_groups"][0]["shown"],
        serde_json::json!(["(unnamed)"])
    );
    assert_eq!(report["refused_groups"][1]["kind"], "(redacted)");
    assert_eq!(report["refused_groups"][2]["reason"], Value::Null);
    assert_eq!(report["diagnostics"][0]["redacted"], true);
    assert_eq!(report["diagnostics"][1]["redacted"], true);
    assert_eq!(report["diagnostics"][2]["redacted"], true);

    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_release_v1(token) }, OK);
}

#[test]
fn append_enforces_cumulative_wire_budget_before_finalize() {
    let token = create_ok(b"budget.3dm", 12, 0);
    let big_reason = vec![b'r'; MAX_FIELD_BYTES];
    let big_approx = vec![b'a'; MAX_FIELD_BYTES];
    let big_name = vec![b'n'; MAX_FIELD_BYTES];
    let big_kind = vec![b'k'; MAX_FIELD_BYTES];
    let rec = make_record(
        SEVERITY_WARNING,
        DISPOSITION_APPROXIMATED,
        TABLE_OTHER,
        0,
        [0; 16],
        &big_name,
        &big_kind,
        &big_reason,
        &big_approx,
    );
    let mut accepted = 0usize;
    loop {
        // SAFETY: live record.
        let status = unsafe { narwhal_import_diagnostics_append_v1(token, &rec) };
        if status == LIMIT {
            break;
        }
        assert_eq!(status, OK);
        accepted += 1;
        assert!(accepted <= 1024, "budget was not enforced");
    }
    assert!(accepted > 0);
    // Session remains valid and can still finalize the admitted prefix.
    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_finalize_v1(token) }, OK);
    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_release_v1(token) }, OK);
}

#[test]
fn read_capacity_and_maybe_uninit_leave_short_output_untouched() {
    let token = create_ok(b"cap.3dm", 12, 0);
    let rec = make_record(
        SEVERITY_REFUSED,
        DISPOSITION_REFUSED,
        TABLE_LAYER,
        0,
        [0; 16],
        b"UnusedLayer",
        b"layers",
        b"unused",
        b"",
    );
    // SAFETY: live record.
    assert_eq!(
        unsafe { narwhal_import_diagnostics_append_v1(token, &rec) },
        OK
    );

    // Unfinalized read refuses with -NOT_FINALIZED and writes nothing.
    let mut short_buf = [MaybeUninit::<u8>::new(0x5A); 8];
    // SAFETY: 8 writable bytes.
    assert_eq!(
        unsafe {
            narwhal_import_diagnostics_read_v1(
                token,
                PART_MESSAGE,
                short_buf.as_mut_ptr().cast(),
                8,
            )
        },
        -(NOT_FINALIZED as i64)
    );
    for b in short_buf {
        // SAFETY: initialized to 0x5A above.
        assert_eq!(unsafe { b.assume_init() }, 0x5A);
    }

    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_finalize_v1(token) }, OK);
    // Second finalize and append after finalize both refuse ALREADY_FINALIZED.
    // SAFETY: valid token.
    assert_eq!(
        unsafe { narwhal_import_diagnostics_finalize_v1(token) },
        ALREADY_FINALIZED
    );
    // SAFETY: live record.
    assert_eq!(
        unsafe { narwhal_import_diagnostics_append_v1(token, &rec) },
        ALREADY_FINALIZED
    );

    for part in [PART_WIRE, PART_REPORT, PART_MESSAGE] {
        // SAFETY: null/0 query.
        let required = unsafe { narwhal_import_diagnostics_read_v1(token, part, null_mut(), 0) };
        assert!(required > 1);
        let short_cap = (required as usize) - 1;
        let mut short: Vec<MaybeUninit<u8>> = vec![MaybeUninit::new(0xA5); short_cap];
        // SAFETY: `short` addresses `short_cap` writable bytes.
        let got = unsafe {
            narwhal_import_diagnostics_read_v1(token, part, short.as_mut_ptr().cast(), short_cap)
        };
        assert_eq!(got, required);
        for b in short {
            // SAFETY: initialized to 0xA5 above and must remain untouched.
            assert_eq!(unsafe { b.assume_init() }, 0xA5);
        }

        let mut exact: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); required as usize];
        // SAFETY: `exact` addresses `required` writable bytes.
        let ok_len = unsafe {
            narwhal_import_diagnostics_read_v1(
                token,
                part,
                exact.as_mut_ptr().cast(),
                required as usize,
            )
        };
        assert_eq!(ok_len, required);
    }

    // Null output with nonzero capacity and unknown part refuse -INVALID.
    // SAFETY: refusal checks.
    unsafe {
        assert_eq!(
            narwhal_import_diagnostics_read_v1(token, PART_MESSAGE, null_mut(), 4),
            -(INVALID as i64)
        );
        assert_eq!(
            narwhal_import_diagnostics_read_v1(token, 99, null_mut(), 0),
            -(INVALID as i64)
        );
    }

    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_release_v1(token) }, OK);
    // Released/stale/0 token controls.
    // SAFETY: stale token checks.
    unsafe {
        assert_eq!(narwhal_import_diagnostics_release_v1(token), ABSENT);
        assert_eq!(narwhal_import_diagnostics_release_v1(0), ABSENT);
        assert_eq!(narwhal_import_diagnostics_finalize_v1(token), ABSENT);
        assert_eq!(narwhal_import_diagnostics_finalize_v1(0), ABSENT);
        assert_eq!(narwhal_import_diagnostics_append_v1(token, &rec), ABSENT);
        assert_eq!(
            narwhal_import_diagnostics_read_v1(token, PART_MESSAGE, null_mut(), 0),
            -(ABSENT as i64)
        );
    }
}

#[repr(align(8))]
struct AlignedBuf([u8; 128]);

#[test]
fn malformed_abi_pointers_aliasing_and_utf8_refuse_without_writes() {
    let valid_req = make_create(b"x.3dm", 12, 10);

    // Null pointers.
    let mut tok = TOKEN_SENTINEL;
    // SAFETY: refusal checks.
    unsafe {
        assert_eq!(
            narwhal_import_diagnostics_create_v1(null(), &mut tok),
            INVALID
        );
        assert_eq!(tok, TOKEN_SENTINEL);
        assert_eq!(
            narwhal_import_diagnostics_create_v1(&valid_req, null_mut()),
            INVALID
        );
    }

    // Misaligned request & misaligned token output.
    let mut req_bytes = AlignedBuf([0u8; 128]);
    // SAFETY: unaligned write at offset 1 inside 128-byte buffer.
    unsafe {
        std::ptr::write_unaligned(
            req_bytes
                .0
                .as_mut_ptr()
                .add(1)
                .cast::<ImportDiagnosticsCreateV1>(),
            make_create(b"x.3dm", 12, 10),
        );
        assert_eq!(
            narwhal_import_diagnostics_create_v1(
                req_bytes
                    .0
                    .as_ptr()
                    .add(1)
                    .cast::<ImportDiagnosticsCreateV1>(),
                &mut tok,
            ),
            INVALID
        );
    }
    assert_eq!(tok, TOKEN_SENTINEL);

    let mut out_bytes = AlignedBuf([0u8; 128]);
    // SAFETY: misaligned token output at offset 1.
    unsafe {
        std::ptr::write_unaligned(
            out_bytes.0.as_mut_ptr().add(1).cast::<u64>(),
            TOKEN_SENTINEL,
        );
        assert_eq!(
            narwhal_import_diagnostics_create_v1(
                &valid_req,
                out_bytes.0.as_mut_ptr().add(1).cast::<u64>(),
            ),
            INVALID
        );
        assert_eq!(
            std::ptr::read_unaligned(out_bytes.0.as_ptr().add(1).cast::<u64>()),
            TOKEN_SENTINEL
        );
    }

    // Aliasing: token overlaps request struct or source_name span.
    let mut aliased_req = make_create(b"x.3dm", 12, 10);
    let req_alias_tok = (&raw mut aliased_req).cast::<u64>();
    // SAFETY: aligned overlapping pointers must be rejected before read/write.
    assert_eq!(
        unsafe { narwhal_import_diagnostics_create_v1(&aliased_req, req_alias_tok) },
        INVALID
    );
    assert_eq!(aliased_req.abi_version, ABI_VERSION);

    let mut shared_buf = [0x1122_3344_5566_7788u64; 2];
    let src_alias_req = ImportDiagnosticsCreateV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<ImportDiagnosticsCreateV1>() as u32,
        flags: 0,
        named_limit: 12,
        max_records: 10,
        reserved: 0,
        source_name: shared_buf.as_ptr().cast(),
        source_name_len: 8,
    };
    // SAFETY: aligned overlapping output vs `source_name`.
    assert_eq!(
        unsafe { narwhal_import_diagnostics_create_v1(&src_alias_req, shared_buf.as_mut_ptr()) },
        INVALID
    );
    assert_eq!(shared_buf, [0x1122_3344_5566_7788u64; 2]);

    // Wrong ABI version / record size / flags / limits / wrapping span / bad UTF-8.
    let bad_utf8 = [0xFFu8, 0xFE];
    let create_cases = [
        (
            INVALID,
            ImportDiagnosticsCreateV1 {
                abi_version: 2,
                ..make_create(b"", 12, 10)
            },
        ),
        (
            INVALID,
            ImportDiagnosticsCreateV1 {
                record_size: 32,
                ..make_create(b"", 12, 10)
            },
        ),
        (
            INVALID,
            ImportDiagnosticsCreateV1 {
                flags: 1,
                ..make_create(b"", 12, 10)
            },
        ),
        (
            INVALID,
            ImportDiagnosticsCreateV1 {
                reserved: 1,
                ..make_create(b"", 12, 10)
            },
        ),
        (LIMIT, make_create(b"", MAX_NAMED_LIMIT + 1, 10)),
        (LIMIT, make_create(b"", 12, MAX_RECORDS + 1)),
        (
            LIMIT,
            ImportDiagnosticsCreateV1 {
                source_name: b"a".as_ptr(),
                source_name_len: MAX_FIELD_BYTES + 1,
                ..make_create(b"", 12, 10)
            },
        ),
        (
            INVALID,
            ImportDiagnosticsCreateV1 {
                source_name: null(),
                source_name_len: 4,
                ..make_create(b"", 12, 10)
            },
        ),
        (
            INVALID,
            ImportDiagnosticsCreateV1 {
                source_name: usize::MAX as *const u8,
                source_name_len: 4,
                ..make_create(b"", 12, 10)
            },
        ),
        (INVALID, make_create(&bad_utf8, 12, 10)),
    ];
    for (want, req) in create_cases {
        let mut maybe_tok = MaybeUninit::<u64>::new(TOKEN_SENTINEL);
        // SAFETY: live local request and MaybeUninit slot.
        let got = unsafe { narwhal_import_diagnostics_create_v1(&req, maybe_tok.as_mut_ptr()) };
        assert_eq!(got, want);
        // SAFETY: initialized with sentinel and must remain untouched on error.
        assert_eq!(unsafe { maybe_tok.assume_init() }, TOKEN_SENTINEL);
    }

    // Record validation on a live bounded session (`max_records = 1`).
    let token = create_ok(b"ok.3dm", 12, 1);
    let bad_records = [
        (
            INVALID,
            ImportDiagnosticRecordV1 {
                abi_version: 2,
                ..make_record(
                    SEVERITY_INFO,
                    DISPOSITION_CARRIED_OBJECT,
                    TABLE_OBJECT,
                    -1,
                    [0; 16],
                    b"",
                    b"Line",
                    b"",
                    b"",
                )
            },
        ),
        (
            INVALID,
            ImportDiagnosticRecordV1 {
                record_size: 96,
                ..make_record(
                    SEVERITY_INFO,
                    DISPOSITION_CARRIED_OBJECT,
                    TABLE_OBJECT,
                    -1,
                    [0; 16],
                    b"",
                    b"Line",
                    b"",
                    b"",
                )
            },
        ),
        (
            INVALID,
            make_record(
                99,
                DISPOSITION_CARRIED_OBJECT,
                TABLE_OBJECT,
                -1,
                [0; 16],
                b"",
                b"Line",
                b"",
                b"",
            ),
        ),
        (
            INVALID,
            make_record(
                SEVERITY_REFUSED,
                DISPOSITION_CARRIED_OBJECT,
                TABLE_OBJECT,
                -1,
                [0; 16],
                b"",
                b"Line",
                b"",
                b"",
            ),
        ),
        (
            INVALID,
            make_record(
                SEVERITY_INFO,
                DISPOSITION_REFUSED,
                TABLE_OBJECT,
                -1,
                [0; 16],
                b"",
                b"Line",
                b"",
                b"",
            ),
        ),
        (
            INVALID,
            make_record(
                SEVERITY_INFO,
                DISPOSITION_APPROXIMATED,
                TABLE_UNITS,
                -1,
                [0; 16],
                b"",
                b"units",
                b"",
                b"x",
            ),
        ),
        (
            INVALID,
            make_record(
                SEVERITY_INFO,
                DISPOSITION_CARRIED_OBJECT,
                999,
                -1,
                [0; 16],
                b"",
                b"Line",
                b"",
                b"",
            ),
        ),
        (
            INVALID,
            make_record(
                SEVERITY_INFO,
                DISPOSITION_CARRIED_OBJECT,
                TABLE_OBJECT,
                -2,
                [0; 16],
                b"",
                b"Line",
                b"",
                b"",
            ),
        ),
        (
            INVALID,
            make_record(
                SEVERITY_INFO,
                DISPOSITION_CARRIED_OBJECT,
                TABLE_OBJECT,
                -1,
                [0; 16],
                &bad_utf8,
                b"Line",
                b"",
                b"",
            ),
        ),
        (
            INVALID,
            ImportDiagnosticRecordV1 {
                name: null(),
                name_len: 3,
                ..make_record(
                    SEVERITY_INFO,
                    DISPOSITION_CARRIED_OBJECT,
                    TABLE_OBJECT,
                    -1,
                    [0; 16],
                    b"",
                    b"Line",
                    b"",
                    b"",
                )
            },
        ),
    ];
    for (want, rec) in bad_records {
        // SAFETY: live record (or explicitly invalid span rejected before read).
        assert_eq!(
            unsafe { narwhal_import_diagnostics_append_v1(token, &rec) },
            want
        );
    }
    // Null record.
    // SAFETY: documented refusal probe.
    assert_eq!(
        unsafe { narwhal_import_diagnostics_append_v1(token, null()) },
        INVALID
    );

    // One valid append fits `max_records = 1`; second append hits `LIMIT`.
    let good = make_record(
        SEVERITY_INFO,
        DISPOSITION_CARRIED_OBJECT,
        TABLE_OBJECT,
        0,
        UUID_A,
        b"c1",
        b"Circle",
        b"",
        b"",
    );
    // SAFETY: live record.
    assert_eq!(
        unsafe { narwhal_import_diagnostics_append_v1(token, &good) },
        OK
    );
    // SAFETY: live record.
    assert_eq!(
        unsafe { narwhal_import_diagnostics_append_v1(token, &good) },
        LIMIT
    );
    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_release_v1(token) }, OK);
}

#[test]
fn concurrent_reads_and_release_drain_cleanly() {
    let token = create_ok(b"concurrent.3dm", 12, 0);
    let rec = make_record(
        SEVERITY_REFUSED,
        DISPOSITION_REFUSED,
        TABLE_LAYER,
        0,
        UUID_A,
        b"R",
        b"layers",
        b"unused",
        b"",
    );
    // SAFETY: live record.
    assert_eq!(
        unsafe { narwhal_import_diagnostics_append_v1(token, &rec) },
        OK
    );
    // SAFETY: valid token.
    assert_eq!(unsafe { narwhal_import_diagnostics_finalize_v1(token) }, OK);

    let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
    let mut handles = Vec::new();
    for _ in 0..3 {
        let b = std::sync::Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            b.wait();
            for _ in 0..20 {
                let mut buf = [0u8; 512];
                // SAFETY: live buffer.
                let n = unsafe {
                    narwhal_import_diagnostics_read_v1(
                        token,
                        PART_MESSAGE,
                        buf.as_mut_ptr(),
                        buf.len(),
                    )
                };
                assert!(
                    n > 0 || n == -(CANCELLED as i64) || n == -(ABSENT as i64),
                    "unexpected read status {n}"
                );
            }
        }));
    }
    barrier.wait();
    let mut release_status = BUSY;
    while release_status == BUSY {
        // SAFETY: valid token.
        release_status = unsafe { narwhal_import_diagnostics_release_v1(token) };
        if release_status == BUSY {
            std::thread::yield_now();
        }
    }
    assert_eq!(release_status, OK);
    for h in handles {
        h.join().unwrap();
    }
    // SAFETY: already released.
    assert_eq!(
        unsafe { narwhal_import_diagnostics_release_v1(token) },
        ABSENT
    );
}
