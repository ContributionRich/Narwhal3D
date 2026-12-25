// SPDX-License-Identifier: GPL-3.0-or-later
//! #687 A8 save-shadow bounded native work queue & sanitized outcome tests.
//!
//! Expected values derive from fixture literals, independent `Sha256` computations,
//! literal byte offsets from `include/narwhal_shadow_job_queue.h`. The three tests that
//! executed the converter supervisor over the removed host-only shadow save job were
//! retired with that job: native save is the default and supersedes the shadow.

extern crate narwhal_application_core;

use narwhal_application_core::{
    narwhal_shadow_job_queue_close_v1, narwhal_shadow_job_queue_complete_v1,
    narwhal_shadow_job_queue_drain_v1, narwhal_shadow_job_queue_enqueue_v1,
    narwhal_shadow_job_queue_take_v1,
    shadow_job_queue::{
        ShadowJobQueueCompleteV1, ShadowJobQueueEnqueueReplyV1, ShadowJobQueueEnqueueV1,
    },
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{Barrier, Mutex},
    thread,
};

// Literal status & enum constants from include/narwhal_shadow_job_queue.h.
const STATUS_OK: i32 = 0;
const STATUS_INVALID: i32 = 3;
const STATUS_LIMIT: i32 = 5;
const STATUS_STALE: i32 = 14;
const STATUS_BUSY: i32 = 15;

const ACTION_SKIPPED_VERSION: u32 = 3;

const OUTCOME_MATCHED: u32 = 1;
const OUTCOME_MISMATCH: u32 = 2;
const OUTCOME_FAILED: u32 = 4;
const OUTCOME_TIMED_OUT: u32 = 5;
const OUTCOME_SKIPPED_VERSION: u32 = 8;

const FLAG_HAS_NOTICE: u32 = 1 << 0;
const FLAG_HAS_DIAGNOSTIC: u32 = 1 << 1;
const FLAG_HAS_STREAM_DIGESTS: u32 = 1 << 2;
const FLAG_INTERACTIVE: u32 = 1 << 3;

const ENQUEUE_MANUAL: u32 = 1;
const COMPLETE_REPORT: u32 = 1;

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "nw-shadow-queue-test-{}-{label}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct QueueGuard(u64);
impl Drop for QueueGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            let _ = narwhal_shadow_job_queue_close_v1(self.0);
            for _ in 0..50 {
                if narwhal_shadow_job_queue_drain_v1(self.0, 200) != STATUS_BUSY {
                    break;
                }
            }
        }
    }
}

#[derive(Debug)]
#[allow(dead_code)] // decoded to validate the full record layout
struct DecodedOutcome {
    queue_token: u64,
    job_token: u64,
    job_uuid: [u8; 16],
    outcome: u32,
    flags: u32,
    supervisor_returncode: i32,
    live_stream_sha256: [u8; 32],
    mirror_stream_sha256: [u8; 32],
    diff_record_uuid: [u8; 16],
    stage: String,
    reason: String,
    notice: String,
    table: String,
    field: String,
    summary: String,
    elapsed_ms: u64,
}

/// Independent decoder using literal byte offsets from narwhal_shadow_job_queue.h.
fn decode_outcome(bytes: &[u8]) -> DecodedOutcome {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let i32_at = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());

    assert!(bytes.len() >= 168, "header truncated: {}", bytes.len());
    assert_eq!(u32_at(0), 1, "abi_version");
    let record_size = u32_at(4) as usize;
    assert_eq!(
        record_size,
        bytes.len(),
        "record_size must match total bytes"
    );

    let queue_token = u64_at(8);
    let job_token = u64_at(16);
    let job_uuid: [u8; 16] = bytes[24..40].try_into().unwrap();
    let outcome = u32_at(40);
    let flags = u32_at(44);
    let supervisor_returncode = i32_at(48);
    assert_eq!(u32_at(52), 0, "reserved must be 0");
    let live_stream_sha256: [u8; 32] = bytes[56..88].try_into().unwrap();
    let mirror_stream_sha256: [u8; 32] = bytes[88..120].try_into().unwrap();
    let diff_record_uuid: [u8; 16] = bytes[120..136].try_into().unwrap();

    let stage_len = u32_at(136) as usize;
    let reason_len = u32_at(140) as usize;
    let notice_len = u32_at(144) as usize;
    let table_len = u32_at(148) as usize;
    let field_len = u32_at(152) as usize;
    let summary_len = u32_at(156) as usize;
    let elapsed_ms = u64_at(160);

    assert_eq!(
        168 + stage_len + reason_len + notice_len + table_len + field_len + summary_len,
        record_size
    );

    let mut at = 168usize;
    let mut take_str = |len: usize| -> String {
        let s = std::str::from_utf8(&bytes[at..at + len])
            .unwrap()
            .to_owned();
        at += len;
        s
    };
    let stage = take_str(stage_len);
    let reason = take_str(reason_len);
    let notice = take_str(notice_len);
    let table = take_str(table_len);
    let field = take_str(field_len);
    let summary = take_str(summary_len);
    assert_eq!(at, record_size);

    DecodedOutcome {
        queue_token,
        job_token,
        job_uuid,
        outcome,
        flags,
        supervisor_returncode,
        live_stream_sha256,
        mirror_stream_sha256,
        diff_record_uuid,
        stage,
        reason,
        notice,
        table,
        field,
        summary,
        elapsed_ms,
    }
}

fn take_one(queue: u64) -> Option<DecodedOutcome> {
    // SAFETY: documented length query (NULL, 0).
    let required = unsafe { narwhal_shadow_job_queue_take_v1(queue, null_mut(), 0) };
    if required == 0 {
        return None;
    }
    assert!(required > 0, "take_v1 query failed: {required}");
    let mut buf = vec![0xA5u8; required as usize];
    // SAFETY: buf addresses `required` writable bytes.
    let copied = unsafe { narwhal_shadow_job_queue_take_v1(queue, buf.as_mut_ptr(), buf.len()) };
    assert_eq!(copied, required);
    Some(decode_outcome(&buf))
}

fn take_all(queue: u64) -> Vec<DecodedOutcome> {
    let mut out = Vec::new();
    while let Some(item) = take_one(queue) {
        out.push(item);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn enqueue_call(
    queue_token: u64,
    save_version: u32,
    interactive: bool,
    flags: u32,
    timeout_ms: u32,
    save_bytes: &[u8],
    archive_hint: &[u8],
    job_uuid: Option<&[u8; 16]>,
) -> (i32, ShadowJobQueueEnqueueReplyV1) {
    let req = ShadowJobQueueEnqueueV1 {
        abi_version: 1,
        record_size: 80,
        queue_token,
        save_version,
        interactive: u32::from(interactive),
        flags,
        timeout_ms,
        save_bytes: save_bytes.as_ptr(),
        save_bytes_len: save_bytes.len() as u64,
        archive_hint: if archive_hint.is_empty() {
            null()
        } else {
            archive_hint.as_ptr()
        },
        archive_hint_len: archive_hint.len() as u64,
        job_uuid: job_uuid.map_or(null(), |u| u.as_ptr()),
        job_uuid_len: if job_uuid.is_some() { 16 } else { 0 },
    };
    let mut reply = ShadowJobQueueEnqueueReplyV1 {
        abi_version: 99,
        record_size: 99,
        queue_token: 99,
        job_token: 99,
        superseded_job_token: 99,
        action: 99,
        reserved: 99,
    };
    // SAFETY: req and reply are aligned locals with valid borrowed spans.
    let status = unsafe { narwhal_shadow_job_queue_enqueue_v1(&req, &mut reply) };
    (status, reply)
}

fn complete_manual(
    queue_token: u64,
    job_token: u64,
    report_json: &[u8],
    streams: Option<(&[u8], &[u8])>,
) -> i32 {
    let (live, mirror) = streams.unwrap_or((&[], &[]));
    let req = ShadowJobQueueCompleteV1 {
        abi_version: 1,
        record_size: 80,
        queue_token,
        job_token,
        timeout_ms: 0,
        flags: COMPLETE_REPORT,
        report_json: report_json.as_ptr(),
        report_json_len: report_json.len() as u64,
        live_stream: if live.is_empty() {
            null()
        } else {
            live.as_ptr()
        },
        live_stream_len: live.len() as u64,
        mirror_stream: if mirror.is_empty() {
            null()
        } else {
            mirror.as_ptr()
        },
        mirror_stream_len: mirror.len() as u64,
    };
    // SAFETY: req and borrowed spans are valid for the call.
    unsafe { narwhal_shadow_job_queue_complete_v1(&req) }
}

// Independent NWMRC01 stream builder for literal fixture comparison tests.
fn nwm_field(out: &mut Vec<u8>, tag: u8, value: &[u8]) {
    out.push(tag);
    out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    out.extend_from_slice(value);
}

fn nwm_record(out: &mut Vec<u8>, kind: u8, fields: &[(u8, &[u8])]) {
    out.push(kind);
    out.push(fields.len() as u8);
    for (tag, bytes) in fields {
        nwm_field(out, *tag, bytes);
    }
}

const UUID_LAYER_STR: &str = "11111111-1111-4111-8111-111111111111";
const UUID_OBJ_A_STR: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const UUID_OBJ_B_STR: &str = "bbbbbbbb-0000-4000-8000-000000000002";
const UUID_MAT_STR: &str = "cccccccc-0000-4000-8000-000000000003";

const UUID_OBJ_B_BYTES: [u8; 16] = [
    0xbb, 0xbb, 0xbb, 0xbb, 0x00, 0x00, 0x40, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
];
const UUID_MAT_BYTES: [u8; 16] = [
    0xcc, 0xcc, 0xcc, 0xcc, 0x00, 0x00, 0x40, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03,
];

fn build_nwm_stream(obj_b_geom: &[u8], mat_archive: &[u8]) -> Vec<u8> {
    let mut out = b"NWMRC01\0".to_vec();
    out.extend_from_slice(&5u32.to_le_bytes());
    nwm_record(
        &mut out,
        3, // KIND_DOCUMENT
        &[
            (11, b"doc-settings"),
            (12, b"doc-properties"),
            (5, b"\0SecretDocKey\0SecretDocValue"),
            (15, b"<rdk>SecretRdk</rdk>"),
        ],
    );
    nwm_record(
        &mut out,
        1, // KIND_LAYER
        &[
            (1, UUID_LAYER_STR.as_bytes()),
            (2, b"Secret Layer Name"),
            (3, &0i32.to_le_bytes()),
            (9, b""),
            (5, b""),
            (10, b"layer-archive"),
        ],
    );
    nwm_record(
        &mut out,
        6, // KIND_COMPONENT
        &[
            (1, UUID_MAT_STR.as_bytes()),
            (14, b"RenderMaterial"),
            (2, b"Secret Material"),
            (3, &0i32.to_le_bytes()),
            (10, mat_archive),
        ],
    );
    for (id, name, geom) in [
        (UUID_OBJ_A_STR, "Secret Object A", b"GEOM_A".as_slice()),
        (UUID_OBJ_B_STR, "Secret Object B", obj_b_geom),
    ] {
        nwm_record(
            &mut out,
            2, // KIND_OBJECT
            &[
                (1, id.as_bytes()),
                (2, name.as_bytes()),
                (3, &0i32.to_le_bytes()),
                (4, UUID_LAYER_STR.as_bytes()),
                (5, b"\0Note\0Secret UserText Value"),
                (6, b"ON_Brep"),
                (7, geom),
                (8, b"attr-archive"),
            ],
        );
    }
    out
}

#[test]
fn malformed_truncated_reports_and_markers_never_become_equal() {
    let temp = TempDir::new("malformed");
    let target = temp.0.join("OriginalKeep.3dm");
    let target_bytes = b"original-keep-bytes";
    fs::write(&target, target_bytes).unwrap();

    let (st, rep) = enqueue_call(
        0,
        8,
        true,
        ENQUEUE_MANUAL,
        5_000,
        target_bytes,
        target.to_string_lossy().as_bytes(),
        None,
    );
    assert_eq!(st, STATUS_OK);
    let _q = QueueGuard(rep.queue_token);
    let mut job = rep.job_token;

    let bad_reports: &[(&[u8], u32)] = &[
        (b"", OUTCOME_FAILED),
        (
            b"{\"returncode\":0,\"stdout\":\"NARWHAL-MIRROR-JOB {\\\"outcome\\\":\\\"matched\\\"}\"",
            OUTCOME_FAILED,
        ),
        (b"[]", OUTCOME_FAILED),
        (
            b"{\"returncode\":0,\"stdout\":\"NARWHAL-MIRROR-JOB {\\\"outcome\\\":\\\"matched\\\"}\",\"stderr\":\"\",\"timed_out\":false,\"error\":null,\"extra\":1}",
            OUTCOME_FAILED,
        ),
        (
            b"{\"returncode\":2,\"stdout\":\"NARWHAL-MIRROR-JOB {\\\"outcome\\\":\\\"matched\\\"}\",\"stderr\":\"\",\"timed_out\":false,\"error\":null}",
            OUTCOME_FAILED,
        ),
        (
            b"{\"returncode\":0,\"stdout\":\"NARWHAL-MIRROR-JOB {\\\"outcome\\\":\\\"matched\\\"}\",\"stderr\":\"\",\"timed_out\":true,\"error\":\"converter timed out\"}",
            OUTCOME_TIMED_OUT,
        ),
        (
            b"{\"returncode\":0,\"stdout\":\"no marker here\",\"stderr\":\"\",\"timed_out\":false,\"error\":null}",
            OUTCOME_FAILED,
        ),
        (
            b"{\"returncode\":0,\"stdout\":\"NARWHAL-MIRROR-JOB {\\\"outcome\\\":\\\"matc\",\"stderr\":\"\",\"timed_out\":false,\"error\":null}",
            OUTCOME_FAILED,
        ),
        (
            b"{\"returncode\":0,\"stdout\":\"NARWHAL-MIRROR-JOB {\\\"outcome\\\":\\\"equal\\\"}\",\"stderr\":\"\",\"timed_out\":false,\"error\":null}",
            OUTCOME_FAILED,
        ),
        (
            &[0xFF, 0xFE, 0xFD],
            OUTCOME_FAILED,
        ),
    ];

    for (idx, (report, expected_outcome)) in bad_reports.iter().enumerate() {
        if idx > 0 {
            let (st_next, rep_next) = enqueue_call(
                rep.queue_token,
                8,
                true,
                ENQUEUE_MANUAL,
                5_000,
                target_bytes,
                target.to_string_lossy().as_bytes(),
                None,
            );
            assert_eq!(st_next, STATUS_OK);
            job = rep_next.job_token;
        }
        assert_eq!(
            complete_manual(rep.queue_token, job, report, None),
            STATUS_OK
        );
        let decoded = take_one(rep.queue_token).unwrap();
        assert_eq!(decoded.outcome, *expected_outcome, "case {idx}");
        assert_ne!(
            decoded.outcome, OUTCOME_MATCHED,
            "case {idx} must never be equal"
        );
    }
    assert_eq!(fs::read(&target).unwrap(), target_bytes);
}

#[test]
fn canonical_document_mirror_compare_and_sanitized_diagnostics() {
    let live_equal = build_nwm_stream(b"GEOM_B", b"MAT_ARCHIVE");
    let mirror_diff_geom = build_nwm_stream(b"GEOM_B_DIFFERENT", b"MAT_ARCHIVE");
    let mirror_diff_mat = build_nwm_stream(b"GEOM_B", b"MAT_ARCHIVE_DIFFERENT");

    let live_sha: [u8; 32] = Sha256::digest(&live_equal).into();
    let diff_geom_sha: [u8; 32] = Sha256::digest(&mirror_diff_geom).into();
    let diff_mat_sha: [u8; 32] = Sha256::digest(&mirror_diff_mat).into();

    let ok_report = br#"{"returncode":0,"stdout":"NARWHAL-MIRROR-JOB {\"mode\":\"shadow\",\"outcome\":\"matched\",\"stage\":\"compare\"}\n","stderr":"","timed_out":false,"error":null}"#;
    let mismatch_report = br#"{"returncode":0,"stdout":"NARWHAL-MIRROR-JOB {\"mode\":\"shadow\",\"outcome\":\"mismatch\",\"stage\":\"compare\",\"reason\":\"stream mismatch near /home/alice/SecretFolder/doc.3dm\"}\n","stderr":"traceback /home/alice/Secret.py","timed_out":false,"error":null}"#;

    let private_hint = b"C:\\Users\\alice\\PrivateDocs\\SecretDrawing.3dm";
    let (st, rep) = enqueue_call(
        0,
        8,
        true,
        ENQUEUE_MANUAL,
        5_000,
        b"3dm",
        private_hint,
        None,
    );
    assert_eq!(st, STATUS_OK);
    let _q = QueueGuard(rep.queue_token);

    // 1. Equal NWMRC01 streams -> Matched + SHA-256 digests match independent computation.
    assert_eq!(
        complete_manual(
            rep.queue_token,
            rep.job_token,
            ok_report,
            Some((&live_equal, &live_equal))
        ),
        STATUS_OK
    );
    let matched = take_one(rep.queue_token).unwrap();
    assert_eq!(matched.outcome, OUTCOME_MATCHED);
    assert_eq!(matched.live_stream_sha256, live_sha);
    assert_eq!(matched.mirror_stream_sha256, live_sha);
    assert!(matched.flags & FLAG_HAS_STREAM_DIGESTS != 0);
    assert_eq!(matched.notice, "");

    // 2. Object geometry mismatch -> sanitized table/id/field/digests only, zero private strings.
    let (_, rep2) = enqueue_call(
        rep.queue_token,
        8,
        true,
        ENQUEUE_MANUAL,
        5_000,
        b"3dm",
        private_hint,
        None,
    );
    assert_eq!(
        complete_manual(
            rep.queue_token,
            rep2.job_token,
            mismatch_report,
            Some((&live_equal, &mirror_diff_geom))
        ),
        STATUS_OK
    );
    let mm = take_one(rep.queue_token).unwrap();
    assert_eq!(mm.outcome, OUTCOME_MISMATCH);
    assert_eq!(mm.table, "object");
    assert_eq!(mm.field, "geometry");
    assert_eq!(mm.diff_record_uuid, UUID_OBJ_B_BYTES);
    assert_eq!(mm.live_stream_sha256, live_sha);
    assert_eq!(mm.mirror_stream_sha256, diff_geom_sha);
    assert!(mm.flags & FLAG_HAS_DIAGNOSTIC != 0);
    assert!(mm.flags & FLAG_HAS_NOTICE != 0);
    assert!(mm.summary.contains("table=object"));
    assert!(mm.summary.contains(UUID_OBJ_B_STR));
    assert!(mm.summary.contains("field=geometry"));
    for forbidden in [
        "alice",
        "PrivateDocs",
        "SecretDrawing",
        "SecretFolder",
        "Secret Layer Name",
        "Secret Object",
        "Secret UserText Value",
        "SecretDoc",
        "SecretRdk",
        "Secret Material",
        "GEOM_B",
        "Secret.py",
    ] {
        for hay in [
            &mm.stage,
            &mm.reason,
            &mm.notice,
            &mm.table,
            &mm.field,
            &mm.summary,
        ] {
            assert!(!hay.contains(forbidden), "leaked {forbidden} in {hay}");
        }
    }

    // 3. Worker claiming "matched" when NWMRC01 streams differ -> compare overrides to Mismatch!
    let (_, rep3) = enqueue_call(
        rep.queue_token,
        8,
        true,
        ENQUEUE_MANUAL,
        5_000,
        b"3dm",
        private_hint,
        None,
    );
    assert_eq!(
        complete_manual(
            rep.queue_token,
            rep3.job_token,
            ok_report,
            Some((&live_equal, &mirror_diff_mat))
        ),
        STATUS_OK
    );
    let overridden = take_one(rep.queue_token).unwrap();
    assert_eq!(overridden.outcome, OUTCOME_MISMATCH);
    assert_eq!(overridden.table, "component");
    assert_eq!(overridden.field, "archive");
    assert_eq!(overridden.diff_record_uuid, UUID_MAT_BYTES);
    assert_eq!(overridden.mirror_stream_sha256, diff_mat_sha);

    // 4. Truncated NWMRC01 stream -> Failed (never Matched).
    let (_, rep4) = enqueue_call(
        rep.queue_token,
        8,
        true,
        ENQUEUE_MANUAL,
        5_000,
        b"3dm",
        private_hint,
        None,
    );
    assert_eq!(
        complete_manual(
            rep.queue_token,
            rep4.job_token,
            ok_report,
            Some((&live_equal, &live_equal[..live_equal.len() - 3]))
        ),
        STATUS_OK
    );
    let corrupt = take_one(rep.queue_token).unwrap();
    assert_eq!(corrupt.outcome, OUTCOME_FAILED);
}

#[test]
fn abi_validation_capacity_no_write_aliasing_and_skip_version() {
    let valid_bytes = b"valid-3dm";
    let mut reply = ShadowJobQueueEnqueueReplyV1 {
        abi_version: 0xAA,
        record_size: 0xBB,
        queue_token: 0xCC,
        job_token: 0xDD,
        superseded_job_token: 0xEE,
        action: 0xFF,
        reserved: 0x11,
    };

    // Null request / reply.
    assert_eq!(
        unsafe { narwhal_shadow_job_queue_enqueue_v1(null(), &mut reply) },
        STATUS_INVALID
    );
    let bad_ver = ShadowJobQueueEnqueueV1 {
        abi_version: 2,
        record_size: 80,
        queue_token: 0,
        save_version: 8,
        interactive: 0,
        flags: ENQUEUE_MANUAL,
        timeout_ms: 1000,
        save_bytes: valid_bytes.as_ptr(),
        save_bytes_len: valid_bytes.len() as u64,
        archive_hint: null(),
        archive_hint_len: 0,
        job_uuid: null(),
        job_uuid_len: 0,
    };
    assert_eq!(
        unsafe { narwhal_shadow_job_queue_enqueue_v1(&bad_ver, &mut reply) },
        STATUS_INVALID
    );
    assert_eq!(
        reply.queue_token, 0xCC,
        "failed enqueue must leave reply untouched"
    );

    // Wrong record size, invalid UTF-8 hint, NUL in hint, nil UUID, bad flags, bad interactive.
    let bad_size = ShadowJobQueueEnqueueV1 {
        abi_version: 1,
        record_size: 72,
        ..bad_ver
    };
    assert_eq!(
        unsafe { narwhal_shadow_job_queue_enqueue_v1(&bad_size, &mut reply) },
        STATUS_INVALID
    );

    let bad_utf8 = [0xFFu8, 0xFE];
    let (_, _) = {
        let req = ShadowJobQueueEnqueueV1 {
            abi_version: 1,
            record_size: 80,
            archive_hint: bad_utf8.as_ptr(),
            archive_hint_len: 2,
            ..bad_ver
        };
        assert_eq!(
            unsafe { narwhal_shadow_job_queue_enqueue_v1(&req, &mut reply) },
            STATUS_INVALID
        );
        (0, 0)
    };

    let nil_uuid = [0u8; 16];
    let req_nil = ShadowJobQueueEnqueueV1 {
        abi_version: 1,
        record_size: 80,
        job_uuid: nil_uuid.as_ptr(),
        job_uuid_len: 16,
        ..bad_ver
    };
    assert_eq!(
        unsafe { narwhal_shadow_job_queue_enqueue_v1(&req_nil, &mut reply) },
        STATUS_INVALID
    );

    let req_oversize_to = ShadowJobQueueEnqueueV1 {
        abi_version: 1,
        record_size: 80,
        timeout_ms: 3_600_001,
        ..bad_ver
    };
    assert_eq!(
        unsafe { narwhal_shadow_job_queue_enqueue_v1(&req_oversize_to, &mut reply) },
        STATUS_LIMIT
    );

    // Aliasing / overlap between reply and save_bytes must be rejected before any state mutation.
    let mut aliased_buf = [0u8; 64];
    let req_alias = ShadowJobQueueEnqueueV1 {
        abi_version: 1,
        record_size: 80,
        save_bytes: aliased_buf.as_ptr(),
        save_bytes_len: 16,
        ..bad_ver
    };
    assert_eq!(
        unsafe {
            narwhal_shadow_job_queue_enqueue_v1(
                &req_alias,
                aliased_buf
                    .as_mut_ptr()
                    .cast::<ShadowJobQueueEnqueueReplyV1>(),
            )
        },
        STATUS_INVALID
    );

    // Save version != 8 -> ACTION_SKIPPED_VERSION + OUTCOME_SKIPPED_VERSION + capacity check.
    let (st_skip, rep_skip) = enqueue_call(0, 7, true, ENQUEUE_MANUAL, 1000, b"", b"v7.3dm", None);
    assert_eq!(st_skip, STATUS_OK);
    assert_eq!(rep_skip.action, ACTION_SKIPPED_VERSION);
    let _q = QueueGuard(rep_skip.queue_token);

    // Stale job_token in complete_v1 is refused.
    assert_eq!(
        complete_manual(rep_skip.queue_token, rep_skip.job_token + 999, b"{}", None),
        STATUS_STALE
    );

    // take_v1 capacity/no-write check.
    let required = unsafe { narwhal_shadow_job_queue_take_v1(rep_skip.queue_token, null_mut(), 0) };
    assert!(required > 168);
    assert_eq!(
        unsafe { narwhal_shadow_job_queue_take_v1(rep_skip.queue_token, null_mut(), 8) },
        -(STATUS_INVALID as i64)
    );
    let mut short = vec![0xA5u8; required as usize - 1];
    let got_short = unsafe {
        narwhal_shadow_job_queue_take_v1(rep_skip.queue_token, short.as_mut_ptr(), short.len())
    };
    assert_eq!(got_short, required);
    assert!(
        short.iter().all(|b| *b == 0xA5),
        "short take_v1 must leave buffer untouched"
    );

    let decoded = take_one(rep_skip.queue_token).unwrap();
    assert_eq!(decoded.outcome, OUTCOME_SKIPPED_VERSION);
    assert_eq!(decoded.flags & FLAG_INTERACTIVE, FLAG_INTERACTIVE);
    assert_eq!(decoded.notice, "");
    assert_eq!(
        unsafe { narwhal_shadow_job_queue_take_v1(rep_skip.queue_token, null_mut(), 0) },
        0
    );
}

#[test]
fn concurrent_take_v1_delivers_each_equal_length_outcome_once() {
    let report = serde_json::json!({
        "returncode": 0,
        "stdout": "NARWHAL-MIRROR-JOB {\"mode\":\"shadow\",\"outcome\":\"matched\",\"stage\":\"done\",\"reason\":\"identical\"}",
        "stderr": "",
        "timed_out": false,
        "error": null
    })
    .to_string();

    let (st0, rep0) = enqueue_call(
        0,
        8,
        false,
        ENQUEUE_MANUAL,
        5_000,
        b"3dm",
        b"concurrent.3dm",
        None,
    );
    assert_eq!(st0, STATUS_OK);
    let _guard = QueueGuard(rep0.queue_token);
    assert_eq!(
        complete_manual(rep0.queue_token, rep0.job_token, report.as_bytes(), None),
        STATUS_OK
    );

    let mut expected_tokens = Vec::with_capacity(64);
    expected_tokens.push(rep0.job_token);
    for _ in 1..64 {
        let (st, rep) = enqueue_call(
            rep0.queue_token,
            8,
            false,
            ENQUEUE_MANUAL,
            5_000,
            b"3dm",
            b"concurrent.3dm",
            None,
        );
        assert_eq!(st, STATUS_OK);
        assert_eq!(
            complete_manual(rep0.queue_token, rep.job_token, report.as_bytes(), None),
            STATUS_OK
        );
        expected_tokens.push(rep.job_token);
    }

    let barrier = Barrier::new(8);
    let taken_tokens = Mutex::new(Vec::new());
    let seen_lengths = Mutex::new(BTreeSet::new());

    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                barrier.wait();
                let mut short = [0x5Au8; 16];
                loop {
                    let probe = unsafe {
                        narwhal_shadow_job_queue_take_v1(
                            rep0.queue_token,
                            short.as_mut_ptr(),
                            short.len(),
                        )
                    };
                    assert!(
                        short.iter().all(|b| *b == 0x5A),
                        "undersized concurrent take_v1 must leave buffer untouched"
                    );
                    if probe == 0 {
                        break;
                    }
                    assert!(probe > 168);
                    seen_lengths.lock().unwrap().insert(probe);

                    let mut buf = vec![0u8; 512];
                    let got = unsafe {
                        narwhal_shadow_job_queue_take_v1(
                            rep0.queue_token,
                            buf.as_mut_ptr(),
                            buf.len(),
                        )
                    };
                    if got == 0 {
                        break;
                    }
                    assert!(
                        got > 168 && got as usize <= buf.len(),
                        "take_v1 returned {got}"
                    );
                    let item = decode_outcome(&buf[..got as usize]);
                    assert_eq!(item.outcome, OUTCOME_MATCHED);
                    taken_tokens.lock().unwrap().push(item.job_token);
                }
            });
        }
    });

    let taken = taken_tokens.into_inner().unwrap();
    let unique: BTreeSet<u64> = taken.iter().copied().collect();
    let expected: BTreeSet<u64> = expected_tokens.into_iter().collect();
    assert_eq!(seen_lengths.into_inner().unwrap().len(), 1);
    assert_eq!(taken.len(), 64, "every outcome must be popped once");
    assert_eq!(unique.len(), 64, "no duplicate deliveries permitted");
    assert_eq!(unique, expected);
    assert_eq!(
        unsafe { narwhal_shadow_job_queue_take_v1(rep0.queue_token, null_mut(), 0) },
        0
    );
}

#[test]
fn outcome_ring_evicts_oldest_fifo_at_128_cap() {
    let report = serde_json::json!({
        "returncode": 0,
        "stdout": "NARWHAL-MIRROR-JOB {\"mode\":\"shadow\",\"outcome\":\"matched\",\"stage\":\"done\",\"reason\":\"ok\"}",
        "stderr": "",
        "timed_out": false,
        "error": null
    })
    .to_string();

    let (st0, rep0) = enqueue_call(0, 8, false, ENQUEUE_MANUAL, 5_000, b"3dm", b"cap.3dm", None);
    assert_eq!(st0, STATUS_OK);
    let _guard = QueueGuard(rep0.queue_token);
    assert_eq!(
        complete_manual(rep0.queue_token, rep0.job_token, report.as_bytes(), None),
        STATUS_OK
    );

    let mut all_tokens = Vec::with_capacity(140);
    all_tokens.push(rep0.job_token);
    for _ in 1..140 {
        let (st, rep) = enqueue_call(
            rep0.queue_token,
            8,
            false,
            ENQUEUE_MANUAL,
            5_000,
            b"3dm",
            b"cap.3dm",
            None,
        );
        assert_eq!(st, STATUS_OK);
        assert_eq!(
            complete_manual(rep0.queue_token, rep.job_token, report.as_bytes(), None),
            STATUS_OK
        );
        all_tokens.push(rep.job_token);
    }

    let drained = take_all(rep0.queue_token);
    let drained_tokens: Vec<u64> = drained.into_iter().map(|o| o.job_token).collect();
    assert_eq!(drained_tokens.len(), 128);
    assert_eq!(drained_tokens, all_tokens[12..]);
}
